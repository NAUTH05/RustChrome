# Security review

A browser is a program that runs hostile code by design. This is the state of
RustChrome's attack surface, what has been changed, and what is still weak. It is
written to be read by someone deciding whether to trust the project, not to look
impressive.

Reviewed against the 0.2.5 work on `development` (PR #17 included). Nothing here
is a guarantee.

## Threat model

In scope: a malicious or compromised web page, a malicious download, a crafted
userscript, and a malicious file the user imports (bookmarks).

Out of scope: a local attacker with the user's privileges, a compromised WebView2
runtime or WebKitGTK package, and the sites' own security.

## What the browser controls

**Navigation.** Content webviews gate every navigation through
`rc_core::is_allowed_navigation`: http, https, `about:`, `data:text/html` for our
own pages, and nothing else. `javascript:` and unknown schemes are refused.

**UI webview.** It accepts only its exact virtual-host bootstrap (or the explicit
inline fallback). External navigation is cancelled, `WebMessageReceived` checks
the source, host objects/devtools are disabled, and ordinary page WebViews cannot
dispatch privileged messages.

**Downloads.** `downloads.rs` sanitises the suggested name (traversal, control
characters, Windows reserved device names), picks the Downloads directory, and
resolves collisions without overwriting. Three unit tests cover it.

**Userscripts.** Discovered files are disabled by default. The user must enable
each script and provide one or more domains; the host wrapper runs the script only
in matching frames. A userscript is still executable code with page privileges,
not a sandbox. Linux downloads require HTTPS and reject HTTP redirects.

**Permissions.** Windows consults per-site rules, default deny. Linux denies
every request unconditionally, which is stricter but less useful.

**Session data.** Private Session is the default: an ephemeral WebKit context on
Linux and an isolated InPrivate profile on Windows. Shutdown clears only that
active Private context/profile; it never clears saved Standard state. Private
tabs and recently closed URLs are not persisted.

## Findings from this review

| Finding | Status |
| --- | --- |
| External protocol handling is asymmetric: Windows has an allow-list, Linux relies on WebKit defaults and only intercepts `NewWindowAction`. Nothing dangerous found — unknown schemes simply fail — but the policy is not written in one place. | Open |
| Discarded HRESULTs on layout calls made an invisible UI look healthy. Failures are now counted (`BOUNDS_FAILURES`). Silent failure is a security property too: it hid the fact that a control never rendered. | Fixed |
| Bridge callbacks dropped during re-entrancy were silent. Now counted (`DROPPED_MESSAGES`). | Fixed |
| Two preference writers with different schemas could destroy settings, including anti-fingerprinting. Now one typed writer with tests. | Fixed |
| Bookmark titles and URLs were interpolated into `about:rustchrome-bookmarks` HTML, allowing markup injection and `javascript:` links. Now escaped at render time and limited to absolute HTTP(S) links (PR #17), with regression tests. | Fixed in 0.2.5 |
| Windows stale shortcut #18 fixed (stable shortcut working directory + uninstall script). Linux #16: system window controls retained; tab strip and toolbar New tab controls added. | Fixed in 0.2.5 |
| The COM-heavy modules had no `SAFETY:` rationale. Each now states its threading contract. | Fixed |
| The privileged Windows chrome accepted unvalidated messages and did not cancel external navigation. | Fixed: exact origin + source checks, denied navigation, E2E |
| Private exit/New Identity could clear the Standard profile on Windows and Linux. | Fixed: mode-scoped active contexts/profiles, E2E |
| Userscripts executed automatically over all pages; Linux accepted non-HTTPS downloads. | Fixed: consent, domain policy, legacy default-off, HTTPS-only redirects |
| Imported bookmarks could carry non-HTTP schemes on Windows. | Fixed: shared absolute HTTP(S) validation across import/render/load |

## Daily usability extension review

- Bookmark titles, URLs and imported folder metadata are rendered with text
  nodes or escaping. The shared absolute HTTP(S) bookmark policy remains.
- Bookmark and session migrations back up the previous JSON before replacing
  the schema. Unexpected future versions are not silently rewritten.
- Native extensions are opt-in and managed only in the Standard content profile.
  When enabled, the privileged chrome uses a separate `RustChromeUI` profile.
- Unpacked extension directories reject MV2, symlinks, escaping/absolute
  manifest paths, excessive size/file count and missing referenced files.
- Only exact options/action URLs for enabled installed extension IDs pass the
  navigation gate. Prefix or substring extension IDs are rejected.
- Download destinations remain inside one configured absolute directory and
  retain filename sanitization/collision protection. Unicode bidi controls are
  stripped, and executable/script/shortcut types cannot use the Open action;
  users must review them in the containing folder.
- The privileged host accepts commands only from the trusted UI controller and origin. A WebView2 object may exist in content. Posting a browser command from the test extension had no effect.
- Local CRX3 verification checks all supported proofs and the signed identity before bounded archive extraction. Both developer folders and verified packages require explicit review. The [upgrade report](WINDOWS-UPGRADE.md) describes supported formats, storage risk and rollback limits.
- Network filtering uses document resource contexts. Optional downloads use a fixed, certificate-validated HTTPS endpoint with redirects, authentication and cookies disabled.

Known extension limitation: public WebView2 profile APIs support extension
lifecycle, but not a host browser-action popup event. RustChrome exposes a pinned
exact page launcher and does not claim BiliTranslate compatibility.

## Known weaknesses, stated plainly

* **No process sandbox of our own.** We rely entirely on the engine's sandbox.
  There is no separate low-integrity process for the UI.
* **Userscripts are arbitrary code** with the privileges of the page they run in.
* **The Windows private session leaves engine-level data outside page storage**
  in the user-data folder (`docs/QA.md`, 7), although the Private page profile
  is cleared on exit.
* **No certificate bypass exists** — and nothing verifies that either.
* **No fuzzing, no MIRI, no sanitizers.** `cargo audit` runs on every push; that
  covers known advisories in dependencies, not our own logic.
* **The GTK shell has no automated tests**, so a regression there is caught only
  by CI launching the browser and the probe running.

## Reporting

See `SECURITY.md`. Private advisories only; no public issue for a vulnerability.
