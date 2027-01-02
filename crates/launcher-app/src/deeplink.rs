//! Deep link (`madoka://`) URL parsing and IPC-based single-instance enforcement.
//!
//! Supported URI formats:
//! - `madoka://package/<id>`           → navigate to the package detail view
//! - `madoka://package/<id>?install=true` → auto-install the package
//! - `madoka://updates`                → jump to the update screen
//! - Legacy `aviutl2-catalog://` is also accepted for compatibility.

use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, OnceLock};

use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, ListenerOptions, Name, NameType, Stream, prelude::*,
};
use launcher_core::InstanceId;
use tracing::{debug, info, warn};

/// Name of the local socket. One launcher process owns it.
/// A named pipe on Windows, an abstract socket on Linux,
/// and a socket file in the temporary directory where namespaced names are unsupported (macOS).
const IPC_NAME: &str = "madoka-launcher.ipc";

fn ipc_socket_path(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(label)
}

fn ipc_name(label: &'static str) -> std::io::Result<Name<'static>> {
    if GenericNamespaced::is_supported() {
        label.to_ns_name::<GenericNamespaced>()
    } else {
        ipc_socket_path(label).to_fs_name::<GenericFilePath>()
    }
}

static IPC_RX: Mutex<Option<std::sync::mpsc::Receiver<String>>> = Mutex::new(None);

/// URL 受信時に UI を起こすコールバック。殻が起動時に1回だけ登録する。
/// 周期 poll で起こす代わりに、受信した瞬間だけ再描画させる。
static WAKE: OnceLock<Arc<dyn Fn() + Send + Sync>> = OnceLock::new();

/// 受信時の wake を登録する。2回目以降は無視する。
pub fn set_wake_callback(wake: Arc<dyn Fn() + Send + Sync>) {
    let _ = WAKE.set(wake);
}

fn wake_ui() {
    if let Some(wake) = WAKE.get() {
        wake();
    }
}

/// Initializes the IPC listener and registers the URL scheme with the OS.
pub fn init() {
    register_url_scheme();
    if let (Some(rx), Ok(mut lock)) = (start_ipc_listener(), IPC_RX.lock()) {
        *lock = Some(rx);
    }
    #[cfg(target_os = "macos")]
    {
        if !launcher_macos::install_url_handler(forward_to_listener) {
            warn!("URL handler of macOS is unavailable");
        }
    }
}

/// macOS hands URLs to the running process as Apple Events. They take the path of every
/// other URL: through the local socket of this process into `poll_incoming`.
#[cfg(target_os = "macos")]
fn forward_to_listener(url: &str) {
    try_send_to_running(url);
}

/// Checks if a deep link URL has been received via IPC.
pub fn poll_incoming() -> Option<String> {
    let Ok(lock) = IPC_RX.lock() else {
        return None;
    };
    let rx = lock.as_ref()?;
    rx.try_recv().ok()
}

/// A deep link action parsed from a `madoka://` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkAction {
    /// Open the detail view for a specific package.
    ViewPackage(String),
    /// Install a specific package into the active instance.
    InstallPackage(String),
    /// Show the plugin updates of the instance.
    ShowUpdates,
    /// Only bring the running launcher to the front.
    Focus,
}

/// URL that a second process sends when it has no URL of its own.
pub const FOCUS_URL: &str = "madoka://focus";

/// Parse a `madoka://` or `aviutl2-catalog://` URL into an action.
///
/// Returns `None` if the URL does not match any recognized pattern.
#[cfg(test)]
fn parse(url: &str) -> Option<DeepLinkAction> {
    parse_targeted(url).map(|(_, action)| action)
}

fn decode(segment: &str) -> String {
    percent_encoding::percent_decode_str(segment)
        .decode_utf8_lossy()
        .into_owned()
}

/// Like [`parse`], and returns the instance that the route names.
/// Routes: `package/<id>`, `updates`, `focus`, and `instance/<instance id>/` before the first two.
pub fn parse_targeted(url: &str) -> Option<(Option<InstanceId>, DeepLinkAction)> {
    let stripped = url
        .strip_prefix("madoka://")
        .or_else(|| url.strip_prefix("aviutl2-catalog://"))?;

    let (path, query) = match stripped.split_once('?') {
        Some((p, q)) => (p, q),
        None => (stripped, ""),
    };
    let mut path = path.trim_matches('/');

    let mut instance = None;
    if let Some(rest) = path.strip_prefix("instance/") {
        let (name, rest) = rest.split_once('/').unwrap_or((rest, ""));
        instance = Some(decode(name).parse::<InstanceId>().ok()?);
        path = rest.trim_matches('/');
    }

    if path == "updates" {
        return Some((instance, DeepLinkAction::ShowUpdates));
    }
    if path == "focus" || (path.is_empty() && instance.is_some()) {
        return Some((instance, DeepLinkAction::Focus));
    }

    if let Some(id) = path.strip_prefix("package/") {
        let id = decode(id.trim_matches('/'));
        if id.is_empty() {
            return None;
        }
        let auto_install = query
            .split('&')
            .any(|param| param == "install=true" || param == "install=1");
        return Some((
            instance,
            if auto_install {
                DeepLinkAction::InstallPackage(id)
            } else {
                DeepLinkAction::ViewPackage(id)
            },
        ));
    }

    None
}

/// Sends `url` to the running launcher process.
/// Returns `true` when the message was delivered and the running process handles it.
pub fn try_send_to_running(url: &str) -> bool {
    try_send_at(IPC_NAME, url)
}

fn try_send_at(label: &'static str, url: &str) -> bool {
    let Ok(name) = ipc_name(label) else {
        warn!("local socket name is unsupported");
        return false;
    };
    let mut stream = match Stream::connect(name) {
        Ok(stream) => stream,
        Err(err) => {
            debug!("no running instance: {err}");
            return false;
        }
    };
    let delivered = stream
        .write_all(format!("{url}\n").as_bytes())
        .and_then(|()| stream.flush());
    match delivered {
        Ok(()) => {
            info!("sent deep link to running instance: {url}");
            true
        }
        Err(err) => {
            warn!("failed to write to IPC socket: {err}");
            false
        }
    }
}

/// Starts the IPC server that listens for deep link URLs sent by new processes.
/// Returns `None` when another process owns the socket or the OS rejects the name.
pub fn start_ipc_listener() -> Option<std::sync::mpsc::Receiver<String>> {
    start_listener_at(IPC_NAME)
}

fn start_listener_at(label: &'static str) -> Option<std::sync::mpsc::Receiver<String>> {
    let name = ipc_name(label)
        .inspect_err(|err| warn!("invalid IPC name: {err}"))
        .ok()?;
    if !GenericNamespaced::is_supported() && Stream::connect(name.clone()).is_err() {
        // No process listens on the socket file: it is left over from a crashed process.
        let _ = std::fs::remove_file(ipc_socket_path(label));
    }
    let listener = ListenerOptions::new()
        .name(name)
        .create_sync()
        .inspect_err(|err| warn!("failed to create IPC listener: {err}"))
        .ok()?;
    info!("IPC listener started");

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            match connection {
                Ok(stream) => {
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        let trimmed = line.trim().to_owned();
                        if trimmed.is_empty() {
                            continue;
                        }
                        info!("IPC received: {trimmed}");
                        if tx.send(trimmed).is_err() {
                            return;
                        }
                        wake_ui();
                    }
                }
                Err(err) => warn!("IPC accept error: {err}"),
            }
        }
    });
    Some(rx)
}

/// Extracts a `madoka://` or `aviutl2-catalog://` URL from CLI arguments.
pub fn url_from_args() -> Option<String> {
    std::env::args()
        .skip(1)
        .find(|arg| arg.starts_with("madoka://") || arg.starts_with("aviutl2-catalog://"))
}

/// Registers the `madoka://` URL scheme handler with the OS.
///
/// - **Linux**: Creates/updates a `.desktop` file in `~/.local/share/applications/`.
/// - **Windows**: Registers `HKCU\Software\Classes\madoka` with URL Protocol.
/// - **macOS**: Does nothing. `CFBundleURLTypes` of `Info.plist` registers the schemes.
pub fn register_url_scheme() {
    #[cfg(target_os = "linux")]
    {
        if let Ok(exe) = std::env::current_exe() {
            let data_dir = std::env::var_os("XDG_DATA_HOME")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME")
                        .map(|home| std::path::PathBuf::from(home).join(".local").join("share"))
                })
                .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
            let app_dir = data_dir.join("applications");
            let _ = std::fs::create_dir_all(&app_dir);
            let desktop_path = app_dir.join("madoka-launcher.desktop");
            let content = format!(
                "[Desktop Entry]\n\
                 Type=Application\n\
                 Name=Madoka Launcher\n\
                 Exec={} %u\n\
                 Terminal=false\n\
                 MimeType=x-scheme-handler/madoka;x-scheme-handler/aviutl2-catalog;\n\
                 NoDisplay=true\n",
                exe.display()
            );
            if std::fs::read_to_string(&desktop_path).is_ok_and(|current| current == content) {
                return;
            }
            match std::fs::write(&desktop_path, content) {
                Ok(()) => info!(
                    "registered URL scheme handler at {}",
                    desktop_path.display()
                ),
                Err(err) => warn!("failed to register URL scheme: {err}"),
            }
            // Attempt to run xdg-mime to set the default handler
            let _ = std::process::Command::new("xdg-mime")
                .args([
                    "default",
                    "madoka-launcher.desktop",
                    "x-scheme-handler/madoka",
                ])
                .status();
            let _ = std::process::Command::new("xdg-mime")
                .args([
                    "default",
                    "madoka-launcher.desktop",
                    "x-scheme-handler/aviutl2-catalog",
                ])
                .status();
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            let exe_str = exe.to_string_lossy().into_owned();
            // Register madoka:// protocol
            let _ = register_windows_protocol("madoka", &exe_str);
            let _ = register_windows_protocol("aviutl2-catalog", &exe_str);
        }
    }
}

#[cfg(target_os = "windows")]
fn reg(args: &[&str]) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

/// Registers `protocol` with reg.exe, unless its open command already names `exe_path`.
#[cfg(target_os = "windows")]
fn register_windows_protocol(protocol: &str, exe_path: &str) -> std::io::Result<()> {
    let key = format!(r"HKCU\Software\Classes\{protocol}");
    let cmd_key = format!(r"{key}\shell\open\command");
    let command = format!(r#""{exe_path}" "%1""#);
    let registered = reg(&["query", &cmd_key, "/ve"])?;
    if registered.status.success() && String::from_utf8_lossy(&registered.stdout).contains(&command)
    {
        return Ok(());
    }
    reg(&[
        "add",
        &key,
        "/ve",
        "/d",
        &format!("URL:{protocol} Protocol"),
        "/f",
    ])?;
    reg(&["add", &key, "/v", "URL Protocol", "/d", "", "/f"])?;
    reg(&["add", &cmd_key, "/ve", "/d", &command, "/f"])?;
    info!("registered Windows URL protocol: {protocol}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn listener_receives_the_url_that_a_second_process_sends() {
        const LABEL: &str = "madoka-launcher-test-roundtrip.ipc";
        let rx = start_listener_at(LABEL).expect("listener starts");
        assert!(try_send_at(LABEL, "madoka://package/a?install=true"));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).as_deref(),
            Ok("madoka://package/a?install=true")
        );
    }

    #[test]
    fn send_without_a_listener_is_not_delivered() {
        assert!(!try_send_at(
            "madoka-launcher-test-absent.ipc",
            "madoka://updates"
        ));
    }

    #[test]
    fn parse_view_package() {
        assert_eq!(
            parse("madoka://package/rigaya.x264guiEx"),
            Some(DeepLinkAction::ViewPackage("rigaya.x264guiEx".to_owned()))
        );
    }

    #[test]
    fn parse_install_package() {
        assert_eq!(
            parse("madoka://package/rigaya.x264guiEx?install=true"),
            Some(DeepLinkAction::InstallPackage(
                "rigaya.x264guiEx".to_owned()
            ))
        );
    }

    #[test]
    fn parse_updates() {
        assert_eq!(parse("madoka://updates"), Some(DeepLinkAction::ShowUpdates));
    }

    #[test]
    fn parse_legacy_scheme() {
        assert_eq!(
            parse("aviutl2-catalog://package/test.plugin"),
            Some(DeepLinkAction::ViewPackage("test.plugin".to_owned()))
        );
    }

    #[test]
    fn parse_decodes_percent_escapes() {
        assert_eq!(
            parse("madoka://package/a%2Eb%20c"),
            Some(DeepLinkAction::ViewPackage("a.b c".to_owned()))
        );
    }

    #[test]
    fn parse_instance_route() {
        let id = InstanceId::generate();
        let url = format!("madoka://instance/{id}/package/x?install=1");
        assert_eq!(
            parse_targeted(&url),
            Some((Some(id), DeepLinkAction::InstallPackage("x".to_owned())))
        );
        assert_eq!(
            parse_targeted(&format!("madoka://instance/{id}/updates")),
            Some((Some(id), DeepLinkAction::ShowUpdates))
        );
        assert_eq!(parse_targeted("madoka://instance/nope/updates"), None);
    }

    #[test]
    fn parse_focus() {
        assert_eq!(parse(FOCUS_URL), Some(DeepLinkAction::Focus));
    }

    #[test]
    fn parse_invalid() {
        assert_eq!(parse("https://example.com"), None);
        assert_eq!(parse("madoka://"), None);
        assert_eq!(parse("madoka://unknown/path"), None);
    }
}

#[cfg(test)]
mod install_route {
    use super::*;

    #[test]
    fn install_link_with_instance_routes_to_install_action() {
        let id = InstanceId::generate();
        for scheme in ["madoka", "aviutl2-catalog"] {
            let url = format!("{scheme}://instance/{id}/package/a.b%2Fc?install=true");
            assert_eq!(
                parse_targeted(&url),
                Some((Some(id), DeepLinkAction::InstallPackage("a.b/c".to_owned())))
            );
        }
        // Without the flag the link only opens the detail view.
        assert_eq!(
            parse_targeted("madoka://package/x?install=false"),
            Some((None, DeepLinkAction::ViewPackage("x".to_owned())))
        );
        assert_eq!(parse_targeted("madoka://package/"), None);
    }
}
