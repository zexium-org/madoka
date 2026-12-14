use std::fs;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Error;

const CONFIG_FILE: &str = "config.toml";
const TEMP_EXTENSION: &str = "toml.tmp";

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_token: Option<String>,
    /// Name of an `iced::Theme`, as printed by its `Display` implementation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Custom primary theme color in `#RRGGBB` format. `None` selects the default Trust Blue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_color: Option<String>,
    /// Family name of the UI font. `None` selects the iced default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Selected locale code (e.g. "ja", "en", "ko", "zh-CN", "zh-TW").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// DNS servers of the launcher requests. Empty selects the built-in default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<IpAddr>,
    /// The dialog of installed deprecated packages stays closed after the user chose so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_deprecated_notice: bool,
}

impl Config {
    /// Returns the default value when `<root>/config.toml` does not exist.
    ///
    /// # Errors
    ///
    /// Returns `Error::Io` when the file exists and cannot be read,
    /// and `Error::Parse` when its content is not a valid `Config`.
    pub fn load(root: &Path) -> Result<Self, Error> {
        let path = root.join(CONFIG_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(Error::io(&path, e)),
        };
        toml::from_str(&text).map_err(|source| Error::Parse { path, source })
    }

    /// Writes `<root>/config.toml` through a temporary file.
    ///
    /// # Errors
    ///
    /// Returns `Error::Serialize` when the value cannot be encoded,
    /// and `Error::Io` when the directory, the temporary file, or the rename fails.
    pub fn save(&self, root: &Path) -> Result<(), Error> {
        let text = toml::to_string_pretty(self)?;
        fs::create_dir_all(root).map_err(|e| Error::io(root, e))?;
        let path = root.join(CONFIG_FILE);
        let temp = path.with_extension(TEMP_EXTENSION);
        fs::write(&temp, text).map_err(|e| Error::io(&temp, e))?;
        fs::rename(&temp, &path).map_err(|e| Error::io(&path, e))
    }
}
