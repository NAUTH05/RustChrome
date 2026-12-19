//! First-run setup page shared by both browser shells.

use crate::store::Prefs;

/// A friendly quick-start page. It reports current settings and points at the
/// real controls instead of duplicating them in a second settings UI.
pub fn setup_html(prefs: &Prefs) -> String {
    let theme = crate::themes::resolve(&prefs.theme).label;
    let engine = crate::SEARCH_ENGINES
        .iter()
        .find(|e| e.0 == prefs.engine)
        .map(|e| e.1)
        .unwrap_or(prefs.engine.as_str());
    let session = if prefs.keep_session {
        "Standard · keeps logins"
    } else {
        "Private · cleared on exit"
    };
    let fp = if prefs.antifp { "On" } else { "Off" };

    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Welcome to RustChrome</title><style>
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;font:15px/1.6 system-ui,-apple-system,"Segoe UI",sans-serif;color:#202124;
 background:radial-gradient(circle at 12% 10%,#d7e7ff 0,transparent 38%),radial-gradient(circle at 88% 8%,#ffe6d5 0,transparent 34%),linear-gradient(160deg,#f8faff,#eef1f7);
 display:flex;align-items:center;justify-content:center;padding:28px}}
.wrap{{width:min(760px,96vw)}}
.hero{{background:linear-gradient(135deg,#1a73e8,#6a4bff);color:#fff;border-radius:20px 20px 0 0;padding:30px 34px;box-shadow:0 12px 30px rgba(26,115,232,.22)}}
.brand{{display:flex;align-items:center;gap:12px;font-size:13px;letter-spacing:.14em;text-transform:uppercase;opacity:.9}}
.dot{{width:12px;height:12px;border-radius:50%;background:#fff;box-shadow:0 0 0 6px rgba(255,255,255,.18)}}
h1{{margin:14px 0 4px;font-size:32px;letter-spacing:-.6px}}
.hero p{{margin:0;opacity:.92}}
.panel{{background:#fff;border-radius:0 0 20px 20px;padding:26px 34px 30px;box-shadow:0 10px 30px rgba(32,33,36,.08)}}
.badges{{display:grid;grid-template-columns:repeat(4,1fr);gap:10px;margin:-44px 0 24px}}
.badge{{background:#fff;border:1px solid #e8eaf0;border-radius:12px;padding:12px 14px;box-shadow:0 4px 14px rgba(32,33,36,.06)}}
.badge small{{display:block;color:#7b8190;font-size:11px;text-transform:uppercase;letter-spacing:.06em}}
.badge b{{font-size:14px;color:#202124}}
h2{{font-size:15px;margin:0 0 12px;color:#5f6368;text-transform:uppercase;letter-spacing:.08em}}
.step{{display:flex;gap:14px;padding:12px 0;border-top:1px solid #eef0f5}}
.step:first-of-type{{border-top:0}}
.num{{flex:0 0 30px;height:30px;border-radius:50%;background:#e8f0fe;color:#1a73e8;display:grid;place-items:center;font-weight:700}}
.step b{{display:block}}
.step span{{color:#5f6368}}
code{{background:#f1f3f7;padding:2px 6px;border-radius:5px;font-size:13px}}
.cta{{display:inline-block;margin-top:20px;padding:12px 22px;border-radius:10px;background:#1a73e8;color:#fff;text-decoration:none;font-weight:600}}
.cta:hover{{background:#1557b0}}
@media(max-width:620px){{.badges{{grid-template-columns:1fr 1fr}}}}
@media(prefers-color-scheme:dark){{body{{color:#e8eaed;background:#12141a}}.panel,.badge{{background:#202124;border-color:#30343b}}.badge b{{color:#e8eaed}}.step span{{color:#9aa0a6}}.step{{border-color:#30343b}}code{{background:#2a2c30}}}}
</style></head><body><div class="wrap">
<div class="hero"><div class="brand"><span class="dot"></span>RustChrome · quick start</div>
<h1>Welcome aboard</h1><p>Everything you need for a calm, private first session — about 30 seconds.</p></div>
<div class="panel">
<div class="badges">
<div class="badge"><small>Theme</small><b>{theme}</b></div>
<div class="badge"><small>Search</small><b>{engine}</b></div>
<div class="badge"><small>Session</small><b>{session}</b></div>
<div class="badge"><small>Shield</small><b>{fp}</b></div>
</div>
<h2>Make it yours</h2>
<div class="step"><div class="num">1</div><div><b>Pick a look</b><span>Click the moon button, or ⋮ → Theme.</span></div></div>
<div class="step"><div class="num">2</div><div><b>Choose search</b><span>⋮ → Search engine. New tabs follow your choice.</span></div></div>
<div class="step"><div class="num">3</div><div><b>Session</b><span>⋮ → Private or Standard. Private clears data on exit.</span></div></div>
<div class="step"><div class="num">4</div><div><b>Bookmarks & privacy</b><span>Type <code>about:rustchrome-bookmarks</code> or <code>about:rustchrome-privacy</code>.</span></div></div>
<a class="cta" href="https://github.com/RustChrome/RustChrome/blob/main/docs/SETUP.md">Full setup guide →</a>
</div></div></body></html>"#,
        theme = theme,
        engine = engine,
        session = session,
        fp = fp
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_page_shows_defaults() {
        let html = setup_html(&Prefs::default());
        assert!(html.contains("Welcome aboard"));
        assert!(html.contains("about:rustchrome-bookmarks"));
        assert!(html.contains("Private"));
    }
}
