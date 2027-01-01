#![expect(
    clippy::unwrap_used,
    reason = "test helpers outside #[test] functions may panic"
)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};

use launcher_providers::{Dns, ProviderError, SelfUpdater};

/// Serves one response on a loopback port and returns the base URL.
fn serve(status: u16, body: String) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 4096];
        let length = stream.read(&mut request).unwrap();
        write!(
            stream,
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        request.get(..length).map_or_else(String::new, |received| {
            String::from_utf8_lossy(received).into_owned()
        })
    });
    (base, server)
}

fn release(tag: &str) -> String {
    format!(
        r#"{{"tag_name":"{tag}","name":"{tag}","created_at":"2026-01-01T00:00:00Z","body":"","assets":[]}}"#
    )
}

fn updater(base: &str, current: &str) -> SelfUpdater {
    SelfUpdater::new("test", Dns::default(), None, current).with_api_base_url(base)
}

#[test]
fn check_returns_the_version_of_a_newer_release() {
    let (base, server) = serve(200, release("v0.2.0"));
    let found = updater(&base, "0.1.0").check().unwrap();
    assert_eq!(found.as_deref(), Some("0.2.0"));
    let request = server.join().unwrap();
    assert!(request.starts_with("GET /repos/zexium-org/madoka/releases/latest "));
}

#[test]
fn check_returns_none_for_the_running_version() {
    let (base, server) = serve(200, release("v0.1.0"));
    assert_eq!(updater(&base, "0.1.0").check().unwrap(), None);
    server.join().unwrap();
}

#[test]
fn check_returns_none_for_an_older_release() {
    let (base, server) = serve(200, release("v0.0.9"));
    assert_eq!(updater(&base, "0.1.0").check().unwrap(), None);
    server.join().unwrap();
}

#[test]
fn check_fails_on_an_error_status() {
    let (base, server) = serve(404, "{}".to_owned());
    let error = updater(&base, "0.1.0").check().unwrap_err();
    assert!(matches!(error, ProviderError::SelfUpdate(_)));
    server.join().unwrap();
}

/// Serves a `v0.2.0` release whose assets are `assets` (name, bytes), then
/// the asset downloads themselves. Returns the API base URL and the server
/// thread, which finishes after `requests` requests.
fn serve_release(assets: Vec<(String, Vec<u8>)>, requests: usize) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let assets_json = assets
        .iter()
        .map(|(name, _)| format!(r#"{{"name":"{name}","url":"{base}/assets/{name}"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let release = format!(
        r#"{{"tag_name":"v0.2.0","name":"v0.2.0","created_at":"2026-01-01T00:00:00Z","body":"","assets":[{assets_json}]}}"#
    );
    let server = thread::spawn(move || {
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let length = stream.read(&mut buffer).unwrap();
                assert!(length > 0, "request ended before its headers");
                request.extend_from_slice(&buffer[..length]);
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            let path = request.split_whitespace().nth(1).unwrap().to_owned();
            let body: &[u8] = if path.contains("/releases/tags/") {
                release.as_bytes()
            } else if let Some(name) = path.strip_prefix("/assets/") {
                &assets
                    .iter()
                    .find(|(asset, _)| asset == name)
                    .unwrap_or_else(|| panic!("unexpected asset request: {path}"))
                    .1
            } else {
                panic!("unexpected request: {path}");
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        }
    });
    (base, server)
}

fn no_progress() -> std::sync::Arc<dyn launcher_core::ProgressSink> {
    std::sync::Arc::new(launcher_core::NoProgress)
}

#[test]
fn update_replaces_the_appimage_file() {
    let dir = tempfile::tempdir().unwrap();
    let appimage = dir.path().join("Madoka.AppImage");
    std::fs::write(&appimage, b"old appimage").unwrap();
    // The portable archive comes first and carries the target token; the
    // AppImage asset must still be the one downloaded.
    let (base, server) = serve_release(
        vec![
            (
                "Madoka-launcher-v0.2.0-linux-x86_64.tar.gz".to_owned(),
                b"portable".to_vec(),
            ),
            (
                "Madoka-launcher-v0.2.0-linux.AppImage".to_owned(),
                b"new appimage".to_vec(),
            ),
        ],
        2,
    );
    updater(&base, "0.1.0")
        .with_appimage_path(appimage.clone())
        .update("0.2.0", &no_progress())
        .unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::read(&appimage).unwrap(), b"new appimage");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&appimage).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "the replaced AppImage stays executable");
    }
}

#[test]
fn update_replaces_the_whole_app_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Madoka Launcher.app");
    let macos = bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::create_dir_all(bundle.join("Contents/Resources")).unwrap();
    std::fs::write(macos.join("Madoka-Launcher"), b"old launcher").unwrap();
    std::fs::write(bundle.join("Contents/Resources/stale.txt"), b"stale").unwrap();

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, contents) in [
        (
            "Madoka Launcher.app/Contents/MacOS/Madoka-Launcher",
            &b"new launcher"[..],
        ),
        (
            "Madoka Launcher.app/Contents/MacOS/Madoka-Browser",
            &b"new browser"[..],
        ),
        ("Madoka Launcher.app/Contents/Info.plist", &b"new plist"[..]),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(contents).unwrap();
    }
    let archive = zip.finish().unwrap().into_inner();

    // The dmg comes first; only the zip carries a target token. The name
    // lists every target so the test also runs on non-macOS hosts.
    let (base, server) = serve_release(
        vec![
            (
                "Madoka-launcher-v0.2.0-macos-apple-silicon.dmg".to_owned(),
                b"dmg".to_vec(),
            ),
            (
                "Madoka-launcher-v0.2.0-linux-x86_64-macos-arm64-macos-x86_64-windows-x86_64.zip"
                    .to_owned(),
                archive,
            ),
        ],
        2,
    );
    updater(&base, "0.1.0")
        .with_bundle_path(bundle.clone())
        .update("0.2.0", &no_progress())
        .unwrap();
    server.join().unwrap();
    assert_eq!(
        std::fs::read(macos.join("Madoka-Launcher")).unwrap(),
        b"new launcher"
    );
    assert_eq!(
        std::fs::read(macos.join("Madoka-Browser")).unwrap(),
        b"new browser"
    );
    assert!(
        !bundle.join("Contents/Resources/stale.txt").exists(),
        "files absent from the new bundle do not survive the swap"
    );
}
