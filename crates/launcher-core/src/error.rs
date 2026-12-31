use std::path::PathBuf;

use crate::{Bundle, Edition, Host, InstanceId, Kind};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parse error at {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("serialize error: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("instance {0} not found")]
    NotFound(InstanceId),
    #[error("kind {kind:?} is unsupported on {host:?}")]
    UnsupportedKind { kind: Kind, host: Host },
    #[error("edition {edition:?} is invalid for kind {kind:?}")]
    InvalidEdition { kind: Kind, edition: Edition },
    #[error("bundle {bundle:?} is invalid for kind {kind:?}")]
    InvalidBundle { kind: Kind, bundle: Bundle },
    #[error("instance name is empty")]
    EmptyName,
    #[error("plugin id is empty")]
    EmptyPluginId,
    #[error("{0} data directory is unavailable")]
    DataDirUnavailable(&'static str),
    #[error("unsafe relative path: {0}")]
    UnsafePath(String),
    #[error("host not allowed: {0}")]
    HostNotAllowed(String),
    #[error("hash mismatch for {name}: expected {expected}, actual {actual}")]
    HashMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error("download from {0} requires a hash")]
    HashRequired(String),
    #[error("{0} exists already")]
    AlreadyExists(PathBuf),
    #[error("{0} contains or lies inside the instances directory")]
    OverlappingSource(PathBuf),
    #[error("archive has no entry for {0}")]
    EntryNotFound(String),
    #[error("archive has several entries for {0}")]
    EntryAmbiguous(String),
    #[error("fetch failed for {url}: {message}")]
    Fetch { url: String, message: String },
    #[error("zip error at {path}: {message}")]
    Zip { path: PathBuf, message: String },
    #[error("tar error at {path}: {message}")]
    Tar { path: PathBuf, message: String },
    #[error("symlink entry in archive: {0}")]
    SymlinkEntry(String),
    #[error("code signing failed for {bundle}: {message}")]
    CodeSignFailed { bundle: PathBuf, message: String },
    #[error("plugin {0} is not installed")]
    PluginNotFound(String),
    #[error("plugin installation is unsupported for kind {0:?}")]
    PluginUnsupported(Kind),
    #[error("directory id {dir} differs from file id {file}")]
    IdMismatch { dir: InstanceId, file: InstanceId },
    #[error("archive contains no files")]
    EmptyArchive,
    #[error("archive has no plugin.toml at its root")]
    MissingPluginManifest,
    #[error("plugin dependency cycle: {0}")]
    DependencyCycle(String),
    #[error("plugin dependency {0} is not in the catalog")]
    DependencyNotFound(String),
    #[error("executable of {kind:?} not found under {dir}")]
    ExecutableNotFound { kind: Kind, dir: PathBuf },
    #[error("{exe} exited with {status}\n{log}")]
    LaunchFailed {
        exe: PathBuf,
        status: String,
        log: String,
    },
    #[error("the app requires macOS {required} or later")]
    MinOsUnsupported { required: String },
    #[error("invalid package: {0}")]
    InvalidPackage(String),
    #[error("installer {path} failed: {message}")]
    InstallerFailed { path: PathBuf, message: String },
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn tar(path: impl Into<PathBuf>, source: impl std::fmt::Display) -> Self {
        Self::Tar {
            path: path.into(),
            message: source.to_string(),
        }
    }

    pub(crate) fn zip(path: impl Into<PathBuf>, source: impl std::fmt::Display) -> Self {
        Self::Zip {
            path: path.into(),
            message: source.to_string(),
        }
    }
}
