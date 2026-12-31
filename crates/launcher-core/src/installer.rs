use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Instant;

use tracing::{debug, info};
use uuid::Uuid;
use xxhash_rust::xxh3::xxh3_64;

use crate::archive::{Archive, Created, Layout, zip_entry_names, zip_read_entry};
use crate::beutl_package::{self, Nuspec};
#[cfg(unix)]
use crate::bundle::executable_dir;
use crate::bundle::{bundle_root, is_bundle_dir};
use crate::model::ensure_single_component;
#[cfg(unix)]
use crate::runner::ensure_executable;
use crate::sign::ensure_signed;
use crate::stage::{self, Roots};
use crate::swap::Swap;
use crate::{
    Artifact, Error, Fetcher, FileCheck, Hash, Host, Instance, InstanceId, InstanceStore, Kind,
    Package, PackageSource, PluginRecord, Progress, ProgressSink, Recipe, StagedPlan, Step,
    cache_dir, find_executable, is_allowed_url,
};

const DOWNLOADS_DIR: &str = "downloads";
const TMP_DIR: &str = "tmp";
const STAGED_DIR: &str = "new";
const BACKUP_DIR: &str = "old";
const PART_SUFFIX: &str = ".part";

/// Working directory of one installation. Removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn create(root: &Path) -> Result<Self, Error> {
        let path = cache_dir(root)
            .join(TMP_DIR)
            .join(Uuid::new_v4().to_string());
        fs::create_dir_all(&path).map_err(|e| Error::io(&path, e))?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Archive and procedure of one staged installation.
struct Staging<'a> {
    version: &'a str,
    steps: &'a [Step],
    uninstall_steps: &'a [Step],
    checks: &'a [FileCheck],
    archive: &'a Path,
    name: &'a str,
}

/// A downloaded file. Removed on drop when it is not stored in the cache.
struct Downloaded {
    path: PathBuf,
    temporary: bool,
}

impl Drop for Downloaded {
    fn drop(&mut self) {
        if self.temporary {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub struct Installer<F> {
    root: PathBuf,
    store: InstanceStore,
    fetcher: F,
    svvm_plugins_dir: Option<PathBuf>,
}

impl<F: Fetcher> Installer<F> {
    pub fn new(root: impl Into<PathBuf>, fetcher: F) -> Self {
        let root = root.into();
        Self {
            store: InstanceStore::new(&root),
            root,
            fetcher,
            svvm_plugins_dir: None,
        }
    }

    pub const fn fetcher(&self) -> &F {
        &self.fetcher
    }

    /// Overrides the shared SVVM plugin directory. Tests use a temporary directory.
    #[must_use]
    pub fn with_svvm_plugins_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.svvm_plugins_dir = Some(dir.into());
        self
    }

    /// Shared directory that holds every SVVM plugin:
    /// `$XDG_DATA_HOME/svvm/plugins`, or `~/.local/share/svvm/plugins` without it.
    ///
    /// # Errors
    ///
    /// Returns `Error::DataDirUnavailable` when none of `XDG_DATA_HOME`, `HOME`,
    /// or `USERPROFILE` (the Windows home directory) is set.
    pub fn svvm_plugins_dir(&self) -> Result<PathBuf, Error> {
        if let Some(dir) = &self.svvm_plugins_dir {
            return Ok(dir.clone());
        }
        svvm_plugins_dir_from(
            std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
            std::env::var_os("USERPROFILE").map(PathBuf::from),
        )
    }

    /// Whether the shared SVVM plugin directory holds `plugin_id` with a root `plugin.toml`.
    #[must_use]
    pub fn svvm_plugin_present(&self, plugin_id: &str) -> bool {
        ensure_single_component(plugin_id).is_ok()
            && self
                .svvm_plugins_dir()
                .is_ok_and(|dir| dir.join(plugin_id).join("plugin.toml").is_file())
    }

    /// Extracts each artifact into `<instance>/app/`.
    ///
    /// # Errors
    ///
    /// Returns the errors of `install_app_checked` with an empty `checks`.
    pub async fn install_app(
        &self,
        id: InstanceId,
        artifacts: &[Artifact],
        progress: &dyn ProgressSink,
    ) -> Result<(), Error> {
        self.install_app_checked(id, artifacts, &[], progress).await
    }

    /// Like `install_app`, then verifies `checks` against the extracted files.
    /// `AviUtl` archives lose the directory that holds every entry.
    /// `AviUtl2` gets `data/` beside the executable, which makes the instance self-contained.
    ///
    /// # Errors
    ///
    /// Returns an `Error` when the instance cannot be loaded, an artifact fails to download
    /// or to match its hash, an archive entry is rejected or cannot be written,
    /// or a file in `checks` is missing or differs in hash.
    pub async fn install_app_checked(
        &self,
        id: InstanceId,
        artifacts: &[Artifact],
        checks: &[FileCheck],
        progress: &dyn ProgressSink,
    ) -> Result<(), Error> {
        let instance = self.store.load(id)?;
        let kind = instance.config.kind;
        let app_dir = instance.app_dir();
        info!(%id, artifacts = artifacts.len(), "install app");
        for artifact in artifacts {
            let download = self.download(artifact, progress).await?;
            extract_app_artifact(kind, artifact, &download.path, &app_dir)?;
        }
        sign_installed(kind, &app_dir)?;
        verify_app(kind, &app_dir, checks)?;
        info!(%id, "app installed");
        Ok(())
    }

    /// Replaces the app files with the content of `artifacts`, then verifies `checks`.
    /// Every archive is extracted into a working directory first, so a failing download or a
    /// rejected entry leaves the app directory untouched. A failing copy or check restores the
    /// files that the copy replaced and removes the files that it created.
    /// When the new archive keeps its executable in another directory than the installed app,
    /// the files go to the directory of the installed executable.
    /// A macOS `.app` bundle replaces the installed bundle as a whole, so no file of the old
    /// version stays behind.
    ///
    /// # Errors
    ///
    /// Returns an `Error` when the instance cannot be loaded, an artifact fails to download
    /// or to match its hash, an archive entry is rejected or cannot be written,
    /// a file cannot be replaced, or a file in `checks` is missing or differs in hash.
    pub async fn update_app_checked(
        &self,
        id: InstanceId,
        artifacts: &[Artifact],
        checks: &[FileCheck],
        progress: &dyn ProgressSink,
    ) -> Result<(), Error> {
        let instance = self.store.load(id)?;
        let kind = instance.config.kind;
        let app_dir = instance.app_dir();
        let tmp = TempDir::create(&self.root)?;
        let staged = tmp.0.join(STAGED_DIR);
        fs::create_dir_all(&staged).map_err(|e| Error::io(&staged, e))?;
        info!(%id, artifacts = artifacts.len(), "update app");
        let mut files = 0_usize;
        for artifact in artifacts {
            let download = self.download(artifact, progress).await?;
            files += extract_app_artifact(kind, artifact, &download.path, &staged)?;
        }
        // An archive that holds no file, or no executable, must not replace the
        // installed app: the copy below keeps the old executable, so the check
        // after the swap cannot tell a hollow update from a real one. `AviUtl`
        // is exempt from the executable check because an update can carry only
        // the addon; its file checks still apply.
        if files == 0 {
            return Err(Error::EmptyArchive);
        }
        if kind != Kind::Aviutl {
            find_executable(&staged, kind, executable_host(kind))?;
        }
        let backup = tmp.0.join(BACKUP_DIR);
        let swap = match (install_root(kind, &staged), install_root(kind, &app_dir)) {
            (Some(new), old) if executable_host(kind) == Host::MacOs && is_bundle_dir(&new) => {
                let dest = old
                    .filter(|old| is_bundle_dir(old))
                    .map_or_else(|| app_dir.join(&new), |old| app_dir.join(old));
                Swap::replace_dir(&staged.join(&new), &dest, &backup)?
            }
            (Some(new), Some(old)) if new != old => {
                Swap::apply(&staged.join(new), &app_dir.join(old), &backup)?
            }
            _ => Swap::apply(&staged, &app_dir, &backup)?,
        };
        if let Err(error) =
            sign_installed(kind, &app_dir).and_then(|()| verify_app(kind, &app_dir, checks))
        {
            swap.roll_back();
            return Err(error);
        }
        info!(%id, "app updated");
        Ok(())
    }

    /// Replaces the record with the same `package.id`, then writes the new record to `instance.toml`.
    /// The archive is validated before any existing file is removed.
    /// When one directory holds every archive entry, the files are written without that directory.
    ///
    /// # Errors
    ///
    /// Returns an `Error` when the instance cannot be loaded, the kind has no plugin directory,
    /// the artifact fails to download or to match its hash, an archive entry is rejected,
    /// a file cannot be removed or written, or `instance.toml` cannot be saved.
    pub async fn install_package(
        &self,
        id: InstanceId,
        package: &Package,
        version: &str,
        artifact: &Artifact,
        progress: &dyn ProgressSink,
    ) -> Result<PluginRecord, Error> {
        let instance = self.store.load(id)?;
        let plugin_dir = plugin_dir(instance.config.kind, package)?;
        info!(%id, package = %package.id, version, "install package");
        let download = self.download(artifact, progress).await?;
        if instance.config.kind == Kind::Beutl {
            let dependencies = self
                .resolve_beutl_dependencies(&download.path, progress)
                .await?;
            return self.place_beutl_package(
                instance,
                package,
                version,
                &download.path,
                &dependencies,
            );
        }
        self.place_package(instance, &plugin_dir, package, version, &download.path)
    }

    /// Installs the archive at `archive` like `install_package`, without downloading or hashing.
    /// The caller vouches for the file: it comes from the user's own browser download.
    ///
    /// # Errors
    ///
    /// Returns an `Error` when the instance cannot be loaded, the kind has no plugin directory,
    /// an archive entry is rejected, a file cannot be removed or written,
    /// or `instance.toml` cannot be saved.
    pub fn install_package_file(
        &self,
        id: InstanceId,
        package: &Package,
        version: &str,
        archive: &Path,
    ) -> Result<PluginRecord, Error> {
        let instance = self.store.load(id)?;
        let plugin_dir = plugin_dir(instance.config.kind, package)?;
        info!(%id, package = %package.id, version, archive = %archive.display(), "install package file");
        if instance.config.kind == Kind::Beutl {
            return self.place_beutl_package(instance, package, version, archive, &[]);
        }
        self.place_package(instance, &plugin_dir, package, version, archive)
    }

    fn place_package(
        &self,
        mut instance: Instance,
        plugin_dir: &str,
        package: &Package,
        version: &str,
        archive: &Path,
    ) -> Result<PluginRecord, Error> {
        if instance.config.kind == Kind::Svvm {
            return self.place_svvm_package(instance, package, version, archive);
        }
        let id = instance.config.id;
        let mut archive = Archive::open(archive, Layout::TreeWithoutRoot)?;
        let app_dir = instance.app_dir();
        let paused = is_paused(&instance.config.plugins, &package.id);

        if let Some((position, record)) = record_of(&instance.config.plugins, &package.id) {
            if !record.uninstall_steps.is_empty() {
                let roots = Roots::locate(instance.config.kind, &app_dir, None)?;
                stage::run_uninstall(&roots, &record.uninstall_steps)?;
            }
            delete_files(&app_dir, &app_dir, &record.files)?;
            instance.config.plugins.remove(position);
            self.store.save(&instance)?;
        }

        archive.extract(&app_dir.join(plugin_dir))?;
        let record = PluginRecord {
            id: package.id.clone(),
            version: version.to_owned(),
            source: package.source.label(),
            files: archive
                .files()
                .into_iter()
                .map(|file| format!("{plugin_dir}/{file}"))
                .collect(),
            paused,
            uninstall_steps: Vec::new(),
        };
        instance.config.plugins.push(record.clone());
        self.store.save(&instance)?;
        info!(%id, package = %package.id, files = record.files.len(), "package installed");
        Ok(record)
    }

    /// Extracts a `.svvmp` archive into the shared SVVM plugin directory.
    /// The archive must hold `plugin.toml` at its root (after dropping a single
    /// wrapping directory). The previous version stays in place until the new
    /// tree is extracted and validated, and is restored when saving fails.
    /// Enabling the plugin is left to SVVM itself.
    fn place_svvm_package(
        &self,
        mut instance: Instance,
        package: &Package,
        version: &str,
        archive: &Path,
    ) -> Result<PluginRecord, Error> {
        let id = instance.config.id;
        ensure_single_component(&package.id)?;
        let mut archive = Archive::open(archive, Layout::TreeWithoutRoot)?;
        let files = archive.files();
        if !files.iter().any(|file| file == "plugin.toml") {
            return Err(Error::MissingPluginManifest);
        }
        let plugins_dir = self.svvm_plugins_dir()?;
        fs::create_dir_all(&plugins_dir).map_err(|e| Error::io(&plugins_dir, e))?;
        let dest = plugins_dir.join(&package.id);
        let staging = plugins_dir.join(format!(".madoka-tmp-{}", Uuid::new_v4()));
        let extracted = archive.extract(&staging).and_then(|()| {
            staging
                .join("plugin.toml")
                .is_file()
                .then_some(())
                .ok_or(Error::MissingPluginManifest)
        });
        if let Err(error) = extracted {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        let backup = plugins_dir.join(format!(".madoka-old-{}", Uuid::new_v4()));
        let had_previous = dest.symlink_metadata().is_ok();
        if had_previous && let Err(error) = fs::rename(&dest, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(Error::io(&dest, error));
        }
        if let Err(error) = fs::rename(&staging, &dest) {
            if had_previous {
                let _ = fs::rename(&backup, &dest);
            }
            let _ = fs::remove_dir_all(&staging);
            return Err(Error::io(&dest, error));
        }
        let paused = is_paused(&instance.config.plugins, &package.id);
        if let Some((position, _)) = record_of(&instance.config.plugins, &package.id) {
            instance.config.plugins.remove(position);
        }
        let record = PluginRecord {
            id: package.id.clone(),
            version: version.to_owned(),
            source: package.source.label(),
            files,
            paused,
            uninstall_steps: Vec::new(),
        };
        instance.config.plugins.push(record.clone());
        if let Err(error) = self.store.save(&instance) {
            let _ = fs::remove_dir_all(&dest);
            if had_previous {
                let _ = fs::rename(&backup, &dest);
            }
            return Err(error);
        }
        if had_previous {
            remove_path(&backup);
        }
        info!(%id, package = %package.id, files = record.files.len(), "svvm package installed");
        Ok(record)
    }

    /// Whether the Beutl home of instance `id` holds `plugin_id`, as an
    /// installed entry or as a material/template payload directory.
    #[must_use]
    pub fn beutl_package_present(&self, id: InstanceId, plugin_id: &str) -> bool {
        let Ok(instance) = self.store.load(id) else {
            return false;
        };
        let home = instance.beutl_home();
        beutl_package::installed_entry(&home, plugin_id).is_ok_and(|entry| entry.is_some())
            || home.join("materials").join(plugin_id).is_dir()
            || home.join("templates").join(plugin_id).is_dir()
    }

    /// Packages recorded in the Beutl home of instance `id`, as id and version.
    ///
    /// # Errors
    ///
    /// Returns `Error::NotFound` when the instance does not exist and the
    /// errors of reading `installedPackages.json`.
    pub fn beutl_installed_packages(&self, id: InstanceId) -> Result<Vec<(String, String)>, Error> {
        let instance = self.store.load(id)?;
        let home = instance.beutl_home();
        let mut packages = Vec::new();
        for entry in beutl_package::read_installed(&home)? {
            if let (Some(name), Some(version)) = (
                entry.get("Name").and_then(serde_json::Value::as_str),
                entry.get("Version").and_then(serde_json::Value::as_str),
            ) {
                packages.push((name.to_owned(), version.to_owned()));
            }
        }
        Ok(packages)
    }

    /// Pauses or resumes a Beutl package. Beutl has no enable toggle, so a
    /// paused package leaves `installedPackages.json` and its payload
    /// directories move below `.madoka-paused/`; resuming reverses both.
    ///
    /// # Errors
    ///
    /// Returns `Error::NotFound` when the instance does not exist,
    /// `Error::PluginNotFound` when `plugin_id` has no record, and `Error::Io`
    /// when a directory cannot be moved or the registry cannot be written.
    pub fn set_beutl_paused(
        &self,
        id: InstanceId,
        plugin_id: &str,
        paused: bool,
    ) -> Result<(), Error> {
        let instance = self.store.load(id)?;
        ensure_single_component(plugin_id)?;
        let record = instance
            .config
            .plugins
            .iter()
            .find(|plugin| plugin.id == plugin_id)
            .ok_or_else(|| Error::PluginNotFound(plugin_id.to_owned()))?;
        let version = record.version.clone();
        let home = instance.beutl_home();
        for kind in ["materials", "templates"] {
            let active = home.join(kind).join(plugin_id);
            let held = home.join(".madoka-paused").join(kind).join(plugin_id);
            let (from, to) = if paused {
                (&active, &held)
            } else {
                (&held, &active)
            };
            if from.is_dir() && !to.exists() {
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
                }
                fs::rename(from, to).map_err(|e| Error::io(from, e))?;
            }
        }
        if paused {
            beutl_package::remove_installed(&home, plugin_id)?;
        } else {
            let beutl_version = instance.config.app_version.trim_start_matches('v');
            beutl_package::upsert_installed(&home, plugin_id, &version, Some(beutl_version))?;
        }
        Ok(())
    }

    /// Downloads the non-host dependencies of the `.nupkg` at `archive` from
    /// nuget.org, lowest version satisfying each range, recursively.
    async fn resolve_beutl_dependencies(
        &self,
        archive: &Path,
        progress: &dyn ProgressSink,
    ) -> Result<Vec<BeutlDependency>, Error> {
        let nuspec = read_nuspec(archive)?;
        let mut queue: Vec<(String, String)> = nuspec
            .dependencies
            .iter()
            .filter(|dependency| !beutl_package::is_host_dependency(&dependency.id))
            .map(|dependency| (dependency.id.clone(), dependency.range.clone()))
            .collect();
        let mut resolved: Vec<BeutlDependency> = Vec::new();
        while let Some((dep_id, range)) = queue.pop() {
            ensure_single_component(&dep_id)?;
            if let Some(existing) = resolved.iter().find(|dep| dep.id == dep_id) {
                if beutl_package::satisfies(&existing.version, &range) {
                    continue;
                }
                return Err(Error::InvalidPackage(format!(
                    "dependency {dep_id} {} does not satisfy {range}",
                    existing.version
                )));
            }
            let lower = dep_id.to_ascii_lowercase();
            let index = Artifact {
                name: "index.json".to_owned(),
                url: format!("https://api.nuget.org/v3-flatcontainer/{lower}/index.json")
                    .parse()
                    .map_err(|_| Error::InvalidPackage(format!("dependency {dep_id}")))?,
                size: None,
                hash: None,
            };
            let index_download = self.download(&index, progress).await?;
            let index_bytes =
                fs::read(&index_download.path).map_err(|e| Error::io(&index_download.path, e))?;
            let versions: Vec<String> = serde_json::from_slice::<serde_json::Value>(&index_bytes)
                .ok()
                .and_then(|value| {
                    value
                        .get("versions")
                        .and_then(serde_json::Value::as_array)
                        .map(|versions| {
                            versions
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                })
                .ok_or_else(|| {
                    Error::InvalidPackage(format!("dependency {dep_id} version list"))
                })?;
            let allow_prerelease = range.contains('-');
            let version = versions
                .iter()
                .filter(|version| allow_prerelease || !version.contains('-'))
                .filter(|version| beutl_package::satisfies(version, &range))
                .min_by(|a, b| beutl_package::version_key(a).cmp(&beutl_package::version_key(b)))
                .cloned()
                .ok_or_else(|| {
                    Error::InvalidPackage(format!("no version of {dep_id} satisfies {range}"))
                })?;
            let artifact = Artifact {
                name: format!("{lower}.{version}.nupkg"),
                url: format!(
                    "https://api.nuget.org/v3-flatcontainer/{lower}/{version}/{lower}.{version}.nupkg"
                )
                .parse()
                .map_err(|_| Error::InvalidPackage(format!("dependency {dep_id}")))?,
                size: None,
                hash: None,
            };
            let download = self.download(&artifact, progress).await?;
            let dep_nuspec = read_nuspec(&download.path)?;
            for dependency in &dep_nuspec.dependencies {
                if !beutl_package::is_host_dependency(&dependency.id) {
                    queue.push((dependency.id.clone(), dependency.range.clone()));
                }
            }
            // Keep the file: `download` removes a temporary file on drop, and
            // the cache copy of a hashed download does not apply here.
            let kept = download.path.with_extension("kept.nupkg");
            fs::copy(&download.path, &kept).map_err(|e| Error::io(&kept, e))?;
            resolved.push(BeutlDependency {
                id: dep_id,
                version,
                path: kept,
            });
        }
        Ok(resolved)
    }

    /// Extracts a `.nupkg` into the instance Beutl home the way Beutl itself
    /// does: `packages/{id}.{version}/` with the `.nupkg` beside the content,
    /// the `.nupkg` also in `packageSource/`, material/template payloads
    /// copied to `materials/{id}/` and `templates/{id}/`, and an entry in
    /// `installedPackages.json`. The previous version stays until the new
    /// tree is extracted and validated.
    fn place_beutl_package(
        &self,
        mut instance: Instance,
        package: &Package,
        version: &str,
        archive: &Path,
        dependencies: &[BeutlDependency],
    ) -> Result<PluginRecord, Error> {
        let id = instance.config.id;
        ensure_single_component(&package.id)?;
        ensure_single_component(version)?;
        let nuspec = read_nuspec(archive)?;
        if !nuspec.id.eq_ignore_ascii_case(&package.id) || nuspec.version != version {
            return Err(Error::InvalidPackage(format!(
                "nuspec {} {} does not match {} {version}",
                nuspec.id, nuspec.version, package.id
            )));
        }
        let missing: Vec<&str> = nuspec
            .dependencies
            .iter()
            .filter(|dependency| !beutl_package::is_host_dependency(&dependency.id))
            .map(|dependency| dependency.id.as_str())
            .filter(|dep_id| !dependencies.iter().any(|dep| dep.id == *dep_id))
            .collect();
        if !missing.is_empty() {
            return Err(Error::InvalidPackage(format!(
                "dependencies not resolved: {}",
                missing.join(", ")
            )));
        }
        let home = instance.beutl_home();
        let packages_dir = home.join("packages");
        let source_dir = home.join("packageSource");
        fs::create_dir_all(&packages_dir).map_err(|e| Error::io(&packages_dir, e))?;
        fs::create_dir_all(&source_dir).map_err(|e| Error::io(&source_dir, e))?;
        let staging = home.join(format!(".madoka-tmp-{}", Uuid::new_v4()));
        let result = stage_beutl_package(&staging, &nuspec, archive, dependencies);
        let staged = match result {
            Ok(staged) => staged,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging);
                for dependency in dependencies {
                    let _ = fs::remove_file(&dependency.path);
                }
                return Err(error);
            }
        };
        for dependency in dependencies {
            let _ = fs::remove_file(&dependency.path);
        }
        let paused = is_paused(&instance.config.plugins, &package.id);
        let previous = beutl_package::installed_entry(&home, &package.id)
            .ok()
            .flatten()
            .map(|(version, _)| version)
            .or_else(|| {
                instance
                    .config
                    .plugins
                    .iter()
                    .find(|plugin| plugin.id == package.id)
                    .map(|plugin| plugin.version.clone())
            });
        // Swap the extracted trees in, then the payloads, then the registry.
        let mut swapped: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
        let swap_result = (|| -> Result<Vec<String>, Error> {
            let mut files = Vec::new();
            for (name, staged_dir) in &staged.trees {
                let dest = packages_dir.join(name);
                let backup = swap_dir(staged_dir, &dest)?;
                swapped.push((dest.clone(), backup));
                collect_files(&home, &dest, &mut files)?;
            }
            for (kind, staged_dir) in &staged.payloads {
                let dest = if paused {
                    home.join(".madoka-paused").join(kind).join(&package.id)
                } else {
                    home.join(kind).join(&package.id)
                };
                let backup = swap_dir(staged_dir, &dest)?;
                swapped.push((dest.clone(), backup));
                collect_files(&home, &dest, &mut files)?;
            }
            let source_name = format!("{}.{version}.nupkg", package.id);
            let source_dest = source_dir.join(&source_name);
            fs::copy(archive, &source_dest).map_err(|e| Error::io(&source_dest, e))?;
            files.push(format!(
                "{}/packageSource/{source_name}",
                Instance::BEUTL_HOME_DIR
            ));
            Ok(files)
        })();
        let files = match swap_result {
            Ok(files) => files,
            Err(error) => {
                roll_back_swaps(swapped);
                let _ = fs::remove_dir_all(&staging);
                return Err(error);
            }
        };
        for (_, backup) in swapped {
            if let Some(backup) = backup {
                remove_path(&backup);
            }
        }
        let _ = fs::remove_dir_all(&staging);
        if let Some(previous) = previous.filter(|previous| previous != version) {
            remove_path(&packages_dir.join(format!("{}.{previous}", package.id)));
            let _ = fs::remove_file(source_dir.join(format!("{}.{previous}.nupkg", package.id)));
        }
        if paused {
            beutl_package::remove_installed(&home, &package.id)?;
        } else {
            let beutl_version = instance.config.app_version.trim_start_matches('v');
            beutl_package::upsert_installed(&home, &package.id, version, Some(beutl_version))?;
        }
        if let Some((position, _)) = record_of(&instance.config.plugins, &package.id) {
            instance.config.plugins.remove(position);
        }
        let record = PluginRecord {
            id: package.id.clone(),
            version: version.to_owned(),
            source: package.source.label(),
            files,
            paused,
            uninstall_steps: Vec::new(),
        };
        instance.config.plugins.push(record.clone());
        self.store.save(&instance)?;
        info!(%id, package = %package.id, files = record.files.len(), "beutl package installed");
        Ok(record)
    }

    /// Downloads `plan.artifact`, runs `plan.steps`, then verifies `plan.checks`.
    /// A failing step or check removes every file that the task wrote.
    ///
    /// # Errors
    ///
    /// Returns an `Error` when the instance cannot be loaded, `plan.artifact.name` is not a single
    /// path component, the artifact fails to download or to match its hash, the kind has no
    /// catalog by location, a step or a check in `plan` fails, or `instance.toml` cannot be saved.
    pub async fn install_staged(
        &self,
        id: InstanceId,
        package: &Package,
        plan: &StagedPlan,
        progress: &dyn ProgressSink,
    ) -> Result<PluginRecord, Error> {
        let instance = self.store.load(id)?;
        info!(%id, package = %package.id, version = %plan.version, "install staged package");
        ensure_single_component(&plan.artifact.name)?;
        let download = self.download(&plan.artifact, progress).await?;
        let staging = Staging {
            version: &plan.version,
            steps: &plan.steps,
            uninstall_steps: &plan.uninstall_steps,
            checks: &plan.checks,
            archive: &download.path,
            name: &plan.artifact.name,
        };
        self.place_staged(instance, package, &staging)
    }

    /// Installs the archive at `archive` with the steps and checks of `recipe`, without downloading
    /// or hashing the archive. The caller vouches for the file: it comes from the user's own
    /// browser download. The `checks` of the recipe still apply.
    ///
    /// # Errors
    ///
    /// Returns an `Error` when the instance cannot be loaded, the name of `archive` is not a single
    /// path component, the kind has no catalog by location, a step or a check fails,
    /// or `instance.toml` cannot be saved.
    pub fn install_recipe_file(
        &self,
        id: InstanceId,
        package: &Package,
        recipe: &Recipe,
        archive: &Path,
    ) -> Result<PluginRecord, Error> {
        let instance = self.store.load(id)?;
        let name = archive
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::UnsafePath(archive.display().to_string()))?;
        ensure_single_component(name)?;
        info!(%id, package = %package.id, version = %recipe.version, archive = %archive.display(), "install recipe file");
        let staging = Staging {
            version: &recipe.version,
            steps: &recipe.steps,
            uninstall_steps: &recipe.uninstall_steps,
            checks: &recipe.checks,
            archive,
            name,
        };
        self.place_staged(instance, package, &staging)
    }

    fn place_staged(
        &self,
        mut instance: Instance,
        package: &Package,
        staging: &Staging<'_>,
    ) -> Result<PluginRecord, Error> {
        let id = instance.config.id;
        let app_dir = instance.app_dir();
        let tmp = TempDir::create(&self.root)?;
        let staged = tmp.0.join(staging.name);
        fs::copy(staging.archive, &staged).map_err(|e| Error::io(&staged, e))?;
        let roots = Roots::locate(instance.config.kind, &app_dir, Some(&tmp.0))?;
        let paused = is_paused(&instance.config.plugins, &package.id);

        if let Some((position, record)) = record_of(&instance.config.plugins, &package.id) {
            if !record.uninstall_steps.is_empty() {
                stage::run_uninstall(&roots, &record.uninstall_steps)?;
            }
            let floor = removal_floor(&instance);
            delete_files(&app_dir, &floor, &record.files)?;
            instance.config.plugins.remove(position);
            self.store.save(&instance)?;
        }

        let mut created = Created::default();
        let result = stage::run(&roots, &staged, staging.steps, &mut created)
            .and_then(|()| stage::verify(&roots, staging.checks));
        if let Err(error) = result {
            created.roll_back();
            return Err(error);
        }
        let record = PluginRecord {
            id: package.id.clone(),
            version: staging.version.to_owned(),
            source: package.source.label(),
            files: relative_files(&app_dir, &created.files)?,
            paused,
            uninstall_steps: staging.uninstall_steps.to_vec(),
        };
        instance.config.plugins.push(record.clone());
        self.store.save(&instance)?;
        info!(%id, package = %package.id, files = record.files.len(), "staged package installed");
        Ok(record)
    }

    /// Removes every file listed in the record, then the record.
    ///
    /// # Errors
    ///
    /// Returns `Error::NotFound` when the instance does not exist,
    /// `Error::PluginNotFound` when `plugin_id` has no record,
    /// and `Error::Io` when a file cannot be removed or `instance.toml` cannot be saved.
    pub fn remove_package(&self, id: InstanceId, plugin_id: &str) -> Result<(), Error> {
        let mut instance = self.store.load(id)?;
        info!(%id, package = plugin_id, "remove package");
        let (position, record) = record_of(&instance.config.plugins, plugin_id)
            .ok_or_else(|| Error::PluginNotFound(plugin_id.to_owned()))?;
        if instance.config.kind == Kind::Svvm {
            ensure_single_component(plugin_id)?;
            // The plugin directory is shared: keep it while another SVVM
            // instance still records the plugin. Fail closed: a listing
            // error aborts the removal, and an instance that fails to load
            // might record the plugin, so its presence also keeps the
            // directory (the record of this instance is still removed).
            let listing = self.store.list()?;
            let shared = !listing.failures.is_empty()
                || listing.instances.iter().any(|other| {
                    other.config.id != id
                        && other.config.kind == Kind::Svvm
                        && other
                            .config
                            .plugins
                            .iter()
                            .any(|plugin| plugin.id == plugin_id)
                });
            if !shared {
                let dest = self.svvm_plugins_dir()?.join(plugin_id);
                match fs::remove_dir_all(&dest) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(_)
                        if dest
                            .symlink_metadata()
                            .is_ok_and(|meta| meta.file_type().is_symlink()) =>
                    {
                        fs::remove_file(&dest).map_err(|e| Error::io(&dest, e))?;
                    }
                    Err(e) => return Err(Error::io(&dest, e)),
                }
            }
            instance.config.plugins.remove(position);
            return self.store.save(&instance);
        }
        if instance.config.kind == Kind::Beutl {
            ensure_single_component(plugin_id)?;
            let home = instance.beutl_home();
            beutl_package::remove_installed(&home, plugin_id)?;
            let version = record.version.clone();
            remove_path(&home.join("packages").join(format!("{plugin_id}.{version}")));
            let _ = fs::remove_file(
                home.join("packageSource")
                    .join(format!("{plugin_id}.{version}.nupkg")),
            );
            for kind in ["materials", "templates"] {
                remove_path(&home.join(kind).join(plugin_id));
                remove_path(&home.join(".madoka-paused").join(kind).join(plugin_id));
            }
            instance.config.plugins.remove(position);
            return self.store.save(&instance);
        }
        if !record.uninstall_steps.is_empty() {
            let tmp = TempDir::create(&self.root)?;
            let roots = Roots::locate(instance.config.kind, &instance.app_dir(), Some(&tmp.0))?;
            stage::run_uninstall(&roots, &record.uninstall_steps)?;
        }
        delete_files(
            &instance.app_dir(),
            &removal_floor(&instance),
            &record.files,
        )?;
        instance.config.plugins.remove(position);
        self.store.save(&instance)
    }

    async fn download(
        &self,
        artifact: &Artifact,
        progress: &dyn ProgressSink,
    ) -> Result<Downloaded, Error> {
        debug!(name = %artifact.name, url = %artifact.url, hashed = artifact.hash.is_some(), "download requested");
        if !is_allowed_url(&artifact.url) {
            return Err(Error::HostNotAllowed(artifact.url.to_string()));
        }
        if artifact.url.scheme() == "http" && artifact.hash.is_none() {
            return Err(Error::HashRequired(artifact.url.to_string()));
        }
        let dir = cache_dir(&self.root).join(DOWNLOADS_DIR);
        fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
        debug!(dir = %dir.display(), "download directory ready");

        let Some(expected) = &artifact.hash else {
            let path = dir.join(format!("{}{PART_SUFFIX}", Uuid::new_v4()));
            let download = Downloaded {
                path,
                temporary: true,
            };
            self.fetch_timed(artifact, &download.path, progress).await?;
            return Ok(download);
        };

        let cached = dir.join(&expected.hex);
        if verify(&cached, expected, &artifact.name).is_ok() {
            info!(name = %artifact.name, path = %cached.display(), "download cache hit");
            let size = fs::metadata(&cached).map_or(0, |meta| meta.len());
            progress.report(Progress {
                done: size,
                total: Some(size),
            });
            return Ok(Downloaded {
                path: cached,
                temporary: false,
            });
        }
        let part = Downloaded {
            path: dir.join(format!("{}{PART_SUFFIX}", expected.hex)),
            temporary: true,
        };
        self.fetch_timed(artifact, &part.path, progress).await?;
        verify(&part.path, expected, &artifact.name)?;
        debug!(name = %artifact.name, sha256 = %expected.hex, "hash verified");
        fs::rename(&part.path, &cached).map_err(|e| Error::io(&cached, e))?;
        Ok(Downloaded {
            path: cached,
            temporary: false,
        })
    }
}

impl<F: Fetcher> Installer<F> {
    async fn fetch_timed(
        &self,
        artifact: &Artifact,
        dest: &Path,
        progress: &dyn ProgressSink,
    ) -> Result<(), Error> {
        let started = Instant::now();
        self.fetcher.fetch(&artifact.url, dest, progress).await?;
        info!(
            name = %artifact.name,
            bytes = fs::metadata(dest).map_or(0, |meta| meta.len()),
            elapsed_ms = started.elapsed().as_millis(),
            "downloaded"
        );
        Ok(())
    }
}

/// Extracts one app artifact into `dest` and returns the file count.
/// Beutl on Windows ships only an Inno Setup installer, which runs silently
/// into `dest`; every other artifact is an archive.
fn extract_app_artifact(
    kind: Kind,
    artifact: &Artifact,
    download: &Path,
    dest: &Path,
) -> Result<usize, Error> {
    if kind == Kind::Beutl && artifact.name.to_ascii_lowercase().ends_with(".exe") {
        run_inno_installer(download, dest)?;
        return Ok(count_files(dest));
    }
    let mut archive = Archive::open_app(download, layout_of(kind), &single_name(kind))?;
    debug!(name = %artifact.name, files = archive.files().len(), "extract app archive");
    let files = archive.files().len();
    archive.extract(dest)?;
    Ok(files)
}

fn count_files(dir: &Path) -> usize {
    fs::read_dir(dir).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .map(|entry| {
                let path = entry.path();
                if path.is_dir() { count_files(&path) } else { 1 }
            })
            .sum()
    })
}

/// Silent-install switches for the Beutl Inno Setup installer. `/DIR` keeps
/// every file inside the instance; no shortcut, no restart, no message box.
fn inno_args(dest: &Path) -> Vec<String> {
    vec![
        "/SP-".to_owned(),
        "/VERYSILENT".to_owned(),
        "/SUPPRESSMSGBOXES".to_owned(),
        "/NORESTART".to_owned(),
        "/NOICONS".to_owned(),
        "/CURRENTUSER".to_owned(),
        format!("/DIR={}", dest.display()),
    ]
}

fn run_inno_installer(installer: &Path, dest: &Path) -> Result<(), Error> {
    if Host::current() != Host::Windows {
        return Err(Error::InstallerFailed {
            path: installer.to_owned(),
            message: "the Beutl Windows installer runs on Windows only".to_owned(),
        });
    }
    fs::create_dir_all(dest).map_err(|e| Error::io(dest, e))?;
    info!(installer = %installer.display(), dest = %dest.display(), "run installer");
    let status = std::process::Command::new(installer)
        .args(inno_args(dest))
        .status()
        .map_err(|e| Error::io(installer, e))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::InstallerFailed {
            path: installer.to_owned(),
            message: format!("exit status {status}"),
        })
    }
}

/// `AviUtl` archives lose the directory that holds every entry. `Zerium` ships Velopack packages,
/// whose macOS content is the inside of the `.app` bundle.
const fn layout_of(kind: Kind) -> Layout {
    match kind {
        Kind::Aviutl => Layout::TreeWithoutRoot,
        Kind::Zerium => Layout::Velopack {
            root: match executable_host(kind) {
                Host::MacOs => "Zerium.app",
                Host::Windows | Host::Linux => "",
            },
        },
        Kind::Aviutl2
        | Kind::Ymm4
        | Kind::Neoutl
        | Kind::Freya
        | Kind::Macutl
        | Kind::Svvm
        | Kind::Beutl => Layout::Tree,
    }
}

/// `AviUtl` and the other Windows-only kinds ship `.exe` files on every host.
const fn executable_host(kind: Kind) -> Host {
    if kind.supported_on(Host::current()) {
        Host::current()
    } else {
        Host::Windows
    }
}

/// Directory that holds the app below `dir`, relative to `dir`: the `.app` bundle of the
/// executable, or else the directory of the executable. `None` when there is no executable.
fn install_root(kind: Kind, dir: &Path) -> Option<PathBuf> {
    let exe = find_executable(dir, kind, executable_host(kind)).ok()?;
    let root = bundle_root(&exe).or_else(|| exe.parent())?;
    root.strip_prefix(dir).ok().map(Path::to_path_buf)
}

/// Signs the installed `.app` bundle again when its signature is invalid, and
/// marks helper programs executable where the archive records no Unix mode.
fn sign_installed(kind: Kind, app_dir: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    if kind == Kind::Beutl && executable_host(kind) == Host::Linux {
        mark_beutl_programs(app_dir)?;
    }
    if executable_host(kind) != Host::MacOs {
        return Ok(());
    }
    match install_root(kind, app_dir).map(|root| app_dir.join(root)) {
        Some(bundle) if is_bundle_dir(&bundle) => {
            #[cfg(unix)]
            if matches!(kind, Kind::Zerium | Kind::Beutl) {
                mark_programs(&bundle)?;
            }
            ensure_signed(&bundle)
        }
        _ => Ok(()),
    }
}

/// Beutl helper programs beside the main executable. The Linux zip records no
/// executable bit for them; the editor starts them itself.
#[cfg(unix)]
const BEUTL_HELPERS: [&str; 8] = [
    "Beutl",
    "Beutl.ExceptionHandler",
    "Beutl.PackageTools.UI",
    "Beutl.FFmpegWorker",
    "Beutl.AgentToolkit.Mcp",
    "Beutl.CefWorker",
    "Beutl.CefWorker.Helper",
    "Beutl.Agents.Worker",
];

#[cfg(unix)]
fn mark_beutl_programs(app_dir: &Path) -> Result<(), Error> {
    let exe = find_executable(app_dir, Kind::Beutl, Host::Linux)?;
    let dir = exe.parent().unwrap_or(app_dir);
    for name in BEUTL_HELPERS {
        let path = dir.join(name);
        if path.is_file() {
            ensure_executable(&path)?;
        }
    }
    Ok(())
}

/// Velopack packages record no Unix mode. Every file of `Contents/MacOS` is a program,
/// including the helpers that the editor starts itself.
#[cfg(unix)]
fn mark_programs(bundle: &Path) -> Result<(), Error> {
    let dir = executable_dir(bundle);
    for entry in fs::read_dir(&dir).map_err(|e| Error::io(&dir, e))? {
        ensure_executable(&entry.map_err(|e| Error::io(&dir, e))?.path())?;
    }
    Ok(())
}

/// Name under which a bare executable download is stored. The Windows lookup
/// requires the `.exe` extension, so the stored name carries it there.
fn single_name(kind: Kind) -> String {
    match executable_host(kind) {
        Host::Windows => format!("{}.exe", kind.executable_name()),
        Host::Linux | Host::MacOs => kind.executable_name().to_owned(),
    }
}

/// Verifies that the executable the launcher would start is installed, then
/// `checks` against the app files. Without the executable check an archive
/// whose layout drifted from what the provider selected by name (as the
/// Zerium `AppImage` did) installs an instance that cannot launch.
/// `AviUtl2` gets `data/` beside the executable, which makes the instance
/// self-contained.
fn verify_app(kind: Kind, app_dir: &Path, checks: &[FileCheck]) -> Result<(), Error> {
    find_executable(app_dir, kind, executable_host(kind))?;
    if !matches!(kind, Kind::Aviutl | Kind::Aviutl2) {
        return Ok(());
    }
    let roots = Roots::locate(kind, app_dir, None)?;
    if kind == Kind::Aviutl2 {
        fs::create_dir_all(&roots.data).map_err(|e| Error::io(&roots.data, e))?;
    }
    stage::verify(&roots, checks)
}

fn verify(path: &Path, expected: &Hash, name: &str) -> Result<(), Error> {
    let actual = Hash::of_file(expected.algo, path).map_err(|e| Error::io(path, e))?;
    if actual.hex == expected.hex {
        Ok(())
    } else {
        Err(Error::HashMismatch {
            name: name.to_owned(),
            expected: expected.hex.clone(),
            actual: actual.hex,
        })
    }
}

/// One resolved dependency `.nupkg` of a Beutl package.
struct BeutlDependency {
    id: String,
    version: String,
    path: PathBuf,
}

/// Extracted trees of one Beutl package installation, below a staging dir.
struct StagedBeutl {
    /// `(directory name below packages/, staged directory)`.
    trees: Vec<(String, PathBuf)>,
    /// `(materials or templates, staged payload directory)`.
    payloads: Vec<(&'static str, PathBuf)>,
}

fn read_nuspec(archive: &Path) -> Result<Nuspec, Error> {
    let names = zip_entry_names(archive)?;
    let name = names
        .iter()
        .find(|name| !name.contains('/') && name.to_ascii_lowercase().ends_with(".nuspec"))
        .ok_or_else(|| Error::InvalidPackage("no .nuspec at the package root".to_owned()))?;
    let bytes = zip_read_entry(archive, name, 1024 * 1024)?
        .ok_or_else(|| Error::InvalidPackage("unreadable .nuspec".to_owned()))?;
    beutl_package::parse_nuspec(&String::from_utf8_lossy(&bytes))
}

fn stage_beutl_package(
    staging: &Path,
    nuspec: &Nuspec,
    archive: &Path,
    dependencies: &[BeutlDependency],
) -> Result<StagedBeutl, Error> {
    let mut trees = Vec::new();
    let root_name = format!("{}.{}", nuspec.id, nuspec.version);
    let root_dir = staging.join(&root_name);
    Archive::open(archive, Layout::Tree)?.extract(&root_dir)?;
    let kept = root_dir.join(format!("{root_name}.nupkg"));
    fs::copy(archive, &kept).map_err(|e| Error::io(&kept, e))?;
    let resolved = serde_json::json!({
        "Framework": nuspec.framework.clone().unwrap_or_else(|| "net11.0".to_owned()),
        "Root": { "Id": nuspec.id, "Version": nuspec.version },
        "Packages": dependencies
            .iter()
            .map(|dependency| serde_json::json!({ "Id": dependency.id, "Version": dependency.version }))
            .collect::<Vec<_>>(),
    });
    let resolved_path = root_dir.join(".beutl-dependencies.json");
    fs::write(
        &resolved_path,
        serde_json::to_string_pretty(&resolved)
            .map_err(|e| Error::InvalidPackage(e.to_string()))?,
    )
    .map_err(|e| Error::io(&resolved_path, e))?;
    trees.push((root_name, root_dir.clone()));
    for dependency in dependencies {
        let name = format!("{}.{}", dependency.id, dependency.version);
        let dir = staging.join(&name);
        Archive::open(&dependency.path, Layout::Tree)?.extract(&dir)?;
        let kept = dir.join(format!("{name}.nupkg"));
        fs::copy(&dependency.path, &kept).map_err(|e| Error::io(&kept, e))?;
        trees.push((name, dir));
    }
    let mut payloads = Vec::new();
    for (kind, wanted) in [
        ("materials", nuspec.is_material()),
        ("templates", nuspec.is_template()),
    ] {
        if !wanted {
            continue;
        }
        let source = root_dir.join(kind);
        if !source.is_dir() {
            return Err(Error::InvalidPackage(format!(
                "{} declares {kind} but ships no {kind}/ payload",
                nuspec.id
            )));
        }
        let staged = staging.join(format!("payload-{kind}"));
        copy_tree(&source, &staged)?;
        let owner = staged.join(".beutl-package-owner");
        fs::write(&owner, &nuspec.id).map_err(|e| Error::io(&owner, e))?;
        payloads.push((kind, staged));
    }
    Ok(StagedBeutl { trees, payloads })
}

fn copy_tree(source: &Path, dest: &Path) -> Result<(), Error> {
    fs::create_dir_all(dest).map_err(|e| Error::io(dest, e))?;
    for entry in fs::read_dir(source).map_err(|e| Error::io(source, e))? {
        let entry = entry.map_err(|e| Error::io(source, e))?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| Error::io(&to, e))?;
        }
    }
    Ok(())
}

/// Replaces `dest` with the staged directory, returning the backup of the
/// previous `dest` when there was one.
fn swap_dir(staged: &Path, dest: &Path) -> Result<Option<PathBuf>, Error> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    let backup = dest.with_extension(format!("madoka-old-{}", Uuid::new_v4()));
    let had_previous = dest.symlink_metadata().is_ok();
    if had_previous {
        fs::rename(dest, &backup).map_err(|e| Error::io(dest, e))?;
    }
    if let Err(error) = fs::rename(staged, dest) {
        if had_previous {
            let _ = fs::rename(&backup, dest);
        }
        return Err(Error::io(dest, error));
    }
    Ok(had_previous.then_some(backup))
}

fn roll_back_swaps(swapped: Vec<(PathBuf, Option<PathBuf>)>) {
    for (dest, backup) in swapped.into_iter().rev() {
        remove_path(&dest);
        if let Some(backup) = backup {
            let _ = fs::rename(&backup, &dest);
        }
    }
}

/// Records every file below `dest` relative to the instance directory.
fn collect_files(home: &Path, dest: &Path, files: &mut Vec<String>) -> Result<(), Error> {
    for entry in fs::read_dir(dest).map_err(|e| Error::io(dest, e))? {
        let entry = entry.map_err(|e| Error::io(dest, e))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(home, &path, files)?;
        } else if let Ok(relative) = path.strip_prefix(home) {
            files.push(format!(
                "{}/{}",
                Instance::BEUTL_HOME_DIR,
                relative
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            ));
        }
    }
    Ok(())
}

fn plugin_dir(kind: Kind, package: &Package) -> Result<String, Error> {
    match (kind, &package.source) {
        // SVVM packages go to the shared plugin directory, not below the app directory.
        (Kind::Svvm, _) => Ok(String::new()),
        // Beutl packages go to the instance Beutl home, not below the app directory.
        (Kind::Beutl, _) => Ok(String::new()),
        (Kind::Ymm4, PackageSource::GithubRepo { repo, .. }) => {
            ensure_single_component(repo)?;
            Ok(format!("user/plugin/{repo}"))
        }
        (Kind::Ymm4, PackageSource::Web(_)) => Ok(format!(
            "user/plugin/web-{:016x}",
            xxh3_64(package.id.as_bytes())
        )),
        _ => Err(Error::PluginUnsupported(kind)),
    }
}

fn record_of<'a>(plugins: &'a [PluginRecord], id: &str) -> Option<(usize, &'a PluginRecord)> {
    plugins
        .iter()
        .enumerate()
        .find(|(_, plugin)| plugin.id == id)
}

/// A reinstall keeps the pause that the user set on the package.
fn is_paused(plugins: &[PluginRecord], id: &str) -> bool {
    plugins
        .iter()
        .any(|plugin| plugin.id == id && plugin.paused)
}

/// Removes `files` (relative to `app_dir`), ignoring files that are already absent,
/// then removes the directories left empty below `floor`. `floor` itself stays.
fn delete_files(app_dir: &Path, floor: &Path, files: &[String]) -> Result<(), Error> {
    for file in files {
        let path = app_dir.join(file);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(&path, e)),
        }
        let mut parent = path.parent();
        while let Some(dir) = parent {
            if dir == floor || dir == app_dir || fs::remove_dir(dir).is_err() {
                break;
            }
            parent = dir.parent();
        }
    }
    Ok(())
}

/// `AviUtl2` reads `<exe dir>/data` only while that directory exists, so it must stay.
fn removal_floor(instance: &Instance) -> PathBuf {
    let app_dir = instance.app_dir();
    match instance.config.kind {
        Kind::Aviutl2 => {
            Roots::locate(Kind::Aviutl2, &app_dir, None).map_or(app_dir, |roots| roots.data)
        }
        _ => app_dir,
    }
}

/// Paths below `app_dir`, written with `/`.
fn relative_files(app_dir: &Path, files: &[PathBuf]) -> Result<Vec<String>, Error> {
    files
        .iter()
        .map(|file| {
            let rel = file
                .strip_prefix(app_dir)
                .map_err(|_| Error::UnsafePath(file.display().to_string()))?;
            Ok(rel
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"))
        })
        .collect()
}

/// `$XDG_DATA_HOME/svvm/plugins`, falling back to `~/.local/share/svvm/plugins`.
/// A relative `XDG_DATA_HOME` is ignored, as the XDG specification requires.
/// Windows normally has no `HOME`, so `USERPROFILE` serves as the home
/// directory there.
fn svvm_plugins_dir_from(
    xdg_data_home: Option<PathBuf>,
    home: Option<PathBuf>,
    user_profile: Option<PathBuf>,
) -> Result<PathBuf, Error> {
    if let Some(dir) = xdg_data_home.filter(|dir| dir.is_absolute()) {
        return Ok(dir.join("svvm").join("plugins"));
    }
    home.or(user_profile)
        .filter(|dir| dir.is_absolute())
        .map(|dir| {
            dir.join(".local")
                .join("share")
                .join("svvm")
                .join("plugins")
        })
        .ok_or(Error::DataDirUnavailable("svvm"))
}

/// Removes a file, symlink, or directory tree, ignoring failures.
fn remove_path(path: &Path) {
    if path
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink() || !meta.is_dir())
    {
        let _ = fs::remove_file(path);
    } else {
        let _ = fs::remove_dir_all(path);
    }
}

#[cfg(test)]
mod svvm_path_tests {
    use super::svvm_plugins_dir_from;
    use std::path::PathBuf;

    /// `/xdg` is not absolute on Windows (no drive), so give it one there.
    fn absolute(unix: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!("C:{}", unix.replace('/', "\\")))
        } else {
            PathBuf::from(unix)
        }
    }

    #[test]
    fn xdg_data_home_wins() {
        assert_eq!(
            svvm_plugins_dir_from(Some(absolute("/xdg")), Some(absolute("/home/user")), None)
                .unwrap(),
            absolute("/xdg/svvm/plugins")
        );
    }

    #[test]
    fn relative_xdg_falls_back_to_home() {
        assert_eq!(
            svvm_plugins_dir_from(
                Some(PathBuf::from("relative")),
                Some(absolute("/home/user")),
                None
            )
            .unwrap(),
            absolute("/home/user/.local/share/svvm/plugins")
        );
        assert!(svvm_plugins_dir_from(None, None, None).is_err());
    }

    #[test]
    fn user_profile_falls_back_when_home_is_unset() {
        // Windows normally has no HOME; USERPROFILE is the home directory.
        assert_eq!(
            svvm_plugins_dir_from(None, None, Some(absolute("/users/user"))).unwrap(),
            absolute("/users/user/.local/share/svvm/plugins")
        );
        // HOME wins when both are set, and a relative USERPROFILE is ignored.
        assert_eq!(
            svvm_plugins_dir_from(
                None,
                Some(absolute("/home/user")),
                Some(absolute("/users/user"))
            )
            .unwrap(),
            absolute("/home/user/.local/share/svvm/plugins")
        );
        assert!(svvm_plugins_dir_from(None, None, Some(PathBuf::from("relative"))).is_err());
    }
}

#[cfg(test)]
mod beutl_tests {
    use std::path::Path;

    use super::inno_args;

    #[test]
    fn inno_args_install_silently_into_the_instance() {
        let args = inno_args(Path::new("C:/instances/beutl/app"));
        for expected in [
            "/SP-",
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOICONS",
            "/CURRENTUSER",
        ] {
            assert!(args.iter().any(|arg| arg == expected), "{expected}");
        }
        assert!(args.iter().any(|arg| arg == "/DIR=C:/instances/beutl/app"));
    }

    #[cfg(unix)]
    #[test]
    fn helper_programs_become_executable() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::TempDir::new().unwrap();
        for name in super::BEUTL_HELPERS {
            fs::write(dir.path().join(name), b"#!/bin/sh\n").unwrap();
        }
        super::mark_beutl_programs(dir.path()).unwrap();
        for name in super::BEUTL_HELPERS {
            let mode = fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode();
            assert!(mode & 0o111 != 0, "{name}");
        }
    }
}
