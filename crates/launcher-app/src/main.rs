//! 入口。単一インスタンス判定、logging、Services の順に初期化する。

use std::process::ExitCode;

use launcher_app::ops::Services;
use launcher_app::{deeplink, logging, shell};
use launcher_core::default_root;
use tracing::{error, info};

fn main() -> ExitCode {
    let Some(root) = default_root() else {
        eprintln!("data directory is unavailable");
        return ExitCode::FAILURE;
    };
    let url = deeplink::url_from_args().unwrap_or_else(|| deeplink::FOCUS_URL.to_owned());
    if deeplink::try_send_to_running(&url) {
        info!("forwarded URL to running instance, exiting: {url}");
        return ExitCode::SUCCESS;
    }
    deeplink::init();
    let log = logging::init(&root);
    info!(
        version = env!("CARGO_PKG_VERSION"),
        root = %root.display(),
        log = %log.display(),
        "start"
    );
    let services = match Services::new(root) {
        Ok(services) => services,
        Err(error) => {
            error!(%error, "initialization failed");
            return ExitCode::FAILURE;
        }
    };
    match shell::run_shell(services) {
        Ok(()) => {
            info!("exit");
            ExitCode::SUCCESS
        }
        Err(error) => {
            error!(%error, "application failed");
            ExitCode::FAILURE
        }
    }
}
