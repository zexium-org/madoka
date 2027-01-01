use std::ffi::OsString;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use launcher_core::{Progress, ProgressSink};
use self_update::backends::github::Update;
use tracing::info;

use crate::ProviderError;
use crate::dns::Dns;
use crate::fetch::allowed_redirects;
use crate::http::CONNECT_TIMEOUT;

const REPO_OWNER: &str = "zexium-org";
const REPO_NAME: &str = "madoka";
const LAUNCHER_BIN: &str = "Madoka-Launcher";
const BROWSER_BIN: &str = "Madoka-Browser";
const TARGET: &str = if cfg!(windows) {
    "windows-x86_64"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "macos-arm64"
} else if cfg!(target_os = "macos") {
    "macos-x86_64"
} else {
    "linux-x86_64"
};
/// Layout of the portable release archive built by `release.yml`.
const BIN_PATH_IN_ARCHIVE: &str = "Madoka-launcher-v{{ version }}-{{ target }}/{{ bin }}";
/// Bundle directory at the root of the macOS zip built by `package-macos.sh`.
const BUNDLE_PATH_IN_ARCHIVE: &str = "Madoka Launcher.app";
/// Token that identifies the AppImage asset. Its name deliberately lacks the
/// `linux-x86_64` target token, so a portable install never picks it; the
/// identifier match is what selects it for an AppImage install.
const APPIMAGE_ASSET_IDENTIFIER: &str = "-linux.AppImage";
/// Name the downloaded AppImage is extracted under. A plain (non-archive)
/// asset is copied to this single-component name before it is moved over
/// the running AppImage file.
const APPIMAGE_BIN_PATH: &str = "Madoka-Launcher.AppImage";

/// How the running launcher was installed, and therefore what an update
/// replaces.
enum Install {
    /// Portable archive or per-user installer: the two executables beside
    /// each other are replaced from the portable archive.
    Portable,
    /// Running from an AppImage: the `.AppImage` file itself is replaced.
    /// `current_exe` points into the read-only mount, so it cannot be the
    /// install path; the runtime exports the real file as `$APPIMAGE`.
    AppImage(PathBuf),
    /// Running from a macOS `.app`: the whole bundle is swapped, so the
    /// executables, resources, and ad-hoc signature stay consistent.
    Bundle(PathBuf),
}

/// One configured update: which asset to fetch and what it replaces.
enum Plan<'a> {
    /// Version check only; nothing is downloaded or replaced, so no
    /// install path is resolved.
    Check,
    Portable {
        bin: &'a str,
        install_path: Option<PathBuf>,
    },
    AppImage {
        path: &'a Path,
    },
    Bundle {
        path: &'a Path,
    },
}

/// Checks the GitHub Releases of the launcher and replaces the executables.
/// Methods block the calling thread. Run them on a blocking worker.
#[derive(Clone)]
pub struct SelfUpdater {
    user_agent: String,
    dns: Dns,
    token: Option<String>,
    current_version: String,
    api_base_url: Option<String>,
    appimage_path: Option<PathBuf>,
    bundle_path: Option<PathBuf>,
}

impl SelfUpdater {
    #[must_use]
    pub fn new(user_agent: &str, dns: Dns, token: Option<String>, current_version: &str) -> Self {
        Self {
            user_agent: user_agent.to_owned(),
            dns,
            token,
            current_version: current_version.to_owned(),
            api_base_url: None,
            appimage_path: appimage_path(std::env::var_os("APPIMAGE")),
            bundle_path: None,
        }
    }

    /// Requests `url` instead of `https://api.github.com`.
    #[must_use]
    pub fn with_api_base_url(mut self, url: &str) -> Self {
        self.api_base_url = Some(url.to_owned());
        self
    }

    /// Replaces the AppImage file at `path`, as if `$APPIMAGE` named it.
    #[must_use]
    pub fn with_appimage_path(mut self, path: PathBuf) -> Self {
        self.appimage_path = Some(path);
        self
    }

    /// Replaces the `.app` bundle at `path`, as if the running executable
    /// lived inside it.
    #[must_use]
    pub fn with_bundle_path(mut self, path: PathBuf) -> Self {
        self.bundle_path = Some(path);
        self
    }

    /// Returns the version of the latest release when it is newer than the running version.
    ///
    /// # Errors
    ///
    /// Returns `ProviderError::SelfUpdate` when the request fails or the release tag is not a version.
    pub fn check(&self) -> Result<Option<String>, ProviderError> {
        let releases = self
            .configure(&Plan::Check, None, None)?
            .get_latest_release()
            .map_err(failed)?;
        let newer = releases.is_update_available().map_err(failed)?;
        let version = releases
            .latest()
            .filter(|_| newer)
            .map(|release| release.version().to_owned());
        info!(current = %self.current_version, latest = ?version, "self update check");
        Ok(version)
    }

    /// Installs release `version`. What is replaced depends on how the
    /// launcher was installed: the two executables (portable / installer),
    /// the `.AppImage` file, or the whole `.app` bundle. Each download is
    /// verified against the digest that GitHub publishes for the asset.
    ///
    /// # Errors
    ///
    /// Returns `ProviderError::SelfUpdate` when a download, a verification, or a replacement fails.
    pub fn update(
        &self,
        version: &str,
        progress: &Arc<dyn ProgressSink>,
    ) -> Result<(), ProviderError> {
        let tag = format!("v{version}");
        match self.install()? {
            Install::Portable => {
                let browser = std::env::current_exe()
                    .map_err(failed)?
                    .with_file_name(browser_file_name());
                // `Madoka-Browser` is replaced before `Madoka-Launcher`, so a
                // failure leaves the running launcher at the old version.
                for (bin, install_path) in [(BROWSER_BIN, Some(browser)), (LAUNCHER_BIN, None)] {
                    info!(bin, %tag, "self update install");
                    self.configure(
                        &Plan::Portable { bin, install_path },
                        Some(&tag),
                        Some(progress),
                    )?
                    .update_extended()
                    .map_err(failed)?;
                }
            }
            Install::AppImage(path) => {
                info!(path = %path.display(), %tag, "self update install AppImage");
                self.configure(&Plan::AppImage { path: &path }, Some(&tag), Some(progress))?
                    .update_extended()
                    .map_err(failed)?;
                // A plain asset is extracted without an executable bit, and
                // the move preserves that mode.
                make_executable(&path)?;
            }
            Install::Bundle(path) => {
                info!(path = %path.display(), %tag, "self update install bundle");
                self.configure(&Plan::Bundle { path: &path }, Some(&tag), Some(progress))?
                    .update_extended()
                    .map_err(failed)?;
            }
        }
        Ok(())
    }

    fn install(&self) -> Result<Install, ProviderError> {
        if let Some(path) = &self.bundle_path {
            return Ok(Install::Bundle(path.clone()));
        }
        if let Some(path) = &self.appimage_path {
            return Ok(Install::AppImage(path.clone()));
        }
        if cfg!(target_os = "macos") {
            let exe = std::env::current_exe().map_err(failed)?;
            let bundle = bundle_ancestor(&exe).ok_or_else(|| {
                failed(format!(
                    "self update on macOS replaces the .app bundle, but {} is not inside one",
                    exe.display()
                ))
            })?;
            return Ok(Install::Bundle(bundle));
        }
        Ok(Install::Portable)
    }

    fn configure(
        &self,
        plan: &Plan<'_>,
        tag: Option<&str>,
        progress: Option<&Arc<dyn ProgressSink>>,
    ) -> Result<Update, ProviderError> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(&self.user_agent)
            .redirect(allowed_redirects())
            .dns_resolver(Arc::new(self.dns.clone()))
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(failed)?;
        let mut builder = Update::configure();
        builder
            .repo_owner(REPO_OWNER)
            .repo_name(REPO_NAME)
            .target(TARGET)
            .bin_name(LAUNCHER_BIN)
            .current_version(self.current_version.as_str())
            .reqwest_client(client)
            .check_install_path_writable(true)
            .show_download_progress(false)
            .unattended();
        match plan {
            Plan::Check => {
                builder.bin_path_in_archive(BIN_PATH_IN_ARCHIVE);
            }
            Plan::Portable { bin, install_path } => {
                builder
                    .bin_name(*bin)
                    .bin_path_in_archive(BIN_PATH_IN_ARCHIVE);
                if let Some(path) = install_path {
                    builder.bin_install_path(path);
                }
            }
            Plan::AppImage { path } => {
                builder
                    .asset_identifier(APPIMAGE_ASSET_IDENTIFIER)
                    .bin_path_in_archive(APPIMAGE_BIN_PATH)
                    .bin_install_path(path);
            }
            Plan::Bundle { path } => {
                // Bundle mode conflicts with an explicit `bin_path_in_archive`
                // or `bin_install_path`; the path `bin_name` auto-derives is
                // unused.
                builder
                    .bundle_path_in_archive(BUNDLE_PATH_IN_ARCHIVE)
                    .bundle_install_path(path);
            }
        }
        if let Some(url) = &self.api_base_url {
            builder.api_base_url(url.as_str());
        }
        if let Some(token) = &self.token {
            builder.auth_token(token.as_str());
        }
        if let Some(tag) = tag {
            builder.release_tag(tag);
        }
        if let Some(progress) = progress {
            let progress = Arc::clone(progress);
            builder.progress_callback(move |done, total| progress.report(Progress { done, total }));
        }
        builder.build().map_err(failed)
    }
}

/// The AppImage file named by `$APPIMAGE`, when the runtime set it. Only
/// Linux has AppImages; the variable is ignored elsewhere.
fn appimage_path(value: Option<OsString>) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// The nearest `.app` ancestor of `exe`, e.g. `/Applications/Madoka Launcher.app`
/// for `/Applications/Madoka Launcher.app/Contents/MacOS/Madoka-Launcher`.
fn bundle_ancestor(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|ancestor| {
            ancestor
                .extension()
                .is_some_and(|extension| extension == "app")
        })
        .map(Path::to_path_buf)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), ProviderError> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).map_err(failed)
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), ProviderError> {
    Ok(())
}

const fn browser_file_name() -> &'static str {
    if cfg!(windows) {
        "Madoka-Browser.exe"
    } else {
        BROWSER_BIN
    }
}

fn failed(error: impl Display) -> ProviderError {
    ProviderError::SelfUpdate(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_ancestor_finds_the_app_directory() {
        let exe = Path::new("/Applications/Madoka Launcher.app/Contents/MacOS/Madoka-Launcher");
        assert_eq!(
            bundle_ancestor(exe).as_deref(),
            Some(Path::new("/Applications/Madoka Launcher.app"))
        );
        assert_eq!(
            bundle_ancestor(Path::new("/usr/local/bin/Madoka-Launcher")),
            None
        );
    }

    #[test]
    fn appimage_path_ignores_an_empty_value() {
        assert_eq!(appimage_path(Some(OsString::new())), None);
        assert_eq!(appimage_path(None), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn appimage_path_keeps_a_set_value() {
        assert_eq!(
            appimage_path(Some(OsString::from("/home/user/Madoka.AppImage"))),
            Some(PathBuf::from("/home/user/Madoka.AppImage"))
        );
    }
}
