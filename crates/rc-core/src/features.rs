//! Everyday browser features, implemented once for both shells.
//!
//! Everything here is plain Rust with no GUI dependencies: bookmark import and
//! export, session recording (restore + crash detection), the recently-closed
//! list, custom search engines, per-site permission rules and the tab-search
//! matcher. The shells only do presentation.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::{Bookmark, BookmarkNode, BookmarkStore};

// ---------------------------------------------------------------- bookmarks

/// Return an absolute HTTP(S) URL with a nonempty authority suitable for a
/// bookmark. Other schemes and credential-bearing authorities are rejected.
pub fn safe_bookmark_url(url: &str) -> Option<&str> {
    if url.chars().any(char::is_control) {
        return None;
    }
    let (scheme, remainder) = url.split_once(':')?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    let authority_and_path = remainder.strip_prefix("//")?;
    let authority = authority_and_path
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(url)
}

fn html_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let (entity, len) = match rest.find(';') {
            Some(end) if end <= 10 => (&rest[1..end], end + 1),
            _ => {
                out.push('&');
                rest = &rest[1..];
                continue;
            }
        };
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => None,
        };
        match decoded {
            Some(c) => out.push(c),
            None => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

/// Parse a Netscape bookmark file — the format both Chrome and Firefox export.
pub fn parse_netscape_html(html: &str) -> Vec<Bookmark> {
    parse_netscape_store(html).flatten()
}

pub fn parse_netscape_store(html: &str) -> BookmarkStore {
    let mut roots = Vec::new();
    let mut folders: Vec<BookmarkNode> = Vec::new();
    let mut pending_folder: Option<String> = None;
    let mut next_id = 1usize;
    let mut rest = html;
    while let Some((tag, lower_pos)) = next_bookmark_tag(rest) {
        rest = &rest[lower_pos + 1..];
        match tag {
            "h3" => {
                let Some(tag_end) = rest.find('>') else {
                    break;
                };
                let body = &rest[tag_end + 1..];
                let Some(close) = body.to_ascii_lowercase().find("</h3>") else {
                    break;
                };
                pending_folder = Some(html_unescape(body[..close].trim()));
                rest = &body[close + 5..];
            }
            "dl" => {
                if let Some(title) = pending_folder.take() {
                    folders.push(BookmarkNode::folder(
                        format!("bookmark-import-{next_id}"),
                        title,
                    ));
                    next_id += 1;
                }
            }
            "/dl" => {
                if let Some(folder) = folders.pop() {
                    add_imported_node(&mut roots, &mut folders, folder);
                }
            }
            "a" => {
                let Some(tag_end) = rest.find('>') else {
                    break;
                };
                let attrs = &rest[..tag_end];
                let body = &rest[tag_end + 1..];
                let lower = body.to_ascii_lowercase();
                let Some(close) = lower.find("</a>") else {
                    break;
                };
                let href = attr_value(attrs, "HREF").or_else(|| attr_value(attrs, "href"));
                let tags = attr_value(attrs, "TAGS").unwrap_or_default();
                if let Some(url) = href.filter(|url| {
                    safe_bookmark_url(url).is_some() && !tags.eq_ignore_ascii_case("unsorted")
                }) {
                    let title = html_unescape(body[..close].trim());
                    let node = BookmarkNode::bookmark(
                        format!("bookmark-import-{next_id}"),
                        if title.is_empty() { url.clone() } else { title },
                        url,
                    );
                    next_id += 1;
                    add_imported_node(&mut roots, &mut folders, node);
                }
                rest = &body[close + 4..];
            }
            _ => {}
        }
    }
    while let Some(folder) = folders.pop() {
        add_imported_node(&mut roots, &mut folders, folder);
    }
    BookmarkStore { version: 2, roots }
}

fn next_bookmark_tag(input: &str) -> Option<(&'static str, usize)> {
    let lower = input.to_ascii_lowercase();
    ["<h3", "<a ", "</dl>", "<dl"]
        .into_iter()
        .filter_map(|needle| {
            lower.find(needle).map(|pos| {
                (
                    match needle {
                        "<h3" => "h3",
                        "<a " => "a",
                        "</dl>" => "/dl",
                        _ => "dl",
                    },
                    pos,
                )
            })
        })
        .min_by_key(|(_, pos)| *pos)
}

fn add_imported_node(
    roots: &mut Vec<BookmarkNode>,
    folders: &mut [BookmarkNode],
    node: BookmarkNode,
) {
    if let Some(parent) = folders.last_mut() {
        parent.children.push(node);
    } else {
        roots.push(node);
    }
}

fn attr_value(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let idx = lower.find(&format!("{needle}="))?;
    let after = &attrs[idx + needle.len() + 1..];
    let (quote, rest) = match after.chars().next()? {
        c @ ('"' | '\'') => (c, &after[1..]),
        _ => return Some(after.split_whitespace().next()?.to_string()),
    };
    let end = rest.find(quote)?;
    Some(html_unescape(&rest[..end]))
}

/// Parse Chrome's own `Bookmarks` JSON file (the one inside a profile).
pub fn parse_chrome_json(json: &str) -> Vec<Bookmark> {
    parse_chrome_store(json).flatten()
}

pub fn parse_chrome_store(json: &str) -> BookmarkStore {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return BookmarkStore::default();
    };
    let mut out = Vec::new();
    let mut next_id = 1;
    if let Some(roots) = v.get("roots") {
        for key in ["bookmark_bar", "other", "synced"] {
            if let Some(node) = roots.get(key) {
                walk_chrome_node(node, &mut out, 0, &mut next_id);
            }
        }
    }
    BookmarkStore {
        version: 2,
        roots: out,
    }
}

fn walk_chrome_node(node: &Value, out: &mut Vec<BookmarkNode>, depth: usize, next_id: &mut usize) {
    if depth > 32 {
        return;
    }
    if let Some(url) = node.get("url").and_then(|u| u.as_str()) {
        if safe_bookmark_url(url).is_some() {
            let title = node
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or(url)
                .to_string();
            out.push(BookmarkNode::bookmark(
                format!("bookmark-import-{next_id}"),
                title,
                url.to_string(),
            ));
            *next_id += 1;
            return;
        }
    }
    if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
        let root_container = depth == 0
            && node
                .get("type")
                .and_then(|kind| kind.as_str())
                .is_none_or(|kind| kind != "folder");
        let mut folder = if root_container {
            None
        } else {
            let id = format!("bookmark-import-{next_id}");
            *next_id += 1;
            Some(BookmarkNode::folder(
                id,
                node.get("name")
                    .and_then(|name| name.as_str())
                    .unwrap_or("Folder")
                    .to_string(),
            ))
        };
        for child in children {
            match folder.as_mut() {
                Some(folder) => walk_chrome_node(child, &mut folder.children, depth + 1, next_id),
                None => walk_chrome_node(child, out, depth + 1, next_id),
            }
        }
        if let Some(folder) = folder {
            out.push(folder);
        }
    }
}

/// Where Chrome keeps its bookmarks, if it is installed.
pub fn chrome_bookmarks_path() -> Option<PathBuf> {
    let candidates = if cfg!(windows) {
        vec![
            std::env::var_os("LOCALAPPDATA")
                .map(|b| PathBuf::from(b).join("Google/Chrome/User Data/Default/Bookmarks")),
            std::env::var_os("LOCALAPPDATA")
                .map(|b| PathBuf::from(b).join("Google/Chrome Beta/User Data/Default/Bookmarks")),
            std::env::var_os("LOCALAPPDATA")
                .map(|b| PathBuf::from(b).join("Chromium/User Data/Default/Bookmarks")),
        ]
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        vec![
            home.as_ref()
                .map(|h| h.join(".config/google-chrome/Default/Bookmarks")),
            home.as_ref()
                .map(|h| h.join(".config/chromium/Default/Bookmarks")),
            home.as_ref()
                .map(|h| h.join(".config/google-chrome-beta/Default/Bookmarks")),
        ]
    };
    candidates.into_iter().flatten().find(|p| p.is_file())
}

/// Sniff the format instead of trusting the extension: exports are often saved
/// without one, and Chrome's file has no extension at all.
pub fn parse_bookmarks_file(path: &Path) -> Result<Vec<Bookmark>, String> {
    parse_bookmarks_file_store(path).map(|store| store.flatten())
}

pub fn parse_bookmarks_file_store(path: &Path) -> Result<BookmarkStore, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let trimmed = text.trim_start();
    let store = if trimmed.starts_with('{') {
        parse_chrome_store(&text)
    } else if text.contains("<A ") || text.contains("<a ") {
        parse_netscape_store(&text)
    } else {
        return Err(format!(
            "{} is neither a Netscape bookmark file nor a Chrome Bookmarks JSON file",
            path.display()
        ));
    };
    if store.flatten().is_empty() {
        return Err(format!("no bookmarks found in {}", path.display()));
    }
    Ok(store)
}

/// Merge imported bookmarks into the existing list, skipping duplicates by URL.
/// Returns (added, skipped).
pub fn merge_bookmarks(existing: &mut Vec<Bookmark>, incoming: Vec<Bookmark>) -> (usize, usize) {
    let mut added = 0;
    let mut skipped = 0;
    for b in incoming {
        if safe_bookmark_url(&b.url).is_none() || existing.iter().any(|e| e.url == b.url) {
            skipped += 1;
        } else {
            existing.push(b);
            added += 1;
        }
    }
    (added, skipped)
}

pub fn export_netscape(items: &[Bookmark]) -> String {
    export_netscape_store(&BookmarkStore::from_legacy(items.to_vec()))
}

pub fn export_netscape_store(store: &BookmarkStore) -> String {
    let mut s = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
         <!-- This is an automatically generated file. Do not edit. -->\n\
         <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n",
    );
    append_netscape_nodes(&mut s, &store.roots, 1);
    s.push_str("</DL><p>\n");
    s
}

fn append_netscape_nodes(output: &mut String, nodes: &[BookmarkNode], depth: usize) {
    let indent = "    ".repeat(depth);
    for node in nodes {
        if let Some(url) = node.url.as_deref() {
            if safe_bookmark_url(url).is_some() {
                output.push_str(&format!(
                    "{indent}<DT><A HREF=\"{}\">{}</A>\n",
                    escape_attr(url),
                    escape_text(&node.title)
                ));
            }
        } else {
            output.push_str(&format!(
                "{indent}<DT><H3>{}</H3>\n{indent}<DL><p>\n",
                escape_text(&node.title)
            ));
            append_netscape_nodes(output, &node.children, depth + 1);
            output.push_str(&format!("{indent}</DL><p>\n"));
        }
    }
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;")
}

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ------------------------------------------------------------------ session

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct SessionTab {
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub muted: bool,
    pub favicon: Option<String>,
}

impl Default for SessionTab {
    fn default() -> Self {
        Self {
            url: String::new(),
            title: "New Tab".into(),
            pinned: false,
            muted: false,
            favicon: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StartupMode {
    #[default]
    NewTab,
    Continue,
    SpecificPage,
    MultiplePages,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupPlan {
    pub tabs: Vec<SessionTab>,
    pub active: usize,
}

pub const MAX_STARTUP_TABS: usize = 20;

pub fn normalize_startup_urls(urls: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    urls.iter()
        .filter_map(|url| {
            let normalized = url.trim();
            (safe_bookmark_url(normalized).is_some() && seen.insert(normalized.to_string()))
                .then(|| normalized.to_string())
        })
        .take(MAX_STARTUP_TABS)
        .collect()
}

pub fn resolve_startup_plan(
    previous: &SessionState,
    mode: StartupMode,
    configured: &[String],
    crash_restore: bool,
) -> StartupPlan {
    let previous_records = previous.record_tabs();
    let restore_previous = (crash_restore && crashed(previous)) || mode == StartupMode::Continue;
    if restore_previous {
        let active = previous
            .active
            .min(previous_records.len().saturating_sub(1));
        let active_is_pinned = previous_records.get(active).is_some_and(|tab| tab.pinned);
        let mut active_after_sort = if active_is_pinned {
            previous_records[..active]
                .iter()
                .filter(|tab| tab.pinned)
                .count()
        } else {
            previous_records.iter().filter(|tab| tab.pinned).count()
                + previous_records[..active]
                    .iter()
                    .filter(|tab| !tab.pinned)
                    .count()
        };
        let mut records = previous_records;
        records.sort_by_key(|tab| !tab.pinned);
        records.truncate(MAX_STARTUP_TABS);
        active_after_sort = active_after_sort.min(records.len().saturating_sub(1));
        return StartupPlan {
            tabs: records,
            active: active_after_sort,
        };
    }
    let pinned: Vec<SessionTab> = previous_records
        .iter()
        .filter(|tab| tab.pinned)
        .cloned()
        .collect();
    let mut tabs = pinned;
    match mode {
        StartupMode::SpecificPage => {
            if let Some(url) = normalize_startup_urls(configured).into_iter().next() {
                tabs.push(SessionTab {
                    url,
                    ..SessionTab::default()
                });
            }
        }
        StartupMode::MultiplePages => {
            tabs.extend(
                normalize_startup_urls(configured)
                    .into_iter()
                    .map(|url| SessionTab {
                        url,
                        ..SessionTab::default()
                    }),
            );
        }
        StartupMode::NewTab => tabs.push(SessionTab::default()),
        StartupMode::Continue => {}
    }

    let mut deduplicated = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for tab in tabs {
        if (tab.url.is_empty() || safe_bookmark_url(&tab.url).is_some())
            && seen.insert(tab.url.clone())
        {
            deduplicated.push(tab);
        }
        if deduplicated.len() == MAX_STARTUP_TABS {
            break;
        }
    }
    deduplicated.sort_by_key(|tab| !tab.pinned);
    let active = deduplicated.iter().position(|tab| !tab.pinned).unwrap_or(0);
    StartupPlan {
        tabs: deduplicated,
        active,
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct SessionState {
    pub version: u32,
    /// Set at startup and cleared only on a clean exit: a leftover `true` means
    /// the last run died, which is what makes crash recovery possible.
    pub dirty: bool,
    /// Open tabs, in order. Empty means "nothing to restore".
    pub tabs: Vec<String>,
    pub tab_records: Vec<SessionTab>,
    /// Recently closed URLs, newest last.
    pub closed: Vec<String>,
    /// Which tab was active.
    pub active: usize,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            version: 2,
            dirty: false,
            tabs: Vec::new(),
            tab_records: Vec::new(),
            closed: Vec::new(),
            active: 0,
        }
    }
}

pub const MAX_CLOSED: usize = 20;

impl SessionState {
    pub fn path() -> PathBuf {
        crate::data_dir().join("session.json")
    }

    pub fn load() -> Self {
        let Ok(raw) = std::fs::read_to_string(Self::path()) else {
            return Self::default();
        };
        let raw_version = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|value| value.get("version").and_then(Value::as_u64))
            .unwrap_or(1);
        if raw_version > 2 {
            let backup = Self::path().with_extension("json.bak");
            if !backup.exists() {
                let _ = std::fs::write(backup, raw.as_bytes());
            }
            return Self::default();
        }
        let state = Self::from_json(&raw);
        let legacy = raw_version < 2;
        if legacy {
            let backup = Self::path().with_extension("json.bak");
            if !backup.exists() {
                let _ = std::fs::write(&backup, raw.as_bytes());
            }
            let _ = state.save();
        }
        state
    }

    pub fn from_json(raw: &str) -> Self {
        let raw_version = serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|value| value.get("version").and_then(Value::as_u64))
            .unwrap_or(1);
        if raw_version > 2 {
            return Self::default();
        }
        let mut state: Self = serde_json::from_str(raw).unwrap_or_default();
        if state.tab_records.is_empty() && !state.tabs.is_empty() {
            state.tab_records = state
                .tabs
                .iter()
                .cloned()
                .map(|url| SessionTab {
                    url,
                    ..SessionTab::default()
                })
                .collect();
        }
        state.version = 2;
        state.tabs = state
            .tab_records
            .iter()
            .map(|tab| tab.url.clone())
            .collect();
        state
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let version = serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|value| value.get("version").and_then(Value::as_u64))
                .unwrap_or(1);
            if version > 2 {
                let backup = path.with_extension("json.bak");
                if !backup.exists() {
                    let _ = std::fs::write(&backup, raw.as_bytes());
                }
                return Err(std::io::Error::other(
                    "session.json was written by a newer RustChrome version",
                ));
            }
        }
        let mut state = self.clone();
        state.version = 2;
        if state.tab_records.is_empty() && !state.tabs.is_empty() {
            state.tab_records = state
                .tabs
                .iter()
                .cloned()
                .map(|url| SessionTab {
                    url,
                    ..SessionTab::default()
                })
                .collect();
        }
        state.tabs = state
            .tab_records
            .iter()
            .map(|tab| tab.url.clone())
            .collect();
        let tmp = Self::path().with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&state)?)?;
        std::fs::rename(&tmp, path)
    }

    pub fn record_tabs(&self) -> Vec<SessionTab> {
        if self.tab_records.is_empty() {
            self.tabs
                .iter()
                .cloned()
                .map(|url| SessionTab {
                    url,
                    ..SessionTab::default()
                })
                .collect()
        } else {
            self.tab_records.clone()
        }
    }

    pub fn push_closed(&mut self, url: &str) {
        if url.is_empty() {
            return;
        }
        self.closed.push(url.to_string());
        while self.closed.len() > MAX_CLOSED {
            self.closed.remove(0);
        }
    }

    pub fn take_closed(&mut self) -> Option<String> {
        self.closed.pop()
    }
}

/// True when the previous run ended badly and there is something to restore.
pub fn crashed(prev: &SessionState) -> bool {
    prev.dirty && !prev.tabs.is_empty()
}

// --------------------------------------------------------------- tab search

/// Rank tabs for the Ctrl+Shift+A palette: title hits beat URL hits, and a
/// prefix match beats a scattered one. Empty query returns them in order.
pub fn match_tabs(query: &str, tabs: &[(String, String)]) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return (0..tabs.len()).collect();
    }
    let mut scored: Vec<(i32, usize)> = Vec::new();
    for (i, (title, url)) in tabs.iter().enumerate() {
        let t = title.to_ascii_lowercase();
        let u = url.to_ascii_lowercase();
        let score = if t.starts_with(&q) {
            100
        } else if t.contains(&q) {
            80
        } else if u.starts_with(&q) {
            60
        } else if u.contains(&q) {
            40
        } else {
            continue;
        };
        scored.push((score, i));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, i)| i).collect()
}

// ------------------------------------------------------------- search engines

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CustomEngine {
    pub id: String,
    pub label: String,
    /// Template with `{q}` where the query goes.
    pub template: String,
}

/// Turn whatever the user typed into a usable template.
pub fn normalize_engine_template(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if t.contains("{q}") {
        return Some(t.to_string());
    }
    // "https://example.com/search?q=" -> append the placeholder.
    if t.starts_with("http://") || t.starts_with("https://") {
        if t.ends_with('=') || t.ends_with('?') || t.ends_with('&') {
            return Some(format!("{t}{{q}}"));
        }
        return Some(format!("{t}{{}}{{q}}"));
    }
    None
}

pub fn resolve_template(id: &str, custom: &[CustomEngine]) -> String {
    if let Some(c) = custom.iter().find(|e| e.id == id) {
        return c.template.clone();
    }
    crate::search_template(id).to_string()
}

// ----------------------------------------------------------- per-site rules

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionAction {
    #[default]
    Ask,
    Allow,
    Block,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SiteRule {
    /// Exact HTTP(S) origin or host scope. Host scopes include subdomains.
    pub host: String,
    /// "camera", "microphone", "geolocation", "notifications", "clipboard",
    /// "sensors", "autoplay", "downloads", "files", "midi", "windows",
    /// "unknown".
    pub kind: String,
    /// Legacy rules wrote only `allow`. `action` is populated on load/save and
    /// remains optional for backward-compatible deserialization.
    #[serde(default)]
    pub action: Option<PermissionAction>,
    #[serde(default)]
    pub allow: bool,
    /// `standard` or `private`. Missing legacy values migrate to Standard.
    #[serde(default)]
    pub session: Option<String>,
}

pub fn sites_path() -> PathBuf {
    crate::data_dir().join("sites.json")
}

pub fn load_sites() -> Vec<SiteRule> {
    let mut rules: Vec<SiteRule> = std::fs::read_to_string(sites_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<SiteRule>>(&s).ok())
        .unwrap_or_default();
    for rule in &mut rules {
        rule.host = normalize_site_scope(&rule.host).unwrap_or_else(|| rule.host.clone());
        if rule.action.is_none() {
            rule.action = Some(if rule.allow {
                PermissionAction::Allow
            } else {
                PermissionAction::Block
            });
        }
        if rule.session.is_none() {
            rule.session = Some("standard".into());
        }
    }
    rules
}

pub fn save_sites(rules: &[SiteRule]) -> std::io::Result<()> {
    let tmp = sites_path().with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(rules)?)?;
    std::fs::rename(&tmp, sites_path())
}

/// Host of a URL, lowercased, without a port.
pub fn host_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port.split(']').next()?.trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

/// Canonical origin for an HTTP(S) URL. Paths, query strings and fragments are
/// intentionally ignored because profile permission APIs are origin-scoped.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let lower = authority.to_ascii_lowercase();
    let normalized = if (scheme == "http" && lower.ends_with(":80"))
        || (scheme == "https" && lower.ends_with(":443"))
    {
        lower
            .strip_suffix(if scheme == "http" { ":80" } else { ":443" })
            .unwrap_or(&lower)
    } else {
        &lower
    };
    Some(format!("{scheme}://{normalized}"))
}

/// A host scope applies to itself and subdomains. An origin scope is exact and
/// preserves an explicit port. Single labels that are scheme-like are rejected.
pub fn normalize_site_scope(raw: &str) -> Option<String> {
    let value = raw.trim().to_ascii_lowercase();
    if value.is_empty() || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    if value.contains("://") {
        let origin = origin_of(&value)?;
        let suffix = value.split("://").nth(1)?;
        if suffix.starts_with('/') {
            return None;
        }
        return Some(origin);
    }
    if matches!(value.as_str(), "http" | "https" | "file" | "about")
        || value.contains(['/', '@', '?', '#'])
    {
        return None;
    }
    let (host, port) = value
        .split_once(':')
        .map(|(host, port)| (host, Some(port)))
        .unwrap_or((&value, None));
    if port.is_some_and(|port| port.is_empty() || !port.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    if host.is_empty()
        || host
            .split('.')
            .any(|label| label.is_empty() || !valid_host_label(label))
    {
        return None;
    }
    Some(value)
}

fn valid_host_label(label: &str) -> bool {
    !label.starts_with('-')
        && !label.ends_with('-')
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn host_matches(rule_scope: &str, url: &str) -> bool {
    if rule_scope.contains("://") {
        return origin_of(url).as_deref() == Some(rule_scope);
    }
    let host = match host_of(url) {
        Some(host) => host,
        None => return false,
    };
    let rule_host = rule_scope.split(':').next().unwrap_or(rule_scope);
    if rule_scope.contains(':') {
        let Some(origin) = origin_of(url) else {
            return false;
        };
        let Some((_, authority)) = origin.split_once("://") else {
            return false;
        };
        if authority != rule_scope {
            return false;
        }
    }
    host == rule_host || host.ends_with(&format!(".{rule_host}"))
}

impl SiteRule {
    pub fn permission_action(&self) -> PermissionAction {
        self.action.clone().unwrap_or(if self.allow {
            PermissionAction::Allow
        } else {
            PermissionAction::Block
        })
    }
}

pub fn site_policy(rules: &[SiteRule], url: &str, kind: &str) -> Option<PermissionAction> {
    site_policy_for(rules, url, kind, "standard")
}

pub fn site_policy_for(
    rules: &[SiteRule],
    url: &str,
    kind: &str,
    session: &str,
) -> Option<PermissionAction> {
    rules
        .iter()
        .filter(|r| {
            r.kind == kind
                && r.session.as_deref().unwrap_or("standard") == session
                && host_matches(&r.host, url)
        })
        .max_by_key(|r| r.host.len())
        .map(SiteRule::permission_action)
}

/// `Some(true)` allow, `Some(false)` deny, `None` no rule (caller decides).
pub fn site_decision(rules: &[SiteRule], url: &str, kind: &str) -> Option<bool> {
    match site_policy(rules, url, kind)? {
        PermissionAction::Allow => Some(true),
        PermissionAction::Block => Some(false),
        PermissionAction::Ask => None,
    }
}

pub fn site_decision_for(rules: &[SiteRule], url: &str, kind: &str, session: &str) -> Option<bool> {
    match site_policy_for(rules, url, kind, session)? {
        PermissionAction::Allow => Some(true),
        PermissionAction::Block => Some(false),
        PermissionAction::Ask => None,
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyProfile {
    #[default]
    Balanced,
    Compatibility,
    Strict,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SitePrivacyRule {
    pub scope: String,
    pub profile: PrivacyProfile,
    #[serde(default)]
    pub session: Option<String>,
}

pub fn privacy_rules_path() -> std::path::PathBuf {
    crate::data_dir().join("site-privacy.json")
}

pub fn load_privacy_rules() -> Vec<SitePrivacyRule> {
    std::fs::read_to_string(privacy_rules_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<SitePrivacyRule>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|mut rule| {
            rule.scope = normalize_site_scope(&rule.scope)?;
            if rule.session.is_none() {
                rule.session = Some("standard".into());
            }
            Some(rule)
        })
        .collect()
}

pub fn save_privacy_rules(rules: &[SitePrivacyRule]) -> std::io::Result<()> {
    let tmp = privacy_rules_path().with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(rules)?)?;
    std::fs::rename(&tmp, privacy_rules_path())
}

pub fn privacy_profile_for(rules: &[SitePrivacyRule], url: &str) -> PrivacyProfile {
    privacy_profile_for_session(rules, url, "standard")
}

pub fn privacy_profile_for_session(
    rules: &[SitePrivacyRule],
    url: &str,
    session: &str,
) -> PrivacyProfile {
    rules
        .iter()
        .filter(|r| {
            r.session.as_deref().unwrap_or("standard") == session && host_matches(&r.scope, url)
        })
        .max_by_key(|r| r.scope.len())
        .map(|r| r.profile)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME_HTML: &str = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<DL><p>
    <DT><A HREF="https://example.com/" ADD_DATE="1">Example &amp; Co</A>
    <DT><A HREF="https://rust-lang.org/">Rust</A>
    <DT><A HREF="javascript:alert(1)">bad</A>
</DL><p>"#;

    const FIREFOX_HTML: &str = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<DL><p>
    <DT><H3>Menu</H3>
    <DL><p>
        <DT><A HREF="https://news.ycombinator.com/">Hacker News</A>
        <DT><A HREF="place:sort=8&amp;maxresults=10" TAGS="unsorted">Recent</A>
    </DL><p>
</DL><p>"#;

    #[test]
    fn parses_chrome_export() {
        let items = parse_netscape_html(CHROME_HTML);
        assert_eq!(items.len(), 2, "javascript: entries must be dropped");
        assert_eq!(items[0].url, "https://example.com/");
        assert_eq!(items[0].title, "Example & Co");
    }

    #[test]
    fn bookmarks_reject_non_http_and_credential_bearing_urls() {
        for bad in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///tmp/x",
            "https://",
            "https://user:secret@example.com/",
        ] {
            assert!(safe_bookmark_url(bad).is_none(), "{bad}");
        }
        assert_eq!(
            safe_bookmark_url("HTTPS://Example.COM/path"),
            Some("HTTPS://Example.COM/path")
        );
    }

    #[test]
    fn bookmark_parsers_apply_the_same_url_policy() {
        let html = r#"<A HREF="DATA:text/html,x">bad</A><A HREF="HTTPS://example.test/">good</A>"#;
        let from_html = parse_netscape_html(html);
        assert_eq!(from_html.len(), 1);
        assert_eq!(from_html[0].url, "HTTPS://example.test/");

        let json = r#"{"roots":{"other":{"children":[{"url":"javascript:alert(1)"},{"url":"https://good.test/"}]}}}"#;
        let from_json = parse_chrome_json(json);
        assert_eq!(from_json.len(), 1);
        assert_eq!(from_json[0].url, "https://good.test/");
    }

    #[test]
    fn parses_firefox_export() {
        let items = parse_netscape_html(FIREFOX_HTML);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Hacker News");
        assert_eq!(items[0].url, "https://news.ycombinator.com/");
    }

    #[test]
    fn parses_chrome_profile_json() {
        let json = r#"{"roots":{"bookmark_bar":{"children":[
            {"type":"url","name":"A","url":"https://a.test/"},
            {"type":"folder","name":"F","children":[
                {"type":"url","name":"B","url":"https://b.test/"}]}]}}}"#;
        let items = parse_chrome_json(json);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].url, "https://b.test/");
    }

    #[test]
    fn merge_skips_duplicates() {
        let mut existing = vec![Bookmark {
            title: "A".into(),
            url: "https://a.test/".into(),
        }];
        let incoming = vec![
            Bookmark {
                title: "A again".into(),
                url: "https://a.test/".into(),
            },
            Bookmark {
                title: "B".into(),
                url: "https://b.test/".into(),
            },
        ];
        let (added, skipped) = merge_bookmarks(&mut existing, incoming);
        assert_eq!((added, skipped), (1, 1));
        assert_eq!(existing.len(), 2);
    }

    #[test]
    fn merge_rejects_unsafe_imported_urls() {
        let mut existing = Vec::new();
        let (added, skipped) = merge_bookmarks(
            &mut existing,
            vec![
                Bookmark {
                    title: "bad".into(),
                    url: "data:text/html,x".into(),
                },
                Bookmark {
                    title: "good".into(),
                    url: "https://safe.test/".into(),
                },
            ],
        );
        assert_eq!((added, skipped), (1, 1));
        assert_eq!(existing[0].url, "https://safe.test/");
    }

    #[test]
    fn export_roundtrips() {
        let items = vec![Bookmark {
            title: "Quote \" and &".into(),
            url: "https://x.test/?a=1&b=2".into(),
        }];
        let html = export_netscape(&items);
        let back = parse_netscape_html(&html);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].url, items[0].url);
        assert_eq!(back[0].title, items[0].title);
    }

    #[test]
    fn bookmark_tree_roundtrips_chrome_and_netscape_folders() {
        let json = r#"{"roots":{"bookmark_bar":{"type":"folder","name":"Bar","children":[
            {"type":"url","name":"A","url":"https://a.test/"},
            {"type":"folder","name":"Nested","children":[
                {"type":"url","name":"B","url":"https://b.test/"}]}]}}}"#;
        let chrome = parse_chrome_store(json);
        assert_eq!(chrome.roots.len(), 1);
        assert_eq!(chrome.roots[0].children.len(), 2);
        assert_eq!(
            chrome.roots[0].children[1].children[0].url.as_deref(),
            Some("https://b.test/")
        );
        let html = export_netscape_store(&chrome);
        let imported = parse_netscape_store(&html);
        assert_eq!(imported.flatten().len(), 2);
        assert_eq!(imported.roots[0].children[1].children[0].title, "B");
    }

    #[test]
    fn crash_detection() {
        let mut s = SessionState {
            dirty: true,
            tabs: vec!["https://a".into()],
            ..Default::default()
        };
        assert!(crashed(&s));
        s.dirty = false;
        assert!(!crashed(&s));
    }

    #[test]
    fn closed_list_is_capped() {
        let mut s = SessionState::default();
        for i in 0..(MAX_CLOSED + 5) {
            s.push_closed(&format!("https://x/{i}"));
        }
        assert_eq!(s.closed.len(), MAX_CLOSED);
        assert_eq!(
            s.take_closed().unwrap(),
            format!("https://x/{}", MAX_CLOSED + 4)
        );
    }

    #[test]
    fn startup_plan_preserves_pins_deduplicates_and_restores_active() {
        let previous = SessionState {
            version: 2,
            tab_records: vec![
                SessionTab {
                    url: "https://pin.test/".into(),
                    pinned: true,
                    ..SessionTab::default()
                },
                SessionTab {
                    url: "https://active.test/".into(),
                    ..SessionTab::default()
                },
            ],
            active: 1,
            ..SessionState::default()
        };
        let restored = resolve_startup_plan(&previous, StartupMode::Continue, &[], false);
        assert_eq!(restored.tabs.len(), 2);
        assert_eq!(restored.active, 1);
        assert!(restored.tabs[0].pinned);

        let configured = resolve_startup_plan(
            &previous,
            StartupMode::MultiplePages,
            &[
                "https://pin.test/".into(),
                "https://two.test/".into(),
                "https://two.test/".into(),
            ],
            false,
        );
        assert_eq!(configured.tabs.len(), 2);
        assert!(configured.tabs[0].pinned);
        assert_eq!(configured.tabs[1].url, "https://two.test/");
    }

    #[test]
    fn restore_preserves_duplicate_and_blank_tab_records() {
        let previous = SessionState {
            version: 2,
            tab_records: vec![
                SessionTab {
                    url: "https://same.test/".into(),
                    ..SessionTab::default()
                },
                SessionTab::default(),
                SessionTab {
                    url: "https://same.test/".into(),
                    ..SessionTab::default()
                },
                SessionTab::default(),
            ],
            active: 3,
            dirty: true,
            ..SessionState::default()
        };
        let plan = resolve_startup_plan(&previous, StartupMode::Continue, &[], false);
        assert_eq!(plan.tabs.len(), 4);
        assert_eq!(plan.active, 3);
        assert!(plan.tabs[1].url.is_empty());
        assert!(plan.tabs[3].url.is_empty());
    }

    #[test]
    fn legacy_session_migrates_to_tab_records() {
        let session = SessionState::from_json(
            r#"{"version":1,"dirty":true,"tabs":["https://one.test/"],"closed":[],"active":0}"#,
        );
        assert_eq!(session.version, 2);
        assert_eq!(
            session.tabs,
            session
                .record_tabs()
                .into_iter()
                .map(|tab| tab.url)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn future_session_schema_does_not_deserialize_as_v2() {
        assert!(!SessionState::from_json(r#"{"version":99,"dirty":true,"tabs":[]}"#).dirty);
    }

    #[test]
    fn tab_search_ranks_title_before_url() {
        let tabs = vec![
            ("Rust".to_string(), "https://rust-lang.org".to_string()),
            ("Other".to_string(), "https://example.com/rust".to_string()),
            ("Unrelated".to_string(), "https://nope.test".to_string()),
        ];
        let hits = match_tabs("rust", &tabs);
        assert_eq!(hits, vec![0, 1]);
        assert_eq!(match_tabs("", &tabs).len(), 3);
        assert!(match_tabs("zzz", &tabs).is_empty());
    }

    #[test]
    fn engine_templates() {
        assert_eq!(
            normalize_engine_template("https://s.test/?q={q}").unwrap(),
            "https://s.test/?q={q}"
        );
        assert_eq!(
            normalize_engine_template("https://s.test/search?q=").unwrap(),
            "https://s.test/search?q={q}"
        );
        assert!(normalize_engine_template("not a url").is_none());
    }

    #[test]
    fn site_rules_match_subdomains_and_most_specific_wins() {
        let rules = vec![
            SiteRule {
                host: "example.com".into(),
                kind: "camera".into(),
                action: None,
                allow: true,
                session: None,
            },
            SiteRule {
                host: "meet.example.com".into(),
                kind: "camera".into(),
                action: None,
                allow: false,
                session: None,
            },
        ];
        assert_eq!(
            site_decision(&rules, "https://example.com/x", "camera"),
            Some(true)
        );
        assert_eq!(
            site_decision(&rules, "https://a.meet.example.com/x", "camera"),
            Some(false)
        );
        assert_eq!(site_decision(&rules, "https://other.test", "camera"), None);
        assert_eq!(
            site_decision(&rules, "https://example.com", "microphone"),
            None
        );
    }

    #[test]
    fn site_scopes_normalize_origins_hosts_and_ports() {
        assert_eq!(
            normalize_site_scope("HTTPS://Example.COM:443/path"),
            Some("https://example.com".into())
        );
        assert_eq!(
            normalize_site_scope("example.com:8443"),
            Some("example.com:8443".into())
        );
        assert_eq!(
            normalize_site_scope("Example.COM"),
            Some("example.com".into())
        );
        for invalid in [
            "https",
            "http",
            "https://user:pw@example.com",
            "javascript:alert(1)",
            "example.com/path",
            "",
        ] {
            assert!(normalize_site_scope(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn permission_policy_supports_ask_and_exact_origin_ports() {
        let rules = vec![
            SiteRule {
                host: "example.test".into(),
                kind: "microphone".into(),
                action: Some(PermissionAction::Allow),
                allow: true,
                session: Some("standard".into()),
            },
            SiteRule {
                host: "https://example.test:8443".into(),
                kind: "microphone".into(),
                action: Some(PermissionAction::Block),
                allow: false,
                session: Some("standard".into()),
            },
            SiteRule {
                host: "ask.example.test".into(),
                kind: "camera".into(),
                action: Some(PermissionAction::Ask),
                allow: false,
                session: Some("standard".into()),
            },
        ];
        assert_eq!(
            site_policy(&rules, "https://example.test:443", "microphone"),
            Some(PermissionAction::Allow)
        );
        assert_eq!(
            site_policy(&rules, "https://example.test:8443", "microphone"),
            Some(PermissionAction::Block)
        );
        assert_eq!(
            site_policy(&rules, "https://ask.example.test", "camera"),
            Some(PermissionAction::Ask)
        );
        assert_eq!(
            site_decision(&rules, "https://ask.example.test", "camera"),
            None
        );
    }

    #[test]
    fn standard_and_private_permission_rules_are_isolated() {
        let rules = vec![
            SiteRule {
                host: "example.test".into(),
                kind: "microphone".into(),
                action: Some(PermissionAction::Allow),
                allow: true,
                session: Some("standard".into()),
            },
            SiteRule {
                host: "example.test".into(),
                kind: "microphone".into(),
                action: Some(PermissionAction::Block),
                allow: false,
                session: Some("private".into()),
            },
        ];
        assert_eq!(
            site_policy_for(&rules, "https://example.test/", "microphone", "standard"),
            Some(PermissionAction::Allow)
        );
        assert_eq!(
            site_policy_for(&rules, "https://example.test/", "microphone", "private"),
            Some(PermissionAction::Block)
        );
    }

    #[test]
    fn privacy_profiles_are_scope_specific() {
        let rules = vec![
            SitePrivacyRule {
                scope: "example.com".into(),
                profile: PrivacyProfile::Compatibility,
                session: Some("standard".into()),
            },
            SitePrivacyRule {
                scope: "https://strict.example.com:8443".into(),
                profile: PrivacyProfile::Strict,
                session: Some("standard".into()),
            },
        ];
        assert_eq!(
            privacy_profile_for(&rules, "https://meet.example.com/"),
            PrivacyProfile::Compatibility
        );
        assert_eq!(
            privacy_profile_for(&rules, "https://strict.example.com:8443/"),
            PrivacyProfile::Strict
        );
        assert_eq!(
            privacy_profile_for(&rules, "https://other.test/"),
            PrivacyProfile::Balanced
        );
    }

    #[test]
    fn privacy_profiles_are_session_specific() {
        let rules = vec![
            SitePrivacyRule {
                scope: "example.test".into(),
                profile: PrivacyProfile::Compatibility,
                session: Some("standard".into()),
            },
            SitePrivacyRule {
                scope: "example.test".into(),
                profile: PrivacyProfile::Strict,
                session: Some("private".into()),
            },
        ];
        assert_eq!(
            privacy_profile_for_session(&rules, "https://example.test", "standard"),
            PrivacyProfile::Compatibility
        );
        assert_eq!(
            privacy_profile_for_session(&rules, "https://example.test", "private"),
            PrivacyProfile::Strict
        );
    }

    #[test]
    fn host_parsing() {
        assert_eq!(
            host_of("https://user:pw@Example.COM:8443/a"),
            Some("example.com".into())
        );
        assert_eq!(host_of("about:blank"), None);
    }
}
