//! Updates from GitHub Releases: checks the latest release, downloads its installer and runs it.
//! Only public GitHub endpoints are used; nothing about the user is sent.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING};
use windows::Foundation::Uri;
use windows::Storage::Streams::DataReader;
use windows::Web::Http::HttpClient;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// GitHub repository with the releases.
pub const REPO: &str = "Userbytecommits/Lyrica";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub size: u64,
}

pub enum Cmd {
    /// Check now (from the settings window).
    Check,
    /// Download and start the installer for this release.
    Install(Release),
}

pub enum Msg {
    /// Result of a check: Some = newer version available.
    Checked(Option<Release>),
    /// Something to show (downloading, error).
    Status(String),
    /// Installer downloaded and started: the app should quit now.
    Started,
}

fn client() -> Option<HttpClient> {
    let c = HttpClient::new().ok()?;
    if let Ok(h) = c.DefaultRequestHeaders() {
        let _ = h.UserAgent().and_then(|ua| ua.TryParseAdd(&HSTRING::from(format!("Lyrica-Updater/{VERSION}"))));
    }
    Some(c)
}

/// "1.10.2" > "1.9.0"; a leading "v" is ignored.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> { s.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).map(|p| p.parse().unwrap_or(0)).take(3).collect() };
    let (a, b) = (parse(candidate), parse(current));
    for i in 0..3 {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// Asks GitHub for the latest release. None = not reachable or no installer attached.
pub fn latest() -> Option<Release> {
    let c = client()?;
    let uri = Uri::CreateUri(&HSTRING::from(format!("https://api.github.com/repos/{REPO}/releases/latest"))).ok()?;
    let resp = c.GetAsync(&uri).ok()?.join().ok()?;
    if resp.StatusCode().ok()?.0 != 200 {
        return None;
    }
    let body = resp.Content().ok()?.ReadAsStringAsync().ok()?.join().ok()?.to_string();
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    let version = v.get("tag_name")?.as_str()?.trim_start_matches(['v', 'V']).to_string();
    let asset = v.get("assets")?.as_array()?.iter().find(|a| {
        a.get("name").and_then(|n| n.as_str()).map(|n| n.starts_with("Lyrica-Setup") && n.ends_with(".exe")).unwrap_or(false)
    })?;
    Some(Release {
        version,
        url: asset.get("browser_download_url")?.as_str()?.to_string(),
        size: asset.get("size")?.as_u64()?,
    })
}

/// Downloads the installer into the temp folder and checks its size against GitHub's.
fn download(r: &Release) -> Result<PathBuf, String> {
    let c = client().ok_or("Kein Internet")?;
    let uri = Uri::CreateUri(&HSTRING::from(r.url.as_str())).map_err(|e| e.to_string())?;
    let buf = c.GetBufferAsync(&uri).and_then(|op| op.join()).map_err(|e| format!("Download fehlgeschlagen: {e}"))?;
    let len = buf.Length().map_err(|e| e.to_string())? as usize;
    if len as u64 != r.size {
        return Err(format!("Download unvollständig ({len} von {} Bytes)", r.size));
    }
    let reader = DataReader::FromBuffer(&buf).map_err(|e| e.to_string())?;
    let mut bytes = vec![0u8; len];
    reader.ReadBytes(&mut bytes).map_err(|e| e.to_string())?;
    // Installers are PE files ("MZ").
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return Err("Download ist keine Installationsdatei".into());
    }
    let path = std::env::temp_dir().join(format!("Lyrica-Setup-{}.exe", r.version));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Background thread: checks shortly after start and then every 6 h (if enabled), plus on request.
pub fn run(rx: Receiver<Cmd>, tx: Sender<Msg>, auto: std::sync::Arc<std::sync::atomic::AtomicBool>, notify: impl Fn()) {
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
    let mut next_auto = Instant::now() + Duration::from_secs(20);
    loop {
        let wait = next_auto.saturating_duration_since(Instant::now());
        let cmd = match rx.recv_timeout(wait) {
            Ok(c) => Some(c),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return,
        };
        match cmd {
            None => {
                next_auto = Instant::now() + Duration::from_secs(6 * 3600);
                if !auto.load(std::sync::atomic::Ordering::Relaxed) {
                    continue;
                }
                let found = latest().filter(|r| is_newer(&r.version, VERSION));
                crate::log(&format!("update check: {}", found.as_ref().map(|r| r.version.as_str()).unwrap_or("current")));
                let _ = tx.send(Msg::Checked(found));
                notify();
            }
            Some(Cmd::Check) => {
                let _ = tx.send(Msg::Status("Suche …".into()));
                notify();
                match latest() {
                    Some(r) if is_newer(&r.version, VERSION) => {
                        let _ = tx.send(Msg::Checked(Some(r)));
                    }
                    Some(_) => {
                        let _ = tx.send(Msg::Checked(None));
                    }
                    None => {
                        let _ = tx.send(Msg::Status("GitHub nicht erreichbar".into()));
                    }
                }
                notify();
            }
            Some(Cmd::Install(r)) => {
                let _ = tx.send(Msg::Status(format!("Lade {} …", r.version)));
                notify();
                match download(&r) {
                    Ok(path) => {
                        crate::log(&format!("update: starting installer {}", path.display()));
                        unsafe {
                            ShellExecuteW(
                                None,
                                w!("open"),
                                &HSTRING::from(path.as_os_str()),
                                w!("/SILENT /SUPPRESSMSGBOXES /NORESTART"),
                                None,
                                SW_SHOWNORMAL,
                            );
                        }
                        let _ = tx.send(Msg::Started);
                    }
                    Err(e) => {
                        crate::log(&format!("update failed: {e}"));
                        let _ = tx.send(Msg::Status(e));
                    }
                }
                notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn versions() {
        assert!(is_newer("1.10.0", "1.9.3"));
        assert!(is_newer("v2.0.0", "1.99.0"));
        assert!(!is_newer("1.8.0", "1.8.0"));
        assert!(!is_newer("1.7.9", "1.8.0"));
    }
}
