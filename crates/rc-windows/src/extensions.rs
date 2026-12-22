//! Managed unpacked Chromium extension integration for WebView2.
//!
//! Extensions are installed only into the Standard content profile. Rust does
//! not emulate extension APIs: WebView2 loads the manifest and owns execution.
//! The browser validates and copies the unpacked directory before calling the
//! profile API, and stores only the metadata needed for management.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};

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
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest_version: u32,
    pub path: String,
    pub enabled: bool,
    pub pinned: bool,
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

#[derive(Clone, Debug)]
pub struct PreparedExtension {
    pub name: String,
    pub version: String,
    pub manifest_version: u32,
    pub path: PathBuf,
    pub options_page: Option<String>,
    pub action_page: Option<String>,
    pub created: bool,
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
        let backup = path.with_extension("json.bak");
        if !backup.exists() {
            let _ = std::fs::copy(&path, backup);
        }
    }
    let encoded = serde_json::to_string_pretty(records)
        .map_err(|error| format!("encode extensions: {error}"))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, encoded).map_err(|error| format!("write extensions: {error}"))?;
    std::fs::rename(&tmp, path).map_err(|error| format!("replace extensions: {error}"))
}

pub fn prepare_install(source: &Path) -> Result<PreparedExtension, String> {
    let source = source
        .canonicalize()
        .map_err(|error| format!("open extension directory: {error}"))?;
    if !source.is_dir() {
        return Err("Extension install requires an unpacked directory".into());
    }
    let manifest_path = source.join("manifest.json");
    if !manifest_path.is_file() {
        return Err("Extension directory is missing manifest.json".into());
    }
    let manifest_text = std::fs::read_to_string(&manifest_path)
        .map_err(|error| format!("read manifest: {error}"))?;
    let manifest: Value =
        serde_json::from_str(&manifest_text).map_err(|error| format!("parse manifest: {error}"))?;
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
    for relative in &referenced {
        let target = resolve_manifest_file(&source, relative)?;
        if !target.is_file() {
            return Err(format!("Extension file is missing: {relative}"));
        }
    }

    let (total_bytes, file_count) = inventory_directory(&source)?;
    if total_bytes > MAX_EXTENSION_BYTES {
        return Err("Extension is larger than the 50 MB install limit".into());
    }
    if file_count > MAX_EXTENSION_FILES {
        return Err("Extension contains too many files".into());
    }

    let install_root = rc_core::data_dir().join("extensions").join("installed");
    std::fs::create_dir_all(&install_root)
        .map_err(|error| format!("create extension directory: {error}"))?;
    let mut hasher = DefaultHasher::new();
    source.to_string_lossy().hash(&mut hasher);
    name.hash(&mut hasher);
    let destination = install_root.join(format!("{:016x}", hasher.finish()));
    if destination.exists() {
        let previous =
            std::fs::read_to_string(destination.join("manifest.json")).unwrap_or_default();
        if previous == manifest_text {
            return Ok(PreparedExtension {
                name,
                version,
                manifest_version: manifest_version as u32,
                path: destination,
                options_page: manifest_path_value(&manifest, "options_page")
                    .or_else(|| nested_manifest_path(&manifest, "options_ui", "page")),
                action_page: nested_manifest_path(&manifest, "action", "default_popup"),
                created: false,
            });
        }
        return Err("An extension with this managed path is already installed".into());
    }
    if let Err(error) = copy_directory(&source, &destination, total_bytes, file_count) {
        let _ = std::fs::remove_dir_all(&destination);
        return Err(error);
    }
    Ok(PreparedExtension {
        name,
        version,
        manifest_version: manifest_version as u32,
        path: destination,
        options_page: manifest_path_value(&manifest, "options_page")
            .or_else(|| nested_manifest_path(&manifest, "options_ui", "page")),
        action_page: nested_manifest_path(&manifest, "action", "default_popup"),
        created: true,
    })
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
    prepared: &PreparedExtension,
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
            .AddBrowserExtension(
                &windows::core::HSTRING::from(prepared.path.to_string_lossy().as_ref()),
                &handler,
            )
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

fn resolve_manifest_file(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("Unsafe extension path: {relative}"));
    }
    let joined = root.join(path);
    if !joined.starts_with(root) {
        return Err(format!(
            "Extension path escapes install directory: {relative}"
        ));
    }
    Ok(joined)
}

fn inventory_directory(root: &Path) -> Result<(u64, usize), String> {
    let mut total = 0;
    let mut files = 0;
    visit_directory(root, &mut total, &mut files)?;
    Ok((total, files))
}

fn visit_directory(root: &Path, bytes: &mut u64, files: &mut usize) -> Result<(), String> {
    for entry in std::fs::read_dir(root).map_err(|error| format!("read extension: {error}"))? {
        let entry = entry.map_err(|error| format!("read extension: {error}"))?;
        let metadata = std::fs::symlink_metadata(entry.path())
            .map_err(|error| format!("inspect extension: {error}"))?;
        if metadata.file_type().is_symlink() {
            return Err("Extension symlinks are not allowed".into());
        }
        if metadata.is_dir() {
            visit_directory(&entry.path(), bytes, files)?;
        } else if metadata.is_file() {
            *bytes = bytes.saturating_add(metadata.len());
            *files += 1;
            if *bytes > MAX_EXTENSION_BYTES || *files > MAX_EXTENSION_FILES {
                return Err("Extension exceeds install limits".into());
            }
        }
    }
    Ok(())
}

fn copy_directory(
    source: &Path,
    destination: &Path,
    expected_bytes: u64,
    expected_files: usize,
) -> Result<(), String> {
    let mut copied_bytes = 0;
    let mut copied_files = 0;
    copy_directory_inner(
        source,
        destination,
        source,
        &mut copied_bytes,
        &mut copied_files,
    )?;
    if copied_bytes != expected_bytes || copied_files != expected_files {
        return Err("Extension directory changed during installation".into());
    }
    Ok(())
}

fn copy_directory_inner(
    root: &Path,
    destination: &Path,
    current: &Path,
    copied_bytes: &mut u64,
    copied_files: &mut usize,
) -> Result<(), String> {
    std::fs::create_dir_all(destination)
        .map_err(|error| format!("create extension copy: {error}"))?;
    for entry in std::fs::read_dir(current).map_err(|error| format!("read extension: {error}"))? {
        let entry = entry.map_err(|error| format!("read extension entry: {error}"))?;
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| "Extension path escaped source".to_string())?
            .to_path_buf();
        let target = destination_root(destination, root, &relative)?;
        let metadata = std::fs::symlink_metadata(entry.path())
            .map_err(|error| format!("inspect extension: {error}"))?;
        if metadata.file_type().is_symlink() {
            return Err("Extension symlinks are not allowed".into());
        }
        if metadata.is_dir() {
            copy_directory_inner(root, destination, &entry.path(), copied_bytes, copied_files)?;
        } else if metadata.is_file() {
            std::fs::copy(entry.path(), target)
                .map_err(|error| format!("copy extension file: {error}"))?;
            *copied_bytes += metadata.len();
            *copied_files += 1;
        }
    }
    Ok(())
}

fn destination_root(destination: &Path, root: &Path, relative: &Path) -> Result<PathBuf, String> {
    if destination == root {
        return Err("Extension destination overlaps source".into());
    }
    let target = destination.join(relative);
    if !target.starts_with(destination) {
        return Err("Extension target escaped managed directory".into());
    }
    Ok(target)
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
