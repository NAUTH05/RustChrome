//! Opt-in, privacy-safe local diagnostics for WebView2 lifecycle failures.
//!
//! Event names are internal constants and records contain only IDs, numeric
//! statuses and timestamps. URLs, headers, cookies and page content are never
//! accepted by this module.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 512 * 1024;

pub static WRITE_FAILURES: AtomicU64 = AtomicU64::new(0);

fn path() -> Option<PathBuf> {
    std::env::var_os("RUSTCHROME_DIAGNOSTICS_LOG").map(PathBuf::from)
}

pub fn event(name: &str, tab_id: Option<u64>, code: Option<i32>, secondary: Option<i32>) {
    let Some(path) = path() else {
        return;
    };
    let record = record(name, tab_id, code, secondary);
    if write_record(&path, &(serde_json::to_vec(&record).unwrap_or_default())).is_err() {
        WRITE_FAILURES.fetch_add(1, Ordering::Relaxed);
    }
}

fn record(
    name: &str,
    tab_id: Option<u64>,
    code: Option<i32>,
    secondary: Option<i32>,
) -> serde_json::Value {
    serde_json::json!({
        "timestamp_unix_s": SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        "event": name,
        "tab_id": tab_id,
        "code": code,
        "secondary": secondary,
    })
}

fn write_record(path: &Path, record: &[u8]) -> std::io::Result<()> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= MAX_BYTES) {
        let archive = path.with_extension("previous.log");
        let _ = std::fs::remove_file(&archive);
        std::fs::rename(path, archive)?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(record)?;
    file.write_all(b"\n")
}

#[cfg(test)]
mod tests {
    use super::{record, write_record};

    #[test]
    fn diagnostic_records_are_json_lines() {
        let path =
            std::env::temp_dir().join(format!("rustchrome-diagnostics-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        write_record(&path, br#"{"event":"controller_created","tab_id":7}"#).unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(body.trim()).is_ok());
        assert!(body.ends_with('\n'));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn diagnostic_schema_has_no_browsing_data_fields() {
        let value = record("navigation_completed", Some(7), Some(12), None);
        let object = value.as_object().unwrap();
        assert_eq!(object.len(), 5);
        for key in ["url", "headers", "cookies", "body", "title"] {
            assert!(!object.contains_key(key));
        }
    }
}
