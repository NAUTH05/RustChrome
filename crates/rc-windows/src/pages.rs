//! Generated content pages: new tab, error, bookmarks and extensions.
//!
//! The new-tab page is a direct port of the GTK shell's `NEW_TAB_HTML`
//! (src/main.rs) including its dark-mode colour substitutions, so the two
//! builds open on the same page.

use rc_core::store::{Bookmark, BookmarkNode, BookmarkStore, Prefs};
use rc_core::SEARCH_ENGINES;
use std::path::PathBuf;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The Google wordmark, letter by letter, exactly as the Linux build draws it.
fn wordmark() -> &'static str {
    r#"<div class="logo"><span style="color:#4285f4">G</span><span style="color:#ea4335">o</span><span style="color:#fbbc05">o</span><span style="color:#4285f4">g</span><span style="color:#34a853">l</span><span style="color:#ea4335">e</span></div>"#
}

pub fn new_tab_html(
    prefs: &Prefs,
    palette: &rc_core::themes::Palette,
    favorites: &[Bookmark],
) -> String {
    let engine = &prefs.engine;
    let template = prefs.template_for(engine);
    let label = SEARCH_ENGINES
        .iter()
        .find(|e| e.0 == engine)
        .map(|e| e.1)
        .unwrap_or("Search");

    // Google keeps its wordmark; any other engine gets its name in the same slot.
    let logo = if engine == "google" {
        wordmark().to_string()
    } else {
        format!(r#"<div class="logo">&#8203;{}</div>"#, esc(label))
    };
    let search_label = if engine == "google" {
        "Google Search".to_string()
    } else {
        format!("{} Search", esc(label))
    };

    // The theme palette, expanded into the dimensions the page template takes:
    // (bg, fg, field, field_border, btn_bg, btn_fg, foot).
    let (bg, fg, field, field_border, btn_bg, btn_fg, foot) = palette.new_tab_colors();
    let mut shortcut_items = String::new();
    if prefs.new_tab_show_shortcuts {
        for shortcut in &prefs.new_tab_shortcuts {
            shortcut_items.push_str(&format!(
                "<a class=shortcut href=\"{}\"><span class=shortcut-icon>{}</span><span>{}</span></a>",
                esc(&shortcut.url),
                esc(shortcut.title.chars().next().unwrap_or('•').to_string().as_str()),
                esc(&shortcut.title)
            ));
        }
    }
    let mut favorite_items = String::new();
    if prefs.new_tab_show_favorites {
        for favorite in favorites.iter().take(12) {
            favorite_items.push_str(&format!(
                "<a class=shortcut href=\"{}\"><span class=shortcut-icon>{}</span><span>{}</span></a>",
                esc(&favorite.url),
                esc(favorite.title.chars().next().unwrap_or('★').to_string().as_str()),
                esc(&favorite.title)
            ));
        }
    }
    let shortcuts = if shortcut_items.is_empty() {
        String::new()
    } else {
        format!("<section><h2>Shortcuts</h2><div class=shortcuts>{shortcut_items}</div></section>")
    };
    let favorite_section = if favorite_items.is_empty() {
        String::new()
    } else {
        format!("<section><h2>Favorites</h2><div class=shortcuts>{favorite_items}</div></section>")
    };
    let background = local_background_css(&prefs.new_tab_background);
    let layout = esc(&prefs.new_tab_layout);

    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>New Tab</title><style>
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;display:flex;flex-direction:column;align-items:center;justify-content:flex-start;
font-family:arial,sans-serif;background:{bg};color:{fg};{background}}}
.logo{{font-size:clamp(38px,10vw,72px);overflow-wrap:anywhere;letter-spacing:-.045em;font-weight:500;margin-bottom:26px;user-select:none}}
form{{width:min(584px,100%);margin-inline:auto}}
input{{display:block;appearance:none;width:100%;height:46px;line-height:22px;background:{field};color:{fg};border:1px solid {field_border};border-radius:24px;padding:0 20px;font-size:16px;outline:none}}
input:hover,input:focus{{box-shadow:0 1px 6px rgba(32,33,36,.28);border-color:{field_border}}}
.btns{{margin-top:24px;display:flex;flex-wrap:wrap;gap:12px;justify-content:center}}
button{{background:{btn_bg};border:1px solid {btn_bg};border-radius:4px;color:{btn_fg};font-size:14px;
padding:10px 18px;cursor:pointer}}
button:hover{{box-shadow:0 1px 1px rgba(0,0,0,.1);border-color:{field_border}}}
.foot{{padding:12px 0 18px;text-align:center;font-size:12px;color:{foot}}}
a{{color:#1a73e8;text-decoration:none}}
main{{width:min(760px,92vw);margin-block:auto;text-align:center;padding:24px 0}}
body.compact main{{padding-top:20px}}body.compact .logo{{font-size:48px;margin-bottom:18px}}
section{{margin-top:24px;text-align:left}}h2{{font-size:12px;color:{foot};font-weight:600;margin:0 0 10px;text-transform:uppercase;letter-spacing:.08em}}
.shortcuts{{display:grid;grid-template-columns:repeat(auto-fit,minmax(140px,1fr));gap:8px}}
.shortcut{{display:flex;align-items:center;gap:9px;padding:9px 11px;border-radius:8px;background:color-mix(in srgb,{field} 88%,transparent);color:{fg};overflow:hidden}}
.shortcut:hover{{outline:1px solid {field_border}}}.shortcut span:last-child{{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}}
.shortcut-icon{{width:24px;height:24px;border-radius:7px;background:{btn_bg};color:{btn_fg};display:grid;place-items:center;flex:0 0 auto;font-weight:700}}
</style></head><body class="{layout}"><main>
{logo}
<form id="f"><input id="q" aria-label="Search" autofocus placeholder="Search {engine_label}" autocomplete="off"></form>
<div class="btns"><button id="sb">{search_label}</button><button id="lucky">I'm Feeling Lucky</button></div>
{shortcuts}{favorite_section}</main>
<div class="foot">RustChrome v{version} &middot; <a href="https://github.com/RustChrome/RustChrome">github</a></div>
<script>
const TEMPLATE = {template_json};
const ROOT = {root_json};
const q = document.getElementById('q');
function go(to){{ location.href = to; }}
document.getElementById('f').addEventListener('submit', (e) => {{
  e.preventDefault();
  const v = q.value.trim();
  if (!v) return;
  go(TEMPLATE.replace('{{q}}', encodeURIComponent(v)));
}});
document.getElementById('sb').addEventListener('click', () => {{
  const v = q.value.trim();
  if (!v) return;
  go(TEMPLATE.replace('{{q}}', encodeURIComponent(v)));
}});
document.getElementById('lucky').addEventListener('click', () => {{
  const v = q.value.trim();
  go(v ? ROOT + '/search?q=' + encodeURIComponent(v) : ROOT);
}});
</script>
</body></html>"#,
        engine_label = esc(label),
        version = env!("CARGO_PKG_VERSION"),
        template_json = serde_json::to_string(&template).unwrap_or_else(|_| "\"\"".into()),
        root_json = serde_json::to_string(
            template
                .split('/')
                .take(3)
                .collect::<Vec<_>>()
                .join("/")
                .as_str()
        )
        .unwrap_or_else(|_| "\"\"".into()),
    )
}

fn local_background_css(raw: &str) -> String {
    let path = std::path::Path::new(raw.trim());
    if raw.trim().is_empty() || !path.is_file() {
        return String::new();
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return String::new(),
    };
    let metadata = std::fs::metadata(path).ok();
    if metadata.is_none_or(|metadata| metadata.len() > 2 * 1024 * 1024) {
        return String::new();
    }
    let bytes = std::fs::read(path).ok();
    bytes
        .map(|bytes| {
            format!(
                "background-image:linear-gradient(rgba(0,0,0,.16),rgba(0,0,0,.16)),url('data:{mime};base64,{}');background-size:cover;background-position:center",
                base64_encode(&bytes)
            )
        })
        .unwrap_or_default()
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = u32::from(chunk[0]) << 16
            | u32::from(*chunk.get(1).unwrap_or(&0)) << 8
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn error_html(url: &str, message: &str, palette: &rc_core::themes::Palette) -> String {
    let (bg, fg, sub, code_bg) = (
        palette.bg,
        palette.fg,
        palette.tab,
        palette.nt_btn, // sub=dim, code=btn surface
    );
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Can't be reached</title>
<style>
body{{margin:0;height:100vh;display:flex;align-items:center;justify-content:center;
background:{bg};color:{fg};font-family:arial,sans-serif}}
div{{max-width:560px;padding:0 24px}}h2{{font-weight:400;margin:0 0 16px;font-size:22px}}
p{{color:{sub};line-height:1.6;font-size:14px}}
code{{background:{code_bg};padding:3px 6px;border-radius:4px;font-size:13px;word-break:break-all}}
button{{margin-top:18px;padding:9px 18px;border:1px solid {code_bg};border-radius:18px;background:#1a73e8;color:#fff;cursor:pointer}}
</style></head><body><div>
<h2>This site can&rsquo;t be reached</h2>
<p><b>{url}</b> could not be loaded.</p>
<p><code>{url}</code></p>
<p>{message}</p>
<p>Check the address, or your network connection, then try again.</p>
<button type="button" data-action="retry">Retry</button>
</div><script>
document.querySelector("[data-action=retry]").onclick = () => location.replace({url_json});
</script></body></html>"#,
        url = esc(url),
        message = esc(message),
        url_json = serde_json::to_string(url).unwrap_or_else(|_| "\"\"".into()),
    )
}

pub fn bookmarks_tree_html(store: &BookmarkStore) -> String {
    let mut rows = String::new();
    append_bookmark_rows(&mut rows, &store.roots, 0);
    if store.roots.is_empty() {
        rows.push_str(
            "<tr><td colspan=2 class=empty>No bookmarks yet &mdash; hit the star in the toolbar.</td></tr>",
        );
    }
    format!(
        r#"<!doctype html><html><head><meta charset='utf-8'><title>Bookmarks</title><style>
body{{font-family:system-ui,sans-serif;margin:40px;max-width:880px;background:#fff;color:#202124}}
h1{{font-weight:400;font-size:24px;margin:0 0 20px}}table{{border-collapse:collapse;width:100%;font-size:14px}}
td,th{{text-align:left;padding:10px 8px;border-bottom:1px solid #e8eaed}}
a{{color:#1a73e8;text-decoration:none}}a:hover{{text-decoration:underline}}
.u{{color:#5f6368;font-size:12px;font-family:monospace}}.empty,.folder{{color:#80868b}}
</style></head><body><h1>Bookmarks</h1>
<table><tr><th>Name</th><th>URL</th></tr>{rows}</table></body></html>"#
    )
}

fn append_bookmark_rows(output: &mut String, nodes: &[BookmarkNode], depth: usize) {
    for node in nodes {
        let padding = depth * 18;
        let title = esc(&node.title);
        if let Some(url) = node.url.as_deref() {
            if rc_core::features::safe_bookmark_url(url).is_some() {
                output.push_str(&format!(
                    "<tr><td style=\"padding-left:{}px\"><a href=\"{}\">{}</a></td><td class=u>{}</td></tr>",
                    8 + padding,
                    esc(url),
                    title,
                    esc(url)
                ));
            }
        } else {
            output.push_str(&format!(
                "<tr><td class=folder style=\"padding-left:{}px\">&#x1F4C1; {}</td><td></td></tr>",
                8 + padding,
                title
            ));
            append_bookmark_rows(output, &node.children, depth + 1);
        }
    }
}

/// Mirrors the GTK shell's `extensions_html` page.
pub fn extensions_html(
    files: &[PathBuf],
    dir: &str,
    extensions: &[crate::extensions::ExtensionRecord],
) -> String {
    let mut rows = String::new();
    for f in files {
        rows.push_str(&format!(
            "<tr><td class=n>{}</td><td class=u>{}</td></tr>",
            esc(&f
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()),
            esc(&f.display().to_string()),
        ));
    }
    if files.is_empty() {
        rows.push_str("<tr><td colspan=2 class=empty>No userscripts installed yet.</td></tr>");
    }
    let mut extension_rows = String::new();
    for extension in extensions {
        extension_rows.push_str(&format!(
            "<tr><td>{}</td><td>v{}</td><td>MV{}</td><td>{}</td></tr>",
            esc(&extension.name),
            esc(&extension.version),
            extension.manifest_version,
            if extension.enabled {
                "Enabled"
            } else {
                "Disabled"
            }
        ));
    }
    if extensions.is_empty() {
        extension_rows.push_str(
            "<tr><td colspan=4 class=empty>No native Chromium extensions installed.</td></tr>",
        );
    }
    format!(
        r#"<!doctype html><html><head><meta charset='utf-8'><title>Extensions</title><style>
body{{font-family:system-ui,sans-serif;margin:40px;max-width:820px;background:#fff;color:#202124}}
h1{{font-weight:400;font-size:24px;margin:0 0 4px}}p.sub{{color:#5f6368;margin:0 0 24px;font-size:14px}}
table{{border-collapse:collapse;width:100%;font-size:14px}}
td,th{{text-align:left;padding:10px 8px;border-bottom:1px solid #e8eaed}}
.u{{color:#5f6368;font-family:monospace;font-size:12px}}
.empty{{color:#80868b}}code{{background:#f1f3f4;padding:2px 5px;border-radius:4px}}
.box{{border:1px solid #e8eaed;border-radius:10px;padding:16px 18px;margin-top:26px;font-size:14px;color:#3c4043}}
</style></head><body><h1>Extensions</h1>
<p class=sub>Native Manifest V3 extensions run in WebView2's Standard content profile. Userscripts remain separately consented and domain-scoped.</p>
<h2>Chromium extensions</h2>
<table><tr><th>Extension</th><th>Version</th><th>Manifest</th><th>Status</th></tr>{extension_rows}</table>
<h2>Userscripts</h2>
<table><tr><th>Script</th><th>Path</th></tr>{rows}</table>
<div class=box><b>Add one:</b> drop a <code>.js</code> file into<br><code>{dir}</code>, then use Settings &rarr; Userscripts &rarr; Reload.</div></body></html>"#,
        dir = esc(dir),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tab_renders_local_shortcuts_without_unescaped_metadata() {
        let prefs = Prefs {
            new_tab_shortcuts: vec![rc_core::store::NewTabShortcut {
                title: "<script>alert(1)</script>".into(),
                url: "https://example.test/".into(),
            }],
            ..Default::default()
        };
        let html = new_tab_html(
            &prefs,
            &prefs.palette(),
            &[Bookmark {
                title: "Favorite".into(),
                url: "https://favorite.test/".into(),
            }],
        );
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("https://favorite.test/"));
        assert!(!html.contains("<script>alert(1)</script>"));
    }
}
