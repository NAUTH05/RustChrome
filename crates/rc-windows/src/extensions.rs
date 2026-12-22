//! Managed unpacked Chromium extension integration for WebView2.
//!
//! Extensions are installed only into the Standard content profile. Rust does
//! not emulate extension APIs: WebView2 loads the manifest and owns execution.
//! The browser validates and copies the unpacked directory before calling the
//! profile API, and stores only the metadata needed for management.

mod crx;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
};
use windows::core::{Interface, PWSTR};

use crate::webview;

const MAX_EXTENSION_BYTES: u64 = 50 * 1024 * 1024;
const MAX_EXTENSION_FILES: usize = 1_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ExtensionRecord {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest_version: u32,
    pub path: String,
    pub enabled: bool,
    pub pinned: bool,
    pub description: String,
    pub access: Vec<String>,
    pub signed: bool,
    pub icon: Option<String>,
    pub options_page: Option<String>,
    pub action_page: Option<String>,
}

impl ExtensionRecord {
    pub fn allows_url(&self, url: &str) -> bool {
        [self.options_page.as_deref(), self.action_page.as_deref()]
            .into_iter()
            .flatten()
            .any(|relative| extension_url(&self.id, relative) == url)
    }

    pub fn launch_url(&self) -> Option<String> {
        self.action_page
            .as_deref()
            .or(self.options_page.as_deref())
            .map(|relative| extension_url(&self.id, relative))
    }

    pub fn options_url(&self) -> Option<String> {
        self.options_page
            .as_deref()
            .map(|relative| extension_url(&self.id, relative))
    }

    pub fn action_url(&self) -> Option<String> {
        self.action_page
            .as_deref()
            .map(|relative| extension_url(&self.id, relative))
    }
}

#[derive(Debug)]
pub struct PreparedExtension {
    pub record: ExtensionRecord,
    pub stage: tempfile::TempDir,
}

#[derive(Clone, Debug)]
pub struct NativeExtension {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

pub fn extension_url(id: &str, relative: &str) -> String {
    format!("chrome-extension://{id}/{relative}")
}

pub fn catalog_path() -> PathBuf {
    rc_core::data_dir().join("extensions.json")
}

pub fn load_catalog() -> Vec<ExtensionRecord> {
    std::fs::read_to_string(catalog_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_catalog(records: &[ExtensionRecord]) -> Result<(), String> {
    let path = catalog_path();
    if path.exists() {
        let raw = std::fs::read(&path).map_err(|e| e.to_string())?;
        let old: Vec<ExtensionRecord> = serde_json::from_slice(&raw)
            .map_err(|_| "Invalid extension catalog, preserved original")?;
        if old.iter().any(|r| r.schema_version > 2) {
            return Err("Newer extension catalog, preserved original".into());
        }
        let backup = path.with_extension("json.bak");
        if old.iter().any(|r| r.schema_version < 2) && !backup.exists() {
            let temp = path.with_extension("bak.tmp");
            std::fs::write(&temp, raw)
                .and_then(|()| std::fs::rename(temp, backup))
                .map_err(|e| format!("Back up extensions: {e}"))?;
        }
    }
    let mut records = records.to_vec();
    for record in &mut records {
        record.schema_version = 2;
    }
    let encoded = serde_json::to_string_pretty(&records)
        .map_err(|error| format!("encode extensions: {error}"))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, encoded).map_err(|error| format!("write extensions: {error}"))?;
    std::fs::rename(&tmp, path).map_err(|error| format!("replace extensions: {error}"))
}

pub fn prepare_install(source: &Path) -> Result<PreparedExtension, String> {
    if !source.is_absolute()
        || !matches!(source.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return Err(
            "Choose a local absolute directory or signed .crx file. Store URLs are unsupported."
                .into(),
        );
    }
    for part in source.ancestors() {
        check_link(part)?;
    }
    let root = rc_core::data_dir().join("extensions");
    check_link(&rc_core::data_dir())?;
    let installed = root.join("installed");
    for dir in [&root, &installed] {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        check_link(dir)?;
    }
    let stage = tempfile::Builder::new()
        .prefix("mv3-")
        .tempdir_in(&installed)
        .map_err(|e| e.to_string())?;
    let destination = stage.path();
    let mut id = String::new();
    let signed = source.is_file();
    let key = if signed {
        let mut bytes = Vec::new();
        std::fs::File::open(source)
            .map_err(|e| e.to_string())?
            .take(MAX_EXTENSION_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let (zip, identity, key) = crx::verify(&bytes)?;
        crx::extract(zip, destination)?;
        id = identity;
        Some(key)
    } else {
        if destination
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(source.canonicalize().map_err(|e| e.to_string())?)
        {
            return Err("Choose only the extension folder".into());
        }
        let mut bytes = MAX_EXTENSION_BYTES;
        let mut count = MAX_EXTENSION_FILES;
        copy_files(source, source, destination, &mut bytes, &mut count)?;
        None
    };
    let manifest_path = destination.join("manifest.json");
    if !manifest_path.is_file()
        || manifest_path.metadata().map_err(|e| e.to_string())?.len() > 512 * 1024
    {
        return Err("Missing or oversized manifest.json".into());
    }
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).map_err(|e| e.to_string())?)
            .map_err(|e| format!("Invalid manifest: {e}"))?;
    if !manifest.is_object() {
        return Err("Expected a manifest object".into());
    }
    // The runtime loads the staged folder as an unpacked extension. Bind its
    // identity to the verified key and disallow unsigned identity overrides.
    if let Some(key) = key {
        if manifest
            .get("key")
            .is_some_and(|v| v.as_str() != Some(&key))
        {
            return Err("Manifest key conflicts with CRX signer".into());
        }
        manifest["key"] = Value::String(key);
    } else if manifest.get("key").is_some() {
        return Err(
            "Unpacked extensions cannot override their identity. Use a signed CRX3.".into(),
        );
    }
    // No external update channels. Always load exactly the object reviewed.
    manifest.as_object_mut().unwrap().remove("update_url");
    std::fs::write(&manifest_path, manifest.to_string()).map_err(|e| e.to_string())?;
    let manifest_version = manifest
        .get("manifest_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Manifest is missing manifest_version".to_string())?;
    if manifest_version != 3 {
        return Err("Only Manifest V3 extensions are supported".into());
    }
    let name = manifest
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| "Manifest is missing a name".to_string())?
        .trim()
        .to_string();
    if name.starts_with("__MSG_") {
        return Err("Localized extension names must resolve to plain text".into());
    }
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .filter(|version| !version.trim().is_empty())
        .ok_or_else(|| "Manifest is missing a version".to_string())?
        .to_string();

    let mut referenced = Vec::new();
    collect_string_path(
        &manifest,
        &["background", "service_worker"],
        &mut referenced,
    );
    collect_string_path(&manifest, &["options_page"], &mut referenced);
    collect_string_path(&manifest, &["options_ui", "page"], &mut referenced);
    collect_string_path(&manifest, &["action", "default_popup"], &mut referenced);
    collect_string_path(&manifest, &["side_panel", "default_path"], &mut referenced);
    collect_string_path(&manifest, &["devtools_page"], &mut referenced);
    collect_path_map(&manifest, "icons", &mut referenced);
    collect_nested_path_map(&manifest, "action", "default_icon", &mut referenced);
    if let Some(overrides) = manifest
        .get("chrome_url_overrides")
        .and_then(Value::as_object)
    {
        for path in overrides.values().filter_map(Value::as_str) {
            referenced.push(path.to_string());
        }
    }
    if let Some(scripts) = manifest.get("content_scripts").and_then(Value::as_array) {
        for script in scripts {
            collect_path_array(script, "js", &mut referenced);
            collect_path_array(script, "css", &mut referenced);
        }
    }
    if name.len() > 256
        || name.chars().any(char::is_control)
        || version.split('.').count() > 4
        || !version
            .split('.')
            .all(|s| s.parse::<u16>().is_ok() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("Invalid extension name or version".into());
    }
    for pointer in [
        "/sandbox/pages",
        "/declarative_net_request/rule_resources",
        "/web_accessible_resources",
    ] {
        if let Some(items) = manifest.pointer(pointer) {
            for item in items.as_array().ok_or("Invalid manifest resources")? {
                if pointer == "/web_accessible_resources" {
                    for res in item["resources"]
                        .as_array()
                        .ok_or("Invalid web resources")?
                    {
                        referenced.push(res.as_str().ok_or("Invalid resource path")?.into())
                    }
                } else {
                    referenced.push(
                        item.as_str()
                            .or_else(|| item["path"].as_str())
                            .ok_or("Missing resource path")?
                            .into(),
                    )
                }
            }
        }
    }
    for relative in &referenced {
        if !resolve_manifest_file(destination, relative)?.is_file() {
            return Err(format!("Missing extension file: {relative}"));
        }
    }
    let access = review_access(&manifest)?;
    let icon = manifest
        .pointer("/action/default_icon")
        .or_else(|| manifest.get("icons"))
        .and_then(|icons| {
            let path = icons.as_str().or_else(|| {
                ["32", "24", "16", "48", "64", "128"]
                    .iter()
                    .find_map(|size| icons[*size].as_str())
            })?;
            let file = resolve_manifest_file(destination, path).ok()?;
            if file.metadata().ok()?.len() > 32768 {
                return None;
            }
            let bytes = std::fs::read(file).ok()?;
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                || bytes.len() < 24
                || bytes[16..24]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|v| u32::from_be_bytes(*v) > 256)
            {
                return None;
            }
            Some(format!(
                "data:image/png;base64,{}",
                crate::pages::base64_encode(&bytes)
            ))
        });
    let record = ExtensionRecord {
        id,
        name,
        version,
        manifest_version: 3,
        path: destination.to_string_lossy().into_owned(),
        description: manifest["description"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(256)
            .collect(),
        access,
        signed,
        icon,
        options_page: manifest_path_value(&manifest, "options_page")
            .or_else(|| nested_manifest_path(&manifest, "options_ui", "page")),
        action_page: nested_manifest_path(&manifest, "action", "default_popup"),
        ..Default::default()
    };
    Ok(PreparedExtension { record, stage })
}

fn review_access(manifest: &Value) -> Result<Vec<String>, String> {
    let mut access = Vec::new();
    let mut add = |label: &str, values: &Value, host: bool| -> Result<(), String> {
        for v in values.as_array().ok_or("Invalid permissions list")? {
            let p = v.as_str().ok_or("Expected permission string")?;
            if access.len() >= 128 || p.len() > 256 || p.chars().any(char::is_control) {
                return Err("Invalid or excessive permissions".into());
            }
            if host {
                if p != "<all_urls>"
                    && !p.split_once("://").is_some_and(|(scheme, rest)| {
                        matches!(scheme, "*" | "http" | "https")
                            && rest.split_once('/').is_some_and(|(domain, _)| {
                                domain == "*"
                                    || domain.strip_prefix("*.").unwrap_or(domain).split('.').all(
                                        |label| {
                                            !label.is_empty()
                                                && label.len() <= 63
                                                && !label.starts_with('-')
                                                && !label.ends_with('-')
                                                && label
                                                    .bytes()
                                                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                                        },
                                    )
                            })
                    })
                {
                    return Err(format!("Unsupported site access: {p}"));
                }
            } else if !matches!(
                p,
                "storage"
                    | "activeTab"
                    | "tabs"
                    | "scripting"
                    | "alarms"
                    | "contextMenus"
                    | "notifications"
                    | "webNavigation"
                    | "webRequest"
                    | "unlimitedStorage"
                    | "declarativeNetRequest"
                    | "declarativeNetRequestFeedback"
                    | "declarativeNetRequestWithHostAccess"
                    | "clipboardWrite"
                    | "clipboardRead"
                    | "offscreen"
                    | "sidePanel"
                    | "i18n"
                    | "downloads"
                    | "cookies"
                    | "bookmarks"
                    | "history"
                    | "identity"
                    | "idle"
                    | "commands"
                    | "menus"
                    | "fontSettings"
                    | "tts"
                    | "userScripts"
                    | "search"
            ) {
                return Err(format!("Unsupported permission: {p}"));
            }
            access.push(format!("{label}: {p}"));
        }
        Ok(())
    };
    for k in [
        "permissions",
        "optional_permissions",
        "host_permissions",
        "optional_host_permissions",
    ] {
        if let Some(v) = manifest.get(k) {
            add(k, v, k.contains("host"))?
        }
    }
    if let Some(scripts) = manifest.get("content_scripts") {
        for script in scripts.as_array().ok_or("Invalid content scripts")? {
            add("Inject scripts", &script["matches"], true)?;
        }
    }
    Ok(access)
}

pub fn profile_for_webview(webview: &ICoreWebView2) -> Result<ICoreWebView2Profile, String> {
    unsafe {
        webview
            .cast::<ICoreWebView2_13>()
            .map_err(|error| format!("WebView2 profile unavailable: {error}"))?
            .Profile()
            .map_err(|error| format!("WebView2 profile unavailable: {error}"))
    }
}

pub fn profile_supports_extensions(profile: &ICoreWebView2Profile) -> bool {
    profile.cast::<ICoreWebView2Profile7>().is_ok()
}

pub fn add(
    profile: &ICoreWebView2Profile,
    path: &str,
    on_complete: impl Fn(Result<NativeExtension, String>) + 'static,
) -> Result<(), String> {
    let profile = profile
        .cast::<ICoreWebView2Profile7>()
        .map_err(|error| format!("extension API unavailable: {error}"))?;
    let handler =
        ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, extension| {
            let result = match (hr, extension) {
                (Ok(()), Some(extension)) => native_extension(&extension),
                (Err(error), _) => Err(format!("install extension: {error}")),
                _ => Err("WebView2 returned no extension".into()),
            };
            on_complete(result);
            Ok(())
        }));
    unsafe {
        profile
            .AddBrowserExtension(&windows::core::HSTRING::from(path), &handler)
            .map_err(|error| format!("install extension: {error}"))
    }
}

pub fn list(
    profile: &ICoreWebView2Profile,
    on_complete: impl Fn(Result<Vec<NativeExtension>, String>) + 'static,
) -> Result<(), String> {
    let profile = profile
        .cast::<ICoreWebView2Profile7>()
        .map_err(|error| format!("extension API unavailable: {error}"))?;
    let handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, collection| {
            let result = match (hr, collection) {
                (Ok(()), Some(collection)) => read_extensions(&collection),
                (Err(error), _) => Err(format!("list extensions: {error}")),
                _ => Err("WebView2 returned no extension list".into()),
            };
            on_complete(result);
            Ok(())
        }));
    unsafe {
        profile
            .GetBrowserExtensions(&handler)
            .map_err(|error| format!("list extensions: {error}"))
    }
}

pub fn set_enabled(
    profile: &ICoreWebView2Profile,
    id: &str,
    enabled: bool,
    on_complete: impl Fn(Result<(), String>) + 'static,
) -> Result<(), String> {
    let target = id.to_string();
    let profile = profile
        .cast::<ICoreWebView2Profile7>()
        .map_err(|error| format!("extension API unavailable: {error}"))?;
    let complete: ExtensionCompletion =
        std::rc::Rc::new(std::cell::RefCell::new(Some(Box::new(on_complete))));
    let completion = complete.clone();
    let handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, collection| {
            if let Err(error) = hr {
                complete_once(&completion, Err(format!("list extensions: {error}")));
                return Ok(());
            }
            let Some(collection) = collection else {
                complete_once(
                    &completion,
                    Err("WebView2 returned no extension list".into()),
                );
                return Ok(());
            };
            let extension = match find_extension(&collection, &target) {
                Ok(Some(extension)) => extension,
                Ok(None) => {
                    complete_once(
                        &completion,
                        Err("Extension was not found in the Standard profile".into()),
                    );
                    return Ok(());
                }
                Err(error) => {
                    complete_once(&completion, Err(error));
                    return Ok(());
                }
            };
            let operation_complete = completion.clone();
            let handler = BrowserExtensionEnableCompletedHandler::create(Box::new(move |hr| {
                complete_once(
                    &operation_complete,
                    hr.map_err(|error| format!("change extension state: {error}")),
                );
                Ok(())
            }));
            if let Err(error) = unsafe { extension.Enable(enabled, &handler) } {
                complete_once(&completion, Err(format!("change extension state: {error}")));
            }
            Ok(())
        }));
    unsafe {
        profile
            .GetBrowserExtensions(&handler)
            .map_err(|error| format!("list extensions: {error}"))
    }
}

pub fn remove(
    profile: &ICoreWebView2Profile,
    id: &str,
    on_complete: impl Fn(Result<(), String>) + 'static,
) -> Result<(), String> {
    let target = id.to_string();
    let profile = profile
        .cast::<ICoreWebView2Profile7>()
        .map_err(|error| format!("extension API unavailable: {error}"))?;
    let complete: ExtensionCompletion =
        std::rc::Rc::new(std::cell::RefCell::new(Some(Box::new(on_complete))));
    let completion = complete.clone();
    let handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, collection| {
            if let Err(error) = hr {
                complete_once(&completion, Err(format!("list extensions: {error}")));
                return Ok(());
            }
            let Some(collection) = collection else {
                complete_once(
                    &completion,
                    Err("WebView2 returned no extension list".into()),
                );
                return Ok(());
            };
            let extension = match find_extension(&collection, &target) {
                Ok(Some(extension)) => extension,
                Ok(None) => {
                    complete_once(
                        &completion,
                        Err("Extension was not found in the Standard profile".into()),
                    );
                    return Ok(());
                }
                Err(error) => {
                    complete_once(&completion, Err(error));
                    return Ok(());
                }
            };
            let operation_complete = completion.clone();
            let handler = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |hr| {
                complete_once(
                    &operation_complete,
                    hr.map_err(|error| format!("remove extension: {error}")),
                );
                Ok(())
            }));
            if let Err(error) = unsafe { extension.Remove(&handler) } {
                complete_once(&completion, Err(format!("remove extension: {error}")));
            }
            Ok(())
        }));
    unsafe {
        profile
            .GetBrowserExtensions(&handler)
            .map_err(|error| format!("list extensions: {error}"))
    }
}

type ExtensionCompletion = std::rc::Rc<std::cell::RefCell<Option<Box<dyn Fn(Result<(), String>)>>>>;

fn complete_once(completion: &ExtensionCompletion, result: Result<(), String>) {
    if let Some(callback) = completion.borrow_mut().take() {
        callback(result);
    }
}

fn find_extension(
    collection: &ICoreWebView2BrowserExtensionList,
    id: &str,
) -> Result<Option<ICoreWebView2BrowserExtension>, String> {
    unsafe {
        let mut count = 0;
        collection
            .Count(&mut count)
            .map_err(|error| format!("count extensions: {error}"))?;
        for index in 0..count {
            let extension = collection
                .GetValueAtIndex(index)
                .map_err(|error| format!("read extension {index}: {error}"))?;
            let mut candidate = PWSTR::null();
            extension
                .Id(&mut candidate)
                .map_err(|error| format!("read extension id: {error}"))?;
            if webview::take(candidate) == id {
                return Ok(Some(extension));
            }
        }
    }
    Ok(None)
}

fn read_extensions(
    collection: &ICoreWebView2BrowserExtensionList,
) -> Result<Vec<NativeExtension>, String> {
    unsafe {
        let mut count = 0;
        collection
            .Count(&mut count)
            .map_err(|error| format!("count extensions: {error}"))?;
        let mut result = Vec::with_capacity(count as usize);
        for index in 0..count {
            let extension = collection
                .GetValueAtIndex(index)
                .map_err(|error| format!("read extension {index}: {error}"))?;
            result.push(native_extension(&extension)?);
        }
        Ok(result)
    }
}

fn native_extension(extension: &ICoreWebView2BrowserExtension) -> Result<NativeExtension, String> {
    unsafe {
        let mut id = PWSTR::null();
        extension
            .Id(&mut id)
            .map_err(|error| format!("extension id: {error}"))?;
        let id = webview::take(id);
        let mut name = PWSTR::null();
        extension
            .Name(&mut name)
            .map_err(|error| format!("extension name: {error}"))?;
        let name = webview::take(name);
        let mut enabled = windows::core::BOOL(0);
        extension
            .IsEnabled(&mut enabled)
            .map_err(|error| format!("extension state: {error}"))?;
        Ok(NativeExtension {
            id,
            name,
            enabled: enabled.as_bool(),
        })
    }
}

fn collect_string_path(value: &Value, segments: &[&str], out: &mut Vec<String>) {
    let mut current = value;
    for segment in segments {
        let Some(next) = current.get(segment) else {
            return;
        };
        current = next;
    }
    if let Some(path) = current.as_str() {
        out.push(path.to_string());
    }
}

fn collect_path_array(value: &Value, key: &str, out: &mut Vec<String>) {
    let Some(paths) = value.get(key).and_then(Value::as_array) else {
        return;
    };
    for path in paths.iter().filter_map(Value::as_str) {
        out.push(path.to_string());
    }
}

fn collect_path_map(value: &Value, key: &str, out: &mut Vec<String>) {
    if let Some(paths) = value.get(key) {
        if let Some(path) = paths.as_str() {
            out.push(path.to_string());
        } else if let Some(paths) = paths.as_object() {
            for path in paths.values().filter_map(Value::as_str) {
                out.push(path.to_string());
            }
        }
    }
}

fn collect_nested_path_map(value: &Value, object: &str, key: &str, out: &mut Vec<String>) {
    if let Some(object) = value.get(object) {
        collect_path_map(object, key, out);
    }
}

fn manifest_path_value(manifest: &Value, key: &str) -> Option<String> {
    manifest
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn nested_manifest_path(manifest: &Value, object: &str, key: &str) -> Option<String> {
    manifest
        .get(object)
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn safe_path(relative: &str) -> Result<&str, String> {
    if relative.len() > 240
        || relative.split('/').count() > 20
        || relative.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase();
            part.is_empty()
                || part.ends_with([' ', '.'])
                || part
                    .chars()
                    .any(|c| c.is_control() || "\\:*?\"<>|#%~".contains(c))
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem[3..].chars().any(char::is_numeric))
        })
    {
        return Err(format!("Unsafe extension path: {relative}"));
    }
    Ok(relative)
}
fn resolve_manifest_file(root: &Path, relative: &str) -> Result<PathBuf, String> {
    Ok(root.join(safe_path(relative)?))
}
fn check_link(path: &Path) -> Result<std::fs::Metadata, String> {
    let meta =
        std::fs::symlink_metadata(path).map_err(|e| format!("Inspect extension files: {e}"))?;
    if meta.file_attributes() & 0x400 != 0 {
        return Err("Links, junctions and reparse points are not allowed".into());
    }
    Ok(meta)
}
fn copy_files(
    root: &Path,
    source: &Path,
    destination: &Path,
    bytes: &mut u64,
    count: &mut usize,
) -> Result<(), String> {
    for file in std::fs::read_dir(source).map_err(|e| e.to_string())? {
        *count = count.checked_sub(1).ok_or("Too many extension files")?;
        let path = file.map_err(|e| e.to_string())?.path();
        let meta = check_link(&path)?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "Invalid extension folder")?
            .to_str()
            .ok_or("Invalid file name")?
            .replace('\\', "/");
        let target = destination.join(safe_path(&relative)?);
        if meta.is_dir() {
            std::fs::create_dir(target).map_err(|e| e.to_string())?;
            copy_files(root, &path, destination, bytes, count)?;
        } else {
            *bytes = bytes
                .checked_sub(meta.len())
                .ok_or("Extension exceeds 50 MiB")?;
            let mut input = std::fs::File::open(path)
                .map_err(|e| e.to_string())?
                .take(meta.len() + 1);
            let mut output = std::fs::File::create_new(target).map_err(|e| e.to_string())?;
            if std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())? != meta.len() {
                return Err("Extension changed during copy".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_paths_reject_escape_and_absolute_values() {
        let root = std::env::temp_dir();
        assert!(resolve_manifest_file(&root, "../secret.js").is_err());
        assert!(resolve_manifest_file(&root, "C:\\secret.js").is_err());
        assert!(resolve_manifest_file(&root, "scripts/main.js").is_ok());
    }

    #[test]
    fn windows_aliases_and_alternate_streams_are_invalid() {
        for path in [
            "f.js:secret",
            "CON.txt",
            "LPT2.txt",
            "dir/./a",
            "dir/a.",
            "dir//a",
            "C:/foo",
            "a/%2e%2e/b",
            "PROGRA~1/b",
            "dir/a ",
        ] {
            assert!(safe_path(path).is_err(), "{path}");
        }
    }

    #[test]
    fn review_rejects_unsupported_permissions_and_host_patterns() {
        for value in [
            serde_json::json!({"permissions":["nativeMessaging"]}),
            serde_json::json!({"content_scripts":[{"matches":["chrome://*/"]}]}),
            serde_json::json!({"optional_host_permissions":["https://*test.example/*"]}),
        ] {
            assert!(review_access(&value).is_err());
        }
        assert_eq!(review_access(&serde_json::json!({"permissions":["storage"],"host_permissions":["https://*.example.org/*"]})).unwrap().len(),2);
    }

    #[test]
    fn manifest_resource_paths_include_icons_and_pages() {
        let manifest = serde_json::json!({
            "icons": {"16": "icons/16.png"},
            "action": {"default_icon": {"32": "icons/32.png"}},
            "devtools_page": "devtools.html",
            "side_panel": {"default_path": "side.html"}
        });
        let mut paths = Vec::new();
        collect_path_map(&manifest, "icons", &mut paths);
        collect_nested_path_map(&manifest, "action", "default_icon", &mut paths);
        collect_string_path(&manifest, &["devtools_page"], &mut paths);
        collect_string_path(&manifest, &["side_panel", "default_path"], &mut paths);
        assert_eq!(paths.len(), 4);
    }

    #[test]
    fn extension_urls_are_exact_and_path_scoped() {
        let record = ExtensionRecord {
            id: "abc".into(),
            options_page: Some("options.html".into()),
            action_page: Some("popup.html".into()),
            ..Default::default()
        };
        assert!(record.allows_url("chrome-extension://abc/options.html"));
        assert!(!record.allows_url("chrome-extension://abc/options.html.evil"));
        assert!(!record.allows_url("chrome-extension://abc2/options.html"));
    }
}
