//! On-disk stores: preferences, bookmarks and userscripts.
//!
//! Every write is atomic (temp file + rename) and every load falls back to
//! defaults instead of failing, so a corrupt JSON file can never stop the
//! browser from starting. This also fixes the Linux shell's old habit of
//! rewriting `prefs.json` with only the keys it happened to know about.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::{data_dir, SEARCH_ENGINES};

fn write_atomic(path: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

// ---------------------------------------------------------------- preferences

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// Theme id from `themes::THEMES` (e.g. "light", "dark", "nord"). Any
    /// unknown value is repaired to the default on load.
    pub theme: String,
    /// Invert page colours with a filter (opt-in, off by default).
    pub force_dark: bool,
    /// Pin the fingerprint: UA override, WebGL/WebRTC shims, injected script.
    pub antifp: bool,
    /// Strict mode: WebGL contexts denied and WebRTC removed entirely, at the
    /// cost of breaking some sites. Off = coerce instead of remove.
    pub strict: bool,
    /// Keep cookies/cache on disk between launches. Off = InPrivate tabs
    /// (Private Session), on = Standard Session.
    pub keep_session: bool,
    /// Reopen the tabs from the previous run when it ended in a crash.
    pub restore_session: bool,
    /// User-defined search engines, in addition to the built-in list.
    pub engines: Vec<crate::features::CustomEngine>,
    pub show_bookmarks: bool,
    /// Search engine id from `SEARCH_ENGINES`.
    pub engine: String,
    pub find_case: bool,
    pub zoom: f64,
    /// Clear the web data store when the window closes (Private Session).
    /// Always the inverse of `keep_session`; see [`Prefs::clears_data_on_exit`].
    pub autoclear: bool,
    /// The in-browser first-run setup page has been shown.
    pub setup_seen: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: "light".to_string(),
            force_dark: false,
            antifp: true,
            strict: false,
            keep_session: false,
            restore_session: true,
            engines: Vec::new(),
            show_bookmarks: true,
            // Same default as the GTK build (HOME + search are Google).
            engine: "google".to_string(),
            find_case: false,
            zoom: 1.0,
            autoclear: true,
            setup_seen: false,
        }
    }
}

impl Prefs {
    pub fn path() -> PathBuf {
        data_dir().join("prefs.json")
    }

    /// True when no preferences file exists yet — the first-run setup page is
    /// shown once, then normal startup proceeds.
    pub fn first_run() -> bool {
        !Self::load().setup_seen
    }

    /// Remember that the quick-start page was displayed.
    pub fn mark_setup_seen() {
        let mut p = Self::load();
        if !p.setup_seen {
            p.setup_seen = true;
            let _ = p.save();
        }
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .map(|s| Self::from_json(&s))
            .unwrap_or_default()
    }

    /// Parse and repair a stored preferences file.
    pub fn from_json(s: &str) -> Self {
        let mut p: Prefs = serde_json::from_str(s).unwrap_or_default();
        // Older files could hold contradicting values; the session mode wins.
        p.autoclear = !p.keep_session;
        if !SEARCH_ENGINES.iter().any(|e| e.0 == p.engine) {
            p.engine = SEARCH_ENGINES[0].0.to_string();
        }
        if !crate::themes::known(&p.theme) {
            p.theme = crate::themes::DEFAULT_ID.to_string();
        }
        p.zoom = p.zoom.clamp(0.25, 5.0);
        p
    }

    pub fn save(&self) -> std::io::Result<()> {
        let s = serde_json::to_string_pretty(self)?;
        write_atomic(&Self::path(), s.as_bytes())
    }

    /// Resolve a search template, honouring custom engines.
    pub fn template_for(&self, id: &str) -> String {
        crate::features::resolve_template(id, &self.engines)
    }

    /// Whether the active theme is a dark theme. Resolves through the theme
    /// registry; always well-defined even if `theme` were somehow unknown.
    pub fn is_dark(&self) -> bool {
        crate::themes::resolve(&self.theme).is_dark
    }

    /// The active theme's palette. Well-defined for any `theme` value because
    /// the registry falls back to the default for unknown ids.
    pub fn palette(&self) -> crate::themes::Palette {
        crate::themes::resolve(&self.theme).palette
    }

    /// Whether browsing data (cookies, site storage, cache) must be wiped when
    /// the browser exits. Only a Private Session does that.
    pub fn clears_data_on_exit(&self) -> bool {
        !self.keep_session
    }

    fn set_keep_session(&mut self, keep: bool) {
        self.keep_session = keep;
        self.autoclear = !keep;
    }

    /// Read one setting by the name the UI uses. `None` means "no such key",
    /// so a typo cannot silently read as `false`.
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        Some(match key {
            "force_dark" => self.force_dark,
            "antifp" => self.antifp,
            "strict" => self.strict,
            "keep_session" => self.keep_session,
            "restore_session" => self.restore_session,
            "show_bookmarks" => self.show_bookmarks,
            "find_case" => self.find_case,
            "autoclear" => self.autoclear,
            "theme" => self.is_dark(),
            _ => return None,
        })
    }

    /// Numeric counterpart of [`Prefs::get_bool`].
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        match key {
            "zoom" => Some(self.zoom),
            _ => None,
        }
    }

    /// Apply one setting coming from the UI. Unknown keys are ignored.
    pub fn set_json(&mut self, key: &str, value: &serde_json::Value) -> bool {
        let mut changed = true;
        match key {
            "theme" => {
                self.theme = match value.as_str() {
                    Some(id) if crate::themes::known(id) => id.to_string(),
                    _ => crate::themes::DEFAULT_ID.to_string(),
                }
            }
            "force_dark" => self.force_dark = value.as_bool().unwrap_or(self.force_dark),
            "antifp" => self.antifp = value.as_bool().unwrap_or(self.antifp),
            "strict" => self.strict = value.as_bool().unwrap_or(self.strict),
            "keep_session" => self.set_keep_session(value.as_bool().unwrap_or(self.keep_session)),
            "restore_session" => {
                self.restore_session = value.as_bool().unwrap_or(self.restore_session)
            }
            "show_bookmarks" => {
                self.show_bookmarks = value.as_bool().unwrap_or(self.show_bookmarks)
            }
            "find_case" => self.find_case = value.as_bool().unwrap_or(self.find_case),
            "autoclear" => self.set_keep_session(!value.as_bool().unwrap_or(self.autoclear)),
            "engine" => {
                if let Some(id) = value.as_str() {
                    if SEARCH_ENGINES.iter().any(|e| e.0 == id) {
                        self.engine = id.to_string();
                    }
                }
            }
            "zoom" => self.zoom = value.as_f64().unwrap_or(self.zoom).clamp(0.25, 5.0),
            _ => changed = false,
        }
        changed
    }
}

// ------------------------------------------------------------------ bookmarks

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

pub fn bookmarks_path() -> PathBuf {
    data_dir().join("bookmarks.json")
}

pub fn load_bookmarks() -> Vec<Bookmark> {
    std::fs::read_to_string(bookmarks_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<Bookmark>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|bookmark| crate::features::safe_bookmark_url(&bookmark.url).is_some())
        .collect()
}

pub fn save_bookmarks(items: &[Bookmark]) -> std::io::Result<()> {
    let s = serde_json::to_string_pretty(items)?;
    write_atomic(&bookmarks_path(), s.as_bytes())
}

// ---------------------------------------------------------------- userscripts

#[derive(Clone, Debug)]
pub struct Userscript {
    pub name: String,
    pub code: String,
    pub domains: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct UserscriptPolicy {
    pub name: String,
    pub enabled: bool,
    pub domains: Vec<String>,
}

pub fn userscript_dir() -> PathBuf {
    let d = data_dir().join("userscripts");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Paths of every installed userscript, sorted.
pub fn userscript_files() -> Vec<PathBuf> {
    let mut paths = userscript_files_in(&userscript_dir());
    if cfg!(unix) {
        for path in userscript_files_in(&data_dir().join("extensions")) {
            if !paths
                .iter()
                .any(|existing| existing.file_stem() == path.file_stem())
            {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

fn userscript_files_in(dir: &PathBuf) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| path.extension().map(|x| x == "js").unwrap_or(false))
                .collect()
        })
        .unwrap_or_default()
}

pub fn userscript_policies_path() -> PathBuf {
    data_dir().join("userscripts.json")
}

pub fn load_userscript_policies() -> Vec<UserscriptPolicy> {
    std::fs::read_to_string(userscript_policies_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_userscript_policy(name: &str, enabled: bool, domains: &[String]) -> Result<(), String> {
    if !userscript_files()
        .iter()
        .any(|path| path.file_stem().map(|stem| stem == name).unwrap_or(false))
    {
        return Err(format!("userscript {name} was not found"));
    }
    let normalized: Vec<String> = domains
        .iter()
        .filter_map(|domain| normalize_userscript_domain(domain))
        .collect();
    if enabled && normalized.is_empty() {
        return Err("enable a userscript only after specifying at least one domain".into());
    }
    let mut policies = load_userscript_policies();
    policies.retain(|policy| policy.name != name);
    policies.push(UserscriptPolicy {
        name: name.to_string(),
        enabled,
        domains: normalized,
    });
    policies.sort_by(|a, b| a.name.cmp(&b.name));
    let encoded =
        serde_json::to_string_pretty(&policies).map_err(|e| format!("encode policy: {e}"))?;
    write_atomic(&userscript_policies_path(), encoded.as_bytes())
        .map_err(|e| format!("save policy: {e}"))
}

pub fn userscript_catalog() -> Vec<UserscriptPolicy> {
    let policies = load_userscript_policies();
    userscript_files()
        .into_iter()
        .filter_map(|path| {
            path.file_stem().map(|stem| {
                let name = stem.to_string_lossy().to_string();
                policies
                    .iter()
                    .find(|policy| policy.name == name)
                    .cloned()
                    .unwrap_or(UserscriptPolicy {
                        name,
                        enabled: false,
                        domains: Vec::new(),
                    })
            })
        })
        .collect()
}

pub fn normalize_userscript_domain(raw: &str) -> Option<String> {
    let domain = raw.trim().to_ascii_lowercase();
    let (prefix, host) = if let Some(host) = domain.strip_prefix("*.") {
        ("*.", host)
    } else {
        ("", domain.as_str())
    };
    if host.is_empty()
        || host.contains("://")
        || host.contains(['/', ':', '@'])
        || host
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
    {
        return None;
    }
    Some(format!("{prefix}{host}"))
}

pub fn userscript_domain_matches(pattern: &str, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if let Some(suffix) = pattern.strip_prefix("*.") {
        host.ends_with(&format!(".{suffix}"))
    } else {
        host == pattern
    }
}

pub fn scoped_userscript_code(code: &str, domains: &[String]) -> String {
    let code = serde_json::to_string(code).unwrap_or_else(|_| "\"\"".into());
    let domains = serde_json::to_string(domains).unwrap_or_else(|_| "[]".into());
    format!(
        r#"(()=>{{
  const host = (location.hostname || "").toLowerCase();
  const domains = {domains};
  const allowed = domains.some((rule) => rule.startsWith("*.")
    ? host.endsWith("." + rule.slice(2))
    : host === rule);
  if (!allowed) return;
  (0, eval)({code});
}})();"#
    )
}

/// Read enabled `.js` files, sorted by name. Unlisted legacy scripts remain
/// disabled until the user grants domains explicitly.
pub fn load_userscripts() -> Vec<Userscript> {
    let mut out = Vec::new();
    let policies = load_userscript_policies();
    for p in userscript_files() {
        if let (Ok(code), Some(name)) = (
            std::fs::read_to_string(&p),
            p.file_stem().map(|s| s.to_string_lossy().to_string()),
        ) {
            if let Some(policy) = policies
                .iter()
                .find(|policy| policy.name == name && policy.enabled && !policy.domains.is_empty())
            {
                out.push(Userscript {
                    name,
                    code,
                    domains: policy.domains.clone(),
                });
            }
        }
    }
    out
}

/// Make an arbitrary string safe as a file name on Windows and Unix.
pub fn sanitize_filename(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    s = s.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if s.is_empty() {
        s = "download".to_string();
    }
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        s = format!("_{s}");
    }
    if s.chars().count() > 120 {
        s = s.chars().take(120).collect();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_roundtrip_keeps_unrelated_keys() {
        // The old shell reset anti-fingerprinting whenever the theme changed.
        let mut p = Prefs {
            antifp: false,
            engine: "google".into(),
            ..Default::default()
        };
        p.set_json("theme", &serde_json::json!("dark"));
        assert_eq!(p.theme, "dark");
        assert!(
            !p.antifp,
            "toggling the theme must not reset anti-fingerprinting"
        );
        assert_eq!(p.engine, "google");
    }

    #[test]
    fn changing_one_setting_never_resets_the_others() {
        // The shell's old raw-JSON writer dropped every key it did not know,
        // so toggling the theme erased zoom, antifp and the cleanup setting.
        let mut p = Prefs {
            zoom: 1.3,
            antifp: false,
            autoclear: false,
            keep_session: true,
            ..Default::default()
        };
        p.set_json("theme", &serde_json::json!("dark"));
        assert_eq!(p.theme, "dark");
        assert_eq!(p.zoom, 1.3);
        assert!(!p.antifp);
        assert!(!p.autoclear);
        assert!(p.keep_session);

        p.set_json("force_dark", &serde_json::json!(true));
        assert_eq!(p.zoom, 1.3);
        assert!(!p.antifp);
    }

    #[test]
    fn getters_agree_with_setters_and_reject_unknown_keys() {
        let mut p = Prefs::default();
        assert_eq!(p.get_bool("autoclear"), Some(true));
        assert!(p.set_json("autoclear", &serde_json::json!(false)));
        assert_eq!(p.get_bool("autoclear"), Some(false));

        // "dark" is the shell's alias for the theme string, not a stored key.
        assert_eq!(p.get_bool("dark"), None);
        p.set_json("theme", &serde_json::json!("dark"));
        assert_eq!(p.get_bool("theme"), Some(true));

        assert_eq!(p.get_f64("zoom"), Some(1.0));
        assert_eq!(p.get_f64("nonsense"), None);
    }

    #[test]
    fn autoclear_survives_serialisation() {
        let p = Prefs {
            autoclear: false,
            ..Default::default()
        };
        let s = serde_json::to_string(&p).unwrap();
        let back: Prefs = serde_json::from_str(&s).unwrap();
        assert!(!back.autoclear);
    }

    #[test]
    fn only_a_private_session_clears_data_on_exit() {
        let mut p = Prefs::default();
        assert!(p.clears_data_on_exit(), "Private Session is the default");
        p.set_json("keep_session", &serde_json::json!(true));
        assert!(!p.clears_data_on_exit());
    }

    #[test]
    fn session_mode_and_clear_on_exit_stay_in_sync() {
        let mut p = Prefs::default();
        for (key, value, keep) in [
            ("keep_session", true, true),
            ("keep_session", false, false),
            ("autoclear", false, true),
            ("autoclear", true, false),
        ] {
            p.set_json(key, &serde_json::json!(value));
            assert_eq!(
                (p.keep_session, p.autoclear),
                (keep, !keep),
                "{key}={value}"
            );
        }
    }

    #[test]
    fn stored_session_mode_survives_and_repairs_stale_autoclear() {
        // v0.2.5 wrote both values as true for a Standard Session.
        let p = Prefs::from_json(r#"{"keep_session":true,"autoclear":true}"#);
        assert!(p.keep_session && !p.autoclear);
        let p = Prefs::from_json(r#"{"keep_session":false,"autoclear":false}"#);
        assert!(!p.keep_session && p.autoclear);
        let p = Prefs::from_json("not json");
        assert!(p.clears_data_on_exit());
    }

    #[test]
    fn prefs_reject_unknown_engine_and_theme() {
        let mut p = Prefs::default();
        p.set_json("engine", &serde_json::json!("not-a-thing"));
        assert_ne!(p.engine, "not-a-thing");
        p.set_json("theme", &serde_json::json!("chartreuse"));
        assert_eq!(p.theme, "light");
    }

    #[test]
    fn known_engine_is_accepted_and_survives_serialisation() {
        let mut p = Prefs::default();
        assert!(p.set_json("engine", &serde_json::json!("gronnfalk")));
        assert_eq!(p.engine, "gronnfalk");
        let back: Prefs = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.engine, "gronnfalk");
    }

    #[test]
    fn sanitize_blocks_traversal_and_reserved_names() {
        assert_eq!(sanitize_filename("../../evil.exe"), "_.._evil.exe");
        assert_eq!(sanitize_filename("a/b\\c.zip"), "a_b_c.zip");
        assert_eq!(sanitize_filename("CON.exe"), "_CON.exe");
        assert_eq!(sanitize_filename("   "), "download");
        assert_eq!(sanitize_filename("report.pdf"), "report.pdf");
    }

    #[test]
    fn userscript_domains_are_explicit_and_normalized() {
        assert_eq!(
            normalize_userscript_domain("*.Example.COM"),
            Some("*.example.com".into())
        );
        assert_eq!(
            normalize_userscript_domain("127.0.0.1"),
            Some("127.0.0.1".into())
        );
        for invalid in ["", "https://example.com", "*", "example.com/path", "a:b"] {
            assert!(normalize_userscript_domain(invalid).is_none(), "{invalid}");
        }
        assert!(userscript_domain_matches("*.example.com", "a.example.com"));
        assert!(!userscript_domain_matches("*.example.com", "example.com"));
        assert!(userscript_domain_matches("example.com", "example.com"));
    }

    #[test]
    fn scoped_userscript_checks_host_before_evaluating_code() {
        let wrapped = scoped_userscript_code(
            "document.documentElement.dataset.allowed = 'yes'",
            &["example.com".into()],
        );
        assert!(wrapped.find("if (!allowed) return").unwrap() < wrapped.find("(0, eval)").unwrap());
        assert!(wrapped.contains("document.documentElement"));
    }

    #[test]
    fn bookmarks_serialize() {
        let b = vec![Bookmark {
            title: "A".into(),
            url: "https://a.test".into(),
        }];
        let s = serde_json::to_string(&b).unwrap();
        let back: Vec<Bookmark> = serde_json::from_str(&s).unwrap();
        assert_eq!(back, b);
    }
}
