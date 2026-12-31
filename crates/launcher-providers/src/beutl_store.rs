use std::collections::{HashMap, HashSet};

use launcher_core::{Artifact, Hash, InstallPlan, License, Package, PackageSource, Relations};
use serde::Deserialize;
use url::Url;

use crate::release::parse_url;
use crate::{Http, ProviderError};

const DISCOVER_URL: &str = "https://beutl.beditor.net/api/v3/discover/search";
const PACKAGES_BASE: &str = "https://beutl.beditor.net/api/v3/packages/";
const FILES_BASE: &str = "https://beutl.beditor.net/api/v3/files/";
const PAGE_SIZE: usize = 30;
const REGISTRATION_BASE: &str = "https://nuget.beditor.net/v3/registration/";
const LICENSE_NOTICE: &str = "このパッケージはライセンスへの同意が必要です。内容を確認して導入を続行してください。\n\nThis package requires license acceptance. Confirm to continue installation.";
const PAID_NOTICE: &str = "このパッケージは有料です。Beutlアカウントでの購入が必要です。\n\nThis package is paid and needs a Beutl account purchase.";

/// SDK packages every extension references. Their version range is the Beutl
/// version the release targets, not a store dependency to install.
const SDK_PACKAGES: [&str; 12] = [
    "Beutl.Api",
    "Beutl.Configuration",
    "Beutl.Controls",
    "Beutl.Core",
    "Beutl.Editor",
    "Beutl.Engine",
    "Beutl.Extensibility",
    "Beutl.Extensibility.Sdk",
    "Beutl.NodeGraph",
    "Beutl.ProjectSystem",
    "Beutl.Threading",
    "Beutl.Utilities",
];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverEntry {
    name: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    short_description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    logo_url: Option<String>,
    #[serde(default)]
    paid: bool,
    #[serde(default)]
    owner: Option<Owner>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseEntry {
    version: String,
    #[serde(default)]
    target_version: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileEntry {
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct Registration {
    #[serde(default)]
    items: Vec<RegistrationPage>,
}

#[derive(Debug, Deserialize)]
struct RegistrationPage {
    #[serde(default)]
    items: Vec<RegistrationLeaf>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistrationLeaf {
    #[serde(default)]
    package_content: Option<String>,
    catalog_entry: CatalogEntry,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogEntry {
    version: String,
    #[serde(default)]
    listed: bool,
    #[serde(default)]
    published: Option<String>,
    #[serde(default)]
    package_content: Option<String>,
    #[serde(default)]
    license_url: Option<String>,
    #[serde(default)]
    require_license_acceptance: bool,
    #[serde(default)]
    dependency_groups: Vec<DependencyGroup>,
}

#[derive(Debug, Deserialize)]
struct DependencyGroup {
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
struct Dependency {
    id: String,
    #[serde(default)]
    range: Option<String>,
}

fn shape_changed(message: impl Into<String>) -> ProviderError {
    ProviderError::CatalogShapeChanged(message.into())
}

fn https_url(raw: &str, what: &str) -> Result<Url, ProviderError> {
    let url =
        Url::parse(raw.trim()).map_err(|_| shape_changed(format!("invalid {what} url: {raw}")))?;
    if url.scheme() != "https" {
        return Err(shape_changed(format!("{what} url is not https: {url}")));
    }
    Ok(url)
}

/// Lower bound of a NuGet version range: `1.0.0`, `[1.0.0, 2.0.0)`, `(1.0.0, )`.
fn range_floor(range: &str) -> Option<String> {
    let range = range.trim();
    let floor = range
        .strip_prefix(['[', '('])
        .map_or(range, |rest| rest.split(',').next().unwrap_or(rest))
        .trim()
        .trim_end_matches([')', ']'])
        .trim();
    (!floor.is_empty()).then(|| floor.to_owned())
}

/// Compares dotted numeric versions with an optional `-preview.N` suffix.
fn version_key(version: &str) -> (Vec<u64>, u64) {
    let (base, preview) = version
        .split_once("-preview.")
        .map_or((version, u64::MAX), |(base, preview)| {
            (base, preview.parse().unwrap_or(0))
        });
    let numbers = base
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        })
        .collect();
    (numbers, preview)
}

fn kind_categories(tags: &[String]) -> Vec<String> {
    let mut categories = Vec::new();
    if tags.iter().any(|tag| tag == "beutl-material") {
        categories.push("material".to_owned());
    }
    if tags.iter().any(|tag| tag == "beutl-template") {
        categories.push("template".to_owned());
    }
    if categories.is_empty() {
        categories.push("extension".to_owned());
    }
    categories
}

/// Parses the discover listing plus one NuGet registration document per
/// package id. The newest listed version of each package becomes the
/// installable release; SDK references give the target Beutl version and
/// every other reference is a store dependency.
///
/// # Errors
///
/// Returns `ProviderError::CatalogShapeChanged` when the listing is not a
/// non-empty array, an id is blank, duplicated, or not a single path
/// component, a registration document is missing or malformed, a package has
/// no listed version, or a download URL is invalid or not HTTPS.
pub fn parse_beutl_catalog(
    discover: &[u8],
    releases: &HashMap<String, Vec<u8>>,
    files: &HashMap<String, Vec<u8>>,
    registrations: &HashMap<String, Vec<u8>>,
) -> Result<Vec<Package>, ProviderError> {
    let entries: Vec<DiscoverEntry> =
        serde_json::from_slice(discover).map_err(|e| shape_changed(e.to_string()))?;
    if entries.is_empty() {
        return Err(shape_changed("no entries"));
    }
    let mut seen = HashSet::new();
    let mut packages = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry.name.trim().to_owned();
        if id.is_empty()
            || id.contains(['/', '\\'])
            || id == "."
            || id == ".."
            || !seen.insert(id.clone())
        {
            return Err(shape_changed(format!("invalid or duplicate id: {id}")));
        }
        let bytes = registrations
            .get(&id)
            .ok_or_else(|| shape_changed(format!("no registration: {id}")))?;
        let registration: Registration =
            serde_json::from_slice(bytes).map_err(|e| shape_changed(e.to_string()))?;
        let mut leaves: Vec<&RegistrationLeaf> = registration
            .items
            .iter()
            .flat_map(|page| &page.items)
            .filter(|leaf| leaf.catalog_entry.listed)
            .collect();
        leaves.sort_by(|a, b| {
            version_key(&a.catalog_entry.version).cmp(&version_key(&b.catalog_entry.version))
        });
        let Some(latest) = leaves.last() else {
            return Err(shape_changed(format!("no listed version: {id}")));
        };
        let catalog = &latest.catalog_entry;
        let release_bytes = releases
            .get(&id)
            .ok_or_else(|| shape_changed(format!("no releases: {id}")))?;
        let release_entries: Vec<ReleaseEntry> =
            serde_json::from_slice(release_bytes).map_err(|e| shape_changed(e.to_string()))?;
        let release = release_entries
            .iter()
            .max_by(|a, b| version_key(&a.version).cmp(&version_key(&b.version)))
            .ok_or_else(|| shape_changed(format!("no release: {id}")))?;
        let file_bytes = files
            .get(&id)
            .ok_or_else(|| shape_changed(format!("no file: {id}")))?;
        let file: FileEntry =
            serde_json::from_slice(file_bytes).map_err(|e| shape_changed(e.to_string()))?;
        let download = file
            .download_url
            .as_deref()
            .or(catalog.package_content.as_deref())
            .or(latest.package_content.as_deref())
            .ok_or_else(|| shape_changed(format!("no download url: {id}")))?;
        let url = https_url(download, "download")?;
        let hash = match file.sha256.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(hex) => Some(
                Hash::parse_digest(&format!("sha256:{hex}"))
                    .ok_or_else(|| shape_changed(format!("invalid sha256: {id}")))?,
            ),
        };
        let mut target: Option<String> = None;
        let mut dependencies = Vec::new();
        for dependency in catalog
            .dependency_groups
            .iter()
            .flat_map(|group| &group.dependencies)
        {
            if SDK_PACKAGES.contains(&dependency.id.as_str()) {
                if let Some(floor) = dependency.range.as_deref().and_then(range_floor)
                    && target
                        .as_deref()
                        .is_none_or(|current| version_key(&floor) > version_key(current))
                {
                    target = Some(floor);
                }
            } else if !dependencies.contains(&dependency.id) {
                dependencies.push(dependency.id.clone());
            }
        }
        let page_url = https_url(&format!("https://beutl.beditor.net/ja/store/{id}"), "page")?;
        let notice = if entry.paid {
            Some(PAID_NOTICE.to_owned())
        } else if catalog.require_license_acceptance {
            Some(LICENSE_NOTICE.to_owned())
        } else {
            None
        };
        let licenses = catalog
            .license_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(|url| {
                let name = url
                    .rsplit('/')
                    .next()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(url)
                    .to_owned();
                vec![License {
                    name,
                    body: url.to_owned(),
                }]
            })
            .unwrap_or_default();
        let release_dates: Vec<String> = leaves
            .iter()
            .rev()
            .filter_map(|leaf| {
                leaf.catalog_entry
                    .published
                    .as_deref()
                    .and_then(|published| published.get(..10))
                    .map(str::to_owned)
            })
            .collect();
        packages.push(Package {
            name: if entry.display_name.trim().is_empty() {
                id.clone()
            } else {
                entry.display_name
            },
            summary: entry.short_description,
            author: entry.owner.map_or_else(String::new, |owner| {
                if owner.display_name.trim().is_empty() {
                    owner.name
                } else {
                    owner.display_name
                }
            }),
            categories: kind_categories(&entry.tags),
            updated: release_dates.first().cloned(),
            page_url,
            source: PackageSource::Beutl {
                version: release.version.clone(),
                url,
                hash,
                target: release.target_version.clone().or(target),
                paid: entry.paid,
                size: file.size,
            },
            niconi_commons_id: None,
            tags: entry
                .tags
                .into_iter()
                .filter(|tag| tag != "beutl-material" && tag != "beutl-template")
                .collect(),
            deprecated: false,
            deprecation_message: None,
            notice,
            dependencies,
            relations: Relations::default(),
            licenses,
            changelog: None,
            screenshots: entry
                .logo_url
                .filter(|url| url.starts_with("https://"))
                .into_iter()
                .collect(),
            release_dates,
            platforms: Vec::new(),
            runtimes: Vec::new(),
            api_version: None,
            id,
        });
    }
    Ok(packages)
}

pub(crate) async fn catalog<H: Http>(http: &H) -> Result<Vec<Package>, ProviderError> {
    let mut discover_entries: Vec<serde_json::Value> = Vec::new();
    let mut start = 0_usize;
    loop {
        let url = parse_url(&format!(
            "{DISCOVER_URL}?query=&start={start}&count={PAGE_SIZE}&type=all"
        ))?;
        let bytes = http.get(&url).await?;
        let page: Vec<serde_json::Value> =
            serde_json::from_slice(&bytes).map_err(|e| shape_changed(e.to_string()))?;
        let count = page.len();
        discover_entries.extend(page);
        if count < PAGE_SIZE {
            break;
        }
        start += PAGE_SIZE;
    }
    let discover =
        serde_json::to_vec(&discover_entries).map_err(|e| shape_changed(e.to_string()))?;
    let entries: Vec<DiscoverEntry> =
        serde_json::from_slice(&discover).map_err(|e| shape_changed(e.to_string()))?;
    let mut releases = HashMap::with_capacity(entries.len());
    let mut files = HashMap::with_capacity(entries.len());
    let mut registrations = HashMap::with_capacity(entries.len());
    for entry in &entries {
        let id = entry.name.trim();
        let release_url = parse_url(&format!("{PACKAGES_BASE}{id}/releases?start=0&count=30"))?;
        let release_bytes = http.get(&release_url).await?;
        let release_entries: Vec<ReleaseEntry> =
            serde_json::from_slice(&release_bytes).map_err(|e| shape_changed(e.to_string()))?;
        let file_id = release_entries
            .iter()
            .max_by(|a, b| version_key(&a.version).cmp(&version_key(&b.version)))
            .and_then(|release| release.file_id.clone())
            .ok_or_else(|| shape_changed(format!("no release file: {id}")))?;
        let file_url = parse_url(&format!("{FILES_BASE}{file_id}"))?;
        files.insert(id.to_owned(), http.get(&file_url).await?);
        releases.insert(id.to_owned(), release_bytes);
        let registration_url = parse_url(&format!(
            "{REGISTRATION_BASE}{}/index.json",
            id.to_ascii_lowercase()
        ))?;
        registrations.insert(id.to_owned(), http.get(&registration_url).await?);
    }
    parse_beutl_catalog(&discover, &releases, &files, &registrations)
}

pub(crate) fn plan(package: &Package) -> InstallPlan {
    match &package.source {
        PackageSource::Beutl {
            version,
            url,
            hash,
            paid,
            size,
            ..
        } if !paid => InstallPlan::Download(vec![Artifact {
            name: format!("{}.{version}.nupkg", package.id.to_ascii_lowercase()),
            url: url.clone(),
            size: *size,
            hash: hash.clone(),
        }]),
        _ => InstallPlan::OpenInBrowser(package.page_url.clone()),
    }
}
