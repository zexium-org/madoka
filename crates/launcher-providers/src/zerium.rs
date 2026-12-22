use launcher_core::{AppSelection, AppVersion, Arch, Artifact, Host, InstallPlan, Kind, Package};
use url::Url;

use crate::release::{app_versions_from_json, parse_url};
use crate::{Http, Provider, ProviderError};

const RELEASES_URL: &str = "https://api.github.com/repos/1Step621/zerium/releases?per_page=30";

/// The `AppImage` of Linux has a fixed name in every release.
const LINUX_ASSET: &str = "zerium-linux-x86_64.AppImage";
const PACKAGE_PREFIX: &str = "zerium-";
/// Windows and macOS releases offer installers (`.msi`, `.pkg`) and Velopack full packages.
/// The launcher takes the package, a zip that needs no installer.
const WINDOWS_SUFFIX: &str = "-win-x86_64-full.nupkg";
const MACOS_SUFFIX: &str = "-osx-aarch64-full.nupkg";

pub struct ZeriumProvider<H> {
    http: H,
}

impl<H: Http> ZeriumProvider<H> {
    pub const fn new(http: H) -> Self {
        Self { http }
    }
}

fn is_package(name: &str, suffix: &str) -> bool {
    name.starts_with(PACKAGE_PREFIX) && name.ends_with(suffix)
}

fn is_asset_of(host: Host, arch: Arch, name: &str) -> bool {
    match (host, arch) {
        (Host::Windows, _) => is_package(name, WINDOWS_SUFFIX),
        (Host::Linux, Arch::X86_64) => name == LINUX_ASSET,
        (Host::MacOs, Arch::Aarch64) => is_package(name, MACOS_SUFFIX),
        (Host::Linux, Arch::Aarch64) | (Host::MacOs, Arch::X86_64) => false,
    }
}

impl<H: Http> Provider for ZeriumProvider<H> {
    fn kind(&self) -> Kind {
        Kind::Zerium
    }

    async fn app_versions(&self) -> Result<Vec<AppVersion>, ProviderError> {
        let url = parse_url(RELEASES_URL)?;
        let bytes = self.http.get(&url).await?;
        app_versions_from_json(&bytes, |name| {
            name == LINUX_ASSET
                || is_package(name, WINDOWS_SUFFIX)
                || is_package(name, MACOS_SUFFIX)
        })
    }

    fn catalog(&self) -> impl Future<Output = Result<Vec<Package>, ProviderError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    fn plan_install_app(
        &self,
        version: &AppVersion,
        selection: AppSelection,
    ) -> Result<Vec<Artifact>, ProviderError> {
        if selection.host == Host::MacOs && selection.arch != Arch::Aarch64 {
            return Err(ProviderError::UnsupportedHost {
                kind: Kind::Zerium,
                host: selection.host,
            });
        }
        version
            .artifacts
            .iter()
            .find(|artifact| is_asset_of(selection.host, selection.arch, &artifact.name))
            .cloned()
            .map(|artifact| vec![artifact])
            .ok_or_else(|| ProviderError::NoMatchingAsset {
                version: version.version.clone(),
            })
    }

    fn plan_install_package(
        &self,
        package: &Package,
    ) -> impl Future<Output = Result<InstallPlan, ProviderError>> + Send {
        std::future::ready(Ok(InstallPlan::OpenInBrowser(Url::clone(
            &package.page_url,
        ))))
    }
}
