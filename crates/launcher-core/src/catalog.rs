use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha384};
use url::Url;
use xxhash_rust::xxh3::Xxh3;

use crate::{Arch, Bundle, Edition, Error, Host};

const SHA256_DIGEST_PREFIX: &str = "sha256:";
const SHA384_SRI_PREFIX: &str = "sha384-";
const SHA384_BYTES: usize = 48;
const XXH3_128_HEX_DIGITS: usize = 32;
const READ_CHUNK: usize = 64 * 1024;
/// Seconds that `Step::RunAuoSetup` waits for the setup program.
pub const AUO_SETUP_TIMEOUT_SECS: u64 = 600;
const HEX_RADIX: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HashAlgo {
    Sha256,
    Sha384,
    Xxh3_128,
}

/// `hex` holds lowercase hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hash {
    pub algo: HashAlgo,
    pub hex: String,
}

impl Hash {
    /// Parses the `sha256:<64 hex digits>` form that GitHub reports per release asset.
    #[must_use]
    pub fn parse_digest(digest: &str) -> Option<Self> {
        let hex = digest.strip_prefix(SHA256_DIGEST_PREFIX)?;
        let valid = hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit());
        valid.then(|| Self {
            algo: HashAlgo::Sha256,
            hex: hex.to_ascii_lowercase(),
        })
    }

    /// Parses the `sha384-<base64>` Subresource Integrity form of the APM data.
    #[must_use]
    pub fn parse_sri(text: &str) -> Option<Self> {
        let encoded = text.strip_prefix(SHA384_SRI_PREFIX)?;
        let bytes = STANDARD.decode(encoded).ok()?;
        (bytes.len() == SHA384_BYTES).then(|| Self {
            algo: HashAlgo::Sha384,
            hex: to_hex(bytes.iter()),
        })
    }

    /// Parses the 32 hexadecimal digits of an XXH3-128 value.
    #[must_use]
    pub fn parse_xxh3_128(text: &str) -> Option<Self> {
        let valid =
            text.len() == XXH3_128_HEX_DIGITS && text.bytes().all(|b| b.is_ascii_hexdigit());
        valid.then(|| Self {
            algo: HashAlgo::Xxh3_128,
            hex: text.to_ascii_lowercase(),
        })
    }

    /// # Errors
    ///
    /// Returns the `std::io::Error` of opening or reading `path`.
    pub fn of_file(algo: HashAlgo, path: &Path) -> std::io::Result<Self> {
        let mut file = File::open(path)?;
        let mut buffer = vec![0u8; READ_CHUNK];
        let hex = match algo {
            HashAlgo::Sha256 => {
                let mut hasher = Sha256::new();
                read_chunks(&mut file, &mut buffer, |chunk| hasher.update(chunk))?;
                to_hex(hasher.finalize().iter())
            }
            HashAlgo::Sha384 => {
                let mut hasher = Sha384::new();
                read_chunks(&mut file, &mut buffer, |chunk| hasher.update(chunk))?;
                to_hex(hasher.finalize().iter())
            }
            HashAlgo::Xxh3_128 => {
                let mut hasher = Xxh3::new();
                read_chunks(&mut file, &mut buffer, |chunk| hasher.update(chunk))?;
                format!("{:032x}", hasher.digest128())
            }
        };
        Ok(Self { algo, hex })
    }
}

fn to_hex<'a>(bytes: impl Iterator<Item = &'a u8>) -> String {
    bytes.fold(String::new(), |mut hex, &byte| {
        for nibble in [byte >> 4, byte & 0x0f] {
            hex.extend(char::from_digit(u32::from(nibble), HEX_RADIX));
        }
        hex
    })
}

fn read_chunks<R>(
    file: &mut File,
    buffer: &mut [u8],
    mut consume: impl FnMut(&[u8]) -> R,
) -> std::io::Result<()> {
    loop {
        let read = file.read(buffer)?;
        if read == 0 {
            return Ok(());
        }
        if let Some(chunk) = buffer.get(..read) {
            consume(chunk);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub url: Url,
    pub size: Option<u64>,
    pub hash: Option<Hash>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppVersion {
    pub version: String,
    pub prerelease: bool,
    pub published_at: Option<String>,
    pub artifacts: Vec<Artifact>,
    /// Hashes of files that must exist under the app directory after the extraction.
    pub checks: Vec<FileCheck>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppSelection {
    pub host: Host,
    pub arch: Arch,
    pub edition: Edition,
    pub bundle: Bundle,
}

/// Base directory of a `Location`.
/// `App` is the directory of the editor executable, `Data` is `<App>/data`,
/// `Tmp` is the working directory of one installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Root {
    Tmp,
    App,
    Data,
}

/// `rel` uses `/` and has no `.` or `..` component. It is empty for the root itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub root: Root,
    pub rel: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// Extracts the downloaded zip into `Root::Tmp`.
    Extract,
    /// Extracts the downloaded 7z self-extracting executable into `Root::Tmp`.
    /// The 7z data starts at the first 7z signature of the executable.
    ExtractSfx,
    /// Runs the setup program `auo_setup2.exe` at `path` and waits until it exits.
    /// The exit code is ignored. The step fails after `AUO_SETUP_TIMEOUT_SECS` seconds.
    RunAuoSetup { path: Location },
    /// Copies a file into the directory `to`, or the content of a directory into `to`.
    Copy { from: Location, to: Location },
    /// Deletes the file or directory at `path` if it exists.
    Delete { path: Location },
    /// Runs the program at `path` with `args`, optionally elevated.
    /// Waits until the program exits. Fails when the exit status is non-zero.
    Run {
        path: Location,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        elevate: bool,
    },
    /// Copies an extracted file or directory to `<App>/<name>`.
    /// The source is `<archive_dir>/<last component of name>` below `Root::Tmp`.
    /// Without `archive_dir`, or when that path is absent, the source is the unique
    /// entry whose path ends with `name`, then the unique entry with the same last component.
    Place {
        name: String,
        archive_dir: Option<String>,
        directory: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCheck {
    pub location: Location,
    pub hash: Hash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    Direct(Url),
    GithubRelease {
        owner: String,
        repo: String,
        /// Regular expression for the asset name. Without it the single `.zip` asset is used.
        pattern: Option<String>,
    },
}

impl Origin {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Direct(url) => url.to_string(),
            Self::GithubRelease { owner, repo, .. } => format!("github:{owner}/{repo}"),
        }
    }
}

fn describe(location: &Location) -> String {
    let root = match location.root {
        Root::Tmp => "tmp",
        Root::App => "app",
        Root::Data => "data",
    };
    if location.rel.is_empty() {
        root.to_owned()
    } else {
        format!("{root}/{}", location.rel)
    }
}

/// Installation procedure that a catalog entry describes. The download URL is resolved from `origin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipe {
    pub version: String,
    pub origin: Origin,
    /// Hash of the downloaded archive.
    pub hash: Option<Hash>,
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uninstall_steps: Vec<Step>,
    /// Hashes of the files that exist after the steps ran.
    pub checks: Vec<FileCheck>,
}

impl Recipe {
    /// One line per planned operation: the download, each step, and each hash check.
    #[must_use]
    pub fn outline(&self) -> Vec<String> {
        let mut lines = vec![format!("download {}", self.origin.label())];
        for step in &self.steps {
            lines.push(match step {
                Step::Extract => "extract zip -> tmp".to_owned(),
                Step::ExtractSfx => "extract 7z self-extractor -> tmp".to_owned(),
                Step::RunAuoSetup { path } => format!("run auo_setup2 {}", describe(path)),
                Step::Copy { from, to } => format!("copy {} -> {}", describe(from), describe(to)),
                Step::Delete { path } => format!("delete {}", describe(path)),
                Step::Run {
                    path,
                    args,
                    elevate,
                } => {
                    let mut text = format!("run {}", describe(path));
                    if !args.is_empty() {
                        text.push(' ');
                        text.push_str(&args.join(" "));
                    }
                    if *elevate {
                        text.push_str(" (elevated)");
                    }
                    text
                }
                Step::Place {
                    name,
                    archive_dir,
                    directory,
                } => format!(
                    "place {} {name}{}",
                    if *directory { "directory" } else { "file" },
                    archive_dir
                        .as_deref()
                        .map_or_default(|dir| format!(" (archive directory {dir})"))
                ),
            });
        }
        for check in &self.checks {
            lines.push(format!(
                "check {:?} {} = {}",
                check.hash.algo,
                describe(&check.location),
                check.hash.hex
            ));
        }
        for step in &self.uninstall_steps {
            let line = match step {
                Step::Delete { path } => format!("uninstall delete {}", describe(path)),
                Step::Run {
                    path,
                    args,
                    elevate,
                } => {
                    let mut text = format!("uninstall run {}", describe(path));
                    if !args.is_empty() {
                        text.push(' ');
                        text.push_str(&args.join(" "));
                    }
                    if *elevate {
                        text.push_str(" (elevated)");
                    }
                    text
                }
                _ => "uninstall".to_owned(),
            };
            lines.push(line);
        }
        lines
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackageSource {
    /// `.ymme` asset of the latest release.
    GithubRepo {
        owner: String,
        repo: String,
    },
    /// Page that the user opens in the browser.
    Web(Url),
    Recipe(Recipe),
    /// `.svvmp` archive of the SVVM catalog. Installed below the shared SVVM plugin directory.
    Svvm {
        version: String,
        url: Url,
        hash: Option<Hash>,
    },
    /// `.nupkg` of the Beutl store. Installed below the instance Beutl home.
    /// `target` is the Beutl version the release declares, when known.
    /// `paid` packages need a Beutl account, so they open in the browser.
    Beutl {
        version: String,
        url: Url,
        hash: Option<Hash>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paid: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
    },
}

impl PackageSource {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::GithubRepo { owner, repo } => format!("github:{owner}/{repo}"),
            Self::Web(url) => url.to_string(),
            Self::Recipe(recipe) => recipe.origin.label(),
            Self::Svvm { url, .. } | Self::Beutl { url, .. } => url.to_string(),
        }
    }
}

/// License of a package: the name shown on the chip and the full text shown in the dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "LicenseRepr")]
pub struct License {
    pub name: String,
    pub body: String,
}

/// Cached packages written as a bare name stay readable.
#[derive(Deserialize)]
#[serde(untagged)]
enum LicenseRepr {
    Name(String),
    Full { name: String, body: String },
}

impl From<LicenseRepr> for License {
    fn from(repr: LicenseRepr) -> Self {
        match repr {
            LicenseRepr::Name(name) => Self {
                body: name.clone(),
                name,
            },
            LicenseRepr::Full { name, body } => Self { name, body },
        }
    }
}

/// Catalog relations of a package other than the prerequisites, which `Package::dependencies` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relations {
    #[serde(default)]
    pub recommends: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub similar: Vec<String>,
    #[serde(default)]
    pub replaces: Vec<String>,
    #[serde(default)]
    pub fork_of: Option<String>,
}

impl Relations {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.recommends.is_empty()
            && self.conflicts.is_empty()
            && self.similar.is_empty()
            && self.replaces.is_empty()
            && self.fork_of.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub author: String,
    pub categories: Vec<String>,
    pub updated: Option<String>,
    pub page_url: Url,
    pub source: PackageSource,
    #[serde(default)]
    pub niconi_commons_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub deprecated: bool,
    /// Text that the catalog gives for a deprecated package, e.g. the replacement to use.
    #[serde(default)]
    pub deprecation_message: Option<String>,
    /// Markdown that the user confirms before the installation.
    #[serde(default)]
    pub notice: Option<String>,
    /// Prerequisites: the catalog's `dependencies` and `relations.requires`.
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub relations: Relations,
    #[serde(default)]
    pub licenses: Vec<License>,
    #[serde(default)]
    pub changelog: Option<String>,
    #[serde(default)]
    pub screenshots: Vec<String>,
    /// Release dates (`YYYY-MM-DD`) of every version the catalog lists, newest first.
    #[serde(default)]
    pub release_dates: Vec<String>,
    /// Operating systems the catalog declares, e.g. `any` or `linux`. Empty means undeclared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    /// Execution runtimes the catalog declares, e.g. `lua`, `wgsl`, `wasm`, `external`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtimes: Vec<String>,
    /// Plugin API version the catalog declares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<u64>,
}

impl Package {
    #[must_use]
    pub fn simple(
        id: impl Into<String>,
        name: impl Into<String>,
        page_url: Url,
        source: PackageSource,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            summary: String::new(),
            author: String::new(),
            categories: Vec::new(),
            updated: None,
            page_url,
            source,
            niconi_commons_id: None,
            tags: Vec::new(),
            deprecated: false,
            deprecation_message: None,
            notice: None,
            dependencies: Vec::new(),
            relations: Relations::default(),
            licenses: Vec::new(),
            changelog: None,
            screenshots: Vec::new(),
            release_dates: Vec::new(),
            platforms: Vec::new(),
            runtimes: Vec::new(),
            api_version: None,
        }
    }

    /// Release date of the newest version. `None` when the catalog lists no date.
    #[must_use]
    pub fn latest_release(&self) -> Option<&str> {
        self.release_dates.first().map(String::as_str)
    }

    /// Release date of the oldest version. `None` when the catalog lists no date.
    #[must_use]
    pub fn first_release(&self) -> Option<&str> {
        self.release_dates.last().map(String::as_str)
    }

    /// Version string that `PluginRecord::version` holds after the installation.
    /// `None` when the catalog does not tell it.
    #[must_use]
    pub fn latest_version(&self) -> Option<&str> {
        match &self.source {
            PackageSource::Recipe(recipe) => Some(&recipe.version),
            PackageSource::Svvm { version, .. } | PackageSource::Beutl { version, .. } => {
                Some(version)
            }
            PackageSource::GithubRepo { .. } => self.updated.as_deref(),
            PackageSource::Web(_) => None,
        }
    }

    /// Whether the declared platforms include `host`. Undeclared and `any` include every host.
    #[must_use]
    pub fn supports_host(&self, host: Host) -> bool {
        if self.platforms.is_empty() {
            return true;
        }
        let name = match host {
            Host::Windows => "windows",
            Host::Linux => "linux",
            Host::MacOs => "macos",
        };
        self.platforms.iter().any(|platform| {
            let platform = platform.trim().to_ascii_lowercase();
            platform == "any"
                || platform == name
                || (host == Host::MacOs && matches!(platform.as_str(), "darwin" | "mac" | "osx"))
        })
    }

    /// Whether the plugin needs a runtime that the editor does not provide.
    #[must_use]
    pub fn needs_external_runtime(&self) -> bool {
        self.runtimes
            .iter()
            .any(|runtime| runtime.trim().eq_ignore_ascii_case("external"))
    }
}

/// Download of one archive followed by `steps` and `checks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedPlan {
    pub artifact: Artifact,
    pub version: String,
    pub steps: Vec<Step>,
    pub uninstall_steps: Vec<Step>,
    pub checks: Vec<FileCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPlan {
    Download(Vec<Artifact>),
    Staged(StagedPlan),
    OpenInBrowser(Url),
}

impl InstallPlan {
    /// `false` when the installation writes files that no hash covers.
    #[must_use]
    pub fn is_verified(&self) -> bool {
        match self {
            Self::Download(artifacts) => artifacts.iter().all(|artifact| artifact.hash.is_some()),
            Self::Staged(plan) => plan.artifact.hash.is_some() || !plan.checks.is_empty(),
            Self::OpenInBrowser(_) => true,
        }
    }
}

const COMMONS_WORKS_URL: &str = "https://commons.nicovideo.jp/works/";

/// Work page of a niconi commons ID: `nc` followed by one or more ASCII digits.
/// Surrounding whitespace is ignored. Any other text returns `None`.
#[must_use]
pub fn commons_url(commons_id: &str) -> Option<Url> {
    let id = commons_id.trim();
    let digits = id.strip_prefix("nc")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Url::parse(&format!("{COMMONS_WORKS_URL}{id}")).ok()
}

/// Dependencies of `root` in installation order (deepest first), without `root` itself.
/// Each dependency appears once.
///
/// # Errors
///
/// Returns `Error::DependencyNotFound` when a dependency is absent from `packages`,
/// and `Error::DependencyCycle` when the dependencies form a cycle.
pub fn resolve_dependencies(packages: &[Package], root: &Package) -> Result<Vec<Package>, Error> {
    fn visit(
        packages: &[Package],
        package: &Package,
        state: &mut std::collections::HashMap<String, u8>,
        order: &mut Vec<Package>,
    ) -> Result<(), Error> {
        match state.get(&package.id) {
            Some(2) => return Ok(()),
            Some(_) => return Err(Error::DependencyCycle(package.id.clone())),
            None => {}
        }
        state.insert(package.id.clone(), 1);
        for dependency in &package.dependencies {
            let found = packages
                .iter()
                .find(|candidate| &candidate.id == dependency)
                .ok_or_else(|| Error::DependencyNotFound(dependency.clone()))?;
            visit(packages, found, state, order)?;
        }
        state.insert(package.id.clone(), 2);
        order.push(package.clone());
        Ok(())
    }
    let mut order = Vec::new();
    visit(
        packages,
        root,
        &mut std::collections::HashMap::new(),
        &mut order,
    )?;
    order.retain(|package| package.id != root.id);
    Ok(order)
}
