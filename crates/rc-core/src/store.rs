//! On-disk stores: preferences, bookmarks and userscripts.
//!
//! Every write is atomic (temp file + rename) and every load falls back to
//! defaults instead of failing, so a corrupt JSON file can never stop the
//! browser from starting. This also fixes the Linux shell's old habit of
//! rewriting `prefs.json` with only the keys it happened to know about.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::{data_dir, SEARCH_ENGINES};

fn write_atomic(path: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

// ---------------------------------------------------------------- preferences

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NewTabShortcut {
    pub title: String,
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Prefs {
    pub schema_version: u32,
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
    pub startup_mode: crate::features::StartupMode,
    pub startup_urls: Vec<String>,
    pub new_tab_shortcuts: Vec<NewTabShortcut>,
    pub new_tab_background: String,
    pub new_tab_layout: String,
    pub new_tab_show_shortcuts: bool,
    pub new_tab_show_favorites: bool,
    pub shortcuts: BTreeMap<String, String>,
    pub download_dir: String,
    pub extensions_enabled: bool,
    pub vertical_tabs: bool,
    pub follow_system: bool,
    pub site_zoom: BTreeMap<String, f64>,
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
            schema_version: 2,
            theme: "light".to_string(),
            force_dark: false,
            antifp: true,
            strict: false,
            keep_session: false,
            restore_session: true,
            startup_mode: crate::features::StartupMode::NewTab,
            startup_urls: Vec::new(),
            new_tab_shortcuts: Vec::new(),
            new_tab_background: String::new(),
            new_tab_layout: "centered".to_string(),
            new_tab_show_shortcuts: true,
            new_tab_show_favorites: true,
            shortcuts: default_shortcuts(),
            download_dir: String::new(),
            extensions_enabled: false,
            vertical_tabs: false,
            follow_system: false,
            site_zoom: BTreeMap::new(),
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
        p.site_zoom.retain(|origin, zoom| {
            crate::features::origin_of(origin).as_ref() == Some(origin)
                && (0.25..=5.).contains(zoom)
        });
        p.startup_urls = crate::features::normalize_startup_urls(&p.startup_urls);
        p.new_tab_shortcuts.retain(|shortcut| {
            crate::features::safe_bookmark_url(&shortcut.url).is_some()
                && !shortcut.title.trim().is_empty()
        });
        p.new_tab_shortcuts.truncate(12);
        if !matches!(p.new_tab_layout.as_str(), "centered" | "compact") {
            p.new_tab_layout = "centered".into();
        }
        p.shortcuts = validate_shortcuts(&p.shortcuts);
        p
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if path.exists() {
            let raw = std::fs::read(&path)?;
            let old: serde_json::Value = serde_json::from_slice(&raw)?;
            let version = old["schema_version"].as_u64().unwrap_or(1);
            if version > 2 || !old.is_object() {
                return Err(std::io::Error::other(
                    "Unsupported preference file, preserved original",
                ));
            }
            if version < 2 {
                let backup = path.with_extension("json.bak");
                if !backup.exists() {
                    write_atomic(&backup, &raw)?;
                }
            }
        }
        let mut prefs = self.clone();
        prefs.schema_version = 2;
        let s = serde_json::to_string_pretty(&prefs)?;
        write_atomic(&path, s.as_bytes())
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
            "startup_mode" => {
                self.startup_mode = match value.as_str().unwrap_or("new_tab") {
                    "continue" => crate::features::StartupMode::Continue,
                    "specific_page" => crate::features::StartupMode::SpecificPage,
                    "multiple_pages" => crate::features::StartupMode::MultiplePages,
                    _ => crate::features::StartupMode::NewTab,
                }
            }
            "startup_urls" => {
                if let Some(urls) = value.as_array() {
                    self.startup_urls = crate::features::normalize_startup_urls(
                        &urls
                            .iter()
                            .filter_map(|url| url.as_str().map(str::to_string))
                            .collect::<Vec<_>>(),
                    );
                }
            }
            "new_tab_shortcuts" => {
                let Ok(shortcuts) = serde_json::from_value::<Vec<NewTabShortcut>>(value.clone())
                else {
                    return false;
                };
                self.new_tab_shortcuts = shortcuts
                    .into_iter()
                    .filter(|shortcut| {
                        crate::features::safe_bookmark_url(&shortcut.url).is_some()
                            && !shortcut.title.trim().is_empty()
                    })
                    .take(12)
                    .collect();
            }
            "new_tab_background" => {
                self.new_tab_background = value.as_str().unwrap_or("").to_string()
            }
            "new_tab_layout" => {
                self.new_tab_layout = match value.as_str().unwrap_or("centered") {
                    "compact" => "compact",
                    _ => "centered",
                }
                .into()
            }
            "new_tab_show_shortcuts" => {
                self.new_tab_show_shortcuts = value.as_bool().unwrap_or(self.new_tab_show_shortcuts)
            }
            "new_tab_show_favorites" => {
                self.new_tab_show_favorites = value.as_bool().unwrap_or(self.new_tab_show_favorites)
            }
            "shortcuts" => {
                let Ok(shortcuts) =
                    serde_json::from_value::<BTreeMap<String, String>>(value.clone())
                else {
                    return false;
                };
                self.shortcuts = validate_shortcuts(&shortcuts);
            }
            "download_dir" => {
                let path = value.as_str().unwrap_or("").trim();
                if path.is_empty() {
                    self.download_dir.clear();
                } else if std::path::Path::new(path).is_absolute() {
                    self.download_dir = path.to_string();
                }
            }
            "vertical_tabs" => self.vertical_tabs = value.as_bool().unwrap_or(self.vertical_tabs),
            "follow_system" => self.follow_system = value.as_bool().unwrap_or(self.follow_system),
            "extensions_enabled" => {
                self.extensions_enabled = value.as_bool().unwrap_or(self.extensions_enabled)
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

pub fn default_shortcuts() -> BTreeMap<String, String> {
    [
        ("new_tab", "Ctrl+T"),
        ("reopen", "Ctrl+Shift+T"),
        ("close_tab", "Ctrl+W"),
        ("focus_url", "Ctrl+L"),
        ("reload", "Ctrl+R"),
        ("find", "Ctrl+F"),
        ("bookmark", "Ctrl+D"),
        ("next_tab", "Ctrl+Tab"),
        ("previous_tab", "Ctrl+Shift+Tab"),
        ("zoom_in", "Ctrl++"),
        ("zoom_out", "Ctrl+-"),
        ("zoom_reset", "Ctrl+0"),
        ("quit", "Ctrl+Q"),
    ]
    .into_iter()
    .map(|(action, shortcut)| (action.into(), shortcut.into()))
    .collect()
}

pub fn validate_shortcuts(input: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let defaults = default_shortcuts();
    let mut validated = BTreeMap::new();
    let mut used = std::collections::HashSet::new();
    for action in defaults.keys() {
        let candidate = input
            .get(action)
            .filter(|binding| parse_shortcut(binding).is_some());
        let fallback = defaults.get(action).expect("known shortcut action");
        if (candidate.is_none() || candidate == Some(fallback))
            && used.insert(fallback.to_lowercase())
        {
            validated.insert(action.clone(), fallback.clone());
        }
    }
    for action in defaults.keys() {
        if validated.contains_key(action) {
            continue;
        }
        let Some(candidate) = input
            .get(action)
            .filter(|binding| parse_shortcut(binding).is_some())
        else {
            continue;
        };
        if used.insert(candidate.to_lowercase()) {
            validated.insert(action.clone(), candidate.clone());
        } else if let Some(fallback) = defaults.get(action) {
            if used.insert(fallback.to_lowercase()) {
                validated.insert(action.clone(), fallback.clone());
            }
        }
    }
    validated
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedShortcut {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: String,
}

pub fn parse_shortcut(raw: &str) -> Option<ParsedShortcut> {
    let plus_key = raw.trim().ends_with("++");
    let normalized = if plus_key {
        raw.trim().trim_end_matches('+').to_string()
    } else {
        raw.trim().to_string()
    };
    let mut parts: Vec<String> = normalized
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    if plus_key {
        parts.push("+".into());
    }
    if parts.is_empty() {
        return None;
    }
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut key = None;
    for part in parts {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" => alt = true,
            value if key.is_none() => key = Some(value.to_string()),
            _ => return None,
        }
    }
    let key = key?;
    if key.len() > 1 && !matches!(key.as_str(), "tab" | "escape" | "enter" | "f1" | "f5") {
        return None;
    }
    if !(ctrl || shift || alt || key.starts_with('f')) {
        return None;
    }
    Some(ParsedShortcut {
        ctrl,
        shift,
        alt,
        key,
    })
}

pub fn shortcut_action(
    shortcuts: &BTreeMap<String, String>,
    key: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> Option<String> {
    shortcuts.iter().find_map(|(action, binding)| {
        let parsed = parse_shortcut(binding)?;
        (parsed.ctrl == ctrl
            && parsed.shift == shift
            && parsed.alt == alt
            && parsed.key.eq_ignore_ascii_case(key))
        .then(|| action.clone())
    })
}

// ------------------------------------------------------------------ bookmarks

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BookmarkNode {
    pub id: String,
    pub title: String,
    pub url: Option<String>,
    pub favicon: Option<String>,
    pub favorite: bool,
    pub children: Vec<BookmarkNode>,
}

impl BookmarkNode {
    pub fn bookmark(
        id: impl Into<String>,
        title: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            url: Some(url.into()),
            favicon: None,
            favorite: false,
            children: Vec::new(),
        }
    }

    pub fn folder(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            url: None,
            favicon: None,
            favorite: false,
            children: Vec::new(),
        }
    }

    pub fn is_folder(&self) -> bool {
        self.url.is_none()
    }

    pub fn leaf(&self) -> Option<Bookmark> {
        self.url.as_ref().map(|url| Bookmark {
            title: self.title.clone(),
            url: url.clone(),
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct BookmarkStore {
    pub version: u32,
    pub roots: Vec<BookmarkNode>,
}

impl Default for BookmarkStore {
    fn default() -> Self {
        Self {
            version: 2,
            roots: Vec::new(),
        }
    }
}

impl BookmarkStore {
    pub fn from_legacy(items: Vec<Bookmark>) -> Self {
        let roots = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                BookmarkNode::bookmark(format!("bookmark-{}", index + 1), item.title, item.url)
            })
            .collect();
        Self { version: 2, roots }
    }

    pub fn from_json(raw: &str) -> Option<Self> {
        if let Ok(mut store) = serde_json::from_str::<Self>(raw) {
            if store.version == 2 {
                store.repair_ids();
                store.repair_favicons();
                return Some(store);
            }
            return None;
        }
        let legacy: Vec<Bookmark> = serde_json::from_str(raw).ok()?;
        Some(Self::from_legacy(legacy))
    }

    pub fn flatten(&self) -> Vec<Bookmark> {
        let mut out = Vec::new();
        Self::flatten_nodes(&self.roots, &mut out);
        out
    }

    pub fn favorite_bookmarks(&self) -> Vec<Bookmark> {
        let mut out = Vec::new();
        collect_favorites(&self.roots, &mut out);
        out
    }

    pub fn bookmark_count(&self) -> usize {
        self.roots.iter().map(count_bookmarks).sum()
    }

    fn flatten_nodes(nodes: &[BookmarkNode], out: &mut Vec<Bookmark>) {
        for node in nodes {
            if let Some(leaf) = node.leaf() {
                out.push(leaf);
            }
            Self::flatten_nodes(&node.children, out);
        }
    }

    pub fn find(&self, id: &str) -> Option<&BookmarkNode> {
        find_node(&self.roots, id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut BookmarkNode> {
        find_node_mut(&mut self.roots, id)
    }

    pub fn contains_url(&self, url: &str) -> bool {
        self.flatten().iter().any(|item| item.url == url)
    }

    pub fn next_id(&self) -> String {
        let used: std::collections::HashSet<&str> = self.roots.iter().flat_map(flat_ids).collect();
        for index in 1.. {
            let candidate = format!("bookmark-{index}");
            if !used.contains(candidate.as_str()) {
                return candidate;
            }
        }
        unreachable!()
    }

    pub fn add_bookmark(
        &mut self,
        parent: Option<&str>,
        title: String,
        url: String,
    ) -> Result<String, String> {
        let id = self.next_id();
        let node = BookmarkNode::bookmark(id.clone(), title, url);
        self.insert(parent, node)?;
        Ok(id)
    }

    pub fn add_folder(&mut self, parent: Option<&str>, title: String) -> Result<String, String> {
        let id = self.next_id();
        let node = BookmarkNode::folder(id.clone(), title);
        self.insert(parent, node)?;
        Ok(id)
    }

    fn insert(&mut self, parent: Option<&str>, node: BookmarkNode) -> Result<(), String> {
        match parent {
            Some(id) => {
                let Some(folder) = self.find_mut(id) else {
                    return Err("bookmark parent was not found".into());
                };
                if !folder.is_folder() {
                    return Err("bookmark parent is not a folder".into());
                }
                folder.children.push(node);
            }
            None => self.roots.push(node),
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Option<BookmarkNode> {
        take_node(&mut self.roots, id)
    }

    pub fn remove_url(&mut self, url: &str) -> bool {
        let Some(id) = find_url_id(&self.roots, url) else {
            return false;
        };
        self.remove(&id).is_some()
    }

    pub fn ids_for_url(&self, url: &str) -> Vec<String> {
        let mut ids = Vec::new();
        collect_url_ids(&self.roots, url, &mut ids);
        ids
    }

    pub fn rename(&mut self, id: &str, title: String) -> bool {
        let Some(node) = self.find_mut(id) else {
            return false;
        };
        node.title = title;
        true
    }

    pub fn edit_url(&mut self, id: &str, title: String, url: String) -> bool {
        let Some(node) = self.find_mut(id) else {
            return false;
        };
        if node.is_folder() {
            return false;
        }
        node.title = title;
        node.url = Some(url);
        true
    }

    pub fn set_favicon(&mut self, id: &str, favicon: Option<String>) -> bool {
        let Some(node) = self.find_mut(id) else {
            return false;
        };
        node.favicon = favicon;
        true
    }

    pub fn set_favorite(&mut self, id: &str, favorite: bool) -> bool {
        let Some(node) = self.find_mut(id) else {
            return false;
        };
        if node.is_folder() {
            return false;
        }
        node.favorite = favorite;
        true
    }

    pub fn move_node(
        &mut self,
        id: &str,
        parent: Option<&str>,
        index: usize,
    ) -> Result<(), String> {
        if parent == Some(id)
            || parent.is_some_and(|target| {
                self.find(id)
                    .is_some_and(|node| find_node(&node.children, target).is_some())
            })
        {
            return Err("a bookmark folder cannot contain itself".into());
        }
        let Some(node) = self.remove(id) else {
            return Err("bookmark was not found".into());
        };
        let target = match parent {
            Some(parent_id) => {
                let Some(folder) = self.find_mut(parent_id) else {
                    self.roots.push(node);
                    return Err("bookmark parent was not found".into());
                };
                if !folder.is_folder() {
                    self.roots.push(node);
                    return Err("bookmark parent is not a folder".into());
                }
                &mut folder.children
            }
            None => &mut self.roots,
        };
        target.insert(index.min(target.len()), node);
        Ok(())
    }

    pub fn merge(&mut self, incoming: Self) -> (usize, usize) {
        let mut existing_urls: std::collections::HashSet<String> =
            self.flatten().into_iter().map(|item| item.url).collect();
        let mut added = 0;
        let mut skipped = 0;
        for mut node in incoming.roots {
            let before = count_bookmarks(&node);
            retain_new_bookmarks(&mut node, &mut existing_urls);
            let after = count_bookmarks(&node);
            added += after;
            skipped += before - after;
            if !node.is_folder() || !node.children.is_empty() {
                self.roots.push(self.with_fresh_ids(node));
            }
        }
        (added, skipped)
    }

    fn with_fresh_ids(&self, mut node: BookmarkNode) -> BookmarkNode {
        let mut used: std::collections::HashSet<String> = self
            .roots
            .iter()
            .flat_map(flat_ids)
            .map(str::to_string)
            .collect();
        assign_ids(&mut node, &mut used);
        node
    }

    fn repair_ids(&mut self) {
        let mut used = std::collections::HashSet::new();
        for node in &mut self.roots {
            assign_ids(node, &mut used);
        }
    }

    fn repair_favicons(&mut self) {
        for node in &mut self.roots {
            sanitize_favicons(node);
        }
    }
}

fn find_node<'a>(nodes: &'a [BookmarkNode], id: &str) -> Option<&'a BookmarkNode> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, id) {
            return Some(found);
        }
    }
    None
}

fn find_node_mut<'a>(nodes: &'a mut [BookmarkNode], id: &str) -> Option<&'a mut BookmarkNode> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_node_mut(&mut node.children, id) {
            return Some(found);
        }
    }
    None
}

fn take_node(nodes: &mut Vec<BookmarkNode>, id: &str) -> Option<BookmarkNode> {
    if let Some(index) = nodes.iter().position(|node| node.id == id) {
        return Some(nodes.remove(index));
    }
    for node in nodes {
        if let Some(found) = take_node(&mut node.children, id) {
            return Some(found);
        }
    }
    None
}

fn find_url_id(nodes: &[BookmarkNode], url: &str) -> Option<String> {
    for node in nodes {
        if node.url.as_deref() == Some(url) {
            return Some(node.id.clone());
        }
        if let Some(found) = find_url_id(&node.children, url) {
            return Some(found);
        }
    }
    None
}

fn collect_url_ids(nodes: &[BookmarkNode], url: &str, ids: &mut Vec<String>) {
    for node in nodes {
        if node.url.as_deref() == Some(url) {
            ids.push(node.id.clone());
        }

        collect_url_ids(&node.children, url, ids);
    }
}

fn collect_favorites(nodes: &[BookmarkNode], out: &mut Vec<Bookmark>) {
    for node in nodes {
        if node.favorite {
            if let Some(bookmark) = node.leaf() {
                out.push(bookmark);
            }
        }
        collect_favorites(&node.children, out);
    }
}

fn flat_ids(node: &BookmarkNode) -> Box<dyn Iterator<Item = &str> + '_> {
    let nested = node.children.iter().flat_map(flat_ids);
    Box::new(std::iter::once(node.id.as_str()).chain(nested))
}

fn assign_ids(node: &mut BookmarkNode, used: &mut std::collections::HashSet<String>) {
    if node.id.is_empty() || !used.insert(node.id.clone()) {
        for index in 1.. {
            let candidate = format!("bookmark-{index}");
            if used.insert(candidate.clone()) {
                node.id = candidate;
                break;
            }
        }
    }
    for child in &mut node.children {
        assign_ids(child, used);
    }
}

fn sanitize_favicons(node: &mut BookmarkNode) {
    if node.favicon.as_deref().is_some_and(|url| {
        !url.starts_with("https://rustchrome.internal/favicons/")
            || !url.ends_with(".png")
            || url
                .trim_start_matches("https://rustchrome.internal/favicons/")
                .trim_end_matches(".png")
                .chars()
                .any(|character| !character.is_ascii_hexdigit() && character != '-')
    }) {
        node.favicon = None;
    }
    for child in &mut node.children {
        sanitize_favicons(child);
    }
}

fn count_bookmarks(node: &BookmarkNode) -> usize {
    usize::from(node.url.is_some()) + node.children.iter().map(count_bookmarks).sum::<usize>()
}

fn retain_new_bookmarks(node: &mut BookmarkNode, seen: &mut std::collections::HashSet<String>) {
    if let Some(url) = node.url.clone() {
        if !seen.insert(url) {
            node.children.clear();
            node.url = None;
            node.title.clear();
        }
    }
    for child in &mut node.children {
        retain_new_bookmarks(child, seen);
    }
    node.children
        .retain(|child| child.url.is_some() || child.is_folder() && !child.children.is_empty());
}

pub fn bookmarks_path() -> PathBuf {
    data_dir().join("bookmarks.json")
}

pub fn load_bookmarks() -> Vec<Bookmark> {
    load_bookmark_store().flatten()
}

pub fn load_bookmark_store() -> BookmarkStore {
    let Ok(raw) = std::fs::read_to_string(bookmarks_path()) else {
        return BookmarkStore::default();
    };
    let Some(store) = BookmarkStore::from_json(&raw) else {
        backup_unrecognized_schema(bookmarks_path(), &raw);
        return BookmarkStore::default();
    };
    if raw.trim_start().starts_with('[') {
        let backup = bookmarks_path().with_extension("json.bak");
        if !backup.exists() {
            let _ = std::fs::write(&backup, raw.as_bytes());
        }
        let _ = save_bookmark_store(&store);
    }
    store
}

pub fn save_bookmarks(items: &[Bookmark]) -> std::io::Result<()> {
    let mut existing = load_bookmark_store();
    let desired: std::collections::HashSet<&str> =
        items.iter().map(|item| item.url.as_str()).collect();
    retain_urls(&mut existing.roots, &desired);
    for item in items {
        if let Some(id) = find_url_id(&existing.roots, &item.url) {
            let _ = existing.edit_url(&id, item.title.clone(), item.url.clone());
        } else {
            let _ = existing.add_bookmark(None, item.title.clone(), item.url.clone());
        }
    }
    save_bookmark_store(&existing)
}

pub fn save_bookmark_store(store: &BookmarkStore) -> std::io::Result<()> {
    let path = bookmarks_path();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if is_future_version(&raw, 2) {
            backup_unrecognized_schema(path.clone(), &raw);
            return Err(std::io::Error::other(
                "bookmarks.json was written by a newer RustChrome version",
            ));
        }
    }
    if path.exists()
        && std::fs::read_to_string(&path).is_ok_and(|raw| raw.trim_start().starts_with('['))
    {
        let backup = path.with_extension("json.bak");
        if !backup.exists() {
            let _ = std::fs::copy(&path, backup);
        }
    }
    let encoded = serde_json::to_string_pretty(store)?;
    write_atomic(&path, encoded.as_bytes())
}

fn is_future_version(raw: &str, supported: u64) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| value.get("version").and_then(serde_json::Value::as_u64))
        .is_some_and(|version| version > supported)
}

fn backup_unrecognized_schema(path: PathBuf, raw: &str) {
    let backup = path.with_extension("json.bak");
    if !backup.exists() {
        let _ = std::fs::write(backup, raw.as_bytes());
    }
}

fn retain_urls(nodes: &mut Vec<BookmarkNode>, desired: &std::collections::HashSet<&str>) {
    nodes.retain_mut(|node| {
        if let Some(url) = node.url.as_deref() {
            return desired.contains(url);
        }
        retain_urls(&mut node.children, desired);
        !node.children.is_empty()
    });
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
            if c.is_control()
                || matches!(
                    c,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
            {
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
    fn startup_preferences_validate_and_deduplicate_urls() {
        let prefs = Prefs::from_json(
            r#"{"startup_mode":"multiple_pages","startup_urls":["https://one.test/","javascript:alert(1)","https://one.test/"]}"#,
        );
        assert_eq!(
            prefs.startup_mode,
            crate::features::StartupMode::MultiplePages
        );
        assert_eq!(prefs.startup_urls, vec!["https://one.test/"]);
    }

    #[test]
    fn keyboard_shortcuts_are_parsed_and_conflicts_repaired() {
        assert_eq!(
            shortcut_action(&default_shortcuts(), "+", true, false, false),
            Some("zoom_in".into())
        );
        let mut custom = default_shortcuts();
        custom.insert("close_tab".into(), "Ctrl+T".into());
        let repaired = validate_shortcuts(&custom);
        assert_ne!(repaired["close_tab"], repaired["new_tab"]);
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
        for bidi in [
            '\u{202a}', '\u{202b}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2069}',
        ] {
            assert!(!sanitize_filename(&format!("invoice{bidi}gpj.exe")).contains(bidi));
        }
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

    #[test]
    fn legacy_bookmarks_migrate_to_versioned_store() {
        let raw = r#"[{"title":"One","url":"https://one.test/"},{"title":"Two","url":"https://two.test/"}]"#;
        let store = BookmarkStore::from_json(raw).unwrap();
        assert_eq!(store.version, 2);
        assert_eq!(store.flatten().len(), 2);
        assert!(store.roots.iter().all(|node| !node.id.is_empty()));
    }

    #[test]
    fn bookmark_store_rejects_remote_favicon_surfaces() {
        let raw = r#"{"version":2,"roots":[{"id":"one","title":"One","url":"https://one.test/","favicon":"https://attacker.test/track.png","children":[]}]}"#;
        let store = BookmarkStore::from_json(raw).unwrap();
        assert!(store.roots[0].favicon.is_none());
    }

    #[test]
    fn bookmark_folders_support_safe_move_and_reorder() {
        let mut store = BookmarkStore::default();
        let folder = store.add_folder(None, "Work".into()).unwrap();
        let child = store
            .add_bookmark(None, "Example".into(), "https://example.test/".into())
            .unwrap();
        store.move_node(&child, Some(&folder), 0).unwrap();
        assert_eq!(store.find(&folder).unwrap().children[0].id, child);
        assert!(store.move_node(&folder, Some(&folder), 0).is_err());
        let first = store
            .add_bookmark(Some(&folder), "First".into(), "https://first.test/".into())
            .unwrap();
        store.move_node(&first, Some(&folder), 0).unwrap();
        assert_eq!(store.find(&folder).unwrap().children[0].id, first);
    }

    #[test]
    fn bookmark_merge_deduplicates_across_import_roots() {
        let mut store = BookmarkStore::default();
        let one = BookmarkStore::from_json(
            r#"{"version":2,"roots":[
                {"id":"a","title":"A","url":"https://same.test/","children":[]},
                {"id":"b","title":"B","url":"https://same.test/","children":[]}]} "#,
        )
        .unwrap();
        let (added, skipped) = store.merge(one);
        assert_eq!((added, skipped), (1, 1));
    }

    #[test]
    fn bookmark_merge_deduplicates_within_one_imported_folder() {
        let mut store = BookmarkStore::default();
        let incoming = BookmarkStore::from_json(
            r#"{"version":2,"roots":[{"id":"folder","title":"Folder","url":null,"children":[
                {"id":"a","title":"A","url":"https://same.test/","children":[]},
                {"id":"b","title":"B","url":"https://same.test/","children":[]}]}]}"#,
        )
        .unwrap();
        let (added, skipped) = store.merge(incoming);
        assert_eq!((added, skipped), (1, 1));
        assert_eq!(store.flatten().len(), 1);
    }

    #[test]
    fn future_bookmark_schema_is_not_accepted() {
        assert!(BookmarkStore::from_json(r#"{"version":99,"roots":[]}"#).is_none());
    }
}
