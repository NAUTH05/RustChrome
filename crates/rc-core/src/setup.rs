//! First-run setup page shared by both browser shells.

use crate::store::Prefs;

/// Static quick-start page. It reports current settings and points at the real
/// controls (toolbar and ⋮ menu) instead of duplicating them in a second UI.
pub fn setup_html(prefs: &Prefs) -> String {
    let theme = crate::themes::resolve(&prefs.theme).label;
    let engine = crate::SEARCH_ENGINES
        .iter()
        .find(|e| e.0 == prefs.engine)
        .map(|e| e.1)
        .unwrap_or(prefs.engine.as_str());
    let session = if prefs.keep_session {
        "Standard (keep logins)"
    } else {
        "Private (cleared on exit)"
    };
    let fp = if prefs.antifp { "on" } else { "off" };

    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Set up RustChrome</title><style>
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;font:16px/1.6 system-ui,sans-serif;background:#f7f8fa;color:#202124;display:flex;align-items:center;justify-content:center}}
.card{{max-width:680px;width:min(92vw,680px);background:#fff;border-radius:14px;padding:28px 32px;box-shadow:0 2px 12px rgba(0,0,0,.08)}}
h1{{margin:0 0 4px;font-size:28px}} .sub{{color:#5f6368;margin:0 0 22px}}
.grid{{display:grid;grid-template-columns:1fr 1fr;gap:10px;margin:18px 0}}
.k{{background:#eef1f5;border-radius:8px;padding:10px 12px}} .k b{{display:block;font-size:12px;color:#5f6368}}
ol{{padding-left:22px}} li{{margin:10px 0}}
code{{background:#eef1f5;padding:2px 5px;border-radius:4px}}
a{{color:#1a73e8;text-decoration:none}} .done{{display:inline-block;margin-top:10px;padding:10px 18px;background:#1a73e8;color:#fff;border-radius:8px}}
@media (prefers-color-scheme:dark){{body{{background:#16181c;color:#e8eaed}}.card{{background:#202124}}.k,code{{background:#2a2c30}}.sub{{color:#9aa0a6}}}}
</style></head><body><div class="card">
<h1>Welcome to RustChrome</h1>
<p class="sub">Quick start — check these once, then browse. You can reopen this page from the ⋮ menu.</p>
<div class="grid">
<div class="k"><b>Theme</b>{theme}</div><div class="k"><b>Search</b>{engine}</div>
<div class="k"><b>Session</b>{session}</div><div class="k"><b>Fingerprint shield</b>{fp}</div>
</div>
<ol>
<li><b>Pick a look:</b> click the moon button in the toolbar, or use ⋮ → Theme.</li>
<li><b>Choose search:</b> ⋮ → Search engine. New tabs follow your choice.</li>
<li><b>Session:</b> ⋮ → Private / Standard session. Private clears data on exit.</li>
<li><b>Bookmarks:</b> star a tab or press Ctrl+D; type <code>about:rustchrome-bookmarks</code> to import/export.</li>
<li><b>Privacy:</b> type <code>about:rustchrome-privacy</code> to see exactly what is protected.</li>
</ol>
<a class="done" href="https://github.com/RustChrome/RustChrome/blob/main/docs/SETUP.md">Full setup guide</a>
</div></body></html>"#,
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
        assert!(html.contains("Welcome to RustChrome"));
        assert!(html.contains("about:rustchrome-bookmarks"));
        assert!(html.contains("Private (cleared on exit)"));
    }
}
