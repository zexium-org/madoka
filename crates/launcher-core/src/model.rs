use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Error, Step};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstanceId(Uuid);

impl InstanceId {
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::new_v4())
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl FromStr for InstanceId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Aviutl,
    Aviutl2,
    Ymm4,
    Neoutl,
    Freya,
    Macutl,
    Zerium,
    Svvm,
    Beutl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    #[default]
    Normal,
    Lite,
}

/// Distribution format of a build that ships in several. Only `Kind::Freya` on Linux has a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bundle {
    /// Compressed archive of the executable and its libraries.
    #[default]
    Archive,
    /// One self-contained executable file.
    AppImage,
}

const ADDON_LABEL: &str = "exedit";
/// Separator of the combined version text that earlier launcher versions stored in `app_version`.
const LEGACY_ADDON_SEPARATOR: &str = " / exedit ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRecord {
    pub id: String,
    pub version: String,
    pub source: String,
    pub files: Vec<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uninstall_steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceConfig {
    pub id: InstanceId,
    pub name: String,
    pub kind: Kind,
    #[serde(default)]
    pub edition: Edition,
    #[serde(default)]
    pub bundle: Bundle,
    pub app_version: String,
    /// Version of the plugin that sits beside the editor. `None` when the kind has no such plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addon_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, rename = "plugin")]
    pub plugins: Vec<PluginRecord>,
}

impl InstanceConfig {
    /// `app_version`, followed by the addon version when there is one.
    #[must_use]
    pub fn version_label(&self) -> String {
        self.addon_version.as_ref().map_or_else(
            || self.app_version.clone(),
            |addon| format!("{} / {ADDON_LABEL} {addon}", self.app_version),
        )
    }

    /// Splits the combined `app_version` of earlier launcher versions into both fields.
    pub(crate) fn normalize(&mut self) {
        if self.addon_version.is_some() {
            return;
        }
        let split = self
            .app_version
            .split_once(LEGACY_ADDON_SEPARATOR)
            .map(|(app, addon)| (app.to_owned(), addon.to_owned()));
        if let Some((app, addon)) = split {
            self.app_version = app;
            self.addon_version = Some(addon);
        }
    }

    /// # Errors
    ///
    /// Returns `Error::EmptyName` for a blank name, `Error::InvalidEdition` for `Edition::Lite`
    /// on a kind other than `Kind::Ymm4`, `Error::InvalidBundle` for `Bundle::AppImage`
    /// on a kind other than `Kind::Freya`, `Error::EmptyPluginId` for a blank plugin id,
    /// and `Error::UnsafePath` for a plugin file path that leaves the app directory.
    pub fn validate(&self) -> Result<(), Error> {
        if self.name.trim().is_empty() {
            return Err(Error::EmptyName);
        }
        if self.edition == Edition::Lite && self.kind != Kind::Ymm4 {
            return Err(Error::InvalidEdition {
                kind: self.kind,
                edition: self.edition,
            });
        }
        if self.bundle == Bundle::AppImage && self.kind != Kind::Freya {
            return Err(Error::InvalidBundle {
                kind: self.kind,
                bundle: self.bundle,
            });
        }
        for plugin in &self.plugins {
            if plugin.id.trim().is_empty() {
                return Err(Error::EmptyPluginId);
            }
            for file in &plugin.files {
                ensure_relative_path(file)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewInstance {
    pub name: String,
    pub kind: Kind,
    pub edition: Edition,
    pub bundle: Bundle,
    pub app_version: String,
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub dir: PathBuf,
    pub config: InstanceConfig,
}

impl Instance {
    pub const CONFIG_FILE: &'static str = "instance.toml";
    pub const APP_DIR: &'static str = "app";
    /// Per-instance `BEUTL_HOME`: settings, extensions and FFmpeg of a Beutl instance.
    pub const BEUTL_HOME_DIR: &'static str = "beutl-home";

    #[must_use]
    pub fn config_path(&self) -> PathBuf {
        self.dir.join(Self::CONFIG_FILE)
    }

    #[must_use]
    pub fn app_dir(&self) -> PathBuf {
        self.dir.join(Self::APP_DIR)
    }

    #[must_use]
    pub fn beutl_home(&self) -> PathBuf {
        self.dir.join(Self::BEUTL_HOME_DIR)
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        crate::runner::is_instance_running(self)
    }
}

/// Accepts only paths made of normal components, so that joining the path
/// onto an instance directory stays inside that directory.
pub fn ensure_relative_path(path: &str) -> Result<(), Error> {
    let normalized = path.replace('\\', "/");
    let all_normal = !normalized.is_empty()
        && Path::new(&normalized)
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    let has_drive_prefix = normalized.as_bytes().get(1) == Some(&b':');
    if all_normal && !has_drive_prefix {
        Ok(())
    } else {
        Err(Error::UnsafePath(path.to_owned()))
    }
}

pub fn ensure_single_component(name: &str) -> Result<(), Error> {
    ensure_relative_path(name)?;
    if name.contains(['/', '\\']) {
        return Err(Error::UnsafePath(name.to_owned()));
    }
    Ok(())
}
