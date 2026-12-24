use std::path::Path;
use std::process::{Command, Stdio};

use tracing::{info, warn};

use crate::Error;

const VERIFY_ARGS: [&str; 3] = ["--verify", "--deep", "--strict"];
/// `-s -` selects the ad-hoc identity.
const AD_HOC_ARGS: [&str; 4] = ["--force", "--deep", "-s", "-"];

/// Leaves `bundle` with a valid code signature.
/// A bundle that fails verification gets an ad-hoc signature, because Apple Silicon
/// kills unsigned code. The quarantine attribute is not touched: files that the launcher
/// extracts itself do not carry it.
///
/// # Errors
///
/// Returns `Error::Io` when `codesign` cannot start and `Error::CodeSignFailed`
/// when the ad-hoc signature fails.
pub fn ensure_signed(bundle: &Path) -> Result<(), Error> {
    if run(&VERIFY_ARGS, bundle)?.is_none() {
        info!(bundle = %bundle.display(), "signature valid");
        return Ok(());
    }
    warn!(bundle = %bundle.display(), "signature invalid, signing ad hoc");
    match run(&AD_HOC_ARGS, bundle)? {
        None => Ok(()),
        Some(message) => Err(Error::CodeSignFailed {
            bundle: bundle.to_owned(),
            message,
        }),
    }
}

/// `None` on success, else the trimmed stderr of `codesign`, so a failure
/// names its cause instead of only the bundle.
fn run(args: &[&str], bundle: &Path) -> Result<Option<String>, Error> {
    let output = Command::new("codesign")
        .args(args)
        .arg(bundle)
        .stdout(Stdio::null())
        .output()
        .map_err(|e| Error::io(bundle, e))?;
    Ok((!output.status.success())
        .then(|| String::from_utf8_lossy(&output.stderr).trim().to_owned()))
}
