use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, PoisonError, RwLock};

use launcher_core::{
    AppSelection, AppVersion, Arch, Bundle, Config, Edition, Error, Fetcher, Host, InstallPlan,
    Installer, Instance, InstanceConfig, InstanceId, InstanceLocks, InstanceStore, Kind, Launched,
    NewInstance, PROBE_WINDOW, Package, PackageSource, PluginRecord, ProgressSink, TaskBoard,
    TaskHandle, detect_version, open_directory, portable_root, resolve_dependencies, set_portable,
    zip_entry_names, zip_read_entry,
};
use launcher_providers::au2pkg::{build_au2pkg_steps, collect_au2pkg_files, is_au2pkg_filename};
use launcher_providers::{
    Dns, Http, MadokaProvider, Provider, ProviderError, ReqwestFetcher, ReqwestHttp, SelfUpdater,
    Versions, has_catalog, load_any, load_fresh, store_catalog,
};
use rust_i18n::t;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tracing::{debug, error, info, warn};
use url::Url;

use crate::i18n::Locale;

const CREATE_STEPS: u16 = 2;
const IMPORT_STEPS: u16 = 2;
const DELETE_STEPS: u16 = 1;
const LAUNCH_STEPS: u16 = 2;
const WRITE_STEPS: u16 = 1;
const UPDATE_STEPS: u16 = 1;
const RESOLVE_STEPS: u16 = 1;
const BROWSER_EXE: &str = if cfg!(windows) {
    "Madoka-Browser.exe"
} else {
    "Madoka-Browser"
};
const BROWSER_SAVED_PREFIX: &str = "saved ";
const BROWSED_DIR: &str = "downloads";
const BROWSER_PROFILE_DIR: &str = "browser-profile";
const PART_SUFFIX: &str = ".part";
const DEFAULT_FILE_NAME: &str = "download";
const UNKNOWN_VERSION: &str = "-";
const LOCAL_VERSION: &str = "local";
/// Largest screenshot that `Services::fetch_image` returns.
const IMAGE_LIMIT_BYTES: usize = 8 * 1024 * 1024;
const PLUGIN_ARCHIVE_EXTENSION: &str = "ymme";
const ZIP_EXTENSION: &str = "zip";
const FORBIDDEN_FILE_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

#[derive(Debug, thiserror::Error)]
pub enum OpError {
    #[error("{0}")]
    Core(Box<Error>),
    #[error("{0}")]
    Provider(Box<ProviderError>),
    #[error("worker failed: {0}")]
    Worker(String),
    #[error("no install procedure for {0}")]
    Unsupported(String),
    /// A message that is already translated.
    #[error("{0}")]
    Localized(String),
}

impl From<Error> for OpError {
    fn from(error: Error) -> Self {
        match error {
            Error::MinOsUnsupported { required } => {
                Self::Localized(t!("min_os_unsupported", required = required).into_owned())
            }
            Error::LaunchFailed { .. } if Host::current() == Host::MacOs => {
                Self::Localized(format!("{error}\n{}", t!("gatekeeper_hint")))
            }
            error => Self::Core(Box::new(error)),
        }
    }
}

impl From<ProviderError> for OpError {
    fn from(error: ProviderError) -> Self {
        Self::Provider(Box::new(error))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub instances: Vec<Instance>,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CreateRequest {
    pub name: String,
    pub kind: Kind,
    pub edition: Edition,
    pub bundle: Bundle,
    pub group: Option<String>,
    pub version: AppVersion,
    /// Plugin that is extracted beside the editor.
    pub addon: Option<AppVersion>,
}

/// An existing install that becomes an instance.
#[derive(Debug, Clone)]
pub struct ImportRequest {
    pub name: String,
    pub kind: Kind,
    pub edition: Edition,
    pub group: Option<String>,
    /// Folder of the install. The import copies it and leaves it unchanged.
    pub source: PathBuf,
    /// Versions whose files identify the installed version, newest first.
    pub versions: Vec<AppVersion>,
}

/// Result of `Services::update_all`.
#[derive(Debug, Default)]
pub struct UpdateReport {
    /// Packages whose update needs a download in the browser window.
    pub browse: Vec<Package>,
    /// One text per package that failed to update.
    pub failures: Vec<String>,
}

/// App and addon versions that `Services::update_all` installs. Each pair is `(installed, latest)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppUpdates {
    pub app: Option<(String, String)>,
    pub addon: Option<(String, String)>,
}

/// One plugin of an exported `madoka-packages.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigEntry {
    pub id: String,
    pub version: Option<String>,
    pub paused: bool,
}

/// Result of `Services::restore_config`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Plugins that the restore installed.
    pub installed: usize,
    /// Plugins whose `paused` flag the restore set.
    pub paused: usize,
    /// `<id> (<exported version> -> <installed version>)` for each plugin whose version differs.
    /// The catalog offers the latest version only, so an older exported version cannot be installed.
    pub version_differs: Vec<String>,
    /// Plugins that are not in the catalog or whose installation needs the browser window.
    pub unavailable: Vec<String>,
}

/// A download that the browser window completed.
#[derive(Debug, Clone)]
pub struct Browsed {
    pub url: Url,
    pub name: Option<String>,
    /// File that the browser window saved with the session of the page.
    /// `None` when the file still has to be fetched from `url`.
    pub saved: Option<PathBuf>,
}

impl Browsed {
    /// File name that the browser reported, else the last segment of the URL path, else `download`.
    fn file_name(&self) -> String {
        let from_url = || {
            let segment = self.url.path_segments()?.next_back()?;
            Some(
                percent_encoding::percent_decode_str(segment)
                    .decode_utf8_lossy()
                    .into_owned(),
            )
        };
        let raw = self.name.clone().or_else(from_url).unwrap_or_default();
        let name: String = Path::new(&raw)
            .file_name()
            .map_or_default(|name| name.to_string_lossy().replace(FORBIDDEN_FILE_CHARS, "_"));
        if name.is_empty() || name == ".." {
            DEFAULT_FILE_NAME.to_owned()
        } else {
            name
        }
    }

    pub fn label(&self) -> String {
        self.file_name()
    }
}

/// Returns the locale of `config.toml`.
/// A missing or unsupported value is replaced by the OS locale and written back.
fn stored_locale(config: &mut Config, root: &Path) -> Locale {
    if let Some(locale) = config.locale.as_deref().and_then(Locale::from_code) {
        return locale;
    }
    let locale = Locale::detect();
    config.locale = Some(locale.as_str().to_owned());
    if let Err(error) = config.save(root) {
        warn!(%error, "locale write failed");
    }
    locale
}

/// Everything a task needs. Clones share the task board, the locks and the installer.
#[derive(Clone)]
pub struct Services {
    pub host: Host,
    pub board: TaskBoard,
    root: PathBuf,
    theme: Option<String>,
    theme_color: Option<String>,
    font: Option<String>,
    locale: Locale,
    dns_servers: Vec<IpAddr>,
    hide_deprecated_notice: bool,
    dns: Dns,
    browsed: Arc<ReqwestFetcher>,
    token: Option<String>,
    user_agent: Arc<str>,
    store: InstanceStore,
    installer: Arc<Installer<ReqwestFetcher>>,
    http: Arc<RwLock<ReqwestHttp>>,
    locks: InstanceLocks,
}

impl Services {
    pub fn new(root: PathBuf) -> Result<Self, OpError> {
        let mut config = Config::load(&root)?;
        let locale = stored_locale(&mut config, &root);
        let user_agent = format!("Madoka-Launcher/{}", env!("CARGO_PKG_VERSION"));
        let token = config.github_token.filter(|token| !token.trim().is_empty());
        let config_has_token = token.is_some();
        let theme = config.theme;
        let theme_color = config.theme_color;
        let font = config.font;
        let dns_servers = config.dns;
        let hide_deprecated_notice = config.hide_deprecated_notice;
        let dns = Dns::new(&dns_servers);
        let http = ReqwestHttp::with_dns(&user_agent, token.clone(), dns.clone())
            .map_err(ProviderError::from)?;
        let fetcher = ReqwestFetcher::with_dns(&user_agent, dns.clone())?;
        let browsed = Arc::new(ReqwestFetcher::unrestricted(&user_agent, dns.clone())?);
        info!(
            root = %root.display(),
            host = ?Host::current(),
            github_token = config_has_token,
            "services ready"
        );
        Ok(Self {
            host: Host::current(),
            board: TaskBoard::default(),
            theme,
            theme_color,
            font,
            locale,
            dns_servers,
            hide_deprecated_notice,
            dns,
            browsed,
            token,
            user_agent: user_agent.into(),
            store: InstanceStore::new(&root),
            root: root.clone(),
            installer: Arc::new(Installer::new(root, fetcher)),
            http: Arc::new(RwLock::new(http)),
            locks: InstanceLocks::default(),
        })
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// `true` while the data directory is `<executable directory>/data`.
    pub fn is_portable(&self) -> bool {
        let same = |dir: &Path| {
            dir == self.root
                || matches!(
                    (dir.canonicalize(), self.root.canonicalize()),
                    (Ok(a), Ok(b)) if a == b
                )
        };
        portable_root().is_some_and(|dir| same(&dir))
    }

    /// Copies the data to the directory of the other mode. The next start uses that directory.
    pub async fn switch_portable(self, handle: TaskHandle, enabled: bool) -> Result<(), OpError> {
        handle.running(0, WRITE_STEPS);
        let result = blocking(move || set_portable(enabled)).await;
        handle.finish(&result);
        result
    }

    /// GitHub token that `config.toml` held at start.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn http(&self) -> ReqwestHttp {
        self.http
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Name of the theme stored in `config.toml`.
    pub fn theme_name(&self) -> Option<&str> {
        self.theme.as_deref()
    }

    /// Custom primary theme color (`#RRGGBB`) stored in `config.toml`.
    pub fn theme_color(&self) -> Option<&str> {
        self.theme_color.as_deref()
    }

    /// DNS servers stored in `config.toml`. Empty selects the built-in default.
    pub fn dns_servers(&self) -> &[IpAddr] {
        &self.dns_servers
    }

    /// Writes the DNS servers to `config.toml`. They apply at the next start.
    pub async fn save_dns(self, servers: Vec<IpAddr>) -> Result<(), OpError> {
        let root = self.root.clone();
        blocking(move || {
            let mut config = Config::load(&root)?;
            config.dns = servers;
            config.save(&root)
        })
        .await
    }

    /// `true` when `config.toml` kept the dialog of installed deprecated packages closed at start.
    pub const fn hides_deprecated_notice(&self) -> bool {
        self.hide_deprecated_notice
    }

    /// Writes the choice to keep the dialog of installed deprecated packages closed to `config.toml`.
    pub async fn save_hide_deprecated_notice(self) -> Result<(), OpError> {
        let root = self.root.clone();
        blocking(move || {
            let mut config = Config::load(&root)?;
            config.hide_deprecated_notice = true;
            config.save(&root)
        })
        .await
    }

    /// Family name of the font stored in `config.toml`.
    pub fn font_name(&self) -> Option<&str> {
        self.font.as_deref()
    }

    /// Writes the font family to `config.toml`. It applies at the next start.
    pub async fn save_font(self, name: Option<String>) -> Result<(), OpError> {
        let root = self.root.clone();
        blocking(move || {
            let mut config = Config::load(&root)?;
            config.font = name;
            config.save(&root)
        })
        .await
    }

    pub async fn save_theme(self, name: String) -> Result<(), OpError> {
        let root = self.root.clone();
        blocking(move || {
            let mut config = Config::load(&root)?;
            config.theme = Some(name);
            config.save(&root)
        })
        .await
    }

    pub async fn save_theme_color(self, color: Option<String>) -> Result<(), OpError> {
        let root = self.root.clone();
        blocking(move || {
            let mut config = Config::load(&root)?;
            config.theme_color = color;
            config.save(&root)
        })
        .await
    }

    /// Locale selected at startup.
    pub const fn locale(&self) -> Locale {
        self.locale
    }

    /// Writes the locale code to `config.toml`.
    pub async fn save_locale(self, locale: Locale) -> Result<(), OpError> {
        let root = self.root.clone();
        blocking(move || {
            let mut config = Config::load(&root)?;
            config.locale = Some(locale.as_str().to_owned());
            config.save(&root)
        })
        .await
    }

    /// Writes the token to `config.toml` and applies it to the following requests.
    pub async fn save_token(self, token: String) -> Result<(), OpError> {
        let token = Some(token.trim().to_owned()).filter(|token| !token.is_empty());
        let root = self.root.clone();
        let stored = token.clone();
        blocking(move || {
            let mut config = Config::load(&root)?;
            config.github_token = stored;
            config.save(&root)
        })
        .await?;
        let http = ReqwestHttp::with_dns(&self.user_agent, token, self.dns.clone())
            .map_err(ProviderError::from)?;
        *self.http.write().unwrap_or_else(PoisonError::into_inner) = http;
        Ok(())
    }

    pub async fn list(self) -> Result<Loaded, OpError> {
        let store = self.store.clone();
        let listing = blocking(move || store.list()).await?;
        Ok(Loaded {
            instances: listing.instances,
            failures: listing
                .failures
                .into_iter()
                .map(|failure| format!("{}: {}", failure.dir.display(), failure.error))
                .collect(),
        })
    }

    fn self_updater(&self) -> SelfUpdater {
        SelfUpdater::new(
            &self.user_agent,
            self.dns.clone(),
            self.token.clone(),
            env!("CARGO_PKG_VERSION"),
        )
    }

    /// Version of the latest launcher release when it is newer than the running version.
    pub async fn check_update(self) -> Result<Option<String>, OpError> {
        let updater = self.self_updater();
        let result = run_blocking(move || updater.check()).await;
        match &result {
            Ok(version) => info!(?version, "update check done"),
            Err(error) => warn!(%error, "update check failed"),
        }
        result
    }

    /// Replaces the launcher executables with release `version`. The new version runs after a restart.
    pub async fn self_update(self, handle: TaskHandle, version: String) -> Result<(), OpError> {
        handle.running(0, UPDATE_STEPS);
        let updater = self.self_updater();
        let sink: Arc<dyn ProgressSink> = Arc::new(handle.sink());
        let result = run_blocking(move || updater.update(&version, &sink)).await;
        log_outcome("self update", &result);
        handle.finish(&result);
        result
    }

    pub async fn app_versions(self, kind: Kind) -> Result<Versions, OpError> {
        let provider = MadokaProvider::for_kind(kind, self.http())?;
        let result = provider.versions().await;
        match &result {
            Ok(versions) => info!(
                ?kind,
                app = versions.app.len(),
                addon = versions.addon.len(),
                "app versions loaded"
            ),
            Err(error) => warn!(?kind, %error, "app versions failed"),
        }
        Ok(result?)
    }

    /// Reads the app and addon versions that `update_all` would install.
    pub async fn app_updates(self, id: InstanceId) -> Result<AppUpdates, OpError> {
        let store = self.store.clone();
        let instance = blocking(move || store.load(id)).await?;
        let config = &instance.config;
        let provider = MadokaProvider::for_kind(config.kind, self.http())?;
        let selection = AppSelection {
            host: self.host,
            arch: Arch::current(),
            edition: config.edition,
            bundle: config.bundle,
        };
        let versions = provider.versions().await?;
        let (app, addon) = newer_app_versions(&provider, config, selection, &versions);
        Ok(AppUpdates {
            app: app.map(|latest| (config.app_version.clone(), latest.version)),
            addon: addon.map(|latest| {
                (
                    config.addon_version.clone().unwrap_or_default(),
                    latest.version,
                )
            }),
        })
    }

    /// Packages of the catalog. A cache file younger than 24 hours is used unless `refresh` is set.
    /// A failed request falls back to the cache file of any age.
    pub async fn catalog(self, kind: Kind, refresh: bool) -> Result<Vec<Package>, OpError> {
        let root = self.root.clone();
        if !refresh {
            let cached = tokio::task::spawn_blocking({
                let root = root.clone();
                move || load_fresh(&root, kind)
            })
            .await
            .map_err(|error| OpError::Worker(error.to_string()))?;
            if let Some(packages) = cached {
                info!(?kind, count = packages.len(), "catalog cache hit");
                return Ok(packages);
            }
        }
        let provider = MadokaProvider::for_kind(kind, self.http())?;
        match provider.catalog().await {
            Ok(packages) => {
                info!(?kind, count = packages.len(), "catalog loaded");
                let stored = packages.clone();
                let written =
                    tokio::task::spawn_blocking(move || store_catalog(&root, kind, &stored)).await;
                if let Ok(Err(error)) = written {
                    warn!(?kind, %error, "catalog cache write failed");
                }
                Ok(packages)
            }
            Err(error) => {
                warn!(?kind, %error, "catalog failed");
                let stale = tokio::task::spawn_blocking(move || load_any(&root, kind))
                    .await
                    .ok()
                    .flatten();
                stale.ok_or_else(|| error.into())
            }
        }
    }

    /// Resolves how `package` is installed. Requests the release list when the plan needs it.
    pub async fn plan(
        self,
        kind: Kind,
        package: Package,
    ) -> Result<(Package, InstallPlan), OpError> {
        let provider = MadokaProvider::for_kind(kind, self.http())?;
        let plan = provider.plan_install_package(&package).await?;
        Ok((package, plan))
    }

    /// Keeps the versions that have an artifact for `selection`.
    pub fn installable(
        &self,
        kind: Kind,
        selection: AppSelection,
        versions: &[AppVersion],
    ) -> Vec<AppVersion> {
        let Ok(provider) = MadokaProvider::for_kind(kind, self.http()) else {
            return Vec::new();
        };
        versions
            .iter()
            .filter(|version| provider.plan_install_app(version, selection).is_ok())
            .cloned()
            .collect()
    }

    /// Shows `url` in the browser window and waits until the window closes.
    /// The window keeps its cookies in `<root>/browser-profile/`, so a login lasts across launches.
    /// A download that starts in the page is saved by the window into `<root>/downloads/`
    /// with the session of the page. The window closes when the file is complete,
    /// and the result names that file.
    pub async fn browse(self, url: Url) -> Result<Option<Browsed>, OpError> {
        ensure_web(&url)?;
        let exe = std::env::current_exe()
            .map_err(|error| OpError::Worker(error.to_string()))?
            .with_file_name(BROWSER_EXE);
        let worker = |error: std::io::Error| OpError::Worker(format!("{}: {error}", exe.display()));
        let profile = std::path::absolute(self.root.join(BROWSER_PROFILE_DIR)).map_err(worker)?;
        let saves = std::path::absolute(self.root.join(BROWSED_DIR)).map_err(worker)?;
        let mut child = Command::new(&exe)
            .arg(url.as_str())
            .arg("--profile")
            .arg(&profile)
            .arg("--save-dir")
            .arg(&saves)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(worker)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| OpError::Worker("browser stdout is unavailable".to_owned()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| OpError::Worker("browser stderr is unavailable".to_owned()))?;
        let mut lines = BufReader::new(stdout).lines();
        let mut found = None;
        while let Some(line) = lines.next_line().await.map_err(worker)? {
            let Some((path, source)) = line
                .strip_prefix(BROWSER_SAVED_PREFIX)
                .and_then(|rest| rest.split_once('\t'))
            else {
                continue;
            };
            let path = PathBuf::from(path);
            if let Ok(source) = Url::parse(source) {
                found = Some(Browsed {
                    url: source,
                    name: path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned()),
                    saved: Some(path),
                });
                break;
            }
        }
        if found.is_some() {
            child.wait().await.map_err(worker)?;
        } else {
            let status = child.wait().await.map_err(worker)?;
            if !status.success() {
                let mut message = String::new();
                stderr.read_to_string(&mut message).await.map_err(worker)?;
                let message = message.trim();
                warn!(%url, %status, message, "browser failed");
                return Err(OpError::Worker(format!("{status}: {message}")));
            }
        }
        info!(%url, downloaded = found.is_some(), "browser closed");
        Ok(found)
    }

    /// Saves the browsed download to `<root>/downloads/`.
    /// A `.zip` file of a package with a recipe or a `.ymme` file is then installed into instance `id`.
    /// Any other file fails with `OpError::Unsupported`; the saved file stays.
    pub async fn download_browsed(
        self,
        handle: TaskHandle,
        id: InstanceId,
        package: Package,
        browsed: Browsed,
    ) {
        info!(%id, package = %package.id, url = %browsed.url, "browsed download task start");
        let result = self
            .download_browsed_inner(&handle, id, &package, &browsed)
            .await;
        log_outcome("browsed download", &result);
        handle.finish(&result);
    }

    /// Fetches `browsed.url` into `<root>/downloads/` without the session of the browser window.
    async fn fetch_browsed(
        &self,
        handle: &TaskHandle,
        browsed: &Browsed,
    ) -> Result<PathBuf, OpError> {
        let dir = self.root.join(BROWSED_DIR);
        let name = browsed.file_name();
        let dest = blocking(move || {
            std::fs::create_dir_all(&dir).map_err(|source| Error::Io {
                path: dir.clone(),
                source,
            })?;
            Ok(unique_path(&dir, &name))
        })
        .await?;
        let mut part = dest.clone().into_os_string();
        part.push(PART_SUFFIX);
        let part = PathBuf::from(part);
        if let Err(error) = self.browsed.fetch(&browsed.url, &part, handle).await {
            let _ = std::fs::remove_file(&part);
            return Err(error.into());
        }
        std::fs::rename(&part, &dest).map_err(|source| Error::Io {
            path: dest.clone(),
            source,
        })?;
        Ok(dest)
    }

    async fn download_browsed_inner(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
        package: &Package,
        browsed: &Browsed,
    ) -> Result<PathBuf, OpError> {
        ensure_web(&browsed.url)?;
        handle.running(0, WRITE_STEPS);
        let dest = match &browsed.saved {
            Some(path) => path.clone(),
            None => self.fetch_browsed(handle, browsed).await?,
        };
        let recipe = match &package.source {
            PackageSource::Recipe(recipe) if is_zip(&dest) => Some(recipe.clone()),
            _ => None,
        };
        let beutl_package = matches!(package.source, PackageSource::Beutl { .. })
            && dest
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("nupkg"));
        if recipe.is_none() && !is_plugin_archive(&dest) && !beutl_package {
            return Err(OpError::Unsupported(dest.display().to_string()));
        }
        let _guard = self.locks.lock(id).await;
        let installer = Arc::clone(&self.installer);
        let package = package.clone();
        let version = package
            .latest_version()
            .unwrap_or(UNKNOWN_VERSION)
            .to_owned();
        let archive = dest.clone();
        blocking(move || {
            let record = recipe.map_or_else(
                || installer.install_package_file(id, &package, &version, &archive),
                |recipe| installer.install_recipe_file(id, &package, &recipe, &archive),
            );
            record.map(drop)
        })
        .await?;
        Ok(dest)
    }

    pub async fn open_folder(self, dir: PathBuf) -> Result<(), OpError> {
        let host = self.host;
        blocking(move || open_directory(&dir, host)).await
    }

    /// Creates the instance directory, then installs the app into it.
    /// Deletes the instance directory when the installation fails.
    pub async fn create(self, handle: TaskHandle, request: CreateRequest) -> Option<InstanceId> {
        info!(name = %request.name, kind = ?request.kind, version = %request.version.version, addon = ?request.addon.as_ref().map(|addon| &addon.version), "create task start");
        let result = self.create_instance(&handle, request).await;
        log_outcome("create", &result);
        handle.finish(&result);
        result.ok()
    }

    /// Copies the install at `request.source` into a new instance, reads its version
    /// from the file hashes, and registers the plugins that the catalog recognizes.
    pub async fn import(self, handle: TaskHandle, request: ImportRequest) -> Option<InstanceId> {
        info!(name = %request.name, kind = ?request.kind, source = %request.source.display(), "import task start");
        let result = self.import_instance(&handle, request).await;
        log_outcome("import", &result);
        handle.finish(&result);
        result.ok()
    }

    pub async fn delete(self, handle: TaskHandle, id: InstanceId) {
        info!(%id, "delete task start");
        let result = self.delete_instance(&handle, id).await;
        log_outcome("delete", &result);
        handle.finish(&result);
    }

    pub async fn launch(self, handle: TaskHandle, id: InstanceId) {
        info!(%id, "launch task start");
        let result = self.launch_instance(&handle, id).await;
        log_outcome("launch", &result);
        handle.finish(&result);
    }

    pub async fn duplicate(
        self,
        handle: TaskHandle,
        id: InstanceId,
        name: String,
    ) -> Option<InstanceId> {
        info!(%id, "duplicate task start");
        let result = self.duplicate_instance(&handle, id, name).await;
        log_outcome("duplicate", &result);
        handle.finish(&result);
        result.ok()
    }

    pub async fn update_instance(
        self,
        id: InstanceId,
        name: String,
        group: Option<String>,
    ) -> Result<(), OpError> {
        let _guard = self.locks.lock(id).await;
        let store = self.store.clone();
        blocking(move || store.update(id, name, group).map(|_| ())).await
    }

    pub async fn set_plugin_paused(
        self,
        id: InstanceId,
        plugin_id: String,
        paused: bool,
    ) -> Result<(), OpError> {
        let _guard = self.locks.lock(id).await;
        let store = self.store.clone();
        let installer = Arc::clone(&self.installer);
        blocking(move || {
            // Beutl has no enable toggle: pausing moves the package out of
            // its registry and payload directories.
            if store.load(id)?.config.kind == Kind::Beutl {
                installer.set_beutl_paused(id, &plugin_id, paused)?;
            }
            store.set_plugin_paused(id, &plugin_id, paused).map(|_| ())
        })
        .await
    }

    /// Downloads the screenshot at `url`. The GitHub token goes to `api.github.com` only.
    pub async fn fetch_image(self, url: String) -> Result<Vec<u8>, String> {
        let url = Url::parse(&url).map_err(|error| format!("{url}: {error}"))?;
        ensure_web(&url).map_err(|error| error.to_string())?;
        let bytes = self
            .http()
            .get(&url)
            .await
            .map_err(|error| error.to_string())?;
        if bytes.len() > IMAGE_LIMIT_BYTES {
            return Err(format!("{url}: larger than {IMAGE_LIMIT_BYTES} bytes"));
        }
        Ok(bytes)
    }

    /// Installs the `.au2pkg.zip` at `archive` into instance `id`.
    /// Each entry below an allowed root (`Plugin`, `Script`, ...) goes to the same directory
    /// below `<App>/data`, and the instance records the files for removal.
    pub async fn import_au2pkg(self, handle: TaskHandle, id: InstanceId, archive: PathBuf) {
        info!(%id, archive = %archive.display(), "au2pkg import task start");
        let result = self.import_au2pkg_inner(&handle, id, archive).await;
        log_outcome("au2pkg import", &result);
        handle.finish(&result);
    }

    async fn import_au2pkg_inner(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
        archive: PathBuf,
    ) -> Result<PathBuf, OpError> {
        handle.running(0, WRITE_STEPS);
        let listed = archive.clone();
        let entries = blocking(move || zip_entry_names(&listed)).await?;
        let is_au2pkg = is_au2pkg_filename(&archive.to_string_lossy());
        if !is_au2pkg && !is_zip(&archive) {
            return Err(OpError::Worker(
                "the file is neither .au2pkg nor .zip".to_owned(),
            ));
        }
        let manifest_path = archive.clone();
        let manifest =
            blocking(move || zip_read_entry(&manifest_path, "manifest.json", 1 << 20)).await?;
        let manifest_name = match manifest {
            Some(bytes) => {
                let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
                    OpError::Worker(format!("manifest.json is not valid JSON: {error}"))
                })?;
                if !value.is_object() {
                    return Err(OpError::Worker(
                        "manifest.json is not a JSON object".to_owned(),
                    ));
                }
                ["name", "id"]
                    .iter()
                    .find_map(|key| value.get(key).and_then(serde_json::Value::as_str))
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            }
            None => None,
        };
        let files = collect_au2pkg_files(&entries);
        if files.is_empty() {
            return Err(OpError::Worker(
                "the archive has no entry below Plugin, Script, Language, Alias, Figure, Transition, Preset, or Default"
                    .to_owned(),
            ));
        }
        let name = archive
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned());
        let stem = name
            .strip_suffix(".zip")
            .unwrap_or(&name)
            .trim_end_matches(".au2pkg")
            .to_owned();
        let stem = manifest_name.unwrap_or(stem);
        let page_url = Url::from_file_path(&archive).map_err(|()| {
            OpError::Worker(format!("{}: not an absolute path", archive.display()))
        })?;
        let recipe = launcher_core::Recipe {
            version: LOCAL_VERSION.to_owned(),
            origin: launcher_core::Origin::Direct(page_url.clone()),
            hash: None,
            steps: build_au2pkg_steps(&files),
            uninstall_steps: Vec::new(),
            checks: Vec::new(),
        };
        let package = Package::simple(
            format!("local.{stem}"),
            stem,
            page_url,
            PackageSource::Recipe(recipe.clone()),
        );
        let _guard = self.locks.lock(id).await;
        let installer = Arc::clone(&self.installer);
        let source = archive.clone();
        blocking(move || {
            installer
                .install_recipe_file(id, &package, &recipe, &source)
                .map(drop)
        })
        .await?;
        Ok(archive)
    }

    /// Installs the plugins of `entries` that instance `id` lacks, then sets `paused` on the
    /// plugins whose entry has it. `install_label` prefixes the task title of each installation.
    pub async fn restore_config(
        self,
        kind: Kind,
        id: InstanceId,
        install_label: String,
        entries: Vec<ConfigEntry>,
    ) -> RestoreReport {
        let mut report = RestoreReport::default();
        let catalog = self.clone().catalog(kind, false).await.unwrap_or_default();
        for entry in entries {
            let mut record = self.plugin_record(id, &entry.id).await;
            if record.is_none() {
                let Some(package) = catalog
                    .iter()
                    .find(|package| package.id == entry.id)
                    .cloned()
                else {
                    report.unavailable.push(entry.id);
                    continue;
                };
                let Ok((_, plan)) = self.clone().plan(kind, package.clone()).await else {
                    report.unavailable.push(entry.id);
                    continue;
                };
                if !plan.is_verified() {
                    report.unavailable.push(entry.id);
                    continue;
                }
                let handle = self.board.add(format!("{install_label}: {}", package.name));
                self.clone().install_plugin(handle, id, package, plan).await;
                record = self.plugin_record(id, &entry.id).await;
                if record.is_none() {
                    report.unavailable.push(entry.id);
                    continue;
                }
                report.installed += 1;
            }
            let Some(record) = record else { continue };
            if let Some(version) = entry.version.filter(|version| *version != record.version) {
                report
                    .version_differs
                    .push(format!("{} ({version} -> {})", entry.id, record.version));
            }
            if entry.paused
                && self
                    .clone()
                    .set_plugin_paused(id, entry.id.clone(), true)
                    .await
                    .is_ok()
            {
                report.paused += 1;
            }
        }
        report
    }

    async fn plugin_record(&self, id: InstanceId, plugin_id: &str) -> Option<PluginRecord> {
        let store = self.store.clone();
        let instance = blocking(move || store.load(id)).await.ok()?;
        instance
            .config
            .plugins
            .into_iter()
            .find(|record| record.id == plugin_id)
    }

    /// Scans the instance directories (Plugin, Script) for manually added files,
    /// hashes them with XXH3-128, and matches them against the catalog.
    /// Matched plugins are automatically registered into the instance configuration.
    pub async fn scan_and_register_manual_plugins(
        self,
        id: InstanceId,
        packages: Vec<Package>,
    ) -> Result<Vec<String>, OpError> {
        let _guard = self.locks.lock(id).await;
        let store = self.store.clone();
        let instance = blocking({
            let store = store.clone();
            move || store.load(id)
        })
        .await?;

        let app_dir = instance.app_dir();
        let exe_dir = launcher_core::find_executable(
            &app_dir,
            instance.config.kind,
            launcher_core::Host::Windows,
        )
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(|| app_dir.clone());
        let registered: std::collections::HashSet<String> = instance
            .config
            .plugins
            .iter()
            .map(|plugin| plugin.id.clone())
            .collect();
        let found = tokio::task::spawn_blocking(move || {
            let scanned = launcher_core::scan_xxh3_128(&exe_dir);
            let mut detected_names = Vec::new();
            for pkg in &packages {
                if registered.contains(&pkg.id) {
                    continue;
                }
                let PackageSource::Recipe(recipe) = &pkg.source else {
                    continue;
                };
                if !launcher_core::is_present(&exe_dir, &recipe.checks, &scanned) {
                    continue;
                }
                let record = PluginRecord {
                    id: pkg.id.clone(),
                    version: recipe.version.clone(),
                    source: pkg.source.label(),
                    files: recipe
                        .checks
                        .iter()
                        .filter_map(|check| launcher_core::check_path(&exe_dir, check))
                        .filter_map(|path| {
                            path.strip_prefix(&app_dir).ok().map(|rel| {
                                rel.components()
                                    .map(|part| part.as_os_str().to_string_lossy())
                                    .collect::<Vec<_>>()
                                    .join("/")
                            })
                        })
                        .collect(),
                    paused: false,
                    uninstall_steps: recipe.uninstall_steps.clone(),
                };
                if store.add_or_update_plugin(id, record).is_ok() {
                    detected_names.push(pkg.name.clone());
                }
            }
            detected_names
        })
        .await
        .map_err(|e| OpError::Worker(e.to_string()))?;

        Ok(found)
    }

    pub async fn install_plugin(
        self,
        handle: TaskHandle,
        id: InstanceId,
        package: Package,
        plan: InstallPlan,
    ) {
        info!(%id, package = %package.id, "install plugin task start");
        let result = self.install_plugin_inner(&handle, id, &package, plan).await;
        log_outcome("install plugin", &result);
        handle.finish(&result);
    }

    /// Brings the app, the addon and the installed plugins of the instance to their latest versions.
    /// Returns the packages that the update leaves to the browser window.
    pub async fn update_all(self, handle: TaskHandle, id: InstanceId) -> Vec<Package> {
        info!(%id, "update all task start");
        let result = self.update_all_inner(&handle, id).await;
        let (browse, summary) = match result {
            Ok(report) if report.failures.is_empty() => (report.browse, Ok(())),
            Ok(report) => (report.browse, Err(report.failures.join("\n"))),
            Err(error) => (Vec::new(), Err(error.to_string())),
        };
        match &summary {
            Ok(()) => info!(%id, browse = browse.len(), "update all succeeded"),
            Err(reason) => error!(%id, reason = %reason, "update all failed"),
        }
        handle.finish(&summary);
        browse
    }

    pub async fn remove_plugin(self, handle: TaskHandle, id: InstanceId, plugin_id: String) {
        info!(%id, package = %plugin_id, "remove plugin task start");
        let result = self.remove_plugin_inner(&handle, id, plugin_id).await;
        log_outcome("remove plugin", &result);
        handle.finish(&result);
    }

    async fn duplicate_instance(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
        name: String,
    ) -> Result<InstanceId, OpError> {
        let _guard = self.locks.lock(id).await;
        handle.running(0, WRITE_STEPS);
        let store = self.store.clone();
        let copy = blocking(move || store.duplicate(id, name)).await?;
        Ok(copy.config.id)
    }

    async fn install_plugin_inner(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
        package: &Package,
        plan: InstallPlan,
    ) -> Result<(), OpError> {
        let _guard = self.locks.lock(id).await;
        handle.running(0, WRITE_STEPS);
        if !package.supports_host(self.host) {
            return Err(OpError::Unsupported(format!(
                "{}: platforms {}",
                package.name,
                package.platforms.join(", ")
            )));
        }
        self.install_dependencies(handle, id, package).await?;
        self.install_planned(handle, id, package, plan).await
    }

    /// Installs the catalog dependencies of `package` that the instance lacks
    /// or holds at another version, deepest first. A dependency that needs the
    /// browser window fails the installation instead of being skipped.
    async fn install_dependencies(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
        package: &Package,
    ) -> Result<(), OpError> {
        if package.dependencies.is_empty() {
            return Ok(());
        }
        let store = self.store.clone();
        let instance = blocking(move || store.load(id)).await?;
        let kind = instance.config.kind;
        let catalog = self.clone().catalog(kind, false).await?;
        let dependencies = resolve_dependencies(&catalog, package)?;
        let provider = MadokaProvider::for_kind(kind, self.http())?;
        for dependency in dependencies {
            if !dependency.supports_host(self.host) {
                return Err(OpError::Unsupported(format!(
                    "{}: platforms {}",
                    dependency.name,
                    dependency.platforms.join(", ")
                )));
            }
            let current = instance
                .config
                .plugins
                .iter()
                .find(|record| record.id == dependency.id)
                .map(|record| record.version.as_str());
            // SVVM plugins live in a shared directory outside the instance:
            // a matching record alone does not prove the plugin is there.
            let present = match kind {
                Kind::Svvm => self.installer.svvm_plugin_present(&dependency.id),
                Kind::Beutl => self.installer.beutl_package_present(id, &dependency.id),
                _ => true,
            };
            if present && current.is_some() && current == dependency.latest_version() {
                continue;
            }
            let plan = provider.plan_install_package(&dependency).await?;
            if needs_browser(&plan) {
                return Err(OpError::Unsupported(dependency.name.clone()));
            }
            info!(%id, package = %dependency.id, "install dependency");
            self.install_planned(handle, id, &dependency, plan).await?;
        }
        Ok(())
    }

    /// Runs `plan` for `package`. The caller holds the lock of the instance.
    async fn install_planned(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
        package: &Package,
        plan: InstallPlan,
    ) -> Result<(), OpError> {
        match plan {
            InstallPlan::Download(artifacts) => {
                let artifact = artifacts
                    .first()
                    .ok_or_else(|| OpError::Worker("install plan holds no artifact".to_owned()))?;
                let version = package.latest_version().unwrap_or(UNKNOWN_VERSION);
                self.installer
                    .install_package(id, package, version, artifact, handle)
                    .await?;
            }
            InstallPlan::Staged(staged) => {
                self.installer
                    .install_staged(id, package, &staged, handle)
                    .await?;
            }
            InstallPlan::OpenInBrowser(_) => {}
        }
        Ok(())
    }

    async fn update_all_inner(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
    ) -> Result<UpdateReport, OpError> {
        let _guard = self.locks.lock(id).await;
        handle.running(0, RESOLVE_STEPS);
        let store = self.store.clone();
        let instance = blocking(move || store.load(id)).await?;
        let config = &instance.config;
        let provider = MadokaProvider::for_kind(config.kind, self.http())?;
        let selection = AppSelection {
            host: self.host,
            arch: Arch::current(),
            edition: config.edition,
            bundle: config.bundle,
        };
        let versions = provider.versions().await?;
        let (app, addon) = newer_app_versions(&provider, config, selection, &versions);

        let mut report = UpdateReport::default();
        let mut outdated = Vec::new();
        if has_catalog(config.kind) && !config.plugins.is_empty() {
            match self.clone().catalog(config.kind, true).await {
                Ok(packages) => outdated = outdated_packages(config.plugins.as_slice(), &packages),
                Err(error) => report.failures.push(format!("catalog: {error}")),
            }
        }

        let app_steps = u16::from(app.is_some() || addon.is_some());
        let total = RESOLVE_STEPS
            .saturating_add(app_steps)
            .saturating_add(u16::try_from(outdated.len()).unwrap_or(u16::MAX));
        let mut done = RESOLVE_STEPS;
        handle.running(done, total);

        if app_steps > 0 {
            let mut artifacts = Vec::new();
            let mut checks = Vec::new();
            for version in app.iter().chain(&addon) {
                artifacts.extend(provider.plan_install_app(version, selection)?);
                checks.extend(version.checks.iter().cloned());
            }
            info!(%id, app = ?app.as_ref().map(|v| &v.version), addon = ?addon.as_ref().map(|v| &v.version), "update app");
            self.installer
                .update_app_checked(id, &artifacts, &checks, handle)
                .await?;
            let app_version = app.map_or_else(|| config.app_version.clone(), |v| v.version);
            let addon_version = addon
                .map(|v| v.version)
                .or_else(|| config.addon_version.clone());
            let store = self.store.clone();
            blocking(move || store.set_versions(id, app_version, addon_version).map(drop)).await?;
            done += 1;
            handle.running(done, total);
        }

        for package in outdated {
            match provider.plan_install_package(&package).await {
                Ok(plan) if needs_browser(&plan) => report.browse.push(package),
                Ok(plan) => {
                    if let Err(error) = self.install_planned(handle, id, &package, plan).await {
                        report.failures.push(format!("{}: {error}", package.name));
                    }
                }
                Err(error) => report.failures.push(format!("{}: {error}", package.name)),
            }
            done += 1;
            handle.running(done, total);
        }
        Ok(report)
    }

    async fn remove_plugin_inner(
        &self,
        handle: &TaskHandle,
        id: InstanceId,
        plugin_id: String,
    ) -> Result<(), OpError> {
        let _guard = self.locks.lock(id).await;
        handle.running(0, WRITE_STEPS);
        let installer = Arc::clone(&self.installer);
        blocking(move || installer.remove_package(id, &plugin_id)).await
    }

    async fn create_instance(
        &self,
        handle: &TaskHandle,
        request: CreateRequest,
    ) -> Result<InstanceId, OpError> {
        let CreateRequest {
            name,
            kind,
            edition,
            bundle,
            group,
            version,
            addon,
        } = request;
        handle.running(0, CREATE_STEPS);
        let provider = MadokaProvider::for_kind(kind, self.http())?;
        let selection = AppSelection {
            host: self.host,
            arch: Arch::current(),
            edition,
            bundle,
        };
        let mut artifacts = provider.plan_install_app(&version, selection)?;
        let mut checks = version.checks.clone();
        if let Some(addon) = &addon {
            artifacts.extend(provider.plan_install_app(addon, selection)?);
            checks.extend(addon.checks.iter().cloned());
        }
        debug!(
            version = %version.version,
            artifacts = ?artifacts.iter().map(|a| a.url.as_str()).collect::<Vec<_>>(),
            "install plan"
        );
        let instance = self.store.create(
            NewInstance {
                name,
                kind,
                edition,
                bundle,
                app_version: version.version.clone(),
                group,
            },
            self.host,
        )?;
        let id = instance.config.id;
        let _guard = self.locks.lock(id).await;
        handle.running(1, CREATE_STEPS);
        if let Err(error) = self
            .installer
            .install_app_checked(id, &artifacts, &checks, handle)
            .await
        {
            warn!(%id, %error, "install failed, deleting the instance");
            if let Err(cleanup) = self.store.delete(id) {
                error!(%id, error = %cleanup, "instance cleanup failed");
            }
            return Err(error.into());
        }
        if let Some(addon) = addon {
            let app_version = version.version;
            let store = self.store.clone();
            blocking(move || {
                store
                    .set_versions(id, app_version, Some(addon.version))
                    .map(drop)
            })
            .await?;
        }
        Ok(id)
    }

    async fn import_instance(
        &self,
        handle: &TaskHandle,
        request: ImportRequest,
    ) -> Result<InstanceId, OpError> {
        let ImportRequest {
            name,
            kind,
            edition,
            group,
            source,
            versions,
        } = request;
        handle.running(0, IMPORT_STEPS);
        let store = self.store.clone();
        let host = self.host;
        let instance = blocking(move || {
            let app_version = detect_version(&source, kind, host, &versions)
                .map_or_else(|| UNKNOWN_VERSION.to_owned(), |found| found.version.clone());
            store.import(
                NewInstance {
                    name,
                    kind,
                    edition,
                    bundle: Bundle::Archive,
                    app_version,
                    group,
                },
                &source,
                host,
            )
        })
        .await?;
        let id = instance.config.id;
        handle.running(1, IMPORT_STEPS);
        self.register_present_plugins(id, kind).await;
        Ok(id)
    }

    /// Records the catalog packages whose files the instance holds.
    /// A failure leaves the instance without records, so the import still succeeds.
    async fn register_present_plugins(&self, id: InstanceId, kind: Kind) {
        if !has_catalog(kind) {
            return;
        }
        let packages = match self.clone().catalog(kind, false).await {
            Ok(packages) => packages,
            Err(error) => {
                warn!(%id, %error, "catalog unavailable, plugin scan skipped");
                return;
            }
        };
        if kind == Kind::Beutl {
            let installer = Arc::clone(&self.installer);
            let store = self.store.clone();
            let found = blocking(move || {
                let mut found = Vec::new();
                for (package_id, version) in installer.beutl_installed_packages(id)? {
                    let Some(package) = packages.iter().find(|package| package.id == package_id)
                    else {
                        continue;
                    };
                    let record = PluginRecord {
                        id: package.id.clone(),
                        version,
                        source: package.source.label(),
                        files: Vec::new(),
                        paused: false,
                        uninstall_steps: Vec::new(),
                    };
                    if store.add_or_update_plugin(id, record).is_ok() {
                        found.push(package.name.clone());
                    }
                }
                Ok::<Vec<String>, Error>(found)
            })
            .await;
            match found {
                Ok(found) => info!(%id, count = found.len(), "beutl packages registered"),
                Err(error) => warn!(%id, %error, "beutl package scan failed"),
            }
            return;
        }
        if kind == Kind::Svvm {
            let installer = Arc::clone(&self.installer);
            let store = self.store.clone();
            let found = blocking(move || {
                let mut found = Vec::new();
                for package in &packages {
                    if installer.svvm_plugin_present(&package.id) {
                        let record = PluginRecord {
                            id: package.id.clone(),
                            version: package
                                .latest_version()
                                .unwrap_or(UNKNOWN_VERSION)
                                .to_owned(),
                            source: package.source.label(),
                            files: Vec::new(),
                            paused: false,
                            uninstall_steps: Vec::new(),
                        };
                        if store.add_or_update_plugin(id, record).is_ok() {
                            found.push(package.name.clone());
                        }
                    }
                }
                Ok::<Vec<String>, Error>(found)
            })
            .await;
            match found {
                Ok(found) => info!(%id, count = found.len(), "svvm plugins registered"),
                Err(error) => warn!(%id, %error, "svvm plugin scan failed"),
            }
            return;
        }
        match self
            .clone()
            .scan_and_register_manual_plugins(id, packages)
            .await
        {
            Ok(found) => info!(%id, count = found.len(), "plugins registered after import"),
            Err(error) => warn!(%id, %error, "plugin scan failed"),
        }
    }

    async fn delete_instance(&self, handle: &TaskHandle, id: InstanceId) -> Result<(), OpError> {
        let _guard = self.locks.lock(id).await;
        handle.running(0, DELETE_STEPS);
        let store = self.store.clone();
        blocking(move || store.delete(id)).await
    }

    async fn launch_instance(&self, handle: &TaskHandle, id: InstanceId) -> Result<(), OpError> {
        let launched = {
            let _guard = self.locks.lock(id).await;
            handle.running(0, LAUNCH_STEPS);
            let store = self.store.clone();
            let host = self.host;
            blocking(move || Launched::spawn(&store.load(id)?, host)).await?
        };
        handle.running(1, LAUNCH_STEPS);
        blocking(move || launched.confirm(PROBE_WINDOW)).await
    }
}

fn log_outcome<T>(task: &str, result: &Result<T, OpError>) {
    match result {
        Ok(_) => info!(task, "task succeeded"),
        Err(error) => error!(task, %error, "task failed"),
    }
}

/// The newest version of `list` that `accepts`, unless `installed` is that version or newer.
/// Pre-releases count only while a pre-release is installed, so a kind that ships
/// pre-releases only (Beutl 2.0) still gets update notices.
/// `list` holds the newest version first.
fn newer_than(
    list: &[AppVersion],
    installed: Option<&str>,
    accepts: impl Fn(&AppVersion) -> bool,
) -> Option<AppVersion> {
    let installed_prerelease = installed.is_some_and(|installed| {
        list.iter()
            .find(|version| version.version == installed)
            .map_or_else(|| installed.contains('-'), |version| version.prerelease)
    });
    let (candidate, newest) = list
        .iter()
        .enumerate()
        .find(|(_, version)| (!version.prerelease || installed_prerelease) && accepts(version))?;
    let current = installed
        .and_then(|installed| list.iter().position(|version| version.version == installed));
    current
        .is_none_or(|current| current > candidate)
        .then(|| newest.clone())
}

/// Latest app and addon versions that have an artifact for `selection` and differ from `config`.
fn newer_app_versions<P: Provider>(
    provider: &P,
    config: &InstanceConfig,
    selection: AppSelection,
    versions: &Versions,
) -> (Option<AppVersion>, Option<AppVersion>) {
    let accepts = |version: &AppVersion| provider.plan_install_app(version, selection).is_ok();
    (
        newer_than(&versions.app, Some(&config.app_version), accepts),
        newer_than(&versions.addon, config.addon_version.as_deref(), accepts),
    )
}

/// Installed plugins whose catalog entry names another version than the record.
fn outdated_packages(plugins: &[PluginRecord], packages: &[Package]) -> Vec<Package> {
    plugins
        .iter()
        .filter(|record| !record.paused)
        .filter_map(|record| {
            let package = packages.iter().find(|package| package.id == record.id)?;
            let latest = package.latest_version()?;
            (latest != record.version).then(|| package.clone())
        })
        .collect()
}

/// The browser window supplies the archive when the plan has no verified download.
fn needs_browser(plan: &InstallPlan) -> bool {
    matches!(plan, InstallPlan::OpenInBrowser(_)) || !plan.is_verified()
}

fn is_zip(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(ZIP_EXTENSION))
}

fn is_plugin_archive(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PLUGIN_ARCHIVE_EXTENSION))
}

fn ensure_web(url: &Url) -> Result<(), OpError> {
    if matches!(url.scheme(), "http" | "https") {
        Ok(())
    } else {
        Err(Error::UnsafePath(url.to_string()).into())
    }
}

/// `dir/name`, or the first free `dir/stem (n).ext`.
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(name);
    let stem = path.file_stem().map_or_else(
        || name.to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().into_owned());
    let numbered = |n: u32| {
        let name = extension.as_ref().map_or_else(
            || format!("{stem} ({n})"),
            |extension| format!("{stem} ({n}).{extension}"),
        );
        dir.join(name)
    };
    (1..=u32::MAX)
        .map(numbered)
        .find(|candidate| !candidate.exists())
        .unwrap_or(first)
}

/// Sorted family names of the fonts installed on the OS.
pub async fn installed_fonts() -> Result<Vec<String>, OpError> {
    tokio::task::spawn_blocking(|| {
        let mut database = fontdb::Database::new();
        database.load_system_fonts();
        let mut families: Vec<String> = database
            .faces()
            .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
            .collect();
        families.sort();
        families.dedup();
        families
    })
    .await
    .map_err(|error| OpError::Worker(error.to_string()))
}

async fn run_blocking<T, F>(work: F) -> Result<T, OpError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ProviderError> + Send + 'static,
{
    let joined = tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| OpError::Worker(error.to_string()))?;
    Ok(joined?)
}

async fn blocking<T, F>(work: F) -> Result<T, OpError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, Error> + Send + 'static,
{
    let joined = tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| OpError::Worker(error.to_string()))?;
    Ok(joined?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::{
        Edition, FileCheck, Hash, HashAlgo, Location, NewInstance, Origin, Recipe, Root,
    };

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn services(root: &Path) -> Services {
        Services::new(root.to_path_buf()).unwrap()
    }

    fn make_instance(services: &Services, kind: Kind) -> launcher_core::Instance {
        services
            .store
            .create(
                NewInstance {
                    name: "t".to_owned(),
                    kind,
                    edition: Edition::Normal,
                    bundle: launcher_core::Bundle::Archive,
                    app_version: "1".to_owned(),
                    group: None,
                },
                Host::Windows,
            )
            .unwrap()
    }

    fn record(id: &str, version: &str) -> PluginRecord {
        PluginRecord {
            id: id.to_owned(),
            version: version.to_owned(),
            source: "test".to_owned(),
            files: Vec::new(),
            paused: false,
            uninstall_steps: Vec::new(),
        }
    }

    #[test]
    fn scan_registers_manual_plugin_on_aviutl2_layout() {
        let root = tempfile::tempdir().unwrap();
        let services = services(root.path());
        let instance = make_instance(&services, Kind::Aviutl2);
        let app_dir = instance.app_dir();
        std::fs::write(app_dir.join("aviutl2.exe"), b"exe").unwrap();
        let plugin_dir = app_dir.join("data").join("Plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let file = plugin_dir.join("foo.auf2");
        std::fs::write(&file, b"plugin body").unwrap();
        let hash = Hash::of_file(HashAlgo::Xxh3_128, &file).unwrap();

        let make = |id: &str, hash: Hash| {
            let url = Url::parse("https://example.com/").unwrap();
            let mut package = Package::simple(id, id, url.clone(), PackageSource::Web(url.clone()));
            package.source = PackageSource::Recipe(Recipe {
                version: "1.2".to_owned(),
                origin: Origin::Direct(url),
                hash: None,
                steps: Vec::new(),
                uninstall_steps: Vec::new(),
                checks: vec![FileCheck {
                    location: Location {
                        root: Root::Data,
                        rel: "Plugin/foo.auf2".to_owned(),
                    },
                    hash,
                }],
            });
            package
        };
        let wrong = Hash {
            algo: HashAlgo::Xxh3_128,
            hex: "0".repeat(32),
        };
        let packages = vec![make("match.id", hash), make("other.id", wrong)];

        let found = runtime()
            .block_on(
                services
                    .clone()
                    .scan_and_register_manual_plugins(instance.config.id, packages),
            )
            .unwrap();
        assert_eq!(found, vec!["match.id".to_owned()]);

        let loaded = services.store.load(instance.config.id).unwrap();
        assert_eq!(loaded.config.plugins.len(), 1);
        let plugin = &loaded.config.plugins[0];
        assert_eq!(plugin.id, "match.id");
        assert_eq!(plugin.version, "1.2");
        assert_eq!(plugin.files, vec!["data/Plugin/foo.auf2".to_owned()]);
    }

    #[test]
    fn restore_config_pauses_and_reports_version_difference() {
        let root = tempfile::tempdir().unwrap();
        let services = services(root.path());
        let instance = make_instance(&services, Kind::Aviutl2);
        let id = instance.config.id;
        services
            .store
            .add_or_update_plugin(id, record("a.plugin", "1.0"))
            .unwrap();
        let entries = vec![
            ConfigEntry {
                id: "a.plugin".to_owned(),
                version: Some("2.0".to_owned()),
                paused: true,
            },
            ConfigEntry {
                id: "definitely.not.in.catalog".to_owned(),
                version: None,
                paused: false,
            },
        ];
        let report = runtime().block_on(services.restore_config(
            Kind::Aviutl2,
            id,
            "install".to_owned(),
            entries,
        ));
        assert_eq!(report.installed, 0);
        assert_eq!(report.paused, 1);
        assert_eq!(
            report.version_differs,
            vec!["a.plugin (2.0 -> 1.0)".to_owned()]
        );
        assert_eq!(
            report.unavailable,
            vec!["definitely.not.in.catalog".to_owned()]
        );
    }

    #[test]
    fn prerelease_updates_count_only_from_a_prerelease() {
        let version = |name: &str, prerelease: bool| AppVersion {
            version: name.to_owned(),
            prerelease,
            published_at: None,
            artifacts: Vec::new(),
            checks: Vec::new(),
        };
        let list = vec![
            version("v2.0.0-preview.26", true),
            version("v2.0.0-preview.25", true),
            version("v1.1.0", false),
        ];
        let accepts = |_: &AppVersion| true;
        // A pre-release install sees the newer pre-release.
        assert_eq!(
            newer_than(&list, Some("v2.0.0-preview.25"), accepts)
                .unwrap()
                .version,
            "v2.0.0-preview.26"
        );
        // The newest pre-release has no update.
        assert!(newer_than(&list, Some("v2.0.0-preview.26"), accepts).is_none());
        // A stable install is not offered a pre-release.
        assert!(newer_than(&list, Some("v1.1.0"), accepts).is_none());
    }
}
