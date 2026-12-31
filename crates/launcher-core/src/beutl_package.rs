use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::Error;

/// One dependency of a `.nuspec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NuspecDependency {
    pub id: String,
    pub range: String,
}

/// Fields of a `.nuspec` that the installer needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Nuspec {
    pub id: String,
    pub version: String,
    pub tags: Vec<String>,
    pub framework: Option<String>,
    pub dependencies: Vec<NuspecDependency>,
}

impl Nuspec {
    pub fn is_material(&self) -> bool {
        self.tags.iter().any(|tag| tag == "beutl-material")
    }

    pub fn is_template(&self) -> bool {
        self.tags.iter().any(|tag| tag == "beutl-template")
    }
}

/// `Beutl.*` references are supplied by the host and never downloaded,
/// matching the resolution rule of Beutl itself.
pub(crate) fn is_host_dependency(id: &str) -> bool {
    id.starts_with("Beutl.")
}

fn element_text(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_owned())
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(start) = tag.find(&needle) {
            let rest = &tag[start + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_owned());
            }
        }
    }
    None
}

/// Parses the `.nuspec` of a Beutl package. Only the elements the installer
/// reads are recognized; everything else is ignored.
///
/// # Errors
///
/// Returns `Error::InvalidPackage` when `id` or `version` is missing.
pub(crate) fn parse_nuspec(xml: &str) -> Result<Nuspec, Error> {
    let id = element_text(xml, "id")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Error::InvalidPackage("nuspec has no id".to_owned()))?;
    let version = element_text(xml, "version")
        .filter(|version| !version.is_empty())
        .ok_or_else(|| Error::InvalidPackage("nuspec has no version".to_owned()))?;
    let tags = element_text(xml, "tags")
        .map(|tags| {
            tags.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut framework = None;
    let mut dependencies = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..=end];
        if tag.starts_with("<group") && framework.is_none() {
            framework = attribute(tag, "targetFramework");
        } else if tag.starts_with("<dependency")
            && let (Some(dep_id), Some(range)) = (attribute(tag, "id"), attribute(tag, "version"))
        {
            dependencies.push(NuspecDependency { id: dep_id, range });
        }
        rest = &rest[end + 1..];
    }
    Ok(Nuspec {
        id,
        version,
        tags,
        framework,
        dependencies,
    })
}

/// Compares dotted numeric versions with an optional `-preview.N` suffix.
/// A release without the suffix sorts after every preview of the same base.
pub(crate) fn version_key(version: &str) -> (Vec<u64>, u64) {
    let (base, preview) = version
        .split_once("-preview.")
        .map_or((version, u64::MAX), |(base, preview)| {
            (base, preview.parse().unwrap_or(0))
        });
    let numbers = base
        .split(['.', '-'])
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

/// Whether `version` satisfies a NuGet range: `1.0.0` (at least),
/// `[1.0.0]` (exact), `[1.0.0, 2.0.0)`, `(1.0.0, ]` and the like.
pub(crate) fn satisfies(version: &str, range: &str) -> bool {
    let range = range.trim();
    let key = version_key(version);
    if !range.starts_with(['[', '(']) {
        return key >= version_key(range);
    }
    let lower_inclusive = range.starts_with('[');
    let upper_inclusive = range.ends_with(']');
    let inner = range
        .trim_start_matches(['[', '('])
        .trim_end_matches([')', ']']);
    let mut parts = inner.split(',');
    let lower = parts.next().unwrap_or_default().trim();
    let upper = parts.next().map(str::trim);
    if !lower.is_empty() {
        let floor = version_key(lower);
        if key < floor || (!lower_inclusive && key == floor) {
            return false;
        }
    }
    match upper {
        None => key == version_key(lower),
        Some("") => true,
        Some(upper) => {
            let ceiling = version_key(upper);
            key < ceiling || (upper_inclusive && key == ceiling)
        }
    }
}

pub(crate) fn installed_path(home: &Path) -> PathBuf {
    home.join("installedPackages.json")
}

/// Entries of `installedPackages.json`. A missing file is an empty list.
/// Unknown fields of an entry survive a rewrite.
///
/// # Errors
///
/// Returns `Error::Io` when the file cannot be read and
/// `Error::InvalidPackage` when it is not a JSON array.
pub(crate) fn read_installed(home: &Path) -> Result<Vec<Value>, Error> {
    let path = installed_path(home);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::io(&path, e)),
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Array(entries)) => Ok(entries),
        _ => Err(Error::InvalidPackage(format!(
            "{} is not a JSON array",
            path.display()
        ))),
    }
}

/// Writes `installedPackages.json` through a temporary file, keeping the
/// previous content in `installedPackages.json.bak`.
///
/// # Errors
///
/// Returns `Error::Io` when a write or rename fails.
pub(crate) fn write_installed(home: &Path, entries: &[Value]) -> Result<(), Error> {
    fs::create_dir_all(home).map_err(|e| Error::io(home, e))?;
    let path = installed_path(home);
    if path.exists() {
        let backup = home.join("installedPackages.json.bak");
        fs::copy(&path, &backup).map_err(|e| Error::io(&backup, e))?;
    }
    let tmp = home.join("installedPackages.json.tmp");
    let body = serde_json::to_string_pretty(&Value::Array(entries.to_vec()))
        .map_err(|e| Error::InvalidPackage(e.to_string()))?;
    fs::write(&tmp, body).map_err(|e| Error::io(&tmp, e))?;
    fs::rename(&tmp, &path).map_err(|e| Error::io(&path, e))
}

fn entry_name(entry: &Value) -> Option<&str> {
    entry.get("Name").and_then(Value::as_str)
}

/// Version and Beutl version recorded for `id`, when present.
///
/// # Errors
///
/// Returns the errors of `read_installed`.
pub(crate) fn installed_entry(
    home: &Path,
    id: &str,
) -> Result<Option<(String, Option<String>)>, Error> {
    Ok(read_installed(home)?
        .iter()
        .find(|entry| entry_name(entry) == Some(id))
        .and_then(|entry| {
            entry.get("Version").and_then(Value::as_str).map(|version| {
                (
                    version.to_owned(),
                    entry
                        .get("BeutlVersion")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                )
            })
        }))
}

/// Records `id` at `version`, replacing any entry of the same id.
///
/// # Errors
///
/// Returns the errors of `read_installed` and `write_installed`.
pub(crate) fn upsert_installed(
    home: &Path,
    id: &str,
    version: &str,
    beutl_version: Option<&str>,
) -> Result<(), Error> {
    let mut entries = read_installed(home)?;
    entries.retain(|entry| entry_name(entry) != Some(id));
    let mut entry = json!({ "Name": id, "Version": version });
    if let Some(beutl_version) = beutl_version {
        entry["BeutlVersion"] = json!(beutl_version);
    }
    entries.push(entry);
    write_installed(home, &entries)
}

/// Removes the entry of `id`. Reports whether one was present.
///
/// # Errors
///
/// Returns the errors of `read_installed` and `write_installed`.
pub(crate) fn remove_installed(home: &Path, id: &str) -> Result<bool, Error> {
    let mut entries = read_installed(home)?;
    let before = entries.len();
    entries.retain(|entry| entry_name(entry) != Some(id));
    if entries.len() == before {
        return Ok(false);
    }
    write_installed(home, &entries)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{parse_nuspec, satisfies};

    #[test]
    fn nuspec_fields_and_dependencies() {
        let nuspec = parse_nuspec(
            "<package><metadata><id>Example.Ext</id><version>1.2.0</version>\
             <tags>beutl-template caption</tags><dependencies>\
             <group targetFramework=\"net11.0\">\
             <dependency id=\"Beutl.Api\" version=\"2.0.0-preview.25\" />\
             <dependency version=\"[1.0.0, 2.0.0)\" id=\"Newtonsoft.Json\" />\
             </group></dependencies></metadata></package>",
        )
        .unwrap();
        assert_eq!(nuspec.id, "Example.Ext");
        assert!(nuspec.is_template());
        assert!(!nuspec.is_material());
        assert_eq!(nuspec.framework.as_deref(), Some("net11.0"));
        assert_eq!(nuspec.dependencies.len(), 2);
        assert_eq!(nuspec.dependencies[1].id, "Newtonsoft.Json");
    }

    #[test]
    fn ranges() {
        assert!(satisfies("1.2.0", "1.0.0"));
        assert!(!satisfies("0.9.0", "1.0.0"));
        assert!(satisfies("1.0.0", "[1.0.0]"));
        assert!(!satisfies("1.0.1", "[1.0.0]"));
        assert!(satisfies("1.5.0", "[1.0.0, 2.0.0)"));
        assert!(!satisfies("2.0.0", "[1.0.0, 2.0.0)"));
        assert!(satisfies("2.0.0", "[1.0.0, 2.0.0]"));
        assert!(!satisfies("1.0.0", "(1.0.0, )"));
        assert!(satisfies("9.0.0", "[1.0.0, )"));
    }
}
