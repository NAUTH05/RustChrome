//! Download handling.
//!
//! Safety rules: the destination is always inside the Downloads folder, the
//! file name is sanitised against traversal and Windows reserved names, and an
//! existing file is never overwritten — a free `name (n).ext` is chosen instead.

use std::path::{Path, PathBuf};

use rc_core::store::sanitize_filename;
use serde::{Deserialize, Serialize};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub state: String,
    pub received: i64,
    pub total: i64,
    pub speed_bps: i64,
    pub eta: String,
    pub interrupt_reason: String,
    pub can_resume: bool,
    #[serde(skip)]
    pub last_sample_ms: i64,
}

pub fn downloads_dir() -> PathBuf {
    let prefs = rc_core::store::Prefs::load();
    let custom = PathBuf::from(prefs.download_dir.trim());
    let d = if !prefs.download_dir.trim().is_empty() && custom.is_absolute() {
        custom
    } else {
        rc_core::downloads_dir()
    };
    let _ = std::fs::create_dir_all(&d);
    d
}

/// A path inside `dir` that does not collide with an existing file.
pub fn unique_path(dir: &Path, suggested: &str) -> PathBuf {
    let safe = sanitize_filename(suggested);
    let candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(&safe);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".to_string());
    let ext = p
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for n in 1..10_000 {
        let c = dir.join(format!("{stem} ({n}){ext}"));
        if !c.exists() {
            return c;
        }
    }
    dir.join(format!("{stem}-{}{ext}", std::process::id()))
}

/// Best-effort file name from a download's URL.
pub fn suggested_name(args: &ICoreWebView2DownloadStartingEventArgs, uri: &str) -> String {
    // Content-Disposition carries the real name when there is one.
    if let Some(op) = unsafe { args.DownloadOperation().ok() } {
        let mut cd = windows::core::PWSTR::null();
        if unsafe { op.ContentDisposition(&mut cd) }.is_ok() {
            let v = unsafe { crate::webview::take(cd) };
            if let Some(name) = v.split(';').find_map(|part| {
                let part = part.trim();
                let lower = part.to_ascii_lowercase();
                lower
                    .strip_prefix("filename=")
                    .map(|_| part["filename=".len()..].trim_matches('"').to_string())
            }) {
                if !name.is_empty() {
                    return sanitize_filename(&name);
                }
            }
        }
    }
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    let last = path.rsplit('/').next().unwrap_or("");
    let decoded = percent_decode(last);
    if decoded.is_empty() || decoded == "/" {
        "download".to_string()
    } else {
        sanitize_filename(&decoded)
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn map_state(state: COREWEBVIEW2_DOWNLOAD_STATE) -> &'static str {
    match state {
        COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS => "progressing",
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => "interrupted",
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => "completed",
        _ => "unknown",
    }
}

pub fn interrupt_reason(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> &'static str {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE => "",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => "File access denied",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY => "Blocked by policy",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "Not enough disk space",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS => "Blocked as unsafe",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED => "Network disconnected",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED => "Network failed",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT => "Network timeout",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM => {
            "Server certificate problem"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => "Server refused the request",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED => "Canceled",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED => "Paused",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN => "Browser closed",
        _ => "Download interrupted",
    }
}

pub fn history_path() -> PathBuf {
    rc_core::data_dir().join("downloads.json")
}

pub fn load_history() -> Vec<Item> {
    let mut history: Vec<Item> = std::fs::read_to_string(history_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    for item in &mut history {
        item.can_resume = false;
        item.last_sample_ms = 0;
        item.speed_bps = 0;
    }
    history
}

pub fn save_history(items: &[Item]) -> Result<(), String> {
    let completed: Vec<Item> = items
        .iter()
        .filter(|item| item.state == "completed" || item.state == "interrupted")
        .take(200)
        .cloned()
        .collect();
    let encoded = serde_json::to_string_pretty(&completed)
        .map_err(|error| format!("encode downloads: {error}"))?;
    let tmp = history_path().with_extension("tmp");
    std::fs::write(&tmp, encoded).map_err(|error| format!("write downloads: {error}"))?;
    std::fs::rename(&tmp, history_path()).map_err(|error| format!("save downloads: {error}"))
}

/// Reveal a downloaded file: opens its containing folder in Explorer.
pub fn reveal(path: &str) {
    if let Some(dir) = Path::new(path).parent() {
        open_dir(dir);
    }
}

/// Open a folder in Explorer. Uses `explorer.exe` rather than ShellExecute so
/// there is no COM/OLE dependency and the failure mode is a silent no-op.
pub fn open_dir(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
}

pub fn open_file(path: &str) -> Result<(), String> {
    if is_dangerous_path(path) {
        return Err(
            "For safety, executable downloads must be reviewed in their folder before opening"
                .into(),
        );
    }
    let file = HSTRING::from(path);
    let handle = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &file,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if handle.0 as isize <= 32 {
        Err(format!("Open file failed ({})", handle.0 as isize))
    } else {
        Ok(())
    }
}

pub fn is_dangerous_path(path: &str) -> bool {
    const SAFE: &[&str] = &[
        "txt", "log", "csv", "tsv", "json", "xml", "html", "htm", "pdf", "rtf", "doc", "docx",
        "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "png", "jpg", "jpeg", "gif", "webp",
        "bmp", "tif", "tiff", "heic", "mp3", "m4a", "wav", "flac", "aac", "ogg", "mp4", "m4v",
        "mov", "avi", "mkv", "webm", "zip", "7z", "rar", "tar", "gz", "bz2", "xz", "iso",
    ];
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_none_or(|extension| !SAFE.contains(&extension.to_ascii_lowercase().as_str()))
}

pub fn should_keep_operation(state: &str, can_resume: bool) -> bool {
    can_resume && state == "interrupted"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_path_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!("rc-dl-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let first = unique_path(&dir, "file.zip");
        assert_eq!(first.file_name().unwrap(), "file.zip");
        std::fs::write(&first, b"x").unwrap();
        let second = unique_path(&dir, "file.zip");
        assert_eq!(second.file_name().unwrap(), "file (1).zip");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn traversal_is_neutralised() {
        let dir = std::env::temp_dir();
        let p = unique_path(&dir, "../../evil.exe");
        // The file must land directly in `dir` and be a single path component:
        // dots may survive inside the name, separators must not.
        assert_eq!(p.parent().unwrap(), dir);
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        assert!(!name.contains('/') && !name.contains('\\'), "name = {name}");
        assert_ne!(name, "..");
        assert_ne!(name, ".");
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b.zip"), "a b.zip");
        assert_eq!(percent_decode("plain.txt"), "plain.txt");
    }

    #[test]
    fn download_interrupt_reasons_are_user_facing() {
        assert_eq!(
            interrupt_reason(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED),
            "Paused"
        );
        assert_eq!(
            interrupt_reason(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT),
            "Network timeout"
        );
    }

    #[test]
    fn dangerous_download_types_are_not_opened() {
        assert!(is_dangerous_path("invoice.pdf.exe"));
        assert!(is_dangerous_path("script.PS1"));
        assert!(is_dangerous_path("control.cpl"));
        assert!(is_dangerous_path("console.msc"));
        assert!(is_dangerous_path("shell.scf"));
        assert!(is_dangerous_path("unknown.custom"));
        assert!(!is_dangerous_path("invoice.pdf"));
        assert!(!is_dangerous_path("archive.zip"));
        assert!(should_keep_operation("interrupted", true));
        assert!(!should_keep_operation("interrupted", false));
        assert!(open_file("invoice\u{202e}gpj.exe").is_err());
    }
}
