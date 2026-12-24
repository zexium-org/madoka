use std::collections::HashSet;
use std::sync::LazyLock;

use launcher_core::{
    AppSelection, AppVersion, Arch, Artifact, Hash, Host, InstallPlan, Kind, Package,
    PackageSource, Relations,
};
use regex::Regex;
use serde::Deserialize;
use url::Url;

use crate::release::{app_versions_from_json, parse_url};
use crate::{Http, Provider, ProviderError};

const RELEASES_URL: &str = "https://api.github.com/repos/code-onigiri/SVVM/releases?per_page=30";
const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/code-onigiri/SVVM/main/plugins/catalog-v2.json";
const EXTERNAL_NOTICE: &str = "このプラグインは `external` 実行方式のため、別途実行環境が必要です。内容を確認して導入を続行してください。\n\nThis plugin uses the `external` runtime and needs a separate runtime environment. Confirm to continue installation.";

/// Releases ship a Linux x86-64 binary tarball beside a source tarball and `SHA256SUMS`.
/// Only the binary tarball is an installable asset.
#[expect(clippy::expect_used, reason = "the pattern is a constant literal")]
static ASSET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^SVVM-.+-linux-x86_64\.tar\.gz$").expect("static regex"));

pub struct SvvmProvider<H> {
    http: H,
}

impl<H: Http> SvvmProvider<H> {
    pub const fn new(http: H) -> Self {
        Self { http }
    }
}

#[derive(Debug, Deserialize)]
struct RawEntry {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    url: String,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    author: String,
    #[serde(default)]
    api_version: Option<u64>,
    #[serde(default)]
    platforms: Vec<String>,
    #[serde(default)]
    dependencies: Vec<String>,
    #[serde(default)]
    runtimes: Vec<String>,
}

fn shape_changed(message: impl Into<String>) -> ProviderError {
    ProviderError::CatalogShapeChanged(message.into())
}

/// Parses the SVVM `catalog-v2.json` plugin list.
///
/// # Errors
///
/// Returns `ProviderError::CatalogShapeChanged` when the JSON is not a non-empty
/// array, an id is blank, duplicated, or not a single path component, a version
/// is blank, a URL is invalid or not HTTPS, or a `sha256` value is malformed.
pub fn parse_svvm_catalog(bytes: &[u8]) -> Result<Vec<Package>, ProviderError> {
    let entries: Vec<RawEntry> =
        serde_json::from_slice(bytes).map_err(|e| shape_changed(e.to_string()))?;
    if entries.is_empty() {
        return Err(shape_changed("no entries"));
    }
    let mut seen = HashSet::new();
    let mut packages = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry.id.trim().to_owned();
        if id.is_empty()
            || id.contains(['/', '\\'])
            || id == "."
            || id == ".."
            || !seen.insert(id.clone())
        {
            return Err(shape_changed(format!("invalid or duplicate id: {id}")));
        }
        if entry.name.trim().is_empty() || entry.version.trim().is_empty() {
            return Err(shape_changed(format!("blank name or version: {id}")));
        }
        let url = Url::parse(entry.url.trim())
            .map_err(|_| shape_changed(format!("invalid url: {}", entry.url)))?;
        if url.scheme() != "https" {
            return Err(shape_changed(format!("url is not https: {url}")));
        }
        let hash = match entry.sha256.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(hex) => Some(
                Hash::parse_digest(&format!("sha256:{hex}"))
                    .ok_or_else(|| shape_changed(format!("invalid sha256: {id}")))?,
            ),
        };
        let notice = entry
            .runtimes
            .iter()
            .any(|runtime| runtime.trim().eq_ignore_ascii_case("external"))
            .then(|| EXTERNAL_NOTICE.to_owned());
        packages.push(Package {
            id,
            name: entry.name,
            summary: entry.description,
            author: entry.author,
            categories: Vec::new(),
            updated: None,
            page_url: url.clone(),
            source: PackageSource::Svvm {
                version: entry.version,
                url,
                hash,
            },
            niconi_commons_id: None,
            tags: Vec::new(),
            deprecated: false,
            deprecation_message: None,
            notice,
            dependencies: entry.dependencies,
            relations: Relations::default(),
            licenses: Vec::new(),
            changelog: None,
            screenshots: Vec::new(),
            release_dates: Vec::new(),
            platforms: entry.platforms,
            runtimes: entry.runtimes,
            api_version: entry.api_version,
        });
    }
    Ok(packages)
}

impl<H: Http> Provider for SvvmProvider<H> {
    fn kind(&self) -> Kind {
        Kind::Svvm
    }

    async fn app_versions(&self) -> Result<Vec<AppVersion>, ProviderError> {
        let url = parse_url(RELEASES_URL)?;
        let bytes = self.http.get(&url).await?;
        app_versions_from_json(&bytes, |name| ASSET.is_match(name))
    }

    async fn catalog(&self) -> Result<Vec<Package>, ProviderError> {
        let url = parse_url(CATALOG_URL)?;
        let bytes = self.http.get(&url).await?;
        parse_svvm_catalog(&bytes)
    }

    fn plan_install_app(
        &self,
        version: &AppVersion,
        selection: AppSelection,
    ) -> Result<Vec<Artifact>, ProviderError> {
        if selection.host != Host::Linux || selection.arch != Arch::X86_64 {
            return Err(ProviderError::UnsupportedHost {
                kind: Kind::Svvm,
                host: selection.host,
            });
        }
        version
            .artifacts
            .iter()
            .find(|artifact| ASSET.is_match(&artifact.name))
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
        let plan = match &package.source {
            PackageSource::Svvm { url, hash, .. } => {
                if package.supports_host(Host::current()) {
                    Ok(InstallPlan::Download(vec![Artifact {
                        name: format!("{}.svvmp", package.id),
                        url: url.clone(),
                        size: None,
                        hash: hash.clone(),
                    }]))
                } else {
                    Err(ProviderError::UnsupportedHost {
                        kind: Kind::Svvm,
                        host: Host::current(),
                    })
                }
            }
            _ => Ok(InstallPlan::OpenInBrowser(package.page_url.clone())),
        };
        std::future::ready(plan)
    }
}
