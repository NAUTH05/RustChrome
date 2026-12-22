//! Content-only filtering. The UI thread owns the compiled domain index.
//! Only explicit refreshes issue network requests, from a separate WinHTTP session.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::WebResourceRequestedEventHandler;
use windows::core::{w, Interface, PWSTR};

const BUILTIN:&str="doubleclick.net\ngooglesyndication.com\ngoogleadservices.com\ngoogle-analytics.com\nadnxs.com\nscorecardresearch.com\ncriteo.com\ncriteo.net\ntaboola.com\noutbrain.com\nquantserve.com\nrubiconproject.com\nzedo.com\nadsrvr.org\npubmatic.com\nhotjar.com";
const TYPES: [(COREWEBVIEW2_WEB_RESOURCE_CONTEXT, &str); 4] = [
    (COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT, "script"),
    (COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE, "image"),
    (COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET, "style"),
    (COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING, "ping"),
];
const MAX_LIST: usize = 384 * 1024;
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u8,
    pub enabled: bool,
    pub custom: String,
    pub exceptions: HashSet<String>,
}
#[derive(Default)]
pub struct Blocker {
    pub prefs: Settings,
    domains: HashMap<String, (u8, u8)>,
    private_exceptions: HashSet<String>,
    pub count: u64,
    pub cached: usize,
}
fn valid(domain: &str) -> bool {
    domain.len() <= 253
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
fn validate_list(text: &str) -> Result<usize, String> {
    let n = text.lines().count();
    if !(500..=15000).contains(&n) || text.len() > MAX_LIST || !text.lines().all(valid) {
        return Err("Invalid or incomplete domain list".into());
    }
    Ok(n)
}
fn save(name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = rc_core::data_dir().join(name);
    let mut tmp =
        tempfile::NamedTempFile::new_in(rc_core::data_dir()).map_err(|e| e.to_string())?;
    tmp.write_all(bytes)
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
impl Blocker {
    pub fn load() -> Self {
        let prefs: Settings = std::fs::read(rc_core::data_dir().join("blocking.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut this = Self {
            prefs,
            ..Default::default()
        };
        if this.prefs.enabled && this.compile().is_err() {
            this.prefs.enabled = false;
        }
        this
    }
    pub fn configure(
        &mut self,
        enabled: bool,
        custom: Option<String>,
        site: Option<&str>,
        private: bool,
    ) -> Result<(), String> {
        if let Some(site) = site {
            let host = rc_core::features::host_of(site).ok_or("Open a website first")?;
            if private {
                if enabled {
                    self.private_exceptions.remove(&host);
                } else {
                    self.private_exceptions.insert(host);
                }
                return Ok(());
            }
        }
        if self.prefs.version > 1 {
            return Err("Newer blocking preferences detected".into());
        }
        let mut prefs = self.prefs.clone();
        prefs.version = 1;
        if let Some(site) = site {
            let host = rc_core::features::host_of(site).ok_or("Invalid site")?;
            if enabled {
                prefs.exceptions.remove(&host);
            } else {
                prefs.exceptions.insert(host);
            }
        } else {
            prefs.enabled = enabled;
            if let Some(custom) = custom {
                prefs.custom = custom;
            }
        }
        let mut next = Self {
            prefs,
            ..Default::default()
        };
        next.compile()?;
        save(
            "blocking.json",
            &serde_json::to_vec(&next.prefs).map_err(|e| e.to_string())?,
        )?;
        next.private_exceptions = std::mem::take(&mut self.private_exceptions);
        next.count = self.count;
        *self = next;
        Ok(())
    }
    pub fn reset_session(&mut self) {
        self.private_exceptions.clear();
        self.count = 0;
    }
    fn compile(&mut self) -> Result<(), String> {
        if self.prefs.custom.len() > 16384 {
            return Err("Custom filter text exceeds 16 KiB".into());
        }
        let cached = std::fs::read_to_string(rc_core::data_dir().join("filters-v1.txt"))
            .ok()
            .filter(|text| validate_list(text).is_ok())
            .unwrap_or_default();
        self.cached = cached.lines().count();
        let mut rules = HashMap::<String, (u8, u8)>::new();
        for line in BUILTIN
            .lines()
            .chain(cached.lines())
            .chain(self.prefs.custom.lines())
        {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let allow = line.starts_with("@@");
            let line = line.strip_prefix("@@").unwrap_or(line);
            let (domain, kind) = line.split_once('$').unwrap_or((line, "all"));
            if !valid(domain) {
                return Err(format!("Invalid rule domain: {domain}"));
            }
            let mask = if kind == "all" {
                15
            } else {
                1 << TYPES
                    .iter()
                    .position(|(_, name)| *name == kind)
                    .ok_or("Use script, image, style or ping")?
            };
            let entry = rules.entry(domain.to_ascii_lowercase()).or_default();
            if allow {
                entry.1 |= mask
            } else {
                entry.0 |= mask
            }
        }
        self.domains = rules;
        Ok(())
    }
    pub fn excepted(&self, site: &str, private: bool) -> bool {
        let exceptions = if private {
            &self.private_exceptions
        } else {
            &self.prefs.exceptions
        };
        rc_core::features::host_of(site).is_some_and(|host| exceptions.contains(&host))
    }
    pub fn blocks(
        &self,
        site: &str,
        private: bool,
        url: &str,
        context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
    ) -> bool {
        if !self.prefs.enabled || self.excepted(site, private) {
            return false;
        }
        let Some(index) = TYPES.iter().position(|(ty, _)| *ty == context) else {
            return false;
        };
        let (Some(page), Some(host)) = (
            rc_core::features::host_of(site),
            rc_core::features::host_of(url),
        ) else {
            return false;
        };
        let mut domain = host.trim_end_matches('.');
        if domain == page
            || domain.ends_with(&format!(".{page}"))
            || [
                "accounts.google.com",
                "googleapis.com",
                "gstatic.com",
                "recaptcha.net",
                "hcaptcha.com",
                "challenges.cloudflare.com",
                "stripe.com",
                "paypal.com",
                "paypalobjects.com",
                "microsoftonline.com",
                "auth0.com",
                "webrtc.org",
            ]
            .iter()
            .any(|d| domain == *d || domain.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
        {
            return false;
        }
        let mut block = false;
        let bit = 1 << index;
        loop {
            if let Some(&(deny, allow)) = self.domains.get(domain) {
                if allow & bit != 0 {
                    return false;
                }
                block |= deny & bit != 0;
            }
            let Some((_, next)) = domain.split_once('.') else {
                break;
            };
            domain = next;
        }
        block
    }
    pub fn update(&mut self, text: String) -> Result<(), String> {
        validate_list(&text)?;
        save("filters-v1.txt", text.as_bytes())?;
        self.compile()
    }
}

pub fn filters(wv: &ICoreWebView2, enable: bool) -> windows::core::Result<()> {
    let view = wv.cast::<ICoreWebView2_22>()?;
    for (kind, _) in TYPES {
        unsafe {
            if enable {
                view.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    kind,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
                )?
            } else {
                view.RemoveWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    kind,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
                )?
            }
        }
    }
    Ok(())
}

pub fn wire(wv: &ICoreWebView2, id: u64, enabled: bool) -> windows::core::Result<()> {
    // The callback retains only a stable tab ID, never a controller or App.
    unsafe {
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
            args.ResourceContext(&mut context)?;
            let mut p = PWSTR::null();
            args.Request()?.Uri(&mut p)?;
            let url = crate::webview::take(p);
            crate::app::with_app(|a| a.filter_request(id, &url, context, &args));
            Ok(())
        }));
        let mut token = 0;
        wv.add_WebResourceRequested(&handler, &mut token)?;
    }
    if enabled {
        filters(wv, true)?;
    }
    Ok(())
}

pub fn download() -> Result<String, String> {
    use std::ptr::{null, null_mut};
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::*;
    struct Handle(*mut std::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
    fn handle(p: *mut std::ffi::c_void) -> Result<Handle, String> {
        if p.is_null() {
            Err(windows::core::Error::from_thread().to_string())
        } else {
            Ok(Handle(p))
        }
    }
    // Synchronous WinHTTP handles stay on the worker thread. Fixed HTTPS endpoint,
    // no redirects, credentials, cookies, browsing headers, or certificate overrides.
    unsafe {
        let session = handle(WinHttpOpen(
            w!("RustChrome Filters"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 8000).map_err(|e| e.to_string())?;
        let connection = handle(WinHttpConnect(session.0, w!("pgl.yoyo.org"), 443, 0))?;
        let request = handle(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            w!("/adservers/serverlist.php?hostformat=plain&showintro=0&mimetype=plaintext"),
            PCWSTR::null(),
            PCWSTR::null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let flags =
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&flags.to_ne_bytes()),
        )
        .map_err(|e| e.to_string())?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(|e| e.to_string())?;
        WinHttpReceiveResponse(request.0, null_mut()).map_err(|e| e.to_string())?;
        let mut code = 0u32;
        let mut len = 4;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut code).cast()),
            &mut len,
            null_mut(),
        )
        .map_err(|e| e.to_string())?;
        if code != 200 {
            return Err(format!("Filter provider returned HTTP {code}"));
        }
        let mut body = Vec::new();
        let mut buf = [0u8; 8192];
        let start = std::time::Instant::now();
        loop {
            let mut n = 0;
            WinHttpReadData(request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n)
                .map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            if body.len() + n as usize > MAX_LIST || start.elapsed().as_secs() > 30 {
                return Err("Filter update exceeded limits".into());
            }
            body.extend_from_slice(&buf[..n as usize]);
        }
        String::from_utf8(body).map_err(|_| "Invalid list encoding".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resource_policy() {
        let mut rules = Blocker::default();
        rules.prefs.custom = "ads.test$image\n@@cdn.ads.test\nstripe.com".into();
        rules.compile().unwrap();
        let image = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE;
        let check = |b: &Blocker, url: &str, ty| b.blocks("https://shop.test/", false, url, ty);
        assert!(!check(&rules, "https://ads.test/", image));
        rules.prefs.enabled = true;
        assert!(check(&rules, "https://x.ads.test/", image));
        for url in [
            "https://cdn.ads.test/",
            "https://notads.test/",
            "https://js.stripe.com/",
            "https://shop.test/ads.test",
        ] {
            assert!(!check(&rules, url, image))
        }
        for ty in [
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
        ] {
            assert!(!check(&rules, "https://ads.test/", ty))
        }
        rules.prefs.exceptions.insert("shop.test".into());
        assert!(!check(&rules, "https://ads.test/", image));
        assert!(rules.blocks("https://shop.test", true, "https://ads.test/", image));
    }
    #[test]
    fn invalid_updates_leave_rules_live() {
        let mut b = Blocker::default();
        b.compile().unwrap();
        let old = b.domains.clone();
        for s in ["", "<html>", "bad/host"] {
            assert!(b.update(s.to_string()).is_err());
            assert_eq!(old, b.domains)
        }
    }
}
