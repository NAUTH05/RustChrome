//! Application state, tab management, event wiring and the browser commands.
//!
//! There is exactly one App per process and it lives on the UI thread inside a
//! `thread_local` Rc, because every WebView2 callback runs on that thread
//! anyway. Handlers capture a tab id, never `self`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rc_core::dashboard::{Dashboard, Row};
use rc_core::features::{self, PermissionAction, SessionState};
use rc_core::privacy::SessionSeed;
use rc_core::store::{self, BookmarkStore, Prefs};
use serde_json::{json, Value};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ClearBrowsingDataCompletedHandler,
    DOMContentLoadedEventHandler, DocumentTitleChangedEventHandler, DownloadStartingEventHandler,
    ExecuteScriptCompletedHandler, FaviconChangedEventHandler, FrameCreatedEventHandler,
    FramePermissionRequestedEventHandler, GetFaviconCompletedHandler, HistoryChangedEventHandler,
    IsDocumentPlayingAudioChangedEventHandler, IsMutedChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    ScreenCaptureStartingEventHandler, SourceChangedEventHandler, WebMessageReceivedEventHandler,
    WindowCloseRequestedEventHandler,
};
use windows::core::{Interface, BOOL, HSTRING, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{
    chrome, diagnostics, downloads, extensions, pages, permissions, privacy, webview, window,
};

/// Process start, for the startup measurement.
pub static STARTUP: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

// ---------------------------------------------------------------- global state

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

pub fn install(app: Rc<RefCell<App>>) {
    APP.with(|c| *c.borrow_mut() = Some(app));
}

/// Run `f` with the app borrowed. Skipped (not panicked) if a handler fires
/// while we are already inside a borrow — losing one redraw beats crashing.
/// Callbacks the UI bridge could not deliver because `App` was already borrowed.
/// Dropping a click silently is how an invisible bug survives; the count is
/// reported by the smoke trace.
pub static DROPPED_MESSAGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Failed `SetBounds` calls. Non-zero means a webview is probably invisible.
pub static BOUNDS_FAILURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn with_app<F: FnOnce(&mut App)>(f: F) {
    let rc = APP.with(|c| c.borrow().clone());
    if let Some(rc) = rc {
        match rc.try_borrow_mut() {
            Ok(mut a) => f(&mut a),
            Err(_) => {
                // Re-entrant callback: the previous handler is still holding the
                // App. The action is lost, so at least make it countable.
                DROPPED_MESSAGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

// ------------------------------------------------------------------------ tab

struct Tab {
    id: u64,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    controller_requested: bool,
    title: String,
    url: String,
    zoom: f64,
    tab_zoom: f64,
    scripts: Vec<String>,
    script_generation: u64,
    recovery_attempted: bool,
    /// The navigation the tab is supposed to end up on. `Some("")` means the
    /// new-tab page. Kept until a load succeeds so a cancelled navigation can
    /// be re-issued instead of leaving the tab blank.
    wants: Option<String>,
    /// The latest WebView2 navigation admitted for this tab. Completion
    /// callbacks with another ID belong to a superseded request.
    navigation_id: Option<u64>,
    loading: bool,
    is_new_tab: bool,
    popup_name: Option<String>,
    opener_id: Option<u64>,
    profile: webview::ControllerProfile,
    pending_popups: Vec<PopupRequest>,
    media_audio: bool,
    media_video: bool,
    media_screen: bool,
    audio_playback: bool,
    media_poll_pending: bool,
    pinned: bool,
    muted: bool,
    favicon: Option<String>,
}

struct PopupRequest {
    args: ICoreWebView2NewWindowRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    completed: Cell<bool>,
}

struct PermissionRequest {
    id: u64,
    tab_id: u64,
    kind: COREWEBVIEW2_PERMISSION_KIND,
    origin: String,
    args: ICoreWebView2PermissionRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    completed: Cell<bool>,
}

impl PermissionRequest {
    fn finish(&self, state: COREWEBVIEW2_PERMISSION_STATE, save_in_profile: bool) {
        if self.completed.replace(true) {
            return;
        }
        unsafe {
            if let Ok(args3) = self
                .args
                .cast::<ICoreWebView2PermissionRequestedEventArgs3>()
            {
                let _ = args3.SetSavesInProfile(save_in_profile);
            }
            let _ = self.args.SetState(state);
            let _ = self.deferral.Complete();
        }
    }
}

impl Drop for PermissionRequest {
    fn drop(&mut self) {
        self.finish(COREWEBVIEW2_PERMISSION_STATE_DENY, false);
    }
}

struct ScreenCaptureRequest {
    id: u64,
    tab_id: u64,
    origin: String,
    args: ICoreWebView2ScreenCaptureStartingEventArgs,
    deferral: ICoreWebView2Deferral,
    completed: Cell<bool>,
}

struct DownloadUpdate {
    got: i64,
    total: i64,
    state: Option<COREWEBVIEW2_DOWNLOAD_STATE>,
    eta: Option<String>,
    interrupt_reason: Option<String>,
    can_resume: Option<bool>,
}

impl ScreenCaptureRequest {
    fn finish(&self, cancel: bool) {
        if self.completed.replace(true) {
            return;
        }
        unsafe {
            let _ = self.args.SetCancel(cancel);
            let _ = self.deferral.Complete();
        }
    }
}

impl Drop for ScreenCaptureRequest {
    fn drop(&mut self) {
        self.finish(true);
    }
}

impl PopupRequest {
    fn new(
        args: ICoreWebView2NewWindowRequestedEventArgs,
        deferral: ICoreWebView2Deferral,
    ) -> Self {
        Self {
            args,
            deferral,
            completed: Cell::new(false),
        }
    }

    fn complete(&self) {
        if !self.completed.replace(true) {
            unsafe {
                let _ = self.deferral.Complete();
            }
        }
    }
}

impl Drop for PopupRequest {
    fn drop(&mut self) {
        self.complete();
    }
}

// ------------------------------------------------------------------------ app

pub struct App {
    pub hwnd: HWND,
    pub env: ICoreWebView2Environment,
    pub prefs: Prefs,
    pub chrome: Option<chrome::Chrome>,
    tabs: Vec<Tab>,
    pub active_id: Option<u64>,
    pub next_id: u64,
    pub session: SessionState,
    pub tab_search_open: bool,
    pub tab_search_query: String,
    pub sites: Vec<rc_core::features::SiteRule>,
    pub privacy_rules: Vec<rc_core::features::SitePrivacyRule>,
    /// Live download operations, so the UI can cancel them.
    pub dl_ops: Vec<(u64, ICoreWebView2DownloadOperation)>,
    /// One-shot message shown as a toast in the UI.
    pub notice: Option<String>,
    pub bookmarks: BookmarkStore,
    pub downloads: Vec<downloads::Item>,
    pub extensions: Vec<extensions::ExtensionRecord>,
    blocking: crate::blocker::Blocker,
    filter_job: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    extensions_synced: bool,
    extensions_runtime: bool,
    extensions_ready: bool,
    install_busy: bool,
    install_job: Option<std::sync::mpsc::Receiver<Result<extensions::PreparedExtension, String>>>,
    review: Option<extensions::PreparedExtension>,
    pub next_dl: u64,
    pub find_open: bool,
    pub find_count: i32,
    pub find_index: i32,
    pub find_last: String,
    pub closing: bool,
    pub smoke: bool,
    /// Messages received from the HTML chrome. Zero means it never loaded.
    ui_msgs: u64,
    pub runtime: String,
    /// Canvas-noise key for this session; rotated by New identity.
    pub seed: SessionSeed,
    /// User agent derived from the installed runtime (no `Edg/` token).
    pub ua: String,
    /// `--privacy-probe <path>`: run the probe once and write the report there.
    pub probe: Option<String>,
    /// `RUSTCHROME_COMPAT`: load a fixed list of sites, record the outcome and
    /// exit. Used by the QA workflow to check real-world compatibility.
    pub compat: Option<String>,
    pub compat_queue: Vec<String>,
    pub compat_results: Vec<Value>,
    settings_userscripts: Vec<store::UserscriptPolicy>,
    chrome_ready: bool,
    media_timer: Cell<bool>,
    state_flush_pending: Cell<bool>,
    session_flush_pending: Cell<bool>,
    pending_permissions: Vec<PermissionRequest>,
    pending_screen_captures: Vec<ScreenCaptureRequest>,
    permission_settings: Vec<permissions::StoredPermission>,
    next_permission_id: u64,
    permission_profiles_synced: HashSet<String>,
    permission_origins_synced: HashSet<String>,
}

impl App {
    pub fn new(
        hwnd: HWND,
        env: ICoreWebView2Environment,
        smoke: bool,
        probe: Option<String>,
        prefs: Prefs,
        runtime: String,
    ) -> Self {
        let ua = privacy::user_agent(&runtime);
        let extensions_runtime = prefs.extensions_enabled;
        let session = if prefs.keep_session {
            SessionState::load()
        } else {
            SessionState::default()
        };
        let downloads = downloads::load_history();
        let next_dl = downloads.iter().map(|item| item.id).max().unwrap_or(0) + 1;
        Self {
            hwnd,
            env,
            prefs,
            chrome: None,
            tabs: Vec::new(),
            active_id: None,
            next_id: 1,
            session,
            tab_search_open: false,
            tab_search_query: String::new(),
            sites: features::load_sites(),
            privacy_rules: features::load_privacy_rules(),
            dl_ops: Vec::new(),
            notice: None,
            bookmarks: store::load_bookmark_store(),
            downloads,
            extensions: if extensions_runtime {
                extensions::load_catalog()
            } else {
                Vec::new()
            },
            extensions_runtime,
            extensions_ready: false,
            install_busy: false,
            install_job: None,
            review: None,
            blocking: crate::blocker::Blocker::load(),
            filter_job: None,
            extensions_synced: false,
            next_dl,
            find_open: false,
            find_count: 0,
            find_index: 0,
            find_last: String::new(),
            closing: false,
            smoke,
            ui_msgs: 0,
            runtime,
            seed: SessionSeed::new(),
            ua,
            probe,
            compat: std::env::var("RUSTCHROME_COMPAT").ok(),
            compat_queue: if std::env::var("RUSTCHROME_COMPAT").is_ok() {
                vec![
                    "https://example.com/".to_string(),
                    "https://en.wikipedia.org/wiki/WebKit".to_string(),
                    "https://news.ycombinator.com/".to_string(),
                    "https://www.rust-lang.org/".to_string(),
                ]
            } else {
                Vec::new()
            },
            compat_results: Vec::new(),
            settings_userscripts: Vec::new(),
            chrome_ready: false,
            media_timer: Cell::new(false),
            state_flush_pending: Cell::new(false),
            session_flush_pending: Cell::new(false),
            pending_permissions: Vec::new(),
            pending_screen_captures: Vec::new(),
            permission_settings: Vec::new(),
            next_permission_id: 1,
            permission_profiles_synced: HashSet::new(),
            permission_origins_synced: HashSet::new(),
        }
    }

    /// Kick off the UI webview and the first tab. If the previous run ended
    /// badly, the tabs it had are restored first.
    pub fn boot(&mut self) {
        let prev = self.session.clone();
        if self.compat.is_none() {
            let plan = features::resolve_startup_plan(
                &prev,
                self.prefs.startup_mode,
                &self.prefs.startup_urls,
                self.prefs.restore_session && self.prefs.keep_session,
            );
            if !plan.tabs.is_empty() {
                self.trace(&format!(
                    "startup plan: {} tab(s), active={}",
                    plan.tabs.len(),
                    plan.active
                ));
                for (index, tab) in plan.tabs.into_iter().enumerate() {
                    self.new_tab_record(tab, index == plan.active);
                }
            }
        }
        self.trace(&format!(
            "boot: hwnd={:?} runtime={}",
            self.hwnd.0, self.runtime
        ));
        window::apply_frame_theme(self.hwnd, self.prefs.is_dark());
        let env = self.env.clone();
        let hwnd = self.hwnd;
        // The UI webview always uses the persistent profile: it outlives every
        // tab, so shutdown and New identity can reach the stored data through
        // it even in a Private Session.
        let r = webview::create_controller(
            &env,
            hwnd,
            webview::ControllerProfile::ui(self.prefs.extensions_enabled),
            move |res| {
                with_app(|a| a.on_chrome_ready(res));
            },
        );
        if let Err(e) = r {
            self.fatal(&e);
            return;
        }
        if self.tabs.is_empty() {
            self.new_tab(None, true);
        }
        if !self.prefs.setup_seen {
            self.open_internal_page("setup");
            self.prefs.setup_seen = true;
            let _ = self.prefs.save();
        }
    }

    /// In `--smoke-test` mode write progress to a log next to the result file
    /// instead of showing dialogs, which would block a headless CI session.
    pub fn trace(&self, msg: &str) {
        if !self.smoke {
            return;
        }
        let path = std::env::var("RUSTCHROME_SMOKE_OUT").unwrap_or_else(|_| "smoke.txt".into());
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{path}.log"))
        {
            let _ = writeln!(f, "{msg}");
        }
    }

    fn fatal(&self, msg: &str) {
        self.trace(&format!("fatal: {msg}"));
        if self.smoke {
            let out = std::env::var("RUSTCHROME_SMOKE_OUT").unwrap_or_else(|_| "smoke.txt".into());
            let _ = std::fs::write(out, format!("FAIL fatal: {msg}\n"));
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            return;
        }
        let text = format!(
            "RustChrome could not start its browser engine.\n\n{msg}\n\n\
             Install or repair the Microsoft Edge WebView2 Runtime, then start RustChrome again:\n\
             https://developer.microsoft.com/microsoft-edge/webview2/",
        );
        window::message_box(self.hwnd, &text, "RustChrome");
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    // ------------------------------------------------------------- chrome view

    fn on_chrome_ready(&mut self, res: Result<webview::Created, String>) {
        self.trace(&format!("chrome ready: ok={}", res.is_ok()));
        let created = match res {
            Ok(c) => c,
            Err(e) => {
                self.fatal(&e);
                return;
            }
        };
        let chrome_origin = chrome::prepare(&created.webview);
        privacy::configure(&created.webview, &self.prefs, true);

        unsafe {
            let mut token = 0i64;
            let bootstrapped = Arc::new(AtomicBool::new(false));
            let message_bootstrapped = bootstrapped.clone();
            let h = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = args {
                    let mut p = PWSTR::null();
                    let source = if args.Source(&mut p).is_ok() {
                        webview::take(p)
                    } else {
                        String::new()
                    };
                    if !message_bootstrapped.load(Ordering::Acquire)
                        || !chrome_origin.allows_message_source(&source)
                    {
                        diagnostics::event("ui_message_rejected", None, None, None);
                        return Ok(());
                    }
                    let mut p = PWSTR::null();
                    if args.WebMessageAsJson(&mut p).is_ok() {
                        let raw = webview::take(p);
                        with_app(move |a| a.on_ui_message(&raw));
                    }
                }
                Ok(())
            }));
            let _ = created.webview.add_WebMessageReceived(&h, &mut token);

            // The UI must never navigate anywhere — but NavigateToString (our
            // own bootstrap page) reports an empty URI and must be allowed.
            let mut token = 0i64;
            let nav_bootstrapped = bootstrapped.clone();
            let h = NavigationStartingEventHandler::create(Box::new(move |_s, args| {
                if let Some(args) = args {
                    let mut p = PWSTR::null();
                    let uri = if args.Uri(&mut p).is_ok() {
                        webview::take(p)
                    } else {
                        String::new()
                    };
                    let loaded = nav_bootstrapped.load(Ordering::Acquire);
                    let allowed = chrome_origin.allows_navigation(&uri, loaded);
                    if !allowed {
                        let _ = args.SetCancel(true);
                        diagnostics::event("ui_navigation_blocked", None, None, None);
                    } else if chrome_origin.allows_message_source(&uri) {
                        let was_bootstrapped = nav_bootstrapped.load(Ordering::Acquire);
                        nav_bootstrapped.store(true, Ordering::Release);
                        if !was_bootstrapped {
                            with_app(|app| app.push_state());
                        }
                    }
                }
                Ok(())
            }));
            let _ = created.webview.add_NavigationStarting(&h, &mut token);

            // Belt and braces: deny everything the UI asks for.
            let mut token = 0i64;
            let h = PermissionRequestedEventHandler::create(Box::new(move |_s, args| {
                if let Some(args) = args {
                    let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                }
                Ok(())
            }));
            let _ = created.webview.add_PermissionRequested(&h, &mut token);
        }

        unsafe {
            let _ = created.controller.SetZoomFactor(1.0);
            let _ = created.controller.SetIsVisible(true);
        }
        self.chrome = Some(chrome::Chrome {
            controller: created.controller,
            webview: created.webview.clone(),
            height_css: if self.prefs.show_bookmarks {
                118.0
            } else {
                88.0
            },
        });
        chrome::load(&created.webview, chrome_origin);
        window::apply_frame_theme(self.hwnd, self.prefs.is_dark());
        self.relayout();
        self.push_state();
    }

    // ------------------------------------------------------------------- tabs

    pub fn new_tab(&mut self, url: Option<String>, activate: bool) {
        self.new_tab_record(
            features::SessionTab {
                url: url.unwrap_or_default(),
                ..features::SessionTab::default()
            },
            activate,
        );
    }

    fn new_tab_record(&mut self, record: features::SessionTab, activate: bool) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let url = record.url;
        let create_now = activate;
        self.tabs.push(Tab {
            id,
            controller: None,
            webview: None,
            controller_requested: false,
            title: record.title,
            url: url.clone(),
            tab_zoom: self.prefs.zoom,
            zoom: self.prefs.zoom,
            scripts: Vec::new(),
            script_generation: 0,
            recovery_attempted: false,
            wants: Some(url),
            navigation_id: None,
            loading: create_now,
            is_new_tab: false,
            popup_name: None,
            opener_id: None,
            profile: webview::ControllerProfile::from_mode(!self.prefs.keep_session),
            pending_popups: Vec::new(),
            media_audio: false,
            media_video: false,
            media_screen: false,
            audio_playback: false,
            media_poll_pending: false,
            pinned: record.pinned,
            muted: record.muted,
            favicon: record.favicon,
        });
        if create_now {
            self.active_id = Some(id);
            self.sync_controller_visibility();
            window::invalidate(self.hwnd);
            self.start_controller(id);
        }

        self.relayout();
        self.push_state();
        id
    }

    fn start_controller(&mut self, id: u64) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if self.tabs[index].controller.is_some() || self.tabs[index].controller_requested {
            return;
        }
        self.tabs[index].controller_requested = true;
        self.tabs[index].loading = true;
        let env = self.env.clone();
        let hwnd = self.hwnd;
        let profile = self.tabs[index].profile.clone();
        let result = webview::create_controller(&env, hwnd, profile, move |res| {
            with_app(|a| a.on_controller(id, res));
        });
        if let Err(e) = result {
            self.on_controller(id, Err(e));
        }
    }

    fn on_controller(&mut self, id: u64, res: Result<webview::Created, String>) {
        self.trace(&format!("tab {id} controller: ok={}", res.is_ok()));
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else {
            // The tab was closed while its controller was still being created.
            if let Ok(created) = res {
                unsafe {
                    let _ = created.controller.Close();
                }
                diagnostics::event("orphan_controller_closed", Some(id), None, None);
            }
            return;
        };
        match res {
            Err(e) => {
                self.trace(&format!("tab {id} failed: {e}"));
                self.tabs[idx].controller_requested = false;
                diagnostics::event("controller_failed", Some(id), None, None);
                self.tabs[idx].loading = false;
                self.tabs[idx].title = "Tab failed".to_string();
                if self.tabs[idx].opener_id.is_some() {
                    self.tabs[idx].pending_popups.clear();
                    let _ = self.tabs.remove(idx);
                    self.ensure_active_after_removal(idx);
                }
                self.push_state();
                if self.smoke {
                    let out = std::env::var("RUSTCHROME_SMOKE_OUT")
                        .unwrap_or_else(|_| "smoke.txt".into());
                    let _ = std::fs::write(out, format!("FAIL controller: {e}\n"));
                    unsafe {
                        let _ = DestroyWindow(self.hwnd);
                    }
                    return;
                }
                window::message_box(
                    self.hwnd,
                    &format!("A tab could not be created.\n\n{e}"),
                    "RustChrome",
                );
            }
            Ok(created) => {
                diagnostics::event("controller_created", Some(id), None, None);
                self.tabs[idx].controller_requested = false;
                self.tabs[idx].profile = webview::ControllerProfile::from_webview(&created.webview)
                    .unwrap_or_else(|| self.tabs[idx].profile.clone());
                let is_active = self.active_id == Some(id);
                privacy::configure(&created.webview, &self.prefs, false);
                let ua = if self.prefs.antifp {
                    Some(self.ua.clone())
                } else {
                    None
                };
                privacy::set_user_agent(&created.webview, ua.as_deref());
                let zoom = self.tabs[idx].zoom;
                unsafe {
                    let _ = created.controller.SetZoomFactor(zoom);
                    let _ = created.controller.SetIsVisible(is_active);
                    webview::set_rasterization(&created.controller, window::dpi_scale(self.hwnd));
                    if let Ok(webview8) = created.webview.cast::<ICoreWebView2_8>() {
                        let _ = webview8.SetIsMuted(self.tabs[idx].muted);
                    }
                }
                self.wire_events(&created.webview, &created.controller, id);
                self.tabs[idx].controller = Some(created.controller);
                self.tabs[idx].webview = Some(created.webview);
                if self.extensions_runtime && self.prefs.keep_session && !self.extensions_synced {
                    self.refresh_extensions(id);
                }
                self.sync_permission_profile(id);
                self.reinstall_scripts(idx);

                if self.tabs[idx].opener_id.is_some() {
                    self.fulfill_popup_requests(id);
                } else {
                    let wants = self.tabs[idx].wants.clone();
                    if let Some(url) = wants {
                        if url.is_empty() {
                            self.show_new_tab(idx);
                        } else {
                            self.load_in(idx, &url);
                        }
                    }
                }
                self.relayout();
                self.sync_controller_visibility();
                if is_active {
                    self.focus_active_tab();
                }
                self.push_state();
            }
        }
    }

    fn on_new_window_requested(
        &mut self,
        opener_id: u64,
        uri: String,
        name: String,
        request: PopupRequest,
    ) {
        if !self.allows_tab_navigation(&uri) {
            diagnostics::event("popup_blocked", Some(opener_id), None, None);
            request.complete();
            return;
        }
        let Some(opener_index) = self.tabs.iter().position(|tab| tab.id == opener_id) else {
            request.complete();
            return;
        };
        let opener_profile = self.tabs[opener_index].profile.clone();
        let reusable_name = (!name.is_empty() && name != "_blank").then_some(name.clone());
        if let Some(name) = reusable_name.as_deref() {
            if let Some((index, id, ready)) = self
                .tabs
                .iter()
                .enumerate()
                .find(|(_, tab)| {
                    tab.opener_id == Some(opener_id)
                        && tab.popup_name.as_deref() == Some(name)
                        && tab.profile == opener_profile
                })
                .map(|(index, tab)| (index, tab.id, tab.webview.is_some()))
            {
                self.tabs[index].pending_popups.push(request);
                if ready {
                    self.fulfill_popup_requests(id);
                } else {
                    self.activate(id);
                }
                return;
            }
        }

        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            controller: None,
            webview: None,
            controller_requested: false,
            title: "Call window".to_string(),
            url: uri,
            tab_zoom: self.prefs.zoom,
            zoom: self.prefs.zoom,
            scripts: Vec::new(),
            script_generation: 0,
            recovery_attempted: false,
            wants: None,
            navigation_id: None,
            loading: true,
            is_new_tab: false,
            popup_name: reusable_name,
            opener_id: Some(opener_id),
            profile: opener_profile,
            pending_popups: vec![request],
            media_audio: false,
            media_video: false,
            media_screen: false,
            audio_playback: false,
            media_poll_pending: false,
            pinned: false,
            muted: false,
            favicon: None,
        });
        self.active_id = Some(id);
        self.sync_controller_visibility();
        window::invalidate(self.hwnd);
        self.start_controller(id);
        self.relayout();
        self.push_state();
    }

    fn fulfill_popup_requests(&mut self, id: u64) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let Some(webview) = self.tabs[index].webview.clone() else {
            return;
        };
        let requests = std::mem::take(&mut self.tabs[index].pending_popups);
        let is_popup = self.tabs[index].opener_id.is_some();
        let mut assigned = false;
        for request in requests {
            let result = unsafe { request.args.SetNewWindow(&webview) };
            if result.is_ok() {
                assigned = true;
                diagnostics::event("popup_target_assigned", Some(id), None, None);
            } else {
                diagnostics::event("popup_target_failed", Some(id), None, None);
            }
            request.complete();
        }
        if is_popup && !assigned {
            if let Some(controller) = self.tabs[index].controller.take() {
                unsafe {
                    let _ = controller.Close();
                }
            }
            self.tabs.remove(index);
            self.ensure_active_after_removal(index);
            self.push_state();
        }
    }

    fn on_window_close_requested(&mut self, id: u64) {
        if self
            .tabs
            .iter()
            .any(|tab| tab.id == id && tab.opener_id.is_some())
        {
            diagnostics::event("popup_close_requested", Some(id), None, None);
            self.close_tab(id);
        }
    }

    fn ensure_active_after_removal(&mut self, removed_index: usize) {
        if self.tabs.is_empty() {
            self.active_id = None;
            self.new_tab(None, true);
            return;
        }
        let active_valid = self
            .active_id
            .is_some_and(|id| self.tabs.iter().any(|tab| tab.id == id));
        if !active_valid {
            self.active_id = Some(self.tabs[removed_index.min(self.tabs.len() - 1)].id);
        }
        self.sync_controller_visibility();
    }

    pub(crate) fn filter_request(
        &mut self,
        id: u64,
        url: &str,
        context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
        args: &ICoreWebView2WebResourceRequestedEventArgs,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        if self
            .blocking
            .blocks(&tab.url, !self.prefs.keep_session, url, context)
        {
            unsafe {
                if let Ok(response) = self.env.CreateWebResourceResponse(
                    None,
                    403,
                    windows::core::w!("Blocked"),
                    windows::core::w!("Cache-Control: no-store"),
                ) {
                    if args.SetResponse(&response).is_ok() {
                        self.blocking.count += 1;
                    }
                }
            }
        }
    }
    fn update_filters(&mut self) {
        if self.filter_job.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.filter_job = Some(rx);
        let hwnd = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            if tx.send(crate::blocker::download()).is_ok() {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd as _)),
                        WM_FILTERS_READY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
        self.push_state();
    }
    fn finish_filters(&mut self) {
        let Some(result) = self.filter_job.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.filter_job = None;
        self.notice = Some(match result.and_then(|text| self.blocking.update(text)) {
            Ok(()) => format!("Updated {} domains", self.blocking.cached),
            Err(e) => format!("Filter update failed. Previous rules retained. {e}"),
        });
        self.push_state();
    }
    fn wire_events(&self, wv: &ICoreWebView2, ctrl: &ICoreWebView2Controller, id: u64) {
        unsafe {
            if crate::blocker::wire(wv, id, self.blocking.prefs.enabled).is_err() {
                diagnostics::event("filter_unavailable", Some(id), None, None);
            }
            // -- title
            let h = DocumentTitleChangedEventHandler::create(Box::new(move |sender, _a| {
                if let Some(sv) = sender {
                    let mut p = PWSTR::null();
                    if sv.DocumentTitle(&mut p).is_ok() {
                        let title = webview::take(p);
                        with_app(move |a| a.on_title(id, title));
                    }
                }
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_DocumentTitleChanged(&h, &mut t);

            // -- url
            let h = SourceChangedEventHandler::create(Box::new(move |sender, _a| {
                if let Some(sv) = sender {
                    let mut p = PWSTR::null();
                    if sv.Source(&mut p).is_ok() {
                        let url = webview::take(p);
                        with_app(move |a| a.on_source(id, url));
                    }
                }
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_SourceChanged(&h, &mut t);

            if let Ok(wv15) = wv.cast::<ICoreWebView2_15>() {
                let h = FaviconChangedEventHandler::create(Box::new(move |_sender, _args| {
                    with_app(move |app| app.cache_bookmark_favicon(id));
                    Ok(())
                }));
                let mut token = 0;
                let _ = wv15.add_FaviconChanged(&h, &mut token);
            }

            // -- history (back/forward buttons)
            let h = HistoryChangedEventHandler::create(Box::new(move |_s, _a| {
                with_app(move |a| a.push_state());
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_HistoryChanged(&h, &mut t);

            // -- navigation gate
            let h = NavigationStartingEventHandler::create(Box::new(move |_s, args| {
                if let Some(args) = args {
                    let mut p = PWSTR::null();
                    let uri = if args.Uri(&mut p).is_ok() {
                        webview::take(p)
                    } else {
                        String::new()
                    };
                    let allowed =
                        with_app_value(|app| app.allows_tab_navigation(&uri)).unwrap_or(false);
                    if !allowed {
                        let _ = args.SetCancel(true);
                    }
                    let mut navigation_id = 0;
                    let _ = args.NavigationId(&mut navigation_id);
                    with_app(move |a| a.on_nav_starting(id, navigation_id, uri, allowed));
                }
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_NavigationStarting(&h, &mut t);

            // -- navigation finished
            let h = NavigationCompletedEventHandler::create(Box::new(move |_s, args| {
                let (ok, status, navigation_id) = match &args {
                    Some(a) => {
                        let mut b = BOOL(0);
                        let _ = a.IsSuccess(&mut b);
                        let mut s = COREWEBVIEW2_WEB_ERROR_STATUS(0);
                        let _ = a.WebErrorStatus(&mut s);
                        let mut navigation_id = 0;
                        let _ = a.NavigationId(&mut navigation_id);
                        (b.as_bool(), s.0, navigation_id)
                    }
                    None => (false, 0, 0),
                };
                with_app(move |a| a.on_nav_completed(id, navigation_id, ok, status));
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_NavigationCompleted(&h, &mut t);

            // -- target=_blank and window.open
            let h = NewWindowRequestedEventHandler::create(Box::new(move |_s, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let deferral = match args.GetDeferral() {
                    Ok(deferral) => deferral,
                    Err(_) => {
                        let _ = args.SetHandled(true);
                        return Ok(());
                    }
                };
                let _ = args.SetHandled(true);
                let mut p = PWSTR::null();
                let uri = if args.Uri(&mut p).is_ok() {
                    webview::take(p)
                } else {
                    String::new()
                };
                let name = args
                    .cast::<ICoreWebView2NewWindowRequestedEventArgs2>()
                    .ok()
                    .and_then(|args2| {
                        let mut p = PWSTR::null();
                        if args2.Name(&mut p).is_ok() {
                            Some(webview::take(p))
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                with_app(move |a| {
                    a.on_new_window_requested(id, uri, name, PopupRequest::new(args, deferral));
                });
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_NewWindowRequested(&h, &mut t);

            let h = WindowCloseRequestedEventHandler::create(Box::new(move |_s, _a| {
                with_app(move |a| a.on_window_close_requested(id));
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_WindowCloseRequested(&h, &mut t);

            // -- permissions: site policy decides; Ask is deferred for the UI.
            let h = PermissionRequestedEventHandler::create(Box::new(move |_s, args| {
                if let Some(args) = args {
                    let mut p = PWSTR::null();
                    let uri = if args.Uri(&mut p).is_ok() {
                        webview::take(p)
                    } else {
                        String::new()
                    };
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND(0);
                    let _ = args.PermissionKind(&mut kind);
                    let deferral = match args.GetDeferral() {
                        Ok(deferral) => deferral,
                        Err(_) => {
                            let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                            return Ok(());
                        }
                    };
                    if let Ok(args2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                        let _ = args2.SetHandled(true);
                    }
                    with_app(move |a| {
                        a.on_permission_requested(id, uri, kind, args, deferral);
                    });
                }
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_PermissionRequested(&h, &mut t);

            // Frame-specific permission events must be owned as well. Marking
            // them handled prevents a second top-level prompt for the same
            // embedded-frame request.
            if let Ok(wv4) = wv.cast::<ICoreWebView2_4>() {
                let h = FrameCreatedEventHandler::create(Box::new(move |_s, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let Ok(frame) = args.Frame() else {
                        return Ok(());
                    };
                    if let Ok(frame3) = frame.cast::<ICoreWebView2Frame3>() {
                        let h = FramePermissionRequestedEventHandler::create(Box::new(
                            move |_frame, args| {
                                let Some(args) = args else {
                                    return Ok(());
                                };
                                let mut p = PWSTR::null();
                                let uri = if args.Uri(&mut p).is_ok() {
                                    webview::take(p)
                                } else {
                                    String::new()
                                };
                                let mut kind = COREWEBVIEW2_PERMISSION_KIND(0);
                                let _ = args.PermissionKind(&mut kind);
                                let deferral = match args.GetDeferral() {
                                    Ok(deferral) => deferral,
                                    Err(_) => {
                                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                                        return Ok(());
                                    }
                                };
                                let _ = args.SetHandled(true);
                                let Ok(base) =
                                    args.cast::<ICoreWebView2PermissionRequestedEventArgs>()
                                else {
                                    let _ = deferral.Complete();
                                    return Ok(());
                                };
                                with_app(move |a| {
                                    a.on_permission_requested(id, uri, kind, base, deferral);
                                });
                                Ok(())
                            },
                        ));
                        let mut token = 0;
                        let _ = frame3.add_PermissionRequested(&h, &mut token);
                    }
                    Ok(())
                }));
                let mut token = 0;
                let _ = wv4.add_FrameCreated(&h, &mut token);
            }

            if let Ok(wv27) = wv.cast::<ICoreWebView2_27>() {
                let h =
                    ScreenCaptureStartingEventHandler::create(Box::new(move |_sender, args| {
                        let Some(args) = args else {
                            return Ok(());
                        };
                        let deferral = match args.GetDeferral() {
                            Ok(deferral) => deferral,
                            Err(_) => {
                                let _ = args.SetCancel(true);
                                return Ok(());
                            }
                        };
                        let uri = args
                            .OriginalSourceFrameInfo()
                            .ok()
                            .and_then(|frame| {
                                let mut p = PWSTR::null();
                                if frame.Source(&mut p).is_ok() {
                                    Some(webview::take(p))
                                } else {
                                    None
                                }
                            })
                            .unwrap_or_default();
                        with_app(move |app| {
                            app.on_screen_capture_requested(id, uri, args, deferral);
                        });
                        Ok(())
                    }));
                let mut token = 0;
                let _ = wv27.add_ScreenCaptureStarting(&h, &mut token);
            }

            // -- downloads
            let h = DownloadStartingEventHandler::create(Box::new(move |_s, args| {
                if let Some(args) = args {
                    with_app(move |a| a.on_download(args));
                }
                Ok(())
            }));
            if let Ok(w4) = wv.cast::<ICoreWebView2_4>() {
                let mut t = 0i64;
                let _ = w4.add_DownloadStarting(&h, &mut t);
            }

            let h = DOMContentLoadedEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut navigation_id = 0;
                let _ = args.NavigationId(&mut navigation_id);
                with_app(|app| app.on_dom_content_loaded(id, navigation_id));
                Ok(())
            }));
            let mut token = 0;
            if let Ok(wv2) = wv.cast::<ICoreWebView2_2>() {
                let _ = wv2.add_DOMContentLoaded(&h, &mut token);
            }

            // -- renderer crash
            let h = ProcessFailedEventHandler::create(Box::new(move |_s, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND(0);
                let _ = args.ProcessFailedKind(&mut kind);
                let (reason, exit_code) =
                    if let Ok(details) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                        let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON(0);
                        let mut exit_code = 0;
                        let _ = details.Reason(&mut reason);
                        let _ = details.ExitCode(&mut exit_code);
                        (reason.0, exit_code)
                    } else {
                        (0, 0)
                    };
                with_app(move |a| a.on_process_failed(id, kind.0, reason, exit_code));
                Ok(())
            }));
            let mut t = 0i64;
            let _ = wv.add_ProcessFailed(&h, &mut t);

            if let Ok(wv8) = wv.cast::<ICoreWebView2_8>() {
                let h = IsDocumentPlayingAudioChangedEventHandler::create(Box::new(
                    move |sender, _args| {
                        let Some(sender) = sender else {
                            return Ok(());
                        };
                        let mut playing = BOOL(0);
                        if let Ok(sender8) = sender.cast::<ICoreWebView2_8>() {
                            let _ = sender8.IsDocumentPlayingAudio(&mut playing);
                        }
                        with_app(move |app| app.on_audio_playback_changed(id, playing.as_bool()));
                        Ok(())
                    },
                ));
                let mut token = 0;
                let _ = wv8.add_IsDocumentPlayingAudioChanged(&h, &mut token);
                let h = IsMutedChangedEventHandler::create(Box::new(move |sender, _args| {
                    let Some(sender) =
                        sender.and_then(|sender| sender.cast::<ICoreWebView2_8>().ok())
                    else {
                        return Ok(());
                    };
                    let mut muted = BOOL(0);
                    let _ = sender.IsMuted(&mut muted);
                    with_app(move |app| app.on_tab_muted_changed(id, muted.as_bool()));
                    Ok(())
                }));
                let mut token = 0;
                let _ = wv8.add_IsMutedChanged(&h, &mut token);
            }

            // -- keyboard
            let h = AcceleratorKeyPressedEventHandler::create(Box::new(move |_s, args| {
                if let Some(args) = args {
                    let mut vk = 0u32;
                    let _ = args.VirtualKey(&mut vk);
                    if with_app_handled(move |a| a.on_key(vk)) {
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
            let mut t = 0i64;
            let _ = ctrl.add_AcceleratorKeyPressed(&h, &mut t);
        }
    }

    fn on_permission_requested(
        &mut self,
        tab_id: u64,
        uri: String,
        kind: COREWEBVIEW2_PERMISSION_KIND,
        args: ICoreWebView2PermissionRequestedEventArgs,
        deferral: ICoreWebView2Deferral,
    ) {
        let origin = features::origin_of(&uri).unwrap_or(uri);
        let action = features::site_policy_for(
            &self.sites,
            &origin,
            permissions::name(kind),
            if self.prefs.keep_session {
                "standard"
            } else {
                "private"
            },
        )
        .unwrap_or(PermissionAction::Ask);
        let request = PermissionRequest {
            id: self.next_permission_id,
            tab_id,
            kind,
            origin: origin.clone(),
            args,
            deferral,
            completed: Cell::new(false),
        };
        self.next_permission_id += 1;
        match action {
            PermissionAction::Allow => {
                request.finish(COREWEBVIEW2_PERMISSION_STATE_ALLOW, true);
                self.set_profile_permission(
                    tab_id,
                    kind,
                    &origin,
                    COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                );
            }
            PermissionAction::Block => {
                request.finish(COREWEBVIEW2_PERMISSION_STATE_DENY, true);
                self.set_profile_permission(
                    tab_id,
                    kind,
                    &origin,
                    COREWEBVIEW2_PERMISSION_STATE_DENY,
                );
            }
            PermissionAction::Ask => {
                self.pending_permissions.push(request);
                self.notice = Some(format!("{} requested by {origin}", permissions::name(kind)));
                self.push_state();
            }
        }
    }

    fn on_screen_capture_requested(
        &mut self,
        tab_id: u64,
        uri: String,
        args: ICoreWebView2ScreenCaptureStartingEventArgs,
        deferral: ICoreWebView2Deferral,
    ) {
        let origin = features::origin_of(&uri).unwrap_or(uri);
        let action = features::site_policy_for(
            &self.sites,
            &origin,
            "screen",
            if self.prefs.keep_session {
                "standard"
            } else {
                "private"
            },
        )
        .unwrap_or(PermissionAction::Ask);
        let request = ScreenCaptureRequest {
            id: self.next_permission_id,
            tab_id,
            origin,
            args,
            deferral,
            completed: Cell::new(false),
        };
        self.next_permission_id += 1;
        match action {
            PermissionAction::Allow => request.finish(false),
            PermissionAction::Block => request.finish(true),
            PermissionAction::Ask => {
                self.pending_screen_captures.push(request);
                self.push_state();
            }
        }
    }

    fn resolve_permission(&mut self, id: u64, action: &str) {
        if let Some(index) = self
            .pending_permissions
            .iter()
            .position(|request| request.id == id)
        {
            let request = self.pending_permissions.remove(index);
            match action {
                "allow_once" => request.finish(COREWEBVIEW2_PERMISSION_STATE_ALLOW, false),
                "allow" => {
                    self.upsert_site_permission(
                        &request.origin,
                        permissions::name(request.kind),
                        PermissionAction::Allow,
                    );
                    request.finish(COREWEBVIEW2_PERMISSION_STATE_ALLOW, true);
                    self.set_profile_permission(
                        request.tab_id,
                        request.kind,
                        &request.origin,
                        COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                    );
                }
                "block" => {
                    self.upsert_site_permission(
                        &request.origin,
                        permissions::name(request.kind),
                        PermissionAction::Block,
                    );
                    request.finish(COREWEBVIEW2_PERMISSION_STATE_DENY, true);
                    self.set_profile_permission(
                        request.tab_id,
                        request.kind,
                        &request.origin,
                        COREWEBVIEW2_PERMISSION_STATE_DENY,
                    );
                }
                _ => request.finish(COREWEBVIEW2_PERMISSION_STATE_DENY, false),
            }
            self.push_state();
            return;
        }
        if let Some(index) = self
            .pending_screen_captures
            .iter()
            .position(|request| request.id == id)
        {
            let request = self.pending_screen_captures.remove(index);
            match action {
                "allow_once" => request.finish(false),
                "allow" => {
                    self.upsert_site_permission(&request.origin, "screen", PermissionAction::Allow);
                    request.finish(false);
                }
                "block" => {
                    self.upsert_site_permission(&request.origin, "screen", PermissionAction::Block);
                    request.finish(true);
                }
                _ => request.finish(true),
            }
            self.push_state();
        }
    }

    fn upsert_site_permission(
        &mut self,
        scope: &str,
        kind: &str,
        action: PermissionAction,
    ) -> bool {
        let Some(scope) = features::normalize_site_scope(scope) else {
            self.notice = Some("Permission rule needs a valid host or origin".into());
            return false;
        };
        let session = if self.prefs.keep_session {
            "standard"
        } else {
            "private"
        };
        self.sites.retain(|rule| {
            !(rule.host == scope
                && rule.kind == kind
                && rule.session.as_deref().unwrap_or("standard") == session)
        });
        self.sites.push(features::SiteRule {
            host: scope,
            kind: kind.to_string(),
            action: Some(action.clone()),
            allow: action == PermissionAction::Allow,
            session: Some(session.into()),
        });
        if let Err(error) = features::save_sites(&self.sites) {
            self.notice = Some(format!("Save permission rule failed: {error}"));
            return false;
        }
        self.permission_origins_synced.clear();
        true
    }

    fn reset_site_permission(&mut self, scope: &str, kind: &str) {
        let Some(scope) = features::normalize_site_scope(scope) else {
            self.notice = Some("Permission rule needs a valid host or origin".into());
            self.push_state();
            return;
        };
        if !self.upsert_site_permission(&scope, kind, PermissionAction::Ask) {
            return;
        }
        self.permission_origins_synced.clear();
        if let Some(permission_kind) = permissions::kind(kind) {
            self.set_profile_permission(
                self.active_id.unwrap_or(0),
                permission_kind,
                &scope,
                COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
            );
        }
        self.push_state();
    }

    fn sync_permission_origin(&mut self) {
        let Some(tab) = self.tabs.get(self.active_index()) else {
            return;
        };
        let Some(origin) = features::origin_of(&tab.url) else {
            return;
        };
        let Some(profile) = tab
            .webview
            .as_ref()
            .and_then(webview::ControllerProfile::from_webview)
        else {
            return;
        };
        let key = format!(
            "{}:{}:{}",
            profile.in_private,
            profile.name.as_deref().unwrap_or("default"),
            origin
        );
        if !self.permission_origins_synced.insert(key) {
            return;
        }
        let tab_id = tab.id;
        let rules = self.sites.clone();
        let session = if self.prefs.keep_session {
            "standard"
        } else {
            "private"
        };
        for permission in permissions::MANAGED_KINDS {
            let Some(kind) = permissions::kind(permission) else {
                continue;
            };
            let action = features::site_policy_for(&rules, &origin, permission, session)
                .unwrap_or(PermissionAction::Ask);
            let (state, _) = permissions::state_for_action(action);
            self.set_profile_permission(tab_id, kind, &origin, state);
        }
    }

    fn set_profile_permission(
        &self,
        tab_id: u64,
        kind: COREWEBVIEW2_PERMISSION_KIND,
        origin: &str,
        state: COREWEBVIEW2_PERMISSION_STATE,
    ) {
        let Some(webview) = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| tab.webview.clone())
            .or_else(|| {
                self.tabs
                    .get(self.active_index())
                    .and_then(|tab| tab.webview.clone())
            })
        else {
            return;
        };
        let Ok(profile) = permissions::profile_for_webview(&webview) else {
            return;
        };
        let result = permissions::set_profile_state(&profile, kind, origin, state, move |result| {
            with_app(move |app| {
                if let Err(error) = result {
                    diagnostics::event("permission_sync_failed", Some(tab_id), None, None);
                    app.notice = Some(error);
                }
                app.push_state();
            });
        });
        if result.is_err() {
            diagnostics::event("permission_sync_failed", Some(tab_id), None, None);
        }
    }

    fn sync_permission_profile(&mut self, tab_id: u64) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let Some(webview) = tab.webview.as_ref() else {
            return;
        };
        let key = format!(
            "{}:{}",
            tab.profile.in_private,
            tab.profile.name.as_deref().unwrap_or("default")
        );
        if !self.permission_profiles_synced.insert(key) {
            self.sync_permission_origin();
            return;
        }
        let Ok(profile) = permissions::profile_for_webview(webview) else {
            return;
        };
        let reconcile_profile = profile.clone();
        let rules = self.sites.clone();
        let session = if self.prefs.keep_session {
            "standard"
        } else {
            "private"
        };
        let result = permissions::get_non_default(&profile, move |result| {
            let reconcile_profile = reconcile_profile.clone();
            let rules = rules.clone();
            with_app(move |app| {
                let settings = match result {
                    Ok(settings) => settings,
                    Err(error) => {
                        app.notice = Some(error);
                        return;
                    }
                };
                app.permission_settings = settings.clone();
                if let Err(error) = permissions::reconcile_profile(
                    &reconcile_profile,
                    &settings,
                    &rules,
                    session,
                    move |result| {
                        with_app(move |app| {
                            if let Err(error) = result {
                                app.notice = Some(error);
                            }
                            app.push_state();
                        });
                    },
                ) {
                    app.notice = Some(error);
                }
                app.push_state();
            });
        });
        if let Err(error) = result {
            self.notice = Some(error);
        }
    }

    // --------------------------------------------------------------- scripts

    fn reinstall_scripts(&mut self, idx: usize) {
        let (Some(wv), id) = (
            self.tabs.get(idx).and_then(|t| t.webview.clone()),
            self.tabs.get(idx).map(|t| t.id).unwrap_or(0),
        ) else {
            return;
        };
        let old = std::mem::take(&mut self.tabs[idx].scripts);
        privacy::remove_scripts(&wv, &old);
        self.tabs[idx].script_generation = self.tabs[idx].script_generation.wrapping_add(1);
        let generation = self.tabs[idx].script_generation;

        if self.prefs.antifp {
            let js = privacy::antifp_js(
                self.seed,
                self.prefs.strict,
                &self.privacy_rules,
                if self.prefs.keep_session {
                    "standard"
                } else {
                    "private"
                },
            );
            privacy::add_script(&wv, &js, move |sid| {
                with_app(move |a| a.track_script(id, generation, sid))
            });
        }
        if self.prefs.force_dark {
            privacy::add_script(&wv, &privacy::force_dark_js(), move |sid| {
                with_app(move |a| a.track_script(id, generation, sid))
            });
        }
        privacy::add_script(&wv, &privacy::media_observer_js(self.seed), move |sid| {
            with_app(move |a| a.track_script(id, generation, sid))
        });
        for us in store::load_userscripts() {
            let code = store::scoped_userscript_code(&us.code, &us.domains);
            privacy::add_script(&wv, &code, move |sid| {
                with_app(move |a| a.track_script(id, generation, sid))
            });
        }
    }

    fn track_script(&mut self, tab_id: u64, generation: u64, script_id: String) {
        let stale_webview = if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            if t.script_generation == generation {
                t.scripts.push(script_id.clone());
                None
            } else {
                t.webview.clone()
            }
        } else {
            None
        };
        if let Some(wv) = stale_webview {
            privacy::remove_scripts(&wv, &[script_id]);
        }
    }

    fn poll_media_state(&mut self) {
        let key = privacy::media_observer_key(self.seed);
        let key_json = serde_json::to_string(&key).unwrap_or_else(|_| "\"\"".into());
        for tab in &mut self.tabs {
            if tab.is_new_tab {
                continue;
            }
            let (Some(webview), false) = (tab.webview.clone(), tab.media_poll_pending) else {
                continue;
            };
            tab.media_poll_pending = true;
            let id = tab.id;
            let script = format!(
                r#"(()=>{{try{{const observer=window[{key_json}];return JSON.stringify(observer?observer.read():{{}});}}catch(e){{return '{{}}';}}}})()"#
            );
            unsafe {
                let h =
                    ExecuteScriptCompletedHandler::create(Box::new(move |hr, result: String| {
                        with_app(move |app| {
                            app.on_media_state(id, if hr.is_ok() { Some(result) } else { None });
                        });
                        Ok(())
                    }));
                if webview.ExecuteScript(&HSTRING::from(script), &h).is_err() {
                    tab.media_poll_pending = false;
                }
            }
        }
    }

    fn on_media_state(&mut self, id: u64, result: Option<String>) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        tab.media_poll_pending = false;
        let Some(encoded) = result else {
            return;
        };
        let json = serde_json::from_str::<String>(&encoded).unwrap_or(encoded);
        let Ok(value) = serde_json::from_str::<Value>(&json) else {
            return;
        };
        let media_audio = value.get("audio").and_then(Value::as_bool).unwrap_or(false);
        let media_video = value.get("video").and_then(Value::as_bool).unwrap_or(false);
        let media_screen = value
            .get("screen")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let changed = tab.media_audio != media_audio
            || tab.media_video != media_video
            || tab.media_screen != media_screen;
        tab.media_audio = media_audio;
        tab.media_video = media_video;
        tab.media_screen = media_screen;
        if changed {
            diagnostics::event("media_state_changed", Some(id), None, None);
            self.push_state();
        }
    }

    fn stop_media(&self, id: u64, kind: &str) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let Some(webview) = tab.webview.clone() else {
            return;
        };
        let key = serde_json::to_string(&privacy::media_observer_key(self.seed))
            .unwrap_or_else(|_| "\"\"".into());
        let kind = serde_json::to_string(kind).unwrap_or_else(|_| "\"all\"".into());
        let script =
            format!("(()=>{{try{{window[{key}]?.stop({kind});}}catch(e){{}}return true;}})()");
        unsafe {
            let _ = webview.ExecuteScript(
                &HSTRING::from(script),
                &ExecuteScriptCompletedHandler::create(Box::new(|_hr, _result: String| Ok(()))),
            );
        }
    }

    fn on_audio_playback_changed(&mut self, id: u64, playing: bool) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.audio_playback = playing;
        }
        self.push_state();
    }

    fn on_tab_muted_changed(&mut self, id: u64, muted: bool) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.muted = muted;
        }
        self.persist_session();
        self.push_state();
    }

    fn set_tab_muted(&mut self, id: u64, muted: bool) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let webview = tab.webview.clone();
        if let Some(webview) = webview {
            if let Ok(webview) = webview.cast::<ICoreWebView2_8>() {
                unsafe {
                    let _ = webview.SetIsMuted(muted);
                }
            }
        }
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.muted = muted;
        }
        self.persist_session();
        self.push_state();
    }

    // ------------------------------------------------------------- navigation

    /// Render one of the internal pages the GTK build also has
    /// (about:rustchrome-bookmarks / -extensions).
    fn open_internal_page(&mut self, which: &str) {
        let active = self.active_index();
        let Some(wv) = self.tabs.get(active).and_then(|t| t.webview.clone()) else {
            return;
        };
        let html = match which {
            "bookmarks" => pages::bookmarks_tree_html(&self.bookmarks),
            "extensions" => pages::extensions_html(
                &store::userscript_files(),
                &store::userscript_dir().to_string_lossy(),
                &self.extensions,
            ),
            "privacy" => rc_core::dashboard::dashboard_html(&self.build_dashboard()),
            "setup" => rc_core::setup::setup_html(&self.prefs),
            _ => return,
        };
        let idx = active;
        self.tabs[idx].is_new_tab = true;
        self.tabs[idx].url.clear();
        self.tabs[idx].wants = Some(String::new());
        self.tabs[idx].title = match which {
            "bookmarks" => "Bookmarks",
            "extensions" => "Extensions",
            "setup" => "Set up RustChrome",
            _ => "Privacy",
        }
        .to_string();
        unsafe {
            let _ = wv.NavigateToString(&HSTRING::from(html));
        }
        self.push_state();
    }

    fn finish_compat(&mut self) {
        let Some(path) = self.compat.clone() else {
            return;
        };
        let body = serde_json::json!({
            "total": self.compat_results.len(),
            "ok": self.compat_results.iter().filter(|r| r["ok"] == true).count(),
            "results": self.compat_results,
        });
        let _ = std::fs::write(
            path,
            serde_json::to_string_pretty(&body).unwrap_or_default(),
        );
        self.closing = true;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// The probe page publishes its report as the document title, so this needs
    /// no script evaluation and behaves identically on both shells.
    fn run_probe(&mut self) {
        let Some(path) = self.probe.clone() else {
            return;
        };
        let Some(wv) = self.tabs.first().and_then(|t| t.webview.clone()) else {
            return;
        };
        let mut p = PWSTR::null();
        let title = unsafe {
            if wv.DocumentTitle(&mut p).is_ok() {
                webview::take(p)
            } else {
                String::new()
            }
        };
        // The first completion is the blank page a controller starts on.
        if !title.starts_with('{') && !title.starts_with("FAIL") {
            return;
        }
        let _ = std::fs::write(&path, title);
        self.closing = true;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// Everything the dashboard shows comes from real state.
    fn build_dashboard(&self) -> Dashboard {
        let on = |b: bool| if b { "on" } else { "off" }.to_string();
        let strict = self.prefs.strict;
        let antifp = self.prefs.antifp;
        let protections = vec![
            Row {
                name: "User agent".into(),
                state: on(antifp),
                note: format!("engine setting, Chrome-like, Edg/ stripped; client hints disabled ({})", self.ua),
            },
            Row {
                name: "Canvas".into(),
                state: if antifp { "partial".into() } else { "off".into() },
                note: "per-session noise: same pixels within a session, different every launch".into(),
            },
            Row {
                name: "WebGL".into(),
                state: if !antifp { "off" } else if strict { "on" } else { "partial" }.into(),
                note: if strict {
                    "contexts denied".into()
                } else {
                    "context available, GPU vendor/renderer coerced".to_string()
                },
            },
            Row {
                name: "WebRTC".into(),
                state: if !antifp { "off" } else if strict { "on" } else { "partial" }.into(),
                note: if strict {
                    "API removed".into()
                } else {
                    "API available, relay-only candidates (no LAN address), non-proxied UDP blocked".to_string()
                },
            },
            Row {
                name: "Time zone".into(),
                state: on(antifp),
                note: "UTC in getTimezoneOffset, Intl and Date#toString".into(),
            },
            Row {
                name: "Languages".into(),
                state: on(antifp),
                note: "en-US,en in script and in Accept-Language".into(),
            },
            Row {
                name: "Screen size".into(),
                state: "off".into(),
                note: "reported as-is: a pinned size would contradict the real window".into(),
            },
            Row {
                name: "Cookies / third-party storage".into(),
                state: "on".into(),
                note: "tracking prevention level: strict".into(),
            },
            Row {
                name: "Permissions".into(),
                state: "on".into(),
                note: "every request denied before a prompt is shown".into(),
            },
            Row {
                name: "DNS prefetch / preconnect".into(),
                state: "on".into(),
                note: "disabled at the engine".into(),
            },
            Row {
                name: "Hyperlink auditing (a ping)".into(),
                state: "on".into(),
                note: "disabled at the engine".into(),
            },
            Row {
                name: "Tracker blocking".into(),
                state: "partial".into(),
                note: "Microsoft's tracking-prevention list; the engine exposes no blocked count, so none is shown".into(),
            },
            Row {
                name: "Ad blocking".into(),
                state: "off".into(),
                note: "not implemented".into(),
            },
        ];

        Dashboard {
            engine: format!("WebView2 {}", self.runtime),
            session_mode: if self.prefs.keep_session {
                "persistent (data kept between launches)".into()
            } else {
                "in-private (nothing written to disk)".into()
            },
            settings: vec![
                ("Anti-fingerprinting".into(), on(antifp)),
                ("Strict mode".into(), on(strict)),
                ("Keep session data".into(), on(self.prefs.keep_session)),
                ("Search engine".into(), self.prefs.engine.clone()),
                ("Theme".into(), self.prefs.theme.clone()),
            ],
            protections,
            permissions: vec![
                "Microphone, Camera, Geolocation, Notifications".into(),
                "Sensors (ambient light, accelerometer, gyroscope, magnetometer)".into(),
                "Clipboard read, File read/write, Multiple automatic downloads".into(),
                "Autoplay, MIDI sysex, Window management, Unknown".into(),
            ],
            limitations: vec![
                "Not anonymity and not Tor. A page that runs JavaScript can still infer things about the machine.".into(),
                "WebGL and WebRTC cannot be switched off in the engine; they are coerced (Strict removes them in script).".into(),
                "Font metrics and the GPU model cannot be normalised.".into(),
                "The WebView2 runtime auto-updates, so the Chromium fingerprint surface can change without a RustChrome release.".into(),
                "No blocker statistics: the engine does not report how many requests tracking prevention stopped.".into(),
            ],
        }
    }

    fn show_new_tab(&mut self, idx: usize) {
        let Some(wv) = self.tabs.get(idx).and_then(|t| t.webview.clone()) else {
            return;
        };
        if let Some(first) = self.compat_queue.first().cloned() {
            self.compat_queue.remove(0);
            self.load_in(idx, &first);
            return;
        }
        let html = if self.probe.is_some() {
            rc_core::privacy::probe_html()
        } else {
            pages::new_tab_html(
                &self.prefs,
                &self.prefs.palette(),
                &self.bookmarks.favorite_bookmarks(),
            )
        };
        self.tabs[idx].wants = Some(String::new());
        self.tabs[idx].navigation_id = None;
        self.tabs[idx].url.clear();
        self.tabs[idx].is_new_tab = true;
        self.tabs[idx].title = "New Tab".to_string();
        let hr = unsafe { wv.NavigateToString(&HSTRING::from(html)) };
        self.trace(&format!(
            "tab {} new tab page: {:?}",
            self.tabs[idx].id,
            hr.is_ok()
        ));
    }

    fn load_in(&mut self, idx: usize, url: &str) {
        let Some(wv) = self.tabs.get(idx).and_then(|t| t.webview.clone()) else {
            return;
        };
        self.tabs[idx].wants = Some(url.to_string());
        self.tabs[idx].navigation_id = None;
        self.tabs[idx].url = url.to_string();
        self.tabs[idx].is_new_tab = false;
        let hr = unsafe { wv.Navigate(&HSTRING::from(url)) };
        self.trace(&format!(
            "tab {} navigate {url}: {:?}",
            self.tabs[idx].id,
            hr.is_ok()
        ));
    }

    pub fn navigate_active(&mut self, input: &str) {
        let url = rc_core::normalize(input, &self.prefs.engine);
        if url.is_empty() {
            return;
        }
        let idx = self.active_index();
        if let Some(t) = self.tabs.get(idx) {
            if t.webview.is_none() {
                if let Some(t) = self.tabs.get_mut(idx) {
                    t.wants = Some(url);
                }
                return;
            }
        }
        self.load_in(idx, &url);
        self.push_state();
    }

    fn on_nav_starting(&mut self, id: u64, navigation_id: u64, uri: String, allowed: bool) {
        self.trace(&format!(
            "tab {id} nav starting: allowed={allowed} navigation_id={navigation_id} uri={uri:?}"
        ));
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
            if !allowed {
                return;
            }
            t.navigation_id = Some(navigation_id);
            t.loading = true;
            if !uri.is_empty()
                && uri != "about:blank"
                && !(t.is_new_tab && uri.starts_with("data:"))
            {
                t.wants = Some(uri.clone());
                t.url = uri;
                t.is_new_tab = false;
            }
        }
        self.persist_session();
        self.push_state();
    }

    fn on_source(&mut self, id: u64, uri: String) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
            if uri != "about:blank" && !(t.is_new_tab && uri.starts_with("data:")) {
                t.url = uri;
                t.is_new_tab = false;
            }
        }
        self.sync_permission_origin();
        self.persist_session();
        self.push_state();
    }

    fn on_title(&mut self, id: u64, title: String) {
        let mut active_title = None;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
            t.title = title;
        }
        if self.active_id == Some(id) {
            active_title = self.tabs.get(self.active_index()).map(|t| t.title.clone());
        }
        if let Some(title) = active_title {
            self.update_window_title(&title);
        }
        self.push_state();
    }

    fn on_nav_completed(&mut self, id: u64, navigation_id: u64, ok: bool, status: i32) {
        self.trace(&format!(
            "tab {id} nav completed: navigation_id={navigation_id} ok={ok} status={status}"
        ));
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if !is_current_navigation(self.tabs[idx].navigation_id, navigation_id) {
            self.trace(&format!(
                "tab {id} ignored stale navigation completion {navigation_id}"
            ));
            return;
        }
        self.tabs[idx].navigation_id = None;
        self.tabs[idx].loading = false;
        if ok {
            let z = features::origin_of(&self.tabs[idx].url)
                .filter(|_| self.prefs.keep_session)
                .and_then(|origin| self.prefs.site_zoom.get(&origin))
                .copied()
                .unwrap_or(self.tabs[idx].tab_zoom)
                .clamp(0.25, 5.);
            if self.tabs[idx].zoom != z {
                self.tabs[idx].zoom = z;
                if let Some(c) = &self.tabs[idx].controller {
                    unsafe {
                        let _ = c.SetZoomFactor(z);
                    }
                }
            }
            self.tabs[idx].recovery_attempted = false;
        }
        diagnostics::event("navigation_completed", Some(id), Some(status), None);

        // WebView2 cancels the initial about:blank navigation when a controller
        // is created and we immediately load a page. A user Stop or a superseding
        // navigation is also cancellation, not a network failure.
        let canceled = status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED.0;
        if !ok && !canceled {
            let url = self.tabs[idx].url.clone();
            if !url.is_empty() && url != "about:blank" {
                self.show_navigation_error(idx, &url, status);
            }
        }
        if ok && id == self.tabs.first().map(|t| t.id).unwrap_or(0) {
            if let (Some(start), Ok(path)) =
                (STARTUP.get(), std::env::var("RUSTCHROME_STARTUP_LOG"))
            {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(f, "startup_ms={}", start.elapsed().as_millis());
                }
            }
        }
        if self.smoke && id == self.tabs.first().map(|t| t.id).unwrap_or(0) && (ok || !canceled) {
            // Report whether the HTML chrome ever talked to us: if it did not,
            // the window has no controls even though every WebView2 call
            // succeeded. Gated behind an env var until the UI is confirmed to
            // render on a real desktop, so packaging still runs.
            self.trace(&format!(
                "ui messages: {} dropped: {} bounds_failures: {}",
                self.ui_msgs,
                DROPPED_MESSAGES.load(std::sync::atomic::Ordering::Relaxed),
                BOUNDS_FAILURES.load(std::sync::atomic::Ordering::Relaxed)
            ));
            let strict_ui = std::env::var("RUSTCHROME_STRICT_UI").is_ok();
            self.finish_smoke(ok && (!strict_ui || self.ui_msgs > 0), status);
        }
        if self.compat.is_some() && !canceled && id == self.tabs.first().map(|t| t.id).unwrap_or(0)
        {
            let url = self.tabs.first().map(|t| t.url.clone()).unwrap_or_default();
            let title = self
                .tabs
                .first()
                .map(|t| t.title.clone())
                .unwrap_or_default();
            let elapsed = STARTUP
                .get()
                .map(|s| s.elapsed().as_millis() as u64)
                .unwrap_or(0);
            self.compat_results.push(serde_json::json!({
                "url": url,
                "title": title,
                "ok": ok,
                "status": status,
                "elapsed_ms": elapsed,
            }));
            if let Some(next) = self.compat_queue.first().cloned() {
                self.compat_queue.remove(0);
                self.load_in(0, &next);
            } else {
                self.finish_compat();
            }
            self.push_state();
            return;
        }
        if ok
            && self.probe.is_some()
            && id == self.tabs.first().map(|t| t.id).unwrap_or(0)
            && !self.closing
        {
            self.run_probe();
        }
        self.push_state();
    }

    fn show_navigation_error(&self, idx: usize, url: &str, status: i32) {
        let Some(wv) = self.tabs.get(idx).and_then(|t| t.webview.clone()) else {
            return;
        };
        let html = pages::error_html(
            url,
            &format!("{} (WebView2 status {status}).", web_error_message(status)),
            &self.prefs.palette(),
        );
        let html_json = serde_json::to_string(&html).unwrap_or_else(|_| "\"\"".into());
        let script =
            format!("(()=>{{document.open();document.write({html_json});document.close();}})()");
        unsafe {
            let _ = wv.ExecuteScript(
                &HSTRING::from(script),
                &ExecuteScriptCompletedHandler::create(Box::new(|_hr, _result: String| Ok(()))),
            );
        }
    }

    fn on_process_failed(&mut self, id: u64, kind: i32, reason: i32, exit_code: i32) {
        diagnostics::event("process_failed", Some(id), Some(kind), Some(reason));
        self.trace(&format!(
            "tab {id} process failed: kind={kind} reason={reason} exit_code={exit_code}"
        ));
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let recoverable = matches!(kind, 1 | 3) && !tab.recovery_attempted;
        if recoverable {
            tab.recovery_attempted = true;
            tab.loading = true;
            tab.title = "Recovering tab…".to_string();
            unsafe {
                let _ = PostMessageW(
                    Some(self.hwnd),
                    WM_RECOVER_TAB,
                    WPARAM(id as usize),
                    LPARAM(0),
                );
            }
        } else if matches!(kind, 4..=9) {
            self.notice =
                Some("A WebView2 helper process exited; the page is still available".into());
        } else {
            tab.loading = false;
            tab.title = "Page recovery required".to_string();
        }
        self.push_state();
    }

    fn on_dom_content_loaded(&mut self, id: u64, navigation_id: u64) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        if tab.navigation_id == Some(navigation_id) {
            tab.recovery_attempted = false;
        }
    }

    fn recover_tab(&mut self, id: u64) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if let Some(controller) = self.tabs[index].controller.take() {
            unsafe {
                let _ = controller.Close();
            }
        }
        self.tabs[index].webview = None;
        self.tabs[index].controller_requested = false;
        self.tabs[index].scripts.clear();
        self.tabs[index].script_generation = self.tabs[index].script_generation.wrapping_add(1);
        self.tabs[index].navigation_id = None;
        self.tabs[index].loading = true;
        if self.active_id == Some(id) {
            window::invalidate(self.hwnd);
        }
        self.start_controller(id);
        self.relayout();
        self.push_state();
    }

    fn activate(&mut self, id: u64) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.active_id = Some(id);
        self.sync_controller_visibility();
        if self.tabs[idx].controller.is_none() {
            self.start_controller(id);
        }
        if let Some(z) = self.tabs.get(idx).map(|t| t.zoom) {
            if let Some(c) = self.tabs[idx].controller.clone() {
                unsafe {
                    let _ = c.SetZoomFactor(z);
                }
            }
        }
        self.focus_active_tab();
        if let Some(title) = self.tabs.get(idx).map(|t| t.title.clone()) {
            self.update_window_title(&title);
        }
        self.relayout();
        self.push_state();
    }

    fn close_tab(&mut self, id: u64) {
        if self.tabs.iter().any(|tab| tab.id == id && tab.pinned) {
            self.notice = Some("Pinned tabs stay open until explicitly unpinned".into());
            self.push_state();
            return;
        }
        self.close_tab_force(id);
    }

    fn close_tab_force(&mut self, id: u64) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.stop_media(id, "all");
        self.pending_permissions
            .retain(|request| request.tab_id != id);
        self.pending_screen_captures
            .retain(|request| request.tab_id != id);
        let closing_active = self.active_id == Some(id);
        let tab = self.tabs.remove(idx);
        if !tab.url.is_empty() {
            self.session.push_closed(&tab.url);
        }
        if let Some(c) = &tab.controller {
            unsafe {
                let _ = c.Close();
            }
        }
        diagnostics::event("controller_closed", Some(id), None, None);
        if self.tabs.is_empty() {
            self.active_id = None;
            self.new_tab(None, true);
        } else {
            if closing_active {
                self.active_id = Some(self.tabs[idx.min(self.tabs.len() - 1)].id);
            }
            if let Some(active_id) = self.active_id {
                self.activate(active_id);
            }
        }
        self.persist_session();
        self.push_state();
    }

    fn set_tab_pinned(&mut self, id: u64, pinned: bool) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        self.tabs[index].pinned = pinned;
        self.tabs.sort_by_key(|tab| !tab.pinned);
        self.persist_session();
        self.relayout();
        self.push_state();
    }

    fn move_pinned_tab(&mut self, id: u64, position: usize) {
        let Some(from) = self.tabs.iter().position(|tab| tab.id == id && tab.pinned) else {
            return;
        };
        let pinned_count = self.tabs.iter().filter(|tab| tab.pinned).count();
        let to = position.min(pinned_count.saturating_sub(1));
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.persist_session();
        self.push_state();
    }

    fn duplicate_tab(&mut self, id: u64) {
        let Some(record) =
            self.tabs
                .iter()
                .find(|tab| tab.id == id)
                .map(|tab| features::SessionTab {
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                    muted: tab.muted,
                    ..features::SessionTab::default()
                })
        else {
            return;
        };
        self.new_tab_record(record, true);
    }

    fn reload_tab(&mut self, id: u64) {
        if let Some(webview) = self
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .and_then(|tab| tab.webview.clone())
        {
            unsafe {
                let _ = webview.Reload();
            }
        }
    }

    fn bookmark_tab(&mut self, id: u64) {
        let Some((title, url)) = self
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| (tab.title.clone(), tab.url.clone()))
        else {
            return;
        };
        if features::safe_bookmark_url(&url).is_none() {
            return;
        }
        if self.bookmarks.contains_url(&url) {
            self.bookmarks.remove_url(&url);
        } else {
            let title = if title.is_empty() { url.clone() } else { title };
            let _ = self.bookmarks.add_bookmark(None, title, url);
        }
        if let Err(error) = store::save_bookmark_store(&self.bookmarks) {
            self.notice = Some(format!("Save bookmark failed: {error}"));
        }
        self.push_state();
    }

    fn close_other_tabs(&mut self, keep_id: u64) {
        let ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != keep_id && !tab.pinned)
            .map(|tab| tab.id)
            .collect();
        for id in ids.into_iter().rev() {
            self.close_tab(id);
        }
    }

    fn close_tabs_to_right(&mut self, id: u64) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let ids: Vec<u64> = self.tabs[index + 1..]
            .iter()
            .filter(|tab| !tab.pinned)
            .map(|tab| tab.id)
            .collect();
        for id in ids.into_iter().rev() {
            self.close_tab(id);
        }
    }

    fn reopen_closed(&mut self) {
        if let Some(url) = self.session.take_closed() {
            self.new_tab(Some(url), true);
        }
    }

    fn cycle_tab(&mut self, delta: i32) {
        if self.tabs.len() < 2 {
            return;
        }
        let n = self.tabs.len() as i32;
        let mut i = self.active_index() as i32 + delta;
        if i < 0 {
            i = n - 1;
        }
        if i >= n {
            i = 0;
        }
        let id = self.tabs[i as usize].id;
        self.activate(id);
    }

    // ------------------------------------------------------------------- zoom

    fn set_zoom(&mut self, z: f64) {
        let z = z.clamp(0.25, 5.0);

        let active_index = self.active_index();
        if let Some(t) = self.tabs.get_mut(active_index) {
            t.tab_zoom = z;
            t.zoom = z;
            if let Some(c) = &t.controller {
                unsafe {
                    let _ = c.SetZoomFactor(z);
                }
            }
        }
        self.push_state();
    }

    // -------------------------------------------------------------------- find

    fn find(&mut self, text: String, advance: bool) {
        let Some(wv) = self
            .tabs
            .get(self.active_index())
            .and_then(|t| t.webview.clone())
        else {
            return;
        };
        self.find_last = text.clone();
        let js = build_find_js(&text, self.prefs.find_case, advance);
        unsafe {
            let h = ExecuteScriptCompletedHandler::create(Box::new(move |hr, result: String| {
                if hr.is_ok() {
                    if let Ok(v) = serde_json::from_str::<Value>(&result) {
                        let count = v.get("count").and_then(|c| c.as_i64()).unwrap_or(0) as i32;
                        let index = v.get("index").and_then(|c| c.as_i64()).unwrap_or(0) as i32;
                        with_app(move |a| a.on_find_result(count, index));
                    }
                }
                Ok(())
            }));
            let _ = wv.ExecuteScript(&HSTRING::from(js), &h);
        }
    }

    fn on_find_result(&mut self, count: i32, index: i32) {
        self.find_count = count;
        self.find_index = index;
        self.push_state();
    }

    fn close_find(&mut self) {
        self.find_open = false;
        self.find_count = 0;
        self.find_index = 0;
        self.find_last.clear();
        if let Some(wv) = self
            .tabs
            .get(self.active_index())
            .and_then(|t| t.webview.clone())
        {
            unsafe {
                let _ = wv.ExecuteScript(
                    &HSTRING::from("try{CSS.highlights.delete('rc-find')}catch(e){}"),
                    &ExecuteScriptCompletedHandler::create(Box::new(|_h, _r: String| Ok(()))),
                );
            }
        }
        self.push_state();
    }

    // -------------------------------------------------------------- bookmarks

    fn toggle_bookmark(&mut self) {
        let Some(t) = self.tabs.get(self.active_index()) else {
            return;
        };
        let url = t.url.clone();
        if url.is_empty() || t.is_new_tab || features::safe_bookmark_url(&url).is_none() {
            return;
        }
        let title = if t.title.is_empty() {
            url.clone()
        } else {
            t.title.clone()
        };
        if self.bookmarks.remove_url(&url) {
            let _ = store::save_bookmark_store(&self.bookmarks);
        } else {
            let _ = self.bookmarks.add_bookmark(None, title, url);
            let _ = store::save_bookmark_store(&self.bookmarks);
        }
        self.push_state();
    }

    fn save_bookmark_change(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                if let Err(error) = store::save_bookmark_store(&self.bookmarks) {
                    self.notice = Some(format!("Save bookmark failed: {error}"));
                }
            }
            Err(error) => self.notice = Some(error),
        }
        self.push_state();
    }

    fn cache_bookmark_favicon(&self, tab_id: u64) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let url = tab.url.clone();
        if url.is_empty() || (!self.bookmarks.contains_url(&url) && !tab.pinned) {
            return;
        }
        let Some(webview) = tab.webview.clone() else {
            return;
        };
        let Ok(webview) = webview.cast::<ICoreWebView2_15>() else {
            return;
        };
        let favicon_url = url.clone();
        let handler = GetFaviconCompletedHandler::create(Box::new(move |hr, stream| {
            if !hr.is_ok() {
                return Ok(());
            }
            let Some(stream) = stream else {
                return Ok(());
            };
            let mut bytes = Vec::new();
            loop {
                let mut chunk = [0u8; 8192];
                let mut read = 0u32;
                unsafe {
                    let _ = stream.Read(
                        chunk.as_mut_ptr().cast(),
                        chunk.len() as u32,
                        Some(&mut read),
                    );
                }
                if read == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..read as usize]);
                if bytes.len() > 128 * 1024 {
                    bytes.clear();
                    break;
                }
            }
            if !bytes.is_empty() {
                with_app(move |app| app.on_bookmark_favicon(favicon_url, bytes));
            }
            Ok(())
        }));
        unsafe {
            let _ = webview.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &handler);
        }
    }

    fn on_bookmark_favicon(&mut self, url: String, bytes: Vec<u8>) {
        use std::hash::{Hash, Hasher};

        let ids = self.bookmarks.ids_for_url(&url);
        if ids.is_empty() && !self.tabs.iter().any(|tab| tab.pinned && tab.url == url) {
            return;
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        url.hash(&mut hasher);
        let name = format!("{:016x}.png", hasher.finish());
        let directory = rc_core::data_dir().join("ui").join("favicons");
        if std::fs::create_dir_all(&directory).is_err()
            || std::fs::write(directory.join(&name), &bytes).is_err()
        {
            return;
        }
        let favicon = Some(format!(
            "{}favicons/{name}",
            chrome::VIRTUAL_URL.trim_end_matches("chrome.html")
        ));
        for id in ids {
            let _ = self.bookmarks.set_favicon(&id, favicon.clone());
        }
        for tab in self.tabs.iter_mut().filter(|tab| tab.url == url) {
            tab.favicon = favicon.clone();
        }
        if let Err(error) = store::save_bookmark_store(&self.bookmarks) {
            self.notice = Some(format!("Save bookmark favicon failed: {error}"));
        }
        self.push_state();
    }

    fn create_bookmark(
        &mut self,
        parent: Option<&str>,
        title: String,
        url: String,
    ) -> Result<(), String> {
        if features::safe_bookmark_url(&url).is_none() {
            return Err("Bookmarks require an absolute HTTP(S) URL".into());
        }
        self.bookmarks
            .add_bookmark(parent, title.trim().to_string(), url)
            .map(|_| ())
    }

    fn create_bookmark_folder(
        &mut self,
        parent: Option<&str>,
        title: String,
    ) -> Result<(), String> {
        if title.trim().is_empty() {
            return Err("Folder name cannot be empty".into());
        }
        self.bookmarks
            .add_folder(parent, title.trim().to_string())
            .map(|_| ())
    }

    fn move_bookmark(
        &mut self,
        target: &str,
        parent: Option<&str>,
        position: usize,
    ) -> Result<(), String> {
        self.bookmarks.move_node(target, parent, position)
    }

    fn standard_content_profile(&self) -> Result<ICoreWebView2Profile, String> {
        if !self.extensions_runtime || !self.prefs.extensions_enabled || !self.prefs.keep_session {
            return Err("Enable extensions and restart in Standard Session".into());
        }
        let webview = self
            .tabs
            .iter()
            .find_map(|tab| tab.webview.clone())
            .ok_or_else(|| "Standard content profile is not ready".to_string())?;
        extensions::profile_for_webview(&webview)
    }

    fn refresh_extensions(&mut self, tab_id: u64) {
        if self.extensions_synced || !self.prefs.keep_session {
            return;
        }
        let Some(webview) = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| tab.webview.clone())
        else {
            return;
        };
        let Ok(profile) = extensions::profile_for_webview(&webview) else {
            return;
        };
        if !extensions::profile_supports_extensions(&profile) {
            return;
        }
        self.extensions_synced = true;
        if let Err(error) = extensions::list(&profile, move |result| {
            with_app(move |app| app.on_native_extensions(result));
        }) {
            self.extensions_synced = false;
            self.notice = Some(error);
        }
    }

    fn on_native_extensions(&mut self, result: Result<Vec<extensions::NativeExtension>, String>) {
        let native = match result {
            Ok(native) => native,
            Err(error) => {
                self.extensions_synced = false;
                self.notice = Some(error);
                self.push_state();
                return;
            }
        };
        let mut reconciled = Vec::new();
        for installed in native {
            let mut record = self
                .extensions
                .iter()
                .find(|record| record.id == installed.id)
                .cloned()
                .unwrap_or_else(|| extensions::ExtensionRecord {
                    id: installed.id.clone(),
                    name: installed.name.clone(),
                    manifest_version: 3,
                    ..Default::default()
                });
            record.id = installed.id;
            record.name = installed.name;
            record.enabled = installed.enabled;
            reconciled.push(record);
        }
        reconciled.sort_by_key(|r| {
            self.extensions
                .iter()
                .position(|entry| entry.id == r.id)
                .unwrap_or(usize::MAX)
        });
        self.extensions_ready = true;
        if self.extensions == reconciled {
            self.push_state();
            return;
        }
        self.extensions = reconciled;
        if let Err(error) = extensions::save_catalog(&self.extensions) {
            self.notice = Some(error);
        }
        self.push_state();
    }

    fn install_extension(&mut self, source: &str, developer: bool) {
        if !self.extensions_ready
            || self.install_busy
            || self.review.is_some()
            || self.standard_content_profile().is_err()
        {
            self.notice = Some(
                "Enable extensions, restart in Standard Session and finish any pending review."
                    .into(),
            );
            self.push_state();
            return;
        }
        let source = PathBuf::from(source.trim().trim_matches('"'));
        let (tx, rx) = std::sync::mpsc::channel();
        if !developer
            && !source
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("crx"))
        {
            self.notice = Some("Enable developer mode for an unsigned local folder.".into());
            self.push_state();
            return;
        }
        self.install_job = Some(rx);
        self.install_busy = true;
        self.notice = Some("Validating extension files…".into());
        self.push_state();
        let hwnd = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            let prepared = extensions::prepare_install(&source).and_then(|p| {
                if !developer && !p.record.signed {
                    Err("Unsigned folders require developer mode.".into())
                } else {
                    Ok(p)
                }
            });
            if tx.send(prepared).is_ok() {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd as _)),
                        WM_EXTENSION_READY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    }

    fn review_extension(&mut self) {
        let Some(result) = self.install_job.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.install_job = None;
        self.install_busy = false;
        match result {
            Ok(prepared) if self.extensions.iter().any(|r| r.id == prepared.record.id) => {
                self.notice =
                    Some("Already installed. In-place package updates are unsupported.".into())
            }
            Ok(prepared) if self.prefs.keep_session => {
                self.review = Some(prepared);
                self.notice = Some("Review this extension in Settings before installing.".into());
            }
            Ok(_) => (),
            Err(e) => self.notice = Some(e),
        }
        self.push_state();
    }

    fn approve_extension(&mut self, approve: bool) {
        let Some(prepared) = self.review.take() else {
            return;
        };
        self.push_state();
        if !approve {
            self.notice = Some("Installation cancelled".into());
            return;
        }
        let Ok(profile) = self.standard_content_profile() else {
            return;
        };
        let path = prepared.record.path.clone();
        let prepared = RefCell::new(Some(prepared));
        let rollback = profile.clone();
        self.install_busy = true;
        self.notice = Some("Installing reviewed extension…".into());
        if let Err(e) = extensions::add(&profile, &path, move |result| {
            let Some(prepared) = prepared.borrow_mut().take() else {
                return;
            };
            with_app(|app| {
                app.install_busy = false;
                app.push_state();
                let native = match result {
                    Ok(value) => value,
                    Err(e) => {
                        app.notice = Some(e);
                        return;
                    }
                };
                let mut record = prepared.record;
                let failure = if record.signed && native.id != record.id {
                    Some("Runtime returned an unexpected extension ID".to_string())
                } else {
                    record.id = native.id.clone();
                    record.enabled = native.enabled;
                    app.extensions.push(record);
                    let err = extensions::save_catalog(&app.extensions).err();
                    if err.is_some() {
                        app.extensions.pop();
                    }
                    err
                };
                if let Some(failure) = failure {
                    app.notice = Some(format!("Installation rolled back: {failure}"));
                    if let Err(e) = extensions::remove(&rollback, &native.id, |result| {
                        if let Err(e) = result {
                            with_app(|app| {
                                app.notice = Some(format!("Rollback failed: {e}"));
                                app.push_state()
                            })
                        }
                    }) {
                        app.notice = Some(format!("Rollback failed: {e}"))
                    }
                } else {
                    let _ = prepared.stage.keep();
                    app.notice = Some("Manifest V3 extension installed".into());
                }
            });
        }) {
            self.install_busy = false;
            self.notice = Some(e);
        }
    }

    fn reload_extension(&mut self, id: &str) {
        if !self.extensions.iter().any(|r| r.id == id && r.enabled) {
            return;
        }
        let Ok(profile) = self.standard_content_profile() else {
            return;
        };
        let id = id.to_string();
        if let Err(e) = extensions::set_enabled(&profile, &id.clone(), false, move |result| {
            with_app(|app| {
                if let Err(e) = result {
                    app.notice = Some(e);
                    app.push_state();
                    return;
                }
                if let Some(r) = app.extensions.iter_mut().find(|r| r.id == id) {
                    r.enabled = false;
                    app.set_extension_enabled(&id, true);
                }
            })
        }) {
            self.notice = Some(e);
            self.push_state()
        }
    }

    fn set_extension_enabled(&mut self, id: &str, enabled: bool) {
        let profile = match self.standard_content_profile() {
            Ok(profile) => profile,
            Err(error) => {
                self.notice = Some(error);
                self.push_state();
                return;
            }
        };
        let id = id.to_string();
        let callback_id = id.clone();
        if let Err(error) = extensions::set_enabled(&profile, &id, enabled, move |result| {
            let result_id = callback_id.clone();
            with_app(move |app| {
                match result {
                    Ok(()) => {
                        if let Some(record) = app
                            .extensions
                            .iter_mut()
                            .find(|record| record.id == result_id)
                        {
                            record.enabled = enabled;
                        }
                        let _ = extensions::save_catalog(&app.extensions);
                    }
                    Err(error) => app.notice = Some(error),
                }
                app.push_state();
            });
        }) {
            self.notice = Some(error);
            self.push_state();
        }
    }

    fn remove_extension(&mut self, id: &str) {
        let profile = match self.standard_content_profile() {
            Ok(profile) => profile,
            Err(error) => {
                self.notice = Some(error);
                self.push_state();
                return;
            }
        };
        let id = id.to_string();
        let callback_id = id.clone();
        if let Err(error) = extensions::remove(&profile, &id, move |result| {
            let result_id = callback_id.clone();
            with_app(move |app| {
                match result {
                    Ok(()) => {
                        if let Some(index) = app
                            .extensions
                            .iter()
                            .position(|record| record.id == result_id)
                        {
                            let removed = app.extensions.remove(index);
                            let managed = PathBuf::from(removed.path);
                            let install_root =
                                rc_core::data_dir().join("extensions").join("installed");
                            if managed.parent() == Some(install_root.as_path()) {
                                let _ = std::fs::remove_dir_all(managed);
                            }
                        }
                        let _ = extensions::save_catalog(&app.extensions);
                    }
                    Err(error) => app.notice = Some(error),
                }
                app.push_state();
            });
        }) {
            self.notice = Some(error);
            self.push_state();
        }
    }

    fn reorder_extension(&mut self, id: &str, right: bool) {
        if self.standard_content_profile().is_err() {
            return;
        }
        let Some(i) = self.extensions.iter().position(|r| r.id == id) else {
            return;
        };
        let j = if right { i + 1 } else { i.saturating_sub(1) };
        if j < self.extensions.len() {
            self.extensions.swap(i, j);
            if let Err(e) = extensions::save_catalog(&self.extensions) {
                self.extensions.swap(i, j);
                self.notice = Some(e)
            }
            self.push_state()
        }
    }
    fn pin_extension(&mut self, id: &str, pinned: bool) {
        if self.standard_content_profile().is_err() {
            return;
        }
        if let Some(record) = self.extensions.iter_mut().find(|record| record.id == id) {
            record.pinned = pinned;
            if let Err(error) = extensions::save_catalog(&self.extensions) {
                self.notice = Some(error);
            }
        }
        self.push_state();
    }

    fn open_extension_page(&mut self, id: &str, options: bool) {
        if !self.extensions_ready || !self.prefs.keep_session {
            self.notice = Some("Extension pages are available only in Standard Session".into());
            self.push_state();
            return;
        }
        let url = self
            .extensions
            .iter()
            .find(|record| record.id == id && record.enabled)
            .and_then(|record| {
                if options {
                    record.options_url()
                } else {
                    record.action_url().or_else(|| record.options_url())
                }
            });
        if let Some(url) = url {
            self.new_tab(Some(url), true);
        } else {
            self.notice = Some("This extension has no safe options/action page".into());
            self.push_state();
        }
    }

    fn allows_tab_navigation(&self, uri: &str) -> bool {
        rc_core::is_allowed_navigation(uri)
            || (self.extensions_ready
                && self.prefs.keep_session
                && self
                    .extensions
                    .iter()
                    .any(|record| record.enabled && record.allows_url(uri)))
    }

    // -------------------------------------------------------------- downloads

    fn on_download(&mut self, args: ICoreWebView2DownloadStartingEventArgs) {
        let mut uri = String::new();
        unsafe {
            if let Ok(op) = args.DownloadOperation() {
                let mut p = PWSTR::null();
                if op.Uri(&mut p).is_ok() {
                    uri = webview::take(p);
                }
            }
        }
        if uri.is_empty() {
            uri = self
                .tabs
                .get(self.active_index())
                .map(|t| t.url.clone())
                .unwrap_or_default();
        }
        let name = downloads::suggested_name(&args, &uri);
        let dest = downloads::unique_path(&downloads::downloads_dir(), &name);
        let dest_str = dest.to_string_lossy().to_string();

        unsafe {
            if args
                .SetResultFilePath(&HSTRING::from(dest_str.as_str()))
                .is_err()
            {
                let _ = args.SetCancel(true);
                return;
            }
            let _ = args.SetHandled(true);
        }

        let id = self.next_dl;
        self.next_dl += 1;
        self.downloads.insert(
            0,
            downloads::Item {
                id,
                name: dest
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| name.clone()),
                path: dest_str,
                state: "progressing".into(),
                received: 0,
                total: 0,
                speed_bps: 0,
                eta: String::new(),
                interrupt_reason: String::new(),
                can_resume: false,
                last_sample_ms: now_ms(),
            },
        );

        // Attach progress/state reporting.
        unsafe {
            if let Ok(op) = args.DownloadOperation() {
                self.dl_ops.push((id, op.clone()));
                let h = webview2_com::BytesReceivedChangedEventHandler::create(Box::new(
                    move |sender, _a| {
                        if let Some(op) = sender {
                            let mut got = 0i64;
                            let mut total = 0i64;
                            let _ = op.BytesReceived(&mut got);
                            let _ = op.TotalBytesToReceive(&mut total);
                            let mut eta = PWSTR::null();
                            let eta = if op.EstimatedEndTime(&mut eta).is_ok() {
                                Some(webview::take(eta))
                            } else {
                                None
                            };
                            with_app(move |a| {
                                a.update_download(
                                    id,
                                    DownloadUpdate {
                                        got,
                                        total,
                                        state: None,
                                        eta,
                                        interrupt_reason: None,
                                        can_resume: None,
                                    },
                                )
                            });
                        }
                        Ok(())
                    },
                ));
                let mut t = 0i64;
                let _ = op.add_BytesReceivedChanged(&h, &mut t);

                let h =
                    webview2_com::StateChangedEventHandler::create(Box::new(move |sender, _a| {
                        if let Some(op) = sender {
                            let mut st = COREWEBVIEW2_DOWNLOAD_STATE(0);
                            let _ = op.State(&mut st);
                            let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(0);
                            let _ = op.InterruptReason(&mut reason);
                            let mut can_resume = BOOL(0);
                            let _ = op.CanResume(&mut can_resume);
                            with_app(move |a| {
                                a.update_download(
                                    id,
                                    DownloadUpdate {
                                        got: -1,
                                        total: -1,
                                        state: Some(st),
                                        eta: None,
                                        interrupt_reason: Some(
                                            downloads::interrupt_reason(reason).to_string(),
                                        ),
                                        can_resume: Some(can_resume.as_bool()),
                                    },
                                )
                            });
                        }
                        Ok(())
                    }));
                let mut t = 0i64;
                let _ = op.add_StateChanged(&h, &mut t);
            }
        }
        self.push_state();
    }

    fn update_download(&mut self, id: u64, update: DownloadUpdate) {
        let mut finished = false;
        if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
            if update.got >= 0 {
                let now = now_ms();
                if now > d.last_sample_ms && update.got > d.received {
                    let elapsed = now - d.last_sample_ms;
                    d.speed_bps = ((update.got - d.received) * 1000) / elapsed.max(1);
                }
                d.last_sample_ms = now;
                d.received = update.got;
            }
            if update.total >= 0 {
                d.total = update.total;
            }
            if let Some(s) = update.state {
                let mapped = downloads::map_state(s);
                let paused = mapped == "interrupted"
                    && update
                        .interrupt_reason
                        .as_deref()
                        .is_some_and(|reason| reason == "Paused");
                finished = mapped == "completed" || (mapped == "interrupted" && !paused);
                d.state = if paused { "paused" } else { mapped }.to_string();
            }
            if let Some(eta) = update.eta {
                d.eta = eta;
            }
            if let Some(reason) = update.interrupt_reason {
                d.interrupt_reason = reason;
            }
            if let Some(can_resume) = update.can_resume {
                d.can_resume = can_resume;
            }
        }
        if finished {
            if self
                .downloads
                .iter()
                .find(|item| item.id == id)
                .is_some_and(|item| !downloads::should_keep_operation(&item.state, item.can_resume))
            {
                self.dl_ops.retain(|(operation_id, _)| *operation_id != id);
            }
            let _ = downloads::save_history(&self.downloads);
        }
        self.push_state();
    }

    // ------------------------------------------------------------------ theme

    fn apply_pref_side_effects(&mut self, key: &str) {
        match key {
            "theme" => window::apply_frame_theme(self.hwnd, self.prefs.is_dark()),
            "force_dark" | "antifp" | "strict" => {
                for idx in 0..self.tabs.len() {
                    if key == "antifp" {
                        let ua = if self.prefs.antifp {
                            Some(self.ua.clone())
                        } else {
                            None
                        };
                        if let Some(wv) = self.tabs[idx].webview.clone() {
                            privacy::set_user_agent(&wv, ua.as_deref());
                        }
                    }
                    self.reinstall_scripts(idx);
                    if let Some(wv) = self.tabs[idx].webview.clone() {
                        unsafe {
                            let _ = wv.Reload();
                        }
                    }
                }
                if let Some(ch) = &self.chrome {
                    privacy::configure(&ch.webview, &self.prefs, true);
                }
            }
            "show_bookmarks" => {
                if let Some(ch) = &mut self.chrome {
                    ch.height_css = if self.prefs.show_bookmarks {
                        118.0
                    } else {
                        88.0
                    };
                }
                self.relayout();
            }
            "extensions_enabled" => {
                self.notice =
                    Some("Extension setting saved. Restart RustChrome to apply it.".into());
            }
            "new_tab_shortcuts"
            | "new_tab_background"
            | "new_tab_layout"
            | "new_tab_show_shortcuts"
            | "new_tab_show_favorites" => {
                let index = self.active_index();
                if self.tabs.get(index).is_some_and(|tab| {
                    tab.is_new_tab || (tab.title == "New Tab" && tab.url.starts_with("data:"))
                }) {
                    self.show_new_tab(index);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------- ui io

    fn tab_search_hits(&self) -> Vec<u64> {
        let pairs: Vec<(String, String)> = self
            .tabs
            .iter()
            .map(|t| (t.title.clone(), t.url.clone()))
            .collect();
        features::match_tabs(&self.tab_search_query, &pairs)
            .into_iter()
            .filter_map(|i| self.tabs.get(i).map(|t| t.id))
            .collect()
    }

    fn import_bookmarks(&mut self, path: Option<String>) {
        let source = match path {
            Some(p) => PathBuf::from(p.trim().trim_matches('"')),
            None => match features::chrome_bookmarks_path() {
                Some(p) => p,
                None => {
                    self.notice =
                        Some("No Chrome profile found. Paste a bookmarks file path.".into());
                    self.push_state();
                    return;
                }
            },
        };
        match features::parse_bookmarks_file_store(&source) {
            Ok(items) => {
                let (added, skipped) = self.bookmarks.merge(items);
                let _ = store::save_bookmark_store(&self.bookmarks);
                self.notice = Some(format!(
                    "Imported {added} bookmark(s), skipped {skipped} duplicate(s) from {}",
                    source
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                ));
            }
            Err(e) => self.notice = Some(format!("Import failed: {e}")),
        }
        self.push_state();
    }

    fn export_bookmarks(&mut self) {
        let dest = downloads::downloads_dir().join("rustchrome-bookmarks.html");
        let html = features::export_netscape_store(&self.bookmarks);
        match std::fs::write(&dest, html) {
            Ok(()) => {
                self.notice = Some(format!(
                    "Exported {} bookmark(s) to {}",
                    self.bookmarks.bookmark_count(),
                    dest.display()
                ));
                downloads::reveal(&dest.to_string_lossy());
            }
            Err(e) => self.notice = Some(format!("Export failed: {e}")),
        }
        self.push_state();
    }

    fn add_engine(&mut self, label: &str, template: &str) {
        let Some(t) = features::normalize_engine_template(template) else {
            self.notice =
                Some("Search engine template must be an http(s) URL containing {q}".into());
            self.push_state();
            return;
        };
        let label = if label.trim().is_empty() {
            "Custom"
        } else {
            label.trim()
        };
        let id = format!(
            "custom-{}",
            label
                .to_ascii_lowercase()
                .replace(|c: char| !c.is_alphanumeric(), "-")
        );
        self.prefs.engines.retain(|e| e.id != id);
        self.prefs.engines.push(features::CustomEngine {
            id: id.clone(),
            label: label.to_string(),
            template: t,
        });
        let _ = self.prefs.save();
        self.notice = Some(format!("Added search engine {label}"));
        self.push_state();
    }

    fn remove_engine(&mut self, idx: usize) {
        if idx < self.prefs.engines.len() {
            let removed = self.prefs.engines.remove(idx);
            if self.prefs.engine == removed.id {
                self.prefs.engine = "google".to_string();
            }
            let _ = self.prefs.save();
        }
        self.push_state();
    }

    fn add_site_rule(&mut self, host: &str, kind: &str, allow: bool) {
        let action = if allow {
            PermissionAction::Allow
        } else {
            PermissionAction::Block
        };
        if self.upsert_site_permission(host, kind, action) {
            self.notice = Some(format!(
                "{} {} for {host}",
                if allow { "Allowed" } else { "Denied" },
                kind
            ));
            self.sync_permission_origin();
        }
        self.push_state();
    }

    fn set_site_privacy(&mut self, origin: &str, profile: &str) {
        let Some(scope) = features::normalize_site_scope(origin) else {
            self.notice = Some("Privacy scope needs a valid site origin".into());
            self.push_state();
            return;
        };
        let profile = match profile {
            "compatibility" => features::PrivacyProfile::Compatibility,
            "strict" => features::PrivacyProfile::Strict,
            _ => features::PrivacyProfile::Balanced,
        };
        let session = if self.prefs.keep_session {
            "standard"
        } else {
            "private"
        };
        self.privacy_rules
            .retain(|rule| !(rule.scope == scope && rule.session.as_deref() == Some(session)));
        self.privacy_rules.push(features::SitePrivacyRule {
            scope,
            profile,
            session: Some(session.into()),
        });
        match features::save_privacy_rules(&self.privacy_rules) {
            Ok(()) => {
                self.notice = Some(format!("Site privacy changed to {profile:?}"));
                for index in 0..self.tabs.len() {
                    self.reinstall_scripts(index);
                    if let Some(webview) = self.tabs[index].webview.clone() {
                        unsafe {
                            let _ = webview.Reload();
                        }
                    }
                }
            }
            Err(error) => self.notice = Some(format!("Save site privacy failed: {error}")),
        }
        self.push_state();
    }

    fn cancel_download(&mut self, id: u64) {
        if let Some((_, op)) = self.dl_ops.iter().find(|(i, _)| *i == id) {
            unsafe {
                let _ = op.Cancel();
            }
        }
        self.push_state();
    }

    fn pause_download(&mut self, id: u64) {
        if let Some((_, operation)) = self.dl_ops.iter().find(|(item, _)| *item == id) {
            unsafe {
                if operation.Pause().is_ok() {
                    if let Some(item) = self.downloads.iter_mut().find(|item| item.id == id) {
                        item.state = "paused".into();
                        item.speed_bps = 0;
                        item.can_resume = true;
                    }
                }
            }
        }
        self.push_state();
    }

    fn resume_download(&mut self, id: u64) {
        if let Some((_, operation)) = self.dl_ops.iter().find(|(item, _)| *item == id) {
            let mut can_resume = BOOL(0);
            unsafe {
                if operation.CanResume(&mut can_resume).is_ok()
                    && can_resume.as_bool()
                    && operation.Resume().is_ok()
                {
                    if let Some(item) = self.downloads.iter_mut().find(|item| item.id == id) {
                        item.state = "progressing".into();
                        item.last_sample_ms = now_ms();
                        item.interrupt_reason.clear();
                    }
                }
            }
        }
        self.push_state();
    }

    /// Mirror the live tab set into `session.json`. Cheap (a few hundred
    /// bytes) and called on every change, which is what makes crash recovery
    /// accurate without a timer.
    fn persist_session(&mut self) {
        if !self.prefs.keep_session {
            self.session = SessionState::default();
            return;
        }
        let tab_records: Vec<features::SessionTab> = self
            .tabs
            .iter()
            .map(|tab| features::SessionTab {
                url: if tab.is_new_tab {
                    String::new()
                } else {
                    tab.url.clone()
                },
                title: tab.title.clone(),
                pinned: tab.pinned,
                muted: tab.muted,
                favicon: tab.favicon.clone(),
            })
            .collect();
        self.session.tab_records = tab_records;
        self.session.tabs = self
            .session
            .tab_records
            .iter()
            .map(|tab| tab.url.clone())
            .collect();
        self.session.active = self.active_index();
        self.session.dirty = true;
        if !self.session_flush_pending.replace(true) {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_FLUSH_SESSION, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn finalize_clean_session(&mut self) {
        if !self.prefs.keep_session {
            self.session = SessionState::default();
            return;
        }
        self.persist_session();
        if self.prefs.startup_mode != features::StartupMode::Continue {
            self.session.tab_records.retain(|tab| tab.pinned);
            self.session.tabs = self
                .session
                .tab_records
                .iter()
                .map(|tab| tab.url.clone())
                .collect();
            self.session.active = self
                .session
                .tab_records
                .iter()
                .position(|tab| tab.pinned)
                .unwrap_or(0);
        }
        self.session.dirty = false;
        let _ = self.session.save();
    }

    pub fn push_state(&self) {
        if !self.chrome_ready || self.chrome.is_none() || self.state_flush_pending.replace(true) {
            return;
        }
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_FLUSH_STATE, WPARAM(0), LPARAM(0));
        }
    }

    fn flush_state(&self) {
        self.state_flush_pending.set(false);
        let Some(ch) = &self.chrome else {
            return;
        };
        // Internal pages have no media. Avoid waking the UI thread on a blank window.
        let poll = self
            .tabs
            .iter()
            .any(|t| !t.is_new_tab && t.controller.is_some());
        if self.media_timer.get() != poll {
            unsafe {
                if poll {
                    self.media_timer
                        .set(SetTimer(Some(self.hwnd), MEDIA_TIMER_ID, 2000, None) != 0);
                } else {
                    let _ = KillTimer(Some(self.hwnd), MEDIA_TIMER_ID);
                    self.media_timer.set(false);
                }
            }
        }
        let json = self.snapshot().to_string();
        chrome::post(&ch.webview, &json);
    }

    fn flush_session(&self) {
        self.session_flush_pending.set(false);
        if self.prefs.keep_session {
            let _ = self.session.save();
        }
    }

    fn snapshot(&self) -> Value {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": if t.title.is_empty() { "New Tab" } else { t.title.as_str() },
                    "loading": t.loading,
                    "active": Some(t.id) == self.active_id,
                    "pinned": t.pinned,
                    "muted": t.muted,
                    "favicon": t.favicon,
                    "url": t.url,
                    "media": {
                        "audio": t.media_audio,
                        "video": t.media_video,
                        "screen": t.media_screen,
                        "audio_playback": t.audio_playback,
                    },
                })
            })
            .collect();

        let active = self.tabs.get(self.active_index());
        let (can_back, can_forward, loading) = match active {
            Some(t) => {
                let (mut b, mut f) = (false, false);
                if let Some(wv) = &t.webview {
                    let mut bb = BOOL(0);
                    let mut ff = BOOL(0);
                    unsafe {
                        let _ = wv.CanGoBack(&mut bb);
                        let _ = wv.CanGoForward(&mut ff);
                    }
                    b = bb.as_bool();
                    f = ff.as_bool();
                }
                (b, f, t.loading)
            }
            None => (false, false, false),
        };

        let url = match active {
            Some(t) if !t.is_new_tab => t.url.clone(),
            _ => String::new(),
        };

        let marked = !url.is_empty() && self.bookmarks.contains_url(&url);

        let bms: Vec<Value> = self
            .bookmarks
            .flatten()
            .into_iter()
            .map(|b| json!({ "title": b.title, "url": b.url }))
            .collect();
        let bookmark_tree =
            serde_json::to_value(&self.bookmarks.roots).unwrap_or_else(|_| json!([]));

        let downloads: Vec<Value> = self
            .downloads
            .iter()
            .map(|d| {
                json!({
                    "id": d.id, "name": d.name, "path": d.path,
                    "state": d.state, "received": d.received, "total": d.total,
                    "speed_bps": d.speed_bps, "eta": d.eta,
                    "interrupt_reason": d.interrupt_reason,
                    "can_resume": d.can_resume,
                    "openable": !downloads::is_dangerous_path(&d.path)
                })
            })
            .collect();

        let mut engines: Vec<Value> = rc_core::SEARCH_ENGINES
            .iter()
            .map(|e| json!({ "id": e.0, "label": e.1 }))
            .collect();
        let custom: Vec<Value> = self
            .prefs
            .engines
            .iter()
            .enumerate()
            .map(|(i, e)| json!({ "id": e.id, "label": e.label, "custom": true, "index": i }))
            .collect();
        for c in &custom {
            engines.push(c.clone());
        }

        let closed: Vec<Value> = self
            .session
            .closed
            .iter()
            .rev()
            .map(|u| json!({ "url": u }))
            .collect();
        let hits: Vec<Value> = if self.tab_search_open { self.tab_search_hits() } else {Vec::new()}
            .iter()
            .enumerate()
            .filter_map(|(i, id)| {
                self.tabs.iter().find(|t| t.id == *id).map(|t| {
                    json!({ "index": i, "id": t.id, "title": if t.title.is_empty() { "New Tab" } else { t.title.as_str() }, "url": t.url })
                })
            })
            .collect();
        let site_rules: Vec<Value> = self
            .sites
            .iter()
            .enumerate()
            .map(|(i, r)| {
                json!({
                    "index": i,
                    "host": r.host,
                    "kind": r.kind,
                    "allow": r.permission_action() == PermissionAction::Allow,
                    "action": match r.permission_action() {
                        PermissionAction::Ask => "ask",
                        PermissionAction::Allow => "allow",
                        PermissionAction::Block => "block",
                    },
                    "session": r.session.as_deref().unwrap_or("standard"),
                })
            })
            .collect();

        let engine_label = rc_core::SEARCH_ENGINES
            .iter()
            .find(|e| e.0 == self.prefs.engine)
            .map(|e| e.1)
            .unwrap_or("Google");
        let site = self.site_snapshot(&url);
        let mut pending_permissions: Vec<Value> = self
            .pending_permissions
            .iter()
            .map(|request| {
                json!({
                    "id": request.id,
                    "tab_id": request.tab_id,
                    "origin": request.origin,
                    "kind": permissions::name(request.kind),
                    "state": "ask",
                })
            })
            .collect();
        pending_permissions.extend(self.pending_screen_captures.iter().map(|request| {
            json!({
                "id": request.id,
                "tab_id": request.tab_id,
                "origin": request.origin,
                "kind": "screen",
                "state": "ask",
            })
        }));

        json!({
            "tabs": tabs,
            "engine_label": engine_label,
            "url": url,
            "can_back": can_back,
            "can_forward": can_forward,
            "loading": loading,
            "bookmarked": marked,
            "bookmarks": bms,
            "bookmark_tree": bookmark_tree,
            "downloads": downloads,
            "engines": engines,
            "themes": rc_core::themes::THEMES
                .iter()
                .map(|t| (t.id, t.label))
                .collect::<Vec<_>>(),
            "find": { "open": self.find_open, "count": self.find_count, "index": self.find_index },
            "prefs": {
                "theme": self.prefs.theme,
                "force_dark": self.prefs.force_dark,
                "antifp": self.prefs.antifp,
                "strict": self.prefs.strict,
                "restore_session": self.prefs.restore_session,
                "keep_session": self.prefs.keep_session,
                "startup_mode": match self.prefs.startup_mode {
                    features::StartupMode::NewTab => "new_tab",
                    features::StartupMode::Continue => "continue",
                    features::StartupMode::SpecificPage => "specific_page",
                    features::StartupMode::MultiplePages => "multiple_pages",
                },
                "startup_urls": self.prefs.startup_urls,
                "new_tab_shortcuts": self.prefs.new_tab_shortcuts,
                "new_tab_background": self.prefs.new_tab_background,
                "new_tab_layout": self.prefs.new_tab_layout,
                "new_tab_show_shortcuts": self.prefs.new_tab_show_shortcuts,
                "new_tab_show_favorites": self.prefs.new_tab_show_favorites,
                "shortcuts": self.prefs.shortcuts,
                "download_dir": self.prefs.download_dir,
                "extensions_enabled": self.prefs.extensions_enabled,
                "show_bookmarks": self.prefs.show_bookmarks,
                "engine": self.prefs.engine,
                "zoom": active.map_or(self.prefs.zoom,|t|t.zoom),
                "vertical_tabs":self.prefs.vertical_tabs,"follow_system":self.prefs.follow_system,
            },
            "controllers":self.tabs.iter().filter(|tab|tab.controller.is_some()).count(),
            "version": env!("CARGO_PKG_VERSION"),
            "runtime": self.runtime,
            "closed": closed,
            "tabsearch": { "open": self.tab_search_open, "query": self.tab_search_query, "hits": hits },
            "site_rules": site_rules,
            "blocking": {"enabled":self.blocking.prefs.enabled,"custom":self.blocking.prefs.custom,"blocked":self.blocking.count,"cached":self.blocking.cached,"updating":self.filter_job.is_some(),"excepted":self.blocking.excepted(&url,!self.prefs.keep_session)},
            "site": site,
            "pending_permissions": pending_permissions,
            "permission_settings": self.permission_settings
                .iter()
                .map(|setting| json!({
                    "origin": setting.origin,
                    "kind": permissions::name(setting.kind),
                    "state": permissions::state_name(setting.state),
                }))
                .collect::<Vec<_>>(),
            "custom_engines": custom,
            "install_busy":self.install_busy,
            "extension_review":self.review.as_ref().map(|p|json!({"name":p.record.name,"version":p.record.version,"signed":p.record.signed,"id":p.record.id,"access":p.record.access})),
            "extensions": self.extensions
                .iter().filter(|_|self.prefs.keep_session && self.extensions_ready)
                .map(|extension| json!({
                    "id": extension.id,
                    "name": extension.name,
                    "version": extension.version,
                    "manifest_version": extension.manifest_version,
                    "enabled": extension.enabled,
                    "pinned": extension.pinned,
                    "description":extension.description,"access":extension.access,"signed":extension.signed,"icon":extension.icon,
                    "options":extension.options_page.is_some(),
                    "has_page": extension.launch_url().is_some(),
                }))
                .collect::<Vec<_>>(),
            "extensions_supported": self.extensions_ready,
            "extensions_enabled": self.prefs.extensions_enabled,
            "extensions_standard_only": !self.prefs.keep_session,
            "notice": self.notice,
            "downloads_dir": downloads::downloads_dir().to_string_lossy(),
            "userscripts_dir": store::userscript_dir().to_string_lossy(),
            "userscripts": self.settings_userscripts
                .iter()
                .map(|policy| json!({
                    "name": policy.name,
                    "enabled": policy.enabled,
                    "domains": policy.domains,
                }))
                .collect::<Vec<_>>(),
        })
    }

    fn site_snapshot(&self, url: &str) -> Value {
        let origin = features::origin_of(url);
        let session = if self.prefs.keep_session {
            "standard"
        } else {
            "private"
        };
        let permissions: Vec<Value> = if let Some(origin) = origin.as_deref() {
            permissions::DISPLAY_KINDS
                .iter()
                .map(|kind| {
                    let policy = features::site_policy_for(&self.sites, origin, kind, session)
                        .unwrap_or(PermissionAction::Ask);
                    let persisted = self
                        .permission_settings
                        .iter()
                        .find(|setting| {
                            setting.origin == origin && permissions::name(setting.kind) == *kind
                        })
                        .map(|setting| permissions::state_name(setting.state).to_string())
                        .unwrap_or_else(|| "ask".into());
                    json!({
                        "kind": kind,
                        "policy": match policy {
                            PermissionAction::Ask => "ask",
                            PermissionAction::Allow => "allow",
                            PermissionAction::Block => "block",
                        },
                        "state": persisted,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let privacy_profile = origin
            .as_deref()
            .map(|origin| {
                features::privacy_profile_for_session(&self.privacy_rules, origin, session)
            })
            .unwrap_or_default();
        let display = origin
            .as_deref()
            .unwrap_or(if url.is_empty() { "RustChrome" } else { url });
        json!({
            "origin": origin,
            "display": display,
            "security": if url.starts_with("https://") {
                "Secure HTTPS · certificate validated by WebView2"
            } else if url.starts_with("http://") {
                "Not secure · HTTP"
            } else {
                "RustChrome page"
            },
            "permissions": permissions,
            "privacy_profile": match privacy_profile {
                features::PrivacyProfile::Balanced => "balanced",
                features::PrivacyProfile::Compatibility => "compatibility",
                features::PrivacyProfile::Strict => "strict",
            },
        })
    }

    fn on_ui_message(&mut self, raw: &str) {
        let Ok(msg) = serde_json::from_str::<chrome::Msg>(raw) else {
            return;
        };
        self.ui_msgs += 1;
        match msg.cmd.as_str() {
            "ready" => {
                self.chrome_ready = true;
                self.push_state()
            }
            "navigate" => {
                if let Some(text) = msg.text {
                    self.navigate_active(&text);
                }
            }
            "newtab" => self.new_tab(None, true),
            "closetab" => {
                let id = msg.id.unwrap_or(0);
                self.close_tab(id);
            }
            "duplicatetab" => {
                self.duplicate_tab(msg.id.unwrap_or(0));
            }
            "reloadtab" => {
                self.reload_tab(msg.id.unwrap_or(0));
            }
            "mutetab" => {
                self.set_tab_muted(msg.id.unwrap_or(0), msg.allow.unwrap_or(true));
            }
            "closeothers" => {
                self.close_other_tabs(msg.id.unwrap_or(0));
            }
            "closeright" => {
                self.close_tabs_to_right(msg.id.unwrap_or(0));
            }
            "bookmarktab" => {
                self.bookmark_tab(msg.id.unwrap_or(0));
            }
            "bookmarkfavorite" => {
                let target = msg.target.unwrap_or_default();
                let result = self
                    .bookmarks
                    .set_favorite(&target, msg.allow.unwrap_or(true));
                self.save_bookmark_change(if result {
                    Ok(())
                } else {
                    Err("Bookmark was not found or is a folder".into())
                });
            }
            "activate" => {
                if let Some(id) = msg.id {
                    self.activate(id);
                }
            }
            "nexttab" => self.cycle_tab(1),
            "previoustab" => self.cycle_tab(-1),
            "tabpin" => {
                if let Some(id) = msg.id {
                    self.set_tab_pinned(id, msg.allow.unwrap_or(true));
                }
            }
            "tabmove" => {
                let from = self
                    .tabs
                    .iter()
                    .position(|t| Some(t.id) == msg.id && !t.pinned);
                let to = msg
                    .position
                    .filter(|i| self.tabs.get(*i).is_some_and(|t| !t.pinned));
                if let (Some(from), Some(to)) = (from, to) {
                    let t = self.tabs.remove(from);
                    self.tabs.insert(to, t);
                    self.persist_session();
                    self.push_state();
                }
            }
            "sitezoom" => {
                if let Some(tab) = self.tabs.get(self.active_index()) {
                    if let Some(origin) =
                        features::origin_of(&tab.url).filter(|_| self.prefs.keep_session)
                    {
                        if msg.allow == Some(true) {
                            self.prefs.site_zoom.insert(origin, tab.zoom);
                        } else {
                            self.prefs.site_zoom.remove(&origin);
                        }
                        self.notice = Some(match self.prefs.save() {
                            Ok(()) => "Site zoom preference saved".into(),
                            Err(e) => e.to_string(),
                        });
                        self.push_state();
                    }
                }
            }
            "reader" | "pip" => {
                let script = if msg.cmd == "reader" {
                    include_str!("../assets/reader.js")
                } else {
                    include_str!("../assets/pip.js")
                };
                if self
                    .tabs
                    .get(self.active_index())
                    .is_some_and(|tab| features::origin_of(&tab.url).is_some())
                {
                    let requested_tab = self.active_id;
                    let done = ExecuteScriptCompletedHandler::create(Box::new(
                        move |hr, result| {
                            if hr.is_err() || result != "true" {
                                with_app(|app| {
                                    if app.active_id == requested_tab {
                                        app.notice=Some("Page has no readable article or supported playing video".into());
                                        app.push_state();
                                    }
                                });
                            }
                            Ok(())
                        },
                    ));
                    self.with_active(|wv| unsafe {
                        let _ = wv.ExecuteScript(&HSTRING::from(script), &done);
                    });
                }
            }
            "tabmovepinned" => {
                if let Some(id) = msg.id {
                    self.move_pinned_tab(id, msg.position.unwrap_or(0));
                }
            }
            "closetabforce" => {
                self.close_tab_force(msg.id.unwrap_or(0));
            }
            "reopen" => self.reopen_closed(),
            "reopenat" => {
                if let Some(i) = msg.index {
                    if let Some(url) = self.session.closed.get(i).cloned() {
                        self.session.closed.remove(i);
                        self.new_tab(Some(url), true);
                    }
                }
            }
            "clearsession" => {
                self.session.closed.clear();
                let _ = self.session.save();
                self.push_state();
            }
            "tabsearch" => {
                self.tab_search_open = true;
                self.tab_search_query = msg.text.unwrap_or_default();
                self.push_state();
            }
            "tabsearchclose" => {
                self.tab_search_open = false;
                self.tab_search_query.clear();
                self.push_state();
            }
            "tabsearchpick" => {
                if let Some(i) = msg.index {
                    let hits = self.tab_search_hits();
                    if let Some(id) = hits.get(i).copied() {
                        self.tab_search_open = false;
                        self.tab_search_query.clear();
                        self.activate(id);
                    }
                }
            }
            "importbookmarks" => self.import_bookmarks(msg.path_or_text()),
            "exportbookmarks" => self.export_bookmarks(),
            "bookmarkcreate" => {
                let parent = msg.parent.clone();
                let result = self.create_bookmark(
                    parent.as_deref(),
                    msg.text.unwrap_or_default(),
                    msg.url.unwrap_or_default(),
                );
                self.save_bookmark_change(result);
            }
            "bookmarkfolder" => {
                let parent = msg.parent.clone();
                let result =
                    self.create_bookmark_folder(parent.as_deref(), msg.text.unwrap_or_default());
                self.save_bookmark_change(result);
            }
            "bookmarkrename" => {
                let target = msg.target.unwrap_or_default();
                let result = if self.bookmarks.rename(&target, msg.text.unwrap_or_default()) {
                    Ok(())
                } else {
                    Err("Bookmark was not found".into())
                };
                self.save_bookmark_change(result);
            }
            "bookmarkedit" => {
                let target = msg.target.unwrap_or_default();
                let url = msg.url.unwrap_or_default();
                let result = if features::safe_bookmark_url(&url).is_none() {
                    Err("Bookmarks require an absolute HTTP(S) URL".into())
                } else if self
                    .bookmarks
                    .edit_url(&target, msg.text.unwrap_or_default(), url)
                {
                    Ok(())
                } else {
                    Err("Bookmark was not found or is a folder".into())
                };
                self.save_bookmark_change(result);
            }
            "bookmarkdelete" => {
                let target = msg.target.unwrap_or_default();
                let result = if self.bookmarks.remove(&target).is_some() {
                    Ok(())
                } else {
                    Err("Bookmark was not found".into())
                };
                self.save_bookmark_change(result);
            }
            "bookmarkmove" => {
                let target = msg.target.unwrap_or_default();
                let parent = msg.parent.clone();
                let result =
                    self.move_bookmark(&target, parent.as_deref(), msg.position.unwrap_or(0));
                self.save_bookmark_change(result);
            }
            "addengine" => {
                let label = msg.label.unwrap_or_default();
                let template = msg.template.unwrap_or_default();
                self.add_engine(&label, &template);
            }
            "removeengine" => {
                if let Some(i) = msg.index {
                    self.remove_engine(i);
                }
            }
            "addrule" => {
                let host = msg.text.unwrap_or_default();
                let kind = msg.kind.unwrap_or_else(|| "camera".into());
                let allow = msg.allow.unwrap_or(true);
                self.add_site_rule(&host, &kind, allow);
            }
            "removerule" => {
                if let Some(i) = msg.index {
                    self.sites.remove(i);
                    let _ = features::save_sites(&self.sites);
                    self.permission_origins_synced.clear();
                    self.permission_profiles_synced.clear();
                    if let Some(id) = self.active_id {
                        self.sync_permission_profile(id);
                    }
                    self.sync_permission_origin();
                    self.push_state();
                }
            }
            "permissionresolve" => {
                let id = msg.id.unwrap_or(0);
                let action = msg.action.unwrap_or_else(|| "deny".into());
                self.resolve_permission(id, &action);
            }
            "permissionreset" => {
                let origin = msg.origin.unwrap_or_default();
                let kind = msg.kind.unwrap_or_default();
                self.reset_site_permission(&origin, &kind);
            }
            "mediastop" => {
                let id = msg.id.unwrap_or_else(|| self.active_id.unwrap_or(0));
                let kind = msg.kind.unwrap_or_else(|| "all".into());
                self.stop_media(id, &kind);
            }
            "permissionpolicy" => {
                let origin = msg.origin.unwrap_or_default();
                let kind = msg.kind.unwrap_or_default();
                let action = msg.action.unwrap_or_else(|| "ask".into());
                match action.as_str() {
                    "allow" => {
                        if self.upsert_site_permission(&origin, &kind, PermissionAction::Allow) {
                            self.sync_permission_origin();
                        }
                    }
                    "block" => {
                        if self.upsert_site_permission(&origin, &kind, PermissionAction::Block) {
                            self.sync_permission_origin();
                        }
                    }
                    _ => self.reset_site_permission(&origin, &kind),
                }
                self.push_state();
            }
            "updatefilters" => self.update_filters(),
            "refreshpanel" => {
                if msg.allow == Some(true) {
                    self.settings_userscripts = store::userscript_catalog();
                }
                self.push_state();
            }
            "dnssettings" => {
                use windows::core::{w, PCWSTR};
                let result = unsafe {
                    windows::Win32::UI::Shell::ShellExecuteW(
                        None,
                        w!("open"),
                        w!("ms-settings:network-status"),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    )
                };
                if result.0 as isize <= 32 {
                    self.notice =
                        Some("Open Windows Network & internet settings to configure DNS".into());
                    self.push_state();
                }
            }
            "blocking" | "siteblocking" => {
                let enabled = msg.allow.unwrap_or(false);
                let previous = self.blocking.prefs.enabled;
                let site = if msg.cmd == "siteblocking" {
                    Some(
                        self.tabs
                            .get(self.active_index())
                            .map(|tab| tab.url.as_str())
                            .unwrap_or_default(),
                    )
                } else {
                    None
                };
                match self
                    .blocking
                    .configure(enabled, msg.text, site, !self.prefs.keep_session)
                {
                    Ok(()) => {
                        self.notice = Some(
                            "Protection saved. Reload to apply to existing page resources.".into(),
                        );
                        if previous != self.blocking.prefs.enabled {
                            for view in self.tabs.iter().filter_map(|tab| tab.webview.as_ref()) {
                                if crate::blocker::filters(view, enabled).is_err() {
                                    self.notice = Some(
                                        "Filtering is unavailable on this WebView2 runtime".into(),
                                    )
                                }
                            }
                        }
                    }
                    Err(e) => self.notice = Some(e),
                }
                self.push_state();
            }
            "siteprivacy" => {
                let origin = msg.origin.unwrap_or_default();
                let profile = msg.action.unwrap_or_else(|| "balanced".into());
                self.set_site_privacy(&origin, &profile);
            }
            "canceldownload" => {
                if let Some(id) = msg.id {
                    self.cancel_download(id);
                }
            }
            "pausedownload" => {
                self.pause_download(msg.id.unwrap_or(0));
            }
            "resumedownload" => {
                self.resume_download(msg.id.unwrap_or(0));
            }
            "back" => self.with_active(|wv| unsafe {
                let _ = wv.GoBack();
            }),
            "forward" => self.with_active(|wv| unsafe {
                let _ = wv.GoForward();
            }),
            "reload" => self.with_active(|wv| unsafe {
                let _ = wv.Reload();
            }),
            "stop" => self.with_active(|wv| unsafe {
                let _ = wv.Stop();
            }),
            "home" => {
                let idx = self.active_index();
                self.show_new_tab(idx);
                self.push_state();
            }
            "findopen" => {
                self.find_open = true;
                self.push_state();
            }
            "find" => {
                self.find_open = true;
                let text = msg.text.unwrap_or_default();
                let advance = msg.back.unwrap_or(false);
                if !text.is_empty() {
                    self.find(text, advance);
                }
                self.push_state();
            }
            "findclose" => self.close_find(),
            "zoom" => {
                let delta = msg.value.as_ref().and_then(|v| v.as_f64()).unwrap_or(0.0);
                let base = self
                    .tabs
                    .get(self.active_index())
                    .map(|t| t.zoom)
                    .unwrap_or(1.0);
                self.set_zoom(base + delta);
            }
            "zoomreset" => self.set_zoom(1.0),
            "bookmark" => self.toggle_bookmark(),
            "setpref" => {
                let key = msg.key.unwrap_or_default();
                if let Some(v) = msg.value {
                    let kept = self.prefs.keep_session;
                    if self.prefs.set_json(&key, &v) {
                        let _ = self.prefs.save();
                        self.apply_pref_side_effects(&key);
                        if kept != self.prefs.keep_session {
                            self.switch_session_mode(kept);
                        }
                        self.push_state();
                    }
                }
            }
            "height" => {
                let mut changed = false;
                if let (Some(h), Some(ch)) = (msg.height, &mut self.chrome) {
                    if h > 20.0 && (h - ch.height_css).abs() > 0.5 {
                        ch.height_css = h;
                        changed = true;
                    }
                }
                if changed {
                    self.relayout();
                }
            }
            "reveal" => {
                if let Some(id) = msg.id {
                    if let Some(d) = self.downloads.iter().find(|d| d.id == id) {
                        downloads::reveal(&d.path);
                    }
                }
            }
            "opendownload" => {
                if let Some(id) = msg.id {
                    if let Some(download) = self.downloads.iter().find(|item| item.id == id) {
                        if let Err(error) = downloads::open_file(&download.path) {
                            self.notice = Some(error);
                            self.push_state();
                        }
                    }
                }
            }
            "opendownloads" => downloads::open_dir(&downloads::downloads_dir()),
            "openuserscripts" => downloads::open_dir(&store::userscript_dir()),
            "openfolder" => {
                let which = msg.which.unwrap_or_default();
                let dir = if which == "userscripts" {
                    store::userscript_dir()
                } else {
                    downloads::downloads_dir()
                };
                downloads::open_dir(&dir);
            }
            "page" => {
                let which = msg.which.unwrap_or_default();
                self.open_internal_page(&which);
            }
            "reloaduserscripts" => {
                self.settings_userscripts = store::userscript_catalog();
                for idx in 0..self.tabs.len() {
                    self.reinstall_scripts(idx);
                    if let Some(wv) = self.tabs[idx].webview.clone() {
                        unsafe {
                            let _ = wv.Reload();
                        }
                    }
                }
                self.push_state();
            }
            "userscriptpolicy" => {
                let name = msg.label.unwrap_or_default();
                let enabled = msg.allow.unwrap_or(false);
                let domains = msg.domains.unwrap_or_default();
                match store::save_userscript_policy(&name, enabled, &domains) {
                    Ok(()) => {
                        self.settings_userscripts = store::userscript_catalog();
                        self.notice = Some(if enabled {
                            format!("Enabled userscript {name}")
                        } else {
                            format!("Disabled userscript {name}")
                        });
                        for index in 0..self.tabs.len() {
                            self.reinstall_scripts(index);
                            if let Some(webview) = self.tabs[index].webview.clone() {
                                unsafe {
                                    let _ = webview.Reload();
                                }
                            }
                        }
                    }
                    Err(error) => self.notice = Some(error),
                }
                self.push_state();
            }
            "extensionapprove" => self.approve_extension(msg.allow == Some(true)),
            "extensionmove" => {
                self.reorder_extension(&msg.target.unwrap_or_default(), msg.allow == Some(true))
            }
            "extensionreload" => self.reload_extension(&msg.target.unwrap_or_default()),
            "extensioninstall" => {
                let path = msg.text.unwrap_or_default();
                self.install_extension(&path, msg.allow == Some(true));
            }
            "extensiontoggle" => {
                self.set_extension_enabled(
                    &msg.target.unwrap_or_default(),
                    msg.allow.unwrap_or(true),
                );
            }
            "extensionremove" => {
                self.remove_extension(&msg.target.unwrap_or_default());
            }
            "extensionpin" => {
                self.pin_extension(&msg.target.unwrap_or_default(), msg.allow.unwrap_or(true));
            }
            "extensionopen" => {
                self.open_extension_page(&msg.target.unwrap_or_default(), false);
            }
            "extensionoptions" => {
                self.open_extension_page(&msg.target.unwrap_or_default(), true);
            }
            // Deferred: clearing waits for completions, which WebView2 does
            // not deliver while one of its event handlers is still running.
            "newidentity" => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_NEW_IDENTITY, WPARAM(0), LPARAM(0));
            },
            "focusurl" => {
                if let Some(ch) = &self.chrome {
                    unsafe {
                        let _ = ch
                            .controller
                            .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                    }
                }
            }
            // `closing` is left to WM_CLOSE, which runs the shutdown sequence.
            "quit" => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            _ => {}
        }
    }

    fn with_active(&mut self, f: impl FnOnce(&ICoreWebView2)) {
        if let Some(wv) = self
            .tabs
            .get(self.active_index())
            .and_then(|t| t.webview.clone())
        {
            f(&wv);
        }
        self.push_state();
    }

    fn active_index(&self) -> usize {
        self.active_id
            .and_then(|id| self.tabs.iter().position(|t| t.id == id))
            .unwrap_or(0)
    }

    fn sync_controller_visibility(&self) {
        for tab in &self.tabs {
            if let Some(controller) = &tab.controller {
                unsafe {
                    let _ = controller.SetIsVisible(self.active_id == Some(tab.id));
                }
            }
        }
    }

    fn paint_loading_placeholder(&self) -> bool {
        let Some(active) = self.tabs.get(self.active_index()) else {
            return false;
        };
        if active.controller.is_some() {
            return false;
        }
        let top = (self.chrome.as_ref().map(|c| c.height_css).unwrap_or(88.0)
            * window::dpi_scale(self.hwnd))
        .round() as i32;
        window::paint_loading(self.hwnd, top, self.prefs.is_dark());
        true
    }

    fn update_window_title(&self, title: &str) {
        let title = if title.is_empty() {
            "RustChrome".to_string()
        } else {
            format!("{title} - RustChrome")
        };
        window::set_title(self.hwnd, &title);
    }

    /// Close every tab without recording it or opening a replacement, and
    /// return the URLs they were showing (empty for internal pages).
    fn discard_tabs(&mut self) -> Vec<(String, f64)> {
        std::mem::take(&mut self.tabs)
            .into_iter()
            .map(|t| {
                if let Some(c) = &t.controller {
                    unsafe {
                        let _ = c.Close();
                    }
                }
                (t.url, t.zoom)
            })
            .collect()
    }

    /// A tab's profile is fixed when it is created. Switching mode closes all
    /// tabs and starts blank so Private URLs can never flow into the Standard
    /// session history (or vice versa).
    fn switch_session_mode(&mut self, old_keep_session: bool) {
        self.blocking.reset_session();
        self.review = None;
        if self.install_job.take().is_some() {
            self.install_busy = false;
        }
        if old_keep_session {
            self.session.dirty = false;
            self.session.tab_records = self
                .tabs
                .iter()
                .filter(|tab| tab.pinned && !tab.url.is_empty())
                .map(|tab| features::SessionTab {
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                    pinned: true,
                    muted: tab.muted,
                    favicon: tab.favicon.clone(),
                })
                .collect();
            self.session.tabs = self
                .session
                .tab_records
                .iter()
                .map(|tab| tab.url.clone())
                .collect();
            let _ = self.session.save();
        }
        self.discard_tabs();
        self.active_id = None;
        self.session = if self.prefs.keep_session {
            SessionState::load()
        } else {
            SessionState::default()
        };
        if self.prefs.keep_session {
            let plan = features::resolve_startup_plan(
                &self.session,
                features::StartupMode::NewTab,
                &[],
                false,
            );
            for tab in plan.tabs {
                self.new_tab_record(tab, false);
            }
            self.active_id = self.tabs.first().map(|tab| tab.id);
        }
        if self.tabs.is_empty() {
            self.new_tab(None, true);
        } else if let Some(id) = self.active_id {
            self.activate(id);
        }
        self.notice = Some(if self.prefs.keep_session {
            "Standard Session: logins are kept; a new tab is ready".into()
        } else {
            "Private Session: tabs closed; browsing data is isolated".into()
        });
    }

    /// The part of New identity that follows the wipe: forget what the closed
    /// tabs showed and start over.
    fn reset_identity(&mut self) {
        self.session.closed.clear();
        self.session.tabs.clear();
        self.session.tab_records.clear();
        if self.prefs.keep_session {
            self.session.dirty = false;
            let _ = self.session.save();
        }
        self.bookmarks = store::load_bookmark_store();
        self.downloads.clear();
        self.find_open = false;
        self.new_tab(None, true);
        self.push_state();
    }

    /// One handle for the requested mode. The persistent UI profile is never
    /// included in Private cleanup.
    fn profiles(&self, in_private: bool) -> Vec<ICoreWebView2Profile> {
        let mut found: Vec<ICoreWebView2Profile> = Vec::new();
        let webviews = self.tabs.iter().filter_map(|t| t.webview.as_ref());
        for wv in webviews {
            let Ok(profile) = wv
                .cast::<ICoreWebView2_13>()
                .and_then(|w| unsafe { w.Profile() })
            else {
                continue;
            };
            let mut actual_private = BOOL(0);
            let _ = unsafe { profile.IsInPrivateModeEnabled(&mut actual_private) };
            if actual_private.as_bool() == in_private {
                found.push(profile);
                break;
            }
        }
        found
    }

    // ---------------------------------------------------------------- keyboard

    fn on_key(&mut self, vk: u32) -> bool {
        let (ctrl, shift, alt) = unsafe {
            (
                GetKeyState(0x11) < 0,
                GetKeyState(0x10) < 0,
                GetKeyState(0x12) < 0,
            )
        };
        const F5: u32 = 0x74;
        const ESC: u32 = 0x1B;
        const TAB: u32 = 0x09;
        const LEFT: u32 = 0x25;
        const RIGHT: u32 = 0x27;
        const PLUS: u32 = 0xBB;
        const MINUS: u32 = 0xBD;
        const ADD: u32 = 0x6B;
        const SUB: u32 = 0x6D;
        const ZERO: u32 = 0x30;

        let key = match vk {
            TAB => "tab".to_string(),
            PLUS | ADD => "+".to_string(),
            MINUS | SUB => "-".to_string(),
            ZERO => "0".to_string(),
            0x41..=0x5a => ((vk as u8) as char).to_ascii_lowercase().to_string(),
            _ => String::new(),
        };
        if let Some(action) = store::shortcut_action(&self.prefs.shortcuts, &key, ctrl, shift, alt)
        {
            return self.run_keyboard_action(&action);
        }
        if !ctrl && !alt {
            match vk {
                F5 => {
                    self.with_active(|wv| unsafe {
                        let _ = wv.Reload();
                    });
                    return true;
                }
                ESC => {
                    if self.find_open {
                        self.close_find();
                        return true;
                    }
                    return false;
                }
                _ => {}
            }
        }
        if alt && vk == LEFT {
            self.with_active(|wv| unsafe {
                let _ = wv.GoBack();
            });
            return true;
        }
        if alt && vk == RIGHT {
            self.with_active(|wv| unsafe {
                let _ = wv.GoForward();
            });
            return true;
        }
        false
    }

    fn run_keyboard_action(&mut self, action: &str) -> bool {
        match action {
            "new_tab" => self.new_tab(None, true),
            "reopen" => self.reopen_closed(),
            "close_tab" => {
                let id = self
                    .tabs
                    .get(self.active_index())
                    .map(|tab| tab.id)
                    .unwrap_or(0);
                if id != 0 {
                    self.close_tab(id);
                }
            }
            "focus_url" => self.focus_omnibox(),
            "reload" => self.with_active(|webview| unsafe {
                let _ = webview.Reload();
            }),
            "find" => {
                self.find_open = true;
                self.push_state();
            }
            "bookmark" => self.toggle_bookmark(),
            "next_tab" => self.cycle_tab(1),
            "previous_tab" => self.cycle_tab(-1),
            "zoom_in" => {
                let current = self
                    .tabs
                    .get(self.active_index())
                    .map(|tab| tab.zoom)
                    .unwrap_or(1.0);
                self.set_zoom(current + 0.1);
            }
            "zoom_out" => {
                let current = self
                    .tabs
                    .get(self.active_index())
                    .map(|tab| tab.zoom)
                    .unwrap_or(1.0);
                self.set_zoom(current - 0.1);
            }
            "zoom_reset" => self.set_zoom(1.0),
            "quit" => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            _ => return false,
        }
        true
    }

    fn focus_omnibox(&mut self) {
        self.push_state();
        if let Some(ch) = &self.chrome {
            unsafe {
                let _ = ch
                    .controller
                    .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                let _ = ch.webview.ExecuteScript(
                    &HSTRING::from(
                        "(()=>{const e=document.getElementById('omnibox');if(e){e.focus();e.select();}})()",
                    ),
                    &ExecuteScriptCompletedHandler::create(Box::new(|_h, _r: String| Ok(()))),
                );
            }
        }
    }

    // ------------------------------------------------------------------ layout

    pub fn relayout(&self) {
        let (w, h) = window::client_size(self.hwnd);
        let scale = window::dpi_scale(self.hwnd);
        let chrome_px = ((self.chrome.as_ref().map(|c| c.height_css).unwrap_or(96.0)) * scale)
            .round()
            .clamp(0.0, h as f64) as i32;

        if self.smoke {
            self.trace(&format!(
                "relayout: client={}x{} scale={} chrome_px={} chrome_present={} ui_msgs={}",
                w,
                h,
                scale,
                chrome_px,
                self.chrome.is_some(),
                self.ui_msgs
            ));
        }

        let content = RECT {
            left: 0,
            top: chrome_px,
            right: w,
            bottom: h,
        };
        for t in &self.tabs {
            if let Some(c) = &t.controller {
                webview::set_rasterization(c, scale);
                // SAFETY: same apartment and thread as the controller above.
                let hr = unsafe { c.SetBounds(content) };
                if hr.is_err() {
                    BOUNDS_FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                if self.smoke {
                    self.trace(&format!(
                        "tab {} bounds {{0,{},,{}}} hr={:?}",
                        t.id,
                        chrome_px,
                        h,
                        hr.map(|_| 0i32)
                    ));
                }
            }
        }

        // Lay the chrome out last so it stays above content webviews. The chrome
        // webview also grows to cover open panels (menus/settings) so they are not
        // hidden behind the page webview. See #15.
        if let Some(ch) = &self.chrome {
            let rect = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: chrome_px,
            };
            webview::set_rasterization(&ch.controller, scale);
            // SAFETY: WebView2 controllers are apartment-threaded and every call
            // here happens on the UI thread that created them; `rect` is a plain
            // POD struct with no interior pointers.
            let hr = unsafe { ch.controller.SetBounds(rect) };
            // A failed SetBounds used to be indistinguishable from a working one:
            // the chrome webview existed, was visible, reported success to its
            // caller, and painted nothing. Count the failures instead.
            if hr.is_err() {
                BOUNDS_FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if self.smoke {
                let title = unsafe {
                    let mut p = PWSTR::null();
                    if ch.webview.DocumentTitle(&mut p).is_ok() {
                        webview::take(p)
                    } else {
                        String::new()
                    }
                };
                self.trace(&format!(
                    "chrome bounds {{0,0,{},{}}} hr={:?} title={:?}",
                    w,
                    chrome_px,
                    hr.map(|_| 0i32),
                    title
                ));
            }
        }
    }

    pub fn on_dpi_changed(&mut self, lp: LPARAM) {
        // lParam points at a RECT suggested by Windows; adopt it.
        if lp.0 != 0 {
            let r = unsafe { *(lp.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        self.relayout();
    }

    fn finish_smoke(&self, ok: bool, status: i32) {
        let out = std::env::var("RUSTCHROME_SMOKE_OUT").unwrap_or_else(|_| "smoke.txt".into());
        let url = self.tabs.first().map(|t| t.url.clone()).unwrap_or_default();
        let text = if ok {
            format!("OK url={url} runtime={}\n", self.runtime)
        } else {
            format!("FAIL status={status} url={url}\n")
        };
        let _ = std::fs::write(out, text);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn with_app_value<T, F: FnOnce(&mut App) -> T>(f: F) -> Option<T> {
    let mut out = None;
    with_app(|a| out = Some(f(a)));
    out
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn web_error_message(status: i32) -> &'static str {
    match status {
        1 => "The secure connection used a certificate for the wrong site",
        2 => "The site's certificate has expired",
        3 => "The client certificate could not be used",
        4 => "The site's certificate was revoked",
        5 => "The site's certificate is not trusted",
        6 => "The server is unreachable",
        7 => "The connection timed out",
        8 => "The server returned an invalid response",
        9 => "The connection was interrupted",
        10 => "The server reset the connection",
        11 => "The network connection was lost",
        12 => "Cannot connect to the server",
        13 => "DNS could not resolve the server name. Check the address, connection and Windows encrypted DNS settings",
        14 => "The navigation was canceled",
        15 => "The redirect failed",
        17 => "Authentication credentials are required",
        18 => "Proxy authentication is required",
        _ => "An unexpected network error occurred",
    }
}

fn is_current_navigation(expected: Option<u64>, actual: u64) -> bool {
    expected == Some(actual)
}

fn with_app_handled<F: FnOnce(&mut App) -> bool>(f: F) -> bool {
    let mut out = false;
    with_app(|a| out = f(a));
    out
}

fn build_find_js(term: &str, case: bool, advance: bool) -> String {
    let t = serde_json::to_string(term).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  try {{
    const term = {t}, cs = {cs}, advance = {adv};
    if (!term) {{ CSS.highlights.delete('rc-find'); return JSON.stringify({{count:0,index:0}}); }}
    if (!document.getElementById('rc-find-style')) {{
      const st = document.createElement('style');
      st.id = 'rc-find-style';
      st.textContent = '::highlight(rc-find){{background:#ffe066;color:#000}}';
      (document.head || document.documentElement).appendChild(st);
    }}
    if (window.__rcTerm !== term || window.__rcCase !== cs) {{
      window.__rcTerm = term; window.__rcCase = cs; window.__rcIdx = 0;
      const ranges = [];
      const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
      const needle = cs ? term : term.toLowerCase();
      let node;
      while ((node = walker.nextNode())) {{
        const text = node.nodeValue || '';
        const hay = cs ? text : text.toLowerCase();
        let from = 0, i;
        while ((i = hay.indexOf(needle, from)) !== -1) {{
          const r = document.createRange();
          r.setStart(node, i); r.setEnd(node, i + needle.length);
          ranges.push(r); from = i + Math.max(1, needle.length);
          if (ranges.length >= 3000) break;
        }}
        if (ranges.length >= 3000) break;
      }}
      window.__rcRanges = ranges;
      CSS.highlights.set('rc-find', new Highlight(...ranges));
    }}
    const ranges = window.__rcRanges || [];
    if (advance && ranges.length) window.__rcIdx = (window.__rcIdx + 1) % ranges.length;
    const r = ranges[window.__rcIdx];
    if (r && r.startContainer && r.startContainer.parentElement) {{
      r.startContainer.parentElement.scrollIntoView({{block:'center', behavior:'instant'}});
    }}
    return JSON.stringify({{count: ranges.length, index: ranges.length ? window.__rcIdx + 1 : 0}});
  }} catch (e) {{ return JSON.stringify({{count:0,index:0,error:String(e)}}); }}
}})()"#,
        t = t,
        cs = if case { "true" } else { "false" },
        adv = if advance { "true" } else { "false" },
    )
}

/// Dispatch messages while waiting for an async completion, with a deadline so
/// shutdown can never hang on a stuck WebView2 call.
fn pump_until(rx: std::sync::mpsc::Receiver<()>, timeout: Duration) {
    let start = Instant::now();
    loop {
        if rx.try_recv().is_ok() {
            return;
        }
        if start.elapsed() > timeout {
            return;
        }
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    // Hand it back to the main loop, or the process never exits.
                    PostQuitMessage(msg.wParam.0 as i32);
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if rx.try_recv().is_ok() {
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Wipe all browsing data of each profile, waiting at most `timeout` for each.
fn clear_profiles(profiles: &[ICoreWebView2Profile], timeout: Duration) {
    for p in profiles {
        let Ok(p2) = p.cast::<ICoreWebView2Profile2>() else {
            continue;
        };
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let h = ClearBrowsingDataCompletedHandler::create(Box::new(move |_hr| {
            let _ = tx.send(());
            Ok(())
        }));
        if unsafe { p2.ClearBrowsingDataAll(&h) }.is_ok() {
            pump_until(rx, timeout);
        }
    }
}

// ------------------------------------------------------------- window messages

const WM_NEW_IDENTITY: u32 = WM_APP + 1;
const WM_RECOVER_TAB: u32 = WM_APP + 2;
const WM_FLUSH_STATE: u32 = WM_APP + 3;
const WM_FLUSH_SESSION: u32 = WM_APP + 4;
const WM_FILTERS_READY: u32 = WM_APP + 6;
const WM_EXTENSION_READY: u32 = WM_APP + 5;
const MEDIA_TIMER_ID: usize = 1;

/// Wipe every profile, close every tab and start fresh.
fn run_new_identity() {
    let in_private = with_app_value(|a| !a.prefs.keep_session).unwrap_or(false);
    let profiles = with_app_value(|a| {
        // A new identity means a new canvas key as well as fresh storage.
        a.seed.rotate();
        a.profiles(in_private)
    })
    .unwrap_or_default();
    // Clear while the tabs are open (the only way to reach an InPrivate
    // profile), then once more in case a page wrote data while closing.
    clear_profiles(&profiles, Duration::from_secs(3));
    with_app(|a| {
        a.discard_tabs();
    });
    clear_profiles(&profiles, Duration::from_secs(3));
    with_app(|a| a.reset_identity());
}

pub unsafe extern "system" fn dispatch(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            with_app(|a| a.relayout());
            LRESULT(0)
        }
        WM_DPICHANGED => {
            with_app(|a| a.on_dpi_changed(lp));
            LRESULT(0)
        }
        WM_SETFOCUS => {
            with_app(|a| a.focus_active_tab());
            LRESULT(0)
        }
        WM_TIMER => {
            with_app(|a| a.poll_media_state());
            LRESULT(0)
        }
        WM_PAINT => {
            if with_app_value(|a| a.paint_loading_placeholder()).unwrap_or(false) {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_NEW_IDENTITY => {
            run_new_identity();
            LRESULT(0)
        }
        WM_RECOVER_TAB => {
            with_app(|a| a.recover_tab(wp.0 as u64));
            LRESULT(0)
        }
        WM_FILTERS_READY => {
            with_app(|a| a.finish_filters());
            LRESULT(0)
        }
        WM_EXTENSION_READY => {
            with_app(|a| a.review_extension());
            LRESULT(0)
        }
        WM_FLUSH_STATE => {
            with_app(|a| a.flush_state());
            LRESULT(0)
        }
        WM_FLUSH_SESSION => {
            with_app(|a| a.flush_session());
            LRESULT(0)
        }
        WM_CLOSE => {
            let mut first = false;
            with_app(|a| {
                if !a.closing {
                    a.closing = true;
                    first = true;
                }
            });
            if first {
                run_shutdown(hwnd);
            } else {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), MEDIA_TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

impl App {
    fn focus_active_tab(&mut self) {
        if let Some(c) = self
            .tabs
            .get(self.active_index())
            .and_then(|t| t.controller.clone())
        {
            unsafe {
                let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
    }
}

/// Clear browsing data if this is a Private Session (bounded), close the
/// controllers, then destroy the window.
fn run_shutdown(hwnd: HWND) {
    let mut profiles: Vec<ICoreWebView2Profile> = Vec::new();
    let mut controllers: Vec<ICoreWebView2Controller> = Vec::new();

    with_app(|a| {
        for t in &a.tabs {
            if let Some(c) = &t.controller {
                controllers.push(c.clone());
            }
        }
        if a.prefs.clears_data_on_exit() {
            profiles = a.profiles(true);
        }
    });

    // Pumped outside the App borrow so pending callbacks are still delivered.
    clear_profiles(&profiles, Duration::from_secs(3));

    // A clean exit: the session is no longer "dirty", so the next start does
    // not treat this as a crash. Continue mode keeps the complete tab set;
    // every other mode keeps only persistent pinned tabs.
    with_app(|a| {
        a.finalize_clean_session();
    });

    for c in controllers {
        unsafe {
            let _ = c.Close();
        }
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::{is_current_navigation, web_error_message};

    #[test]
    fn network_errors_are_actionable_without_bypassing_certificates() {
        assert!(web_error_message(13).contains("DNS"));
        assert_eq!(web_error_message(12), "Cannot connect to the server");
        assert!(web_error_message(5).contains("certificate"));
        assert!(web_error_message(17).contains("Authentication"));
    }

    #[test]
    fn stale_navigation_completions_are_ignored() {
        assert!(is_current_navigation(Some(41), 41));
        assert!(!is_current_navigation(Some(41), 40));
        assert!(!is_current_navigation(None, 41));
    }
}
