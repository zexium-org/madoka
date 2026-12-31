use launcher_core::{AppSelection, AppVersion, Arch, Artifact, Host, InstallPlan, Kind, Package};

use crate::release::{app_versions_from_json, parse_url};
use crate::{Http, Provider, ProviderError};

const RELEASES_URL: &str = "https://api.github.com/repos/b-editor/beutl/releases?per_page=30";

pub struct BeutlProvider<H> {
    http: H,
}

impl<H: Http> BeutlProvider<H> {
    pub const fn new(http: H) -> Self {
        Self { http }
    }
}

/// Asset of one host/arch pair. Windows ships only the Inno Setup installer,
/// macOS an `.app` zip, Linux a standalone zip (not the `.deb`/`.flatpak`).
fn is_asset_of(host: Host, arch: Arch, name: &str) -> bool {
    match (host, arch) {
        (Host::Windows, Arch::X86_64) => name == "beutl-standalone-setup.exe",
        (Host::Windows, Arch::Aarch64) => name == "beutl-standalone-arm64-setup.exe",
        (Host::MacOs, Arch::Aarch64) => name == "Beutl.osx_arm64.app.zip",
        (Host::MacOs, Arch::X86_64) => name == "Beutl.osx_x64.app.zip",
        (Host::Linux, Arch::X86_64) => {
            name.starts_with("Beutl-linux-x64-standalone-") && name.ends_with(".zip")
        }
        (Host::Linux, Arch::Aarch64) => {
            name.starts_with("Beutl-linux-arm64-standalone-") && name.ends_with(".zip")
        }
    }
}

fn is_any_asset(name: &str) -> bool {
    [Host::Windows, Host::Linux, Host::MacOs]
        .into_iter()
        .any(|host| {
            [Arch::X86_64, Arch::Aarch64]
                .into_iter()
                .any(|arch| is_asset_of(host, arch, name))
        })
}

/// 2.0 and later only: 1.x ships different names and a different store.
/// The tag is `v<semver>`, and 2.0 builds are `-preview.N` without the
/// GitHub pre-release flag, so the name decides the flag.
fn keep_version(version: &mut AppVersion) -> bool {
    let major = version
        .version
        .trim_start_matches('v')
        .split(['.', '-'])
        .next()
        .and_then(|part| part.parse::<u32>().ok());
    if major.is_none_or(|major| major < 2) {
        return false;
    }
    version.prerelease = version.prerelease || version.version.contains('-');
    true
}

impl<H: Http> Provider for BeutlProvider<H> {
    fn kind(&self) -> Kind {
        Kind::Beutl
    }

    async fn app_versions(&self) -> Result<Vec<AppVersion>, ProviderError> {
        let url = parse_url(RELEASES_URL)?;
        let bytes = self.http.get(&url).await?;
        let mut versions = app_versions_from_json(&bytes, is_any_asset)?;
        versions.retain_mut(keep_version);
        Ok(versions)
    }

    fn catalog(&self) -> impl Future<Output = Result<Vec<Package>, ProviderError>> + Send {
        crate::beutl_store::catalog(&self.http)
    }

    fn plan_install_app(
        &self,
        version: &AppVersion,
        selection: AppSelection,
    ) -> Result<Vec<Artifact>, ProviderError> {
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
        std::future::ready(Ok(crate::beutl_store::plan(package)))
    }
}
