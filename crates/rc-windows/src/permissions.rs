//! Permission policy helpers around WebView2 profile state.
//!
//! RustChrome site rules are authoritative. Profile state is synchronized to
//! those rules; browsing data and unrelated profile contents are never cleared.

use rc_core::features::{PermissionAction, SiteRule};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    GetNonDefaultPermissionSettingsCompletedHandler, SetPermissionStateCompletedHandler,
};
use windows::core::{Interface, HSTRING, PWSTR};

use crate::webview;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredPermission {
    pub kind: COREWEBVIEW2_PERMISSION_KIND,
    pub origin: String,
    pub state: COREWEBVIEW2_PERMISSION_STATE,
}

pub fn name(kind: COREWEBVIEW2_PERMISSION_KIND) -> &'static str {
    match kind.0 {
        1 => "microphone",
        2 => "camera",
        3 => "geolocation",
        4 => "notifications",
        5 => "sensors",
        6 => "clipboard",
        7 => "downloads",
        8 => "files",
        9 => "autoplay",
        10 => "fonts",
        11 => "midi",
        12 => "windows",
        _ => "unknown",
    }
}

pub fn kind(name: &str) -> Option<COREWEBVIEW2_PERMISSION_KIND> {
    Some(match name {
        "microphone" => COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
        "camera" => COREWEBVIEW2_PERMISSION_KIND_CAMERA,
        "geolocation" => COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
        "notifications" => COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
        "sensors" => COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS,
        "clipboard" => COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ,
        "downloads" => COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS,
        "files" => COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE,
        "autoplay" => COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY,
        "fonts" => COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS,
        "midi" => COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES,
        "windows" => COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT,
        _ => return None,
    })
}

pub const MANAGED_KINDS: &[&str] = &[
    "camera",
    "microphone",
    "notifications",
    "autoplay",
    "geolocation",
    "sensors",
    "clipboard",
    "downloads",
    "files",
    "fonts",
    "midi",
    "windows",
];

pub const DISPLAY_KINDS: &[&str] = &[
    "camera",
    "microphone",
    "notifications",
    "autoplay",
    "geolocation",
    "sensors",
    "clipboard",
    "downloads",
    "files",
    "fonts",
    "midi",
    "windows",
    "screen",
];

pub fn state_for_action(action: PermissionAction) -> (COREWEBVIEW2_PERMISSION_STATE, bool) {
    match action {
        PermissionAction::Allow => (COREWEBVIEW2_PERMISSION_STATE_ALLOW, true),
        PermissionAction::Block => (COREWEBVIEW2_PERMISSION_STATE_DENY, true),
        PermissionAction::Ask => (COREWEBVIEW2_PERMISSION_STATE_DEFAULT, false),
    }
}

pub fn state_name(state: COREWEBVIEW2_PERMISSION_STATE) -> &'static str {
    match state.0 {
        1 => "allow",
        2 => "block",
        _ => "ask",
    }
}

pub fn profile_for_webview(webview: &ICoreWebView2) -> Result<ICoreWebView2Profile, String> {
    unsafe {
        webview
            .cast::<ICoreWebView2_13>()
            .map_err(|error| format!("WebView2 profile interface unavailable: {error}"))?
            .Profile()
            .map_err(|error| format!("WebView2 profile unavailable: {error}"))
    }
}

pub fn set_profile_state(
    profile: &ICoreWebView2Profile,
    permission_kind: COREWEBVIEW2_PERMISSION_KIND,
    origin: &str,
    state: COREWEBVIEW2_PERMISSION_STATE,
    on_complete: impl Fn(Result<(), String>) + 'static,
) -> Result<(), String> {
    let profile = profile
        .cast::<ICoreWebView2Profile4>()
        .map_err(|error| format!("persistent permissions require newer WebView2: {error}"))?;
    let handler = SetPermissionStateCompletedHandler::create(Box::new(move |hr| {
        on_complete(hr.map_err(|error| format!("set permission state: {error}")));
        Ok(())
    }));
    unsafe {
        profile
            .SetPermissionState(permission_kind, &HSTRING::from(origin), state, &handler)
            .map_err(|error| format!("set permission state: {error}"))
    }
}

pub fn get_non_default(
    profile: &ICoreWebView2Profile,
    on_complete: impl Fn(Result<Vec<StoredPermission>, String>) + 'static,
) -> Result<(), String> {
    let profile = profile
        .cast::<ICoreWebView2Profile4>()
        .map_err(|error| format!("permission inventory requires newer WebView2: {error}"))?;
    let handler =
        GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(move |hr, collection| {
            let result = match (hr, collection) {
                (Ok(()), Some(collection)) => read_collection(&collection),
                (Err(error), _) => Err(format!("read permission settings: {error}")),
                _ => Err("WebView2 returned no permission settings".into()),
            };
            on_complete(result);
            Ok(())
        }));
    unsafe {
        profile
            .GetNonDefaultPermissionSettings(&handler)
            .map_err(|error| format!("read permission settings: {error}"))
    }
}

fn read_collection(
    collection: &ICoreWebView2PermissionSettingCollectionView,
) -> Result<Vec<StoredPermission>, String> {
    unsafe {
        let mut count = 0;
        collection
            .Count(&mut count)
            .map_err(|error| format!("count permission settings: {error}"))?;
        let mut settings = Vec::with_capacity(count as usize);
        for index in 0..count {
            let setting = collection
                .GetValueAtIndex(index)
                .map_err(|error| format!("read permission setting {index}: {error}"))?;
            let mut kind = COREWEBVIEW2_PERMISSION_KIND(0);
            setting
                .PermissionKind(&mut kind)
                .map_err(|error| format!("read permission kind: {error}"))?;
            let mut origin = PWSTR::null();
            setting
                .PermissionOrigin(&mut origin)
                .map_err(|error| format!("read permission origin: {error}"))?;
            let origin = webview::take(origin);
            let mut state = COREWEBVIEW2_PERMISSION_STATE(0);
            setting
                .PermissionState(&mut state)
                .map_err(|error| format!("read permission state: {error}"))?;
            settings.push(StoredPermission {
                kind,
                origin,
                state,
            });
        }
        Ok(settings)
    }
}

pub fn reconcile_profile(
    profile: &ICoreWebView2Profile,
    settings: &[StoredPermission],
    rules: &[SiteRule],
    session: &str,
    on_complete: impl Fn(Result<(), String>) + 'static,
) -> Result<(), String> {
    let mut updates = Vec::new();
    for setting in settings {
        let desired =
            rc_core::features::site_policy_for(rules, &setting.origin, name(setting.kind), session)
                .unwrap_or(PermissionAction::Ask);
        let (state, _) = state_for_action(desired);
        if state != setting.state {
            updates.push((setting.kind, setting.origin.clone(), state));
        }
    }
    if updates.is_empty() {
        on_complete(Ok(()));
        return Ok(());
    }
    apply_profile_updates(profile, updates, on_complete)
}

fn apply_profile_updates(
    profile: &ICoreWebView2Profile,
    updates: Vec<(
        COREWEBVIEW2_PERMISSION_KIND,
        String,
        COREWEBVIEW2_PERMISSION_STATE,
    )>,
    on_complete: impl Fn(Result<(), String>) + 'static,
) -> Result<(), String> {
    let callback = RcCallback::new(on_complete, updates.len());
    for (kind, origin, state) in updates {
        let callback = callback.clone();
        set_profile_state(profile, kind, &origin, state, move |result| {
            callback.finish(result);
        })?;
    }
    Ok(())
}

#[derive(Clone)]
struct RcCallback {
    inner: std::rc::Rc<std::cell::RefCell<CallbackState>>,
}

struct CallbackState {
    remaining: usize,
    failure: Option<String>,
    callback: Box<dyn Fn(Result<(), String>)>,
}

impl RcCallback {
    fn new(callback: impl Fn(Result<(), String>) + 'static, remaining: usize) -> Self {
        Self {
            inner: std::rc::Rc::new(std::cell::RefCell::new(CallbackState {
                remaining,
                failure: None,
                callback: Box::new(callback),
            })),
        }
    }

    fn finish(&self, result: Result<(), String>) {
        let mut state = self.inner.borrow_mut();
        if let Err(error) = result {
            state.failure.get_or_insert(error);
        }
        state.remaining -= 1;
        if state.remaining == 0 {
            let result = state.failure.take().map_or(Ok(()), Err);
            (state.callback)(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_actions_map_to_native_state_and_persistence() {
        assert_eq!(
            state_for_action(PermissionAction::Allow),
            (COREWEBVIEW2_PERMISSION_STATE_ALLOW, true)
        );
        assert_eq!(
            state_for_action(PermissionAction::Block),
            (COREWEBVIEW2_PERMISSION_STATE_DENY, true)
        );
        assert_eq!(
            state_for_action(PermissionAction::Ask),
            (COREWEBVIEW2_PERMISSION_STATE_DEFAULT, false)
        );
    }

    #[test]
    fn native_kind_mapping_agrees_with_runtime_values() {
        assert_eq!(name(COREWEBVIEW2_PERMISSION_KIND_MICROPHONE), "microphone");
        assert_eq!(
            kind("fonts"),
            Some(COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS)
        );
        assert_eq!(
            kind("midi"),
            Some(COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES)
        );
        assert_eq!(
            kind("windows"),
            Some(COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT)
        );
        assert_eq!(kind("https"), None);
    }
}
