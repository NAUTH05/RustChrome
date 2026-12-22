# GitNexus Engineering Plan

> Task: Add complete Windows bookmark, startup, pinned-tab, tab-management, customization, extension, audio, download and settings functionality without replacing the Rust + Win32 + WebView2 architecture.
> Evidence verified at commit 9fae61998679a48fae25ed0d0b45aa60e1490ec9; GitNexus index refreshed this session with `analyze --index-only --pdg --force`, runner 1.6.12, status up-to-date/current.
> Evidence provenance schema 2; global dirty digest 0a9c85780067d9afcd0764f307b60891e3cee927ee11eaeb5ec7826d10fd82cd; cited-path manifest 18 sorted entries; exact generated plan path excluded.

## 1. Objective

[verified] Deliver the daily-usability upgrade as six independently testable phases: responsive bookmark overflow and a migrated bookmark tree; configured startup and pinned tabs; tab context actions plus local-first new-tab/settings customization; native WebView2 extensions with preserved userscripts; tab audio/download/performance improvements; final regression and release verification.

[verified] Preserve the existing login/session, profile isolation, popup, WebRTC, permission, privileged-UI and renderer-lifecycle fixes. No process killing, forced tab destruction, private-history persistence, certificate bypass, untrusted privileged messaging, or arbitrary extension access to the browser UI is allowed.

[inferred] Automatic tab suspension is deliberately omitted because the available media/download/form signals cannot prove a tab is safe to suspend, while the requirements prohibit aggressive suspension when activity is uncertain.

## 2. Current Behaviour

- [verified] Preferences, bookmarks and userscripts are JSON stores under `rc-core`; bookmark persistence is currently a flat `Vec<Bookmark>` serialized directly to `bookmarks.json` (`crates/rc-core/src/store.rs:16`, `:213`).
- [verified] Netscape and Chrome bookmark imports are flattened to title/URL pairs; export writes only one root list (`crates/rc-core/src/features.rs:56`, `:89`, `:204`).
- [verified] The Windows bookmark bar hard-codes `slice(0, 14)`, so every later bookmark is inaccessible from the bar (`crates/rc-windows/assets/chrome.html:514`).
- [verified] `App::boot` restores only dirty crash tabs, creates the active controller first and then leaves background restore tabs lazy. Otherwise it creates one default new tab (`crates/rc-windows/src/app.rs:323`).
- [verified] `SessionState` v1 stores only `tabs: Vec<String>`, `closed: Vec<String>` and an active index. Private mode writes an empty in-memory session and never flushes it (`crates/rc-core/src/features.rs:260`; `crates/rc-windows/src/app.rs:2599`).
- [verified] Tab state is URL/title/controller metadata plus media booleans; there is no pinned, muted or favicon field (`crates/rc-windows/src/app.rs:77`).
- [verified] Tab close is the single lifecycle owner for permission cleanup, controller close, recently-closed URL insertion, next-active selection and session persistence (`crates/rc-windows/src/app.rs:2121`).
- [verified] `snapshot` is the only Rust-to-UI state contract and currently exposes flat tabs, bookmarks, downloads, prefs and site permissions (`crates/rc-windows/src/app.rs:2646`).
- [verified] The new-tab page is generated locally with one search engine and no shortcuts/background/layout settings (`crates/rc-windows/src/pages.rs:18`).
- [verified] The settings UI is one crowded panel, with userscripts, permissions, bookmarks and downloads mixed together (`crates/rc-windows/assets/chrome.html:320`).
- [verified] Download state records name/path/state/bytes only; cancellation is the sole live operation command (`crates/rc-windows/src/downloads.rs:11`; `crates/rc-windows/src/app.rs:2275`, `:2588`).
- [verified] Installed WebView2 bindings expose environment extension enablement and profile-level add/list/enable/remove, plus favicon, mute, download pause/resume and ETA APIs. They do not expose a browser-extension action/popup invocation API in `webview2-com-sys 0.39.1`.
- [verified] The privileged chrome WebView currently uses the same Standard profile as content and is explicitly host-message/permission hardened (`crates/rc-windows/src/app.rs:430`; `crates/rc-windows/src/privacy.rs:40`).
- [verified] Baseline: 63 `rc-core` tests, 13 Windows tests and the complete session E2E passed. One browser E2E invocation failed before assertions at CDP UI discovery; this is recorded as an existing launch-race baseline, not a feature result.

## 3. Relevant Architecture

- [verified] Platform-neutral behavior belongs in `rc-core`; both RustChrome shells consume it. New bookmark/session/startup/download persistence models and pure mutations belong there (`CONTRIBUTING.md:35`).
- [verified] Windows owns WebView2 COM lifecycle, per-tab controllers, profile selection, event wiring and all tab operations in `App` (`crates/rc-windows/src/app.rs`).
- [verified] The browser chrome is a separate origin-locked WebView, and panels become full-height overlays so content controllers cannot cover/clipping them (`crates/rc-windows/assets/chrome.html:839`).
- [verified] WebView2 Standard and Private controllers share an environment but select isolated profiles through `ControllerProfile`; popup targets preserve the opener profile (`crates/rc-windows/src/webview.rs:25`).
- [verified] Existing userscripts are consented and domain-scoped; extension installation must not replace or weaken that store (`crates/rc-core/src/store.rs:236`).
- [inferred] A dedicated non-extension UI profile is required because WebView2 extension enablement is environment-wide and installed extensions belong to the content profile; using the current shared Standard UI/content profile would let extension content scripts reach the privileged chrome origin.
- [inferred] A versioned tree store with IDs is the smallest model that supports folders, drag/drop, import/export and stable UI operations without positional updates becoming ambiguous.
- [inferred] Startup and session restoration should create metadata for all tabs but create only the selected controller, matching the existing lazy crash-restore pattern and avoiding a controller spike.

## 4. GitNexus Findings

- [graph] `query "boot session restore tabs pinned startup"` identifies `SessionState`, `crashed`, `App` and `session_e2e` lazy-restore assertions as the startup path.
- [graph] `context boot` at `crates/rc-windows/src/app.rs:323` shows calls to `crashed`, `new_tab`, `create_controller`, first-run setup and theme/frame setup; changing startup must preserve UI-controller creation and first-run behavior.
- [graph] `context close_tab` at `:2121` shows direct callers `on_key`, `on_ui_message` and `on_window_close_requested`; all three must continue to share pinned-protection and close semantics.
- [graph] `impact close_tab upstream depth 3` reports risk HIGH with three direct dependents (`on_key`, `on_ui_message`, `on_window_close_requested`) and multiple controller/media/session processes. This is a KTD gate for bulk close, pin protection and mute changes.
- [graph] `context snapshot` at `:2646` has one Rust caller, `flush_state`, but consumes bookmarks, tabs, downloads, preferences, session, permissions and pending requests. The JSON shape must remain backward-compatible for existing E2E selectors while adding fields.
- [graph] `context load_bookmarks` resolves only `bookmarks_path` and `safe_bookmark_url`; source search shows additional unrecorded shell call sites, so absence of graph callers is not treated as proof of a small blast radius.
- [graph] `context create_environment` at `crates/rc-windows/src/webview.rs:97` shows `run` as its direct caller; extension enablement must be established before any controller is created.
- [graph] The query for tab audio/downloads confirms the existing `media_observer_js`, `close_tab` and `flush_state` flows, and the source confirms WebView2 exposes `ICoreWebView2_8::SetIsMuted` and download control APIs.
- [verified] `impact close_tab` PDG at line 2133 is controlled by ID lookup, `stop_media`, pending-request cleanup and nonempty-URL history insertion. `impact persist_session` at line 2603 is gated by `!keep_session`; Private changes must never reach tab metadata serialization.
- [inferred] The graph index has 7,292 nodes and 16,071 edges; analyzer notes also report cross-language field inference gaps and bounded process tracing. Source and executable tests remain authoritative where graph edges are absent or incomplete.

## 5. Statement-Level PDG Findings

### `App::close_tab` (`crates/rc-windows/src/app.rs:2121`)

- [graph] PDG upstream slice at line 2133 reaches ID resolution (`:2122`), media stop (`:2125`) and the nonempty URL condition (`:2132`).
- [verified] The method removes the tab before closing its controller, then chooses a replacement active ID and calls `activate`, `persist_session` and `push_state`.
- [inferred] Pinned or bulk-close guards must run before pending-request cleanup and tab removal; otherwise a rejected close can still mutate media/permissions or recent history.
- [inferred] Close-other/right commands must first compute a stable ID list, then close in reverse order, and must protect pinned tabs unless the user selected an explicit close-pinned operation.

### `App::persist_session`

- [graph] PDG at line 2603 contains the `!keep_session` early return.
- [verified] Standard mode serializes every nonempty live URL plus an active index; Private replaces session state with the default and returns.
- [inferred] Session records must carry stable IDs, URL, pinned and muted state, but the Private gate must remain the first persistence statement. Startup configuration is separate user preference data and may contain explicitly configured pages; private browsing history must never be copied into it.

### `App::boot`

- [graph] No PDG statement block matched the first probe line, so the slice is source-weighted.
- [verified] Restore runs before chrome-controller creation and creates metadata for all restored tabs, then creates a new tab if the resulting list is empty.
- [inferred] Startup resolution must be a pure `resolve_startup_tabs(mode, configured, previous, max)` decision and `boot` must create metadata in the resolved order with one active controller. This is the only safe seam for de-duplicating, ordering and active-index restoration.

## 6. Proposed Changes

### 6.1 Bookmark tree, migration and management

- [verified] Evolve `Bookmark` persistence in `crates/rc-core/src/store.rs` into an ID-based, versioned bookmark store containing bookmark and nested folder nodes. Provide pure create/rename/edit/delete/move/reorder/search helpers.
- [verified] Keep URL validation through `safe_bookmark_url`; retain unsafe/imported legacy metadata in a backup, but never render or navigate it. Escape title/URL on all HTML pages and exports.
- [verified] Add lossless migration from legacy arrays: back up `bookmarks.json` once, preserve node order, assign stable IDs, save v2 atomically only after validation, and keep the legacy Linux/Windows load API working through compatibility helpers.
- [verified] Extend `parse_chrome_json` and `parse_netscape_html` plus `export_netscape` in `crates/rc-core/src/features.rs` to retain nested folders, ordering and bookmark metadata instead of flattening.
- [verified] Render the visible bar from all top-level nodes in `crates/rc-windows/assets/chrome.html`; use actual CSS-pixel width and `ResizeObserver`, with an overflow button and vertically scrollable menu. Recalculate at resize/DPI scale changes. Folders open as bounded submenus.
- [verified] Implement folder/bar/bookmark context menus, keyboard navigation, Enter activation and Escape closure in the privileged chrome UI. Post mutations by stable ID through `chrome::Msg`, not title/URL.
- [verified] Cache favicons locally from WebView2's favicon APIs after a content page load; do not fetch favicon URLs from the privileged chrome WebView. Fall back to a letter/site icon if unavailable.

### 6.2 Startup pages and pinned tabs

- [verified] Add `StartupMode` and validated startup URL list to `Prefs`, with defaults: new tab. Supported modes are new tab, continue, specific page and multiple pages. Deduplicate normalized URLs and cap configured entries.
- [verified] Upgrade `SessionState` to version 2 with tab records (`url`, `title?`, `pinned`, `muted`, stable ordering) and active record ID/index; deserialize v1 URL arrays and cleanly migrate after backup.
- [verified] Add `App::startup_plan` and `Tab` fields for pinned/muted/favicon. Keep pinned tabs first; only activate/start the selected controller. Add stable pin/unpin/reorder helpers and persist only Standard tabs.
- [verified] Keep `close_tab` as the only disposal primitive, but add explicit pinned protection. Bulk close operations skip pinned tabs; an explicit `closepinned` command may close one after UI confirmation.
- [verified] Continue mode persists Standard clean-exit tabs; crash restore uses dirty metadata; Private mode never writes `session.json`. Configured startup URLs are explicit settings, not automatically copied private history.

### 6.3 Tab management and customization

- [verified] Add a chrome-owned tab context menu for new, reload, duplicate, pin, mute, close, close others/right, reopen, bookmark and copy URL. Position within the viewport and expand the chrome WebView above content while open.
- [verified] Add duplicate-tab creation by URL with a new stable tab ID; preserve profile and zoom, not pending navigation/permissions.
- [verified] Add WebView2_8 mute state/event wiring. `Tab.muted` is persisted for Standard tabs and applied to a newly created controller; one tab's mute call never targets another controller.
- [verified] Replace the monolithic new-tab HTML with local generated cards: search, configured shortcuts/favorites, optional local background, layout density and show/hide sections. Use the existing engine resolver and palette; never add telemetry or startup requests.
- [verified] Reorganize settings into navigable General, On startup, Appearance, Tabs, Bookmarks, Search engines, Extensions, Privacy/security, Site permissions, Downloads, Performance, Keyboard shortcuts and About sections. Keep panels vertically scrollable and width-bounded.
- [verified] Add a parsed shortcut map in `Prefs`, defaults matching current behavior. Use the same action dispatcher from the HTML UI and WebView2 accelerator event; reject duplicate/conflicting bindings and unknown actions.

### 6.4 Native Chromium extensions

- [verified] Enable browser extensions once in `CoreWebView2EnvironmentOptions6` before environment creation.
- [verified] Separate the privileged UI controller onto a dedicated no-extension UI profile (for example `RustChromeUI`); Standard and Private content retain their existing isolated profiles and login stores. Do not migrate cookies into the UI profile.
- [verified] Add `extensions.rs` with asynchronous profile-level add/list/enable/remove wrappers around `ICoreWebView2Profile7` and `ICoreWebView2BrowserExtension`. Treat callbacks as nonblocking and refresh only after completion.
- [verified] Support local unpacked Manifest V3 extension directories. Validate manifest JSON, extension ID/name, version, declared paths, duplicate IDs and path containment. Copy accepted directories into a managed `extensions/installed` area; never execute arbitrary files outside it. Back up the extension catalog before schema changes.
- [verified] Add the extension management page: name/version/ID/status, enable/disable/remove, options-page launch, install path picker, and concise warnings. Preserve the existing userscript catalog and domain consent controls as a separate "Userscripts" subsection.
- [verified] Allow only an installed extension's exact `chrome-extension://<id>/...` resource path to navigate in a content tab when generated by the trusted management command. Keep `rustchrome.internal` outside every extension profile and reject extension host messages.
- [verified] Add a small MV3 fixture that exercises a service worker, content script, `storage`, an options page and a future BiliTranslate-compatible content script seam. Real Web Store/CRX installation and Chrome-only/private APIs remain unsupported unless later public WebView2 support is demonstrated.
- [assumed] The installed WebView2 public API cannot invoke an extension action popup or expose action icon metadata. The plan therefore verifies extension lifecycle/options and content behavior, but marks toolbar action-popup invocation and pinning as an explicit limitation rather than implementing a misleading launcher.

### 6.5 Audio, downloads and performance

- [verified] Wire `IsMutedChangedEventHandler`; show a mute state and existing audio/activity badges per tab. Context-menu mute/unmute uses the target tab's own WebView2 controller and is persisted for Standard tabs.
- [verified] Extend download items with `estimated_end`, interrupt reason, bytes-per-second sample and persistent completed metadata. Use WebView2 `Pause`, `Resume`, `CanResume` and `Cancel`; show search, open, reveal, remaining time and interruption status.
- [verified] Add a validated configurable download directory and a migration-safe preference. Continue `sanitize_filename`, unique-path collision avoidance and existing WebView2 result-path assignment.
- [inferred] Add no automatic memory saver. Keep the Performance settings section explicit about this decision. Optimize measurable costs through lazy favicon cache, coalesced UI snapshots and existing lazy controllers, not by closing renderer processes.
- [verified] Preserve `WM_TIMER` boolean media polling and exclude active audio/video/WebRTC/download state from any future suspension design; this remains a documented hard block.

### 6.6 Documentation, testing and release

- [verified] Update `docs/ARCHITECTURE.md`, `docs/WINDOWS.md`, `docs/PRIVACY.md`, `docs/QA.md`, `docs/SECURITY-REVIEW.md`, `README.md` and a single `BROWSER_USABILITY_REPORT.md` with implemented vs unsupported extension capabilities, all migration paths and manual service results.
- [verified] Extend CI with each phase E2E script and extension fixture. Keep existing session, navigation, popup and call suites mandatory.
- [verified] Measure startup, idle CPU, RSS and process count before and after the final commit with the existing `scripts/measure.ps1`; never optimize based only on source inspection.

## 7. Implementation Sequence

1. **Bookmark model and responsive overflow.**
   - Add v2 bookmark store/migration tests first and backup behavior. Update shared import/export parsers and both shell consumers.
   - Implement overflow detection, folder and overflow keyboard menus, resize handling and favicon placeholders/cache.
   - Commit only after bookmark unit, old-format migration and a new `windows_bookmarks_e2e.mjs` pass.

2. **Startup preferences and pinned tab lifecycle.**
   - Add v2 session migration, `StartupMode`, pure startup resolution and `Tab` pinned/muted/favicon fields.
   - Implement lazy startup/pinned controllers, active restoration, protected close, pin reorder and Standard-only persistence.
   - Commit after existing session E2E plus new startup/pinned/Private-history tests.

3. **Tab context menu, audio and customization.**
   - Add tab context commands, duplicate, pinned-aware close ranges, WebView2 mute wiring and keyboard shortcuts.
   - Refactor chrome settings into categories and generate the configurable local new-tab page.
   - Commit after browser/tab/new-tab/settings E2E, including rapid right-click and bulk-close stress.

4. **Native extension foundation and userscript coexistence.**
   - Enable extensions at environment creation, isolate the privileged UI profile, add `extensions.rs`, secure unpacked MV3 installation and the extension manager page.
   - Verify extension fixture lifecycle/content/options and userscript regression. Document action-popup limitations/BiliTranslate manual status.
   - Commit only if no extension can navigate or message into the privileged chrome origin.

5. **Downloads and conservative performance.**
   - Add pause/resume/cancel/ETA/speed/history/search/open path controls and configurable directory.
   - Keep automatic suspension omitted; coalesce favicon/settings snapshots and measure before claiming any performance change.
   - Commit after download interruption/resume/open tests and memory/CPU sampling.

6. **Final regression, report and release.**
   - Run all required unit, Clippy, migration, E2E, MV3, session, browser, call, smoke, audit, privacy and release checks.
   - Re-run five-run performance measurement, static CRT and version checks. Generate SHA-256 and `BROWSER_USABILITY_REPORT.md`.
   - Commit documentation/report only after executable verification. Do not push.

## 8. Test Strategy

### Unit tests

- `crates/rc-core/src/store.rs`: legacy bookmark array -> v2 tree; backup-before-write; unknown future version rejected without rewrite; nested create/rename/delete/move/reorder; startup-mode parse; shortcut parsing; download path validation.
- `crates/rc-core/src/features.rs`: Chrome JSON and Netscape nested folder round-trip, duplicate URL behavior, unsafe bookmark preservation/validation, session v1->v2, pinned/active ordering, startup URL de-duplication.
- `crates/rc-windows/src/app.rs`: pinned close selection, close-other/right, duplicate profile retention, mute target ID, lazy startup count, private session persistence gate.
- `crates/rc-windows/src/extensions.rs`: manifest/path validation, duplicate ID rejection, profile callback state, exact extension URL allow-list.
- `crates/rc-windows/src/downloads.rs`: ETA/speed, pause/resume/can-resume mapping, interruption mapping, custom folder and collision sanitization.

### Windows E2E

- `scripts/windows_bookmarks_e2e.mjs`: 80 bookmarks at narrow/normal/wide sizes, high-DPI emulation, overflow access, folder submenu, keyboard/Escape, resize reflow, context edit/delete/move, search/import/export and legacy migration.
- Extend `scripts/session_e2e.mjs`: four startup modes, startup URL duplicate prevention, pinned restore, active restoration, one controller for many configured tabs, Private no-history, clean Standard continue and v1 migration.
- Extend `scripts/windows_browser_e2e.mjs`: tab context actions, pin protection, reorder, duplicate profile, mute isolation, rapid switch/close/context stress, settings accessibility and new-tab local behavior.
- New `scripts/windows_extension_e2e.mjs`: environment support check, install fixture, content script and MV3 service worker storage, options URL, enable/disable/remove, userscript coexistence, UI-origin rejection and repeated install cleanup.
- New `scripts/windows_download_e2e.mjs`: local controlled server, pause/resume/cancel/interruption, speed/ETA, search, open/reveal command, custom destination and unsafe filename collision.
- Existing `scripts/windows_call_e2e.mjs` must still pass with extension-enabled environment, UI profile separation and mute/pinned changes.

### Verification commands

- `cargo fmt --all -- --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test -p rc-core --all-targets`
- `cargo test -p rustchrome-win --all-targets`
- `cargo build --release -p rustchrome-win`
- `node scripts/session_e2e.mjs target\release\rustchrome.exe`
- `node scripts/windows_browser_e2e.mjs target\release\rustchrome.exe`
- `node scripts/windows_call_e2e.mjs target\release\rustchrome.exe`
- each new E2E script from §8
- `cargo audit`
- `python scripts/privacy_check.py probe1.json probe2.json`
- `powershell -ExecutionPolicy Bypass -File scripts/measure.ps1 -Exe .\target\release\rustchrome.exe -Out performance-windows.txt -Runs 5`

## 9. Risk and Impact Analysis

### High-risk symbols

- [graph] `App::close_tab` is HIGH risk with direct UI, keyboard and popup-close callers. Pin protection and media cleanup ordering must be covered before removal.
- [verified] `App::boot` changes controller creation, first-run, session restore and UI readiness simultaneously. A pure startup plan plus lazy controller assertion is required.
- [verified] `snapshot` shape drives the entire chrome document. New JSON fields must be additive and existing selectors/commands must continue to pass.
- [verified] Environment extension enablement affects every profile and must be paired with a UI-only profile boundary. Security failure would expose the privileged chrome origin to third-party extension content scripts.
- [verified] Schema migrations can destroy bookmarks/session if write happens before backup. Each migration must create and verify a backup, parse the new store, then atomically replace.

### Compatibility and security

- WebView2 extension public APIs do not provide action-popup invocation/icon events in the installed binding; reporting a functional toolbar action without that would be false. The plan requires a hard gate spike in phase 4 and documents unsupported APIs.
- Chrome extensions run with their manifest-declared permissions and arbitrary code. Installation must show manifest permission details and require explicit user confirmation; no silent enablement.
- Extension navigation allow-list must be exact ID/path based; a prefix-only `starts_with(id)` check would allow a neighboring origin and is prohibited.
- Bookmark and extension metadata is untrusted. Never use `innerHTML` with titles, names, URLs or manifest text; use text nodes and validated local resource paths.
- Private extensions: do not install third-party persistent extension data into the Private profile. Private controllers can use only the session's temporary profile and never copy Standard extension storage.
- Automatic tab suspension remains deferred because form/document dirty state is not reliably observable from WebView2 without modifying page execution; no forced renderer closure is acceptable.

### Performance and responsiveness

- Bookmark overflow measurement should batch through `ResizeObserver`/animation-frame and avoid synchronous repeated layout on every snapshot.
- Startup URL lists are capped and only the active controller is created; all other tabs remain lazy until selected.
- Favicon caching must be bounded in bytes/count and generated only after favicon change/navigation, not on every state flush.
- Download speed/ETA calculations should be per callback sample, not busy timers.
- Final acceptance requires before/after measurement; idle CPU regressions are reported, not hidden.

### Residual baseline

- The local CDP UI discovery flake happened before any assertion; CI remains authoritative. New E2E scripts should retry only endpoint discovery, never suppress a failed browser behavior assertion.
- Public STUN/TURN/service compatibility, BiliTranslate and real MV3 ecosystem coverage require manual authenticated testing and must be listed separately.

## 10. Files Expected to Change

| File | Symbols | Reason |
| --- | --- | --- |
| `crates/rc-core/src/store.rs` | `Prefs`, bookmark store/userscripts, migration helpers | Shared versioned settings/bookmarks and backups |
| `crates/rc-core/src/features.rs` | bookmark parsers/export, `SessionState`, startup helpers | Tree migration, startup ordering and session records |
| `crates/rc-windows/src/app.rs` | `Tab`, `boot`, `new_tab`, `close_tab`, `persist_session`, `snapshot`, `on_ui_message`, download handlers | Main lifecycle and commands |
| `crates/rc-windows/src/chrome.rs` | `Msg` | Typed command fields for IDs, startup/bookmark/extension/download operations |
| `crates/rc-windows/src/webview.rs` | `create_environment`, `ControllerProfile` | Extension enablement and UI profile isolation |
| `crates/rc-windows/src/extensions.rs` | new extension manager | Profile7 add/list/enable/remove and validation |
| `crates/rc-windows/src/downloads.rs` | download item/control helpers | Pause/resume, ETA, speed, custom path/open/reveal |
| `crates/rc-windows/src/pages.rs` | new-tab, bookmark and extension pages | Local customization and management pages |
| `crates/rc-windows/assets/chrome.html` | bookmark/tab/settings overlays and renderers | Responsive UI, context menus and settings categories |
| `crates/rc-windows/src/main.rs` | module wiring | Extension module and capability reporting |
| `src/main.rs` | shared bookmark/session consumers | Keep Linux compiling/migrating with the new shared schema |
| `scripts/session_e2e.mjs` | startup/pinned scenarios | Session/startup regressions |
| `scripts/windows_browser_e2e.mjs` | tab/audio/settings scenarios | Lifecycle and UI regressions |
| `scripts/windows_bookmarks_e2e.mjs` | new | Bookmark overflow/management/migration |
| `scripts/windows_extension_e2e.mjs` | new | MV3 extension and isolation |
| `scripts/windows_download_e2e.mjs` | new | Download controls and metadata |
| `.github/workflows/ci.yml` | Windows E2E jobs | Gate each new surface |
| `docs/*.md`, `BROWSER_USABILITY_REPORT.md` | capabilities and verification | Honest compatibility, migration and release report |

## 11. Reusable Implementation Context

```json
{
  "implementation_context": {
    "task_summary": "Incrementally add responsive bookmark management, configured startup, pinned tabs, tab context/audio controls, local new-tab/settings customization, secure native MV3 extension lifecycle, and download/performance improvements without changing the architecture or prior security guarantees.",
    "acceptance_criteria": [
      "Every bookmark is reachable at every tested width through bar folders or overflow with keyboard/Escape support.",
      "Legacy bookmarks migrate non-destructively to a nested ID-based store and standard HTML import/export preserves folders/order.",
      "All startup modes open validated/de-duplicated pages, restore the correct active tab, keep inactive controllers lazy, and never persist Private history.",
      "Pinned tabs stay first, survive Standard restart, remain temporary in Private, protect against bulk close, and retain stable active/media state.",
      "Tab context commands operate on the target ID, mute affects only that WebView, and rapid create/close/switch remains stable.",
      "The new-tab page and settings remain local-first, bounded and accessible with custom shortcuts where practical.",
      "Compatible unpacked MV3 extensions install, enable, disable and remove through profile APIs; userscripts remain backward-compatible and extensions cannot reach the privileged UI.",
      "Toolbar action-popup capability is documented as verified or unsupported by the actual WebView2 public API; BiliTranslate is not claimed without manual evidence.",
      "Download pause/resume/cancel, speed/ETA/open/search/custom path work without weakening filename safety.",
      "No automatic tab suspension is added unless all safety guards are provably reliable; no forceful WebView process termination is introduced.",
      "All existing session, navigation, popup, permission and call E2E suites remain green.",
      "Final Windows x64 release has matching metadata, static CRT, performance report and SHA-256."
    ],
    "evidence_provenance": {
      "schema_version": 2,
      "head_commit": "9fae61998679a48fae25ed0d0b45aa60e1490ec9",
      "generated_plan_path": "docs/plans/2026-12-23-gitnexus-plan-daily-usability-upgrade.md",
      "global_dirty_digest": {
        "algorithm": "sha256",
        "canonicalization": "gitnexus-evidence-provenance-v2 NUL-framed UTF-8 records",
        "value": "0a9c85780067d9afcd0764f307b60891e3cee927ee11eaeb5ec7826d10fd82cd"
      },
      "cited_path_manifest": [
        {
          "path": ".github/workflows/ci.yml",
          "object_kind": {"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:cfcd00a99b7756798881c2d943d08ee23b096ec8bd391886efe62e1b85318a1f",
          "index_digest":"sha256:cfcd00a99b7756798881c2d943d08ee23b096ec8bd391886efe62e1b85318a1f",
          "worktree_digest":"sha256:a05b640a5048c5a062c4b54d33eec956c572750225b2004284bc138f18f34ae1",
          "untracked_digest":"absent"
        },
        {
          "path":"CONTRIBUTING.md",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:7c0754247cea7584b09d8e5b6b92da986cb5384a92aaee77790fb675e712f69b",
          "index_digest":"sha256:7c0754247cea7584b09d8e5b6b92da986cb5384a92aaee77790fb675e712f69b",
          "worktree_digest":"sha256:35d74053802e3ec7fa599925cd9c0e21569763437017346757bf124e2ad95502",
          "untracked_digest":"absent"
        },
        {
          "path":"SESSION_FIX_REPORT.md",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:2a5f277be87fec5f6e5eb6cb9d3234d95cc245d5ec116530bba173d8c11819e8",
          "index_digest":"sha256:2a5f277be87fec5f6e5eb6cb9d3234d95cc245d5ec116530bba173d8c11819e8",
          "worktree_digest":"sha256:33651af220682b9789215eb85bfe8ae0b466db592bab73252cd5d0585438ce9b",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-core/src/features.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:397e1c2a4108ebb03c3d1be09c86753e6a79209bafe457c29508923e1f843631",
          "index_digest":"sha256:397e1c2a4108ebb03c3d1be09c86753e6a79209bafe457c29508923e1f843631",
          "worktree_digest":"sha256:397e1c2a4108ebb03c3d1be09c86753e6a79209bafe457c29508923e1f843631",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-core/src/privacy.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:8a3d0f06567958a4c986adf6a230a114205a17e439f5921b5f412756c9649266",
          "index_digest":"sha256:8a3d0f06567958a4c986adf6a230a114205a17e439f5921b5f412756c9649266",
          "worktree_digest":"sha256:356797506e24dfb49942dad858c24a8ac5c3197bfd095d72f4fcc0f58a7cc88d",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-core/src/store.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:5687f3e9076ee4a1b6d7f21f6dd54baf612839dcaf658c2ef4696cedad351d68",
          "index_digest":"sha256:5687f3e9076ee4a1b6d7f21f6dd54baf612839dcaf658c2ef4696cedad351d68",
          "worktree_digest":"sha256:5687f3e9076ee4a1b6d7f21f6dd54baf612839dcaf658c2ef4696cedad351d68",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/assets/chrome.html",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:541edb3228012e214bbe108a0f54ea5114751abf808ac264eaacf7e08de9b5ed",
          "index_digest":"sha256:541edb3228012e214bbe108a0f54ea5114751abf808ac264eaacf7e08de9b5ed",
          "worktree_digest":"sha256:7b1d53ded1c042e4bce01e741c4944f566b313401c50f3fc979b4fcd2684eabd",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/src/app.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:0d1c23c1e67fee8e5f958579afe2a6187056a8a4277b9e5815dd95ff9dcfd9b9",
          "index_digest":"sha256:0d1c23c1e67fee8e5f958579afe2a6187056a8a4277b9e5815dd95ff9dcfd9b9",
          "worktree_digest":"sha256:0d1c23c1e67fee8e5f958579afe2a6187056a8a4277b9e5815dd95ff9dcfd9b9",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/src/chrome.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:6e36219ae57480b054be69de1afdf3c683f7736807b97d0425c22e04fd0c5671",
          "index_digest":"sha256:6e36219ae57480b054be69de1afdf3c683f7736807b97d0425c22e04fd0c5671",
          "worktree_digest":"sha256:ec6acb95d449b7b5b5cb7c9af64d61d796833b6860d3a26a57f92331582e002c",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/src/downloads.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:16e791a274206a71ad4cef69730038b8b57398df56fa1c172fbe79cdf25ec856",
          "index_digest":"sha256:16e791a274206a71ad4cef69730038b8b57398df56fa1c172fbe79cdf25ec856",
          "worktree_digest":"sha256:a06c4b247ed15bed1d3220f8e27440d301d35da706b7f8a3ff9a645529c5fbb7",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/src/main.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:082f44c6e5b42476707fd4ed970b3b4f891ea8b6e9d81ad9258e53dcb296c6f5",
          "index_digest":"sha256:082f44c6e5b42476707fd4ed970b3b4f891ea8b6e9d81ad9258e53dcb296c6f5",
          "worktree_digest":"sha256:6283e4d1056f84ac83fa9a6ec504c50e9afb8bda9d4f720a5331345aaa9bfc96",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/src/pages.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:12caaca66a167eff2d2225a7c5c2dd8033e5d8456aaf40cd07d11353447c5dcd",
          "index_digest":"sha256:12caaca66a167eff2d2225a7c5c2dd8033e5d8456aaf40cd07d11353447c5dcd",
          "worktree_digest":"sha256:12caaca66a167eff2d2225a7c5c2dd8033e5d8456aaf40cd07d11353447c5dcd",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/src/privacy.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:fb691de77e21e0e85f3b9f1be4fa1e3c548fe0b9df64b2cc8f88964f7bc15c77",
          "index_digest":"sha256:fb691de77e21e0e85f3b9f1be4fa1e3c548fe0b9df64b2cc8f88964f7bc15c77",
          "worktree_digest":"sha256:876e3de4f0a155b4c1863c2327ee099fca8cf70205e1c6a38ef5598f1136cc3b",
          "untracked_digest":"absent"
        },
        {
          "path":"crates/rc-windows/src/webview.rs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:98ddb954fdb12d14c44f9361db1482138a53e98c8653469cd710d6a7358be308",
          "index_digest":"sha256:98ddb954fdb12d14c44f9361db1482138a53e98c8653469cd710d6a7358be308",
          "worktree_digest":"sha256:b99a632d1e24eb9132628cf4537b48c994221115460077de6ee2302d6468a3ab",
          "untracked_digest":"absent"
        },
        {
          "path":"docs/WINDOWS.md",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:94d834a519a83422797ed772db22872e9075e8323965e0ce16f4767ced9bdfd2",
          "index_digest":"sha256:94d834a519a83422797ed772db22872e9075e8323965e0ce16f4767ced9bdfd2",
          "worktree_digest":"sha256:65b6cdcd3c38d4149b5e66cc5bcb76e6b3bca22d528a5556f353179f19045312",
          "untracked_digest":"absent"
        },
        {
          "path":"scripts/session_e2e.mjs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:3d50dfb5171cf93a98b595af7e969f2081b22f1f3f1e70b21066c3cbdabbbb78",
          "index_digest":"sha256:3d50dfb5171cf93a98b595af7e969f2081b22f1f3f1e70b21066c3cbdabbbb78",
          "worktree_digest":"sha256:51ac7852067b5a34bf76d4bf40aa381b9c008a25f002529f518000566dce73e7",
          "untracked_digest":"absent"
        },
        {
          "path":"scripts/windows_browser_e2e.mjs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:62a15098a6b1e55cd68fc85992a9df24d844e8a2f0bb4a0bd77341ee2d014920",
          "index_digest":"sha256:62a15098a6b1e55cd68fc85992a9df24d844e8a2f0bb4a0bd77341ee2d014920",
          "worktree_digest":"sha256:57ad9b904faa6e65df0b28eb0b4de3bed546833d93f7c222307aa45b8fcded25",
          "untracked_digest":"absent"
        },
        {
          "path":"scripts/windows_call_e2e.mjs",
          "object_kind":{"head":"regular","index":"regular","worktree":"regular","untracked":"absent"},
          "state":"clean","rename_from":null,"rename_to":null,
          "head_digest":"sha256:672dc3f2a59226b455a7b4b13179bf2e480a3e485f63b4830628e6467aca55c0",
          "index_digest":"sha256:672dc3f2a59226b455a7b4b13179bf2e480a3e485f63b4830628e6467aca55c0",
          "worktree_digest":"sha256:c14e2ebd45f507257552c4cba945a21085f5e3587ed460919692b0bf3df8ebc2",
          "untracked_digest":"absent"
        }
      ]
    },
    "primary_symbols": [
      {"symbol":"App::boot","file":"crates/rc-windows/src/app.rs","lines":"323-372","role":"startup resolution and lazy controller creation"},
      {"symbol":"App::close_tab","file":"crates/rc-windows/src/app.rs","lines":"2121-2154","role":"single tab disposal/selection/session lifecycle"},
      {"symbol":"App::snapshot","file":"crates/rc-windows/src/app.rs","lines":"2646-2849","role":"Rust-to-privileged-UI state contract"},
      {"symbol":"load_bookmarks","file":"crates/rc-core/src/store.rs","lines":"221-229","role":"bookmark migration/read seam"},
      {"symbol":"create_environment","file":"crates/rc-windows/src/webview.rs","lines":"97-129","role":"environment-wide extension capability"}
    ],
    "related_symbols": [
      {"symbol":"Bookmark","relationship":"current flat persisted type","relevance":"must migrate to stable nested nodes non-destructively"},
      {"symbol":"parse_chrome_json","relationship":"import into bookmark store","relevance":"must preserve folders/order"},
      {"symbol":"parse_netscape_html","relationship":"import into bookmark store","relevance":"must preserve folders/order"},
      {"symbol":"SessionState","relationship":"persisted by App","relevance":"v1 to v2 tab records and Private gate"},
      {"symbol":"App::new_tab","relationship":"called by boot/commands","relevance":"lazy controller and pinned/muted state initialization"},
      {"symbol":"App::on_ui_message","relationship":"dispatches chrome commands","relevance":"all new trusted UI operations enter here"},
      {"symbol":"App::on_key","relationship":"direct tab/navigation caller","relevance":"custom shortcut dispatcher must preserve semantics"},
      {"symbol":"privacy::configure","relationship":"configures every WebView","relevance":"UI profile and extension isolation"},
      {"symbol":"userscript_catalog","relationship":"existing extension-like management","relevance":"must coexist with MV3 extension manager"},
      {"symbol":"downloads::Item","relationship":"snapshot/download UI contract","relevance":"ETA/speed/history/control additions"},
      {"symbol":"ICoreWebView2Profile7","relationship":"external WebView2 API","relevance":"extension add/list lifecycle"},
      {"symbol":"ICoreWebView2_8","relationship":"external WebView2 API","relevance":"tab mute/is-muted"},
      {"symbol":"ICoreWebView2_15","relationship":"external WebView2 API","relevance":"favicon URI/cache"},
      {"symbol":"ICoreWebView2DownloadOperation","relationship":"external WebView2 API","relevance":"pause/resume/cancel/ETA/interruption"}
    ],
    "execution_path": [
      "main -> webview::create_environment -> App::boot",
      "App::boot -> resolve startup/session plan -> App::new_tab metadata -> App::start_controller only for selected tab",
      "chrome.html trusted commands -> chrome::Msg -> App::on_ui_message -> target-ID tab/bookmark/extension/download operation",
      "tab events -> media/favicon/mute/loading state -> App::snapshot -> chrome render",
      "App::close_tab -> pending cleanup -> controller close -> active selection -> session persist",
      "Profile7 extension callbacks -> refresh extension catalog -> snapshot -> extension settings page",
      "DownloadOperation callbacks -> download state/ETA -> snapshot -> download panel"
    ],
    "pdg_constraints": [
      {
        "description": "Closing must reject pinned bulk-close candidates before side effects and preserve stop_media/request cleanup for accepted closes.",
        "affected_statements": ["crates/rc-windows/src/app.rs:2122","crates/rc-windows/src/app.rs:2125","crates/rc-windows/src/app.rs:2132"],
        "implementation_consequence": "Compute close eligibility and stable IDs before calling close_tab; keep existing cleanup-before-controller-close order."
      },
      {
        "description": "Private session persistence is guarded by the first keep_session branch.",
        "affected_statements": ["crates/rc-windows/src/app.rs:2600-2604"],
        "implementation_consequence": "Do not move URL/pinned record serialization before this guard and do not persist private history in another store."
      },
      {
        "description": "Startup currently creates controllers through new_tab and must preserve one active lazy-creation flow.",
        "affected_statements": ["crates/rc-windows/src/app.rs:323-362","crates/rc-windows/src/app.rs:511-550"],
        "implementation_consequence": "Resolve metadata in pure code; instantiate only selected controller and retain activation synchronization."
      }
    ],
    "architectural_patterns": [
      {"pattern":"Shared pure state model and tests","example_location":"crates/rc-core/src/features.rs and store.rs tests","usage_guidance":"Put bookmark/session/startup transformations in rc-core; shells only render and invoke them."},
      {"pattern":"Deferred/coalesced UI state","example_location":"crates/rc-windows/src/app.rs:App::push_state","usage_guidance":"Post snapshots and disk flushes outside COM event callbacks; add fields rather than per-action UI callbacks."},
      {"pattern":"Stable tab IDs with lazy controllers","example_location":"crates/rc-windows/src/app.rs:new_tab/start_controller/activate","usage_guidance":"All commands target IDs; never infer tab from index across asynchronous operations."},
      {"pattern":"Trusted UI overlay","example_location":"crates/rc-windows/assets/chrome.html:reportHeight/openPanel","usage_guidance":"Grow chrome WebView for menus, clamp bounds, trap keyboard focus and close on Escape/scrim."},
      {"pattern":"Profile-scoped native decisions","example_location":"crates/rc-windows/src/permissions.rs and webview.rs","usage_guidance":"Keep Standard/Private controllers isolated and make extension operations profile-explicit."}
    ],
    "files_to_modify": [
      {"file":"crates/rc-core/src/store.rs","symbols":["Prefs","Bookmark","load_bookmarks","save_bookmarks"],"intended_change":"versioned bookmark/settings stores, backups and migrations"},
      {"file":"crates/rc-core/src/features.rs","symbols":["bookmark import/export","SessionState","startup helpers"],"intended_change":"tree preservation, startup planning and session v2"},
      {"file":"crates/rc-windows/src/app.rs","symbols":["Tab","boot","new_tab","close_tab","persist_session","snapshot","on_ui_message","on_key"],"intended_change":"pinned/startup/tab/audio/download lifecycle and UI state"},
      {"file":"crates/rc-windows/src/extensions.rs","symbols":["new"],"intended_change":"validated WebView2 extension lifecycle"},
      {"file":"crates/rc-windows/src/webview.rs","symbols":["create_environment","ControllerProfile"],"intended_change":"extension enablement and isolated UI profile"},
      {"file":"crates/rc-windows/assets/chrome.html","symbols":["render","overlays","keyboard handlers"],"intended_change":"responsive bookmark/tab/settings/extension/download UX"},
      {"file":"crates/rc-windows/src/pages.rs","symbols":["new_tab_html","bookmarks_html","extensions_html"],"intended_change":"custom local pages and management pages"},
      {"file":"crates/rc-windows/src/downloads.rs","symbols":["Item","control helpers"],"intended_change":"pause/resume/ETA/search/open/custom path"},
      {"file":"scripts/*.mjs","symbols":["new and extended E2E flows"],"intended_change":"reproducible Windows regression coverage"}
    ],
    "tests": [
      {"file":"crates/rc-core/src/store.rs","scenarios":["legacy flat bookmarks migrate after backup","folder ID remains stable through save/load","future schema never overwrites source","startup and shortcut validation"]},
      {"file":"crates/rc-core/src/features.rs","scenarios":["Netscape/Chrome folders round-trip","unsafe URLs remain inert","startup URLs de-duplicate and cap","v1 sessions migrate with active pin order"]},
      {"file":"crates/rc-windows/src/app.rs","scenarios":["pinned candidates protected from bulk close","mute and duplicate target only requested tab","startup creates one controller","Private never serializes tab records"]},
      {"file":"scripts/windows_bookmarks_e2e.mjs","scenarios":["80 bookmarks at narrow/wide/DPI","overflow scroll/keyboard/Escape","folder open/edit/move","migration/import/export"]},
      {"file":"scripts/session_e2e.mjs","scenarios":["new-tab/specific/multiple/continue startup","pinned restore","lazy controller count","Private excludes history/pins"]},
      {"file":"scripts/windows_browser_e2e.mjs","scenarios":["right-click menu actions","close other/right protect pins","rapid menu/switch/close","new-tab and settings keyboard navigation"]},
      {"file":"scripts/windows_extension_e2e.mjs","scenarios":["MV3 install/content/options/enable/remove","userscript coexistence","invalid manifest/path rejection","extension cannot navigate/message into chrome UI"]},
      {"file":"scripts/windows_download_e2e.mjs","scenarios":["pause/resume/cancel","interrupt/ETA/speed","search/open/reveal","custom directory/collision/traversal"]}
    ],
    "verification_commands": [
      "cargo fmt --all -- --check",
      "cargo clippy --all-targets -- -D warnings",
      "cargo test -p rc-core --all-targets",
      "cargo test -p rustchrome-win --all-targets",
      "cargo build --release -p rustchrome-win",
      "node scripts/session_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts/windows_browser_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts/windows_call_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts/windows_bookmarks_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts/windows_extension_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts/windows_download_e2e.mjs target\\release\\rustchrome.exe",
      "cargo audit",
      "python scripts/privacy_check.py probe1.json probe2.json",
      "powershell -ExecutionPolicy Bypass -File scripts/measure.ps1 -Exe .\\target\\release\\rustchrome.exe -Out performance-windows.txt -Runs 5"
    ],
    "risks": [
      "UI profile separation can change extension/permission ownership; prove Standard login profile remains unchanged before enabling extension UI.",
      "Bookmark/session migrations can destroy data if backup or validation order is wrong.",
      "WebView2 public APIs may not support toolbar action popups; no false compatibility claim.",
      "Extension code is arbitrary; manifest permissions and UI isolation are mandatory, not advisory.",
      "Startup/controller fan-out can regress responsiveness; metadata-only lazy tabs are required.",
      "File/clipboard/download actions cross native trust boundaries and require explicit target/path validation.",
      "Snapshot growth can cause idle CPU/layout churn; coalescing and focused E2E latency remain required."
    ],
    "assumptions": [
      {
        "name": "WebView2 extension capability",
        "check": "At phase 4, cast actual runtime profile/environment interfaces and install the local MV3 fixture; stop if Profile7 or extension enablement is unavailable."
      },
      {
        "name": "Extension popup API absence",
        "check": "Audit the installed bindings/runtime before phase 4; if an official host action API is present, update the plan rather than inventing a page-navigation workaround."
      },
      {
        "name": "Favicon stream access",
        "check": "Exercise ICoreWebView2_15::GetFavicon on the local test page and cache only a bounded PNG."
      },
      {
        "name": "Download resume availability",
        "check": "Use CanResume after a controlled interruption; expose Resume only when WebView2 reports it supported."
      },
      {
        "name": "Existing flat bookmark preservation",
        "check": "Create representative legacy prefs/bookmarks/session data, back it up, migrate, restart and compare every title/URL/order before implementation acceptance."
      }
    ],
    "open_questions": [
      "No separate previously-approved Native Chromium Extension System plan exists in docs/plans; this plan consolidates that requested scope. Confirm this is the intended plan baseline at the gate.",
      "Should extension browser-action toolbar pinning be explicitly unsupported until WebView2 exposes an official host invocation API, or should phase 4 route back for a new plan if such support appears?",
      "Which real BiliTranslate build/artifact may be used for manual compatibility verification, and who can provide authenticated/account-specific coverage?",
      "Should continue-where-left-off apply on every clean Standard exit by default or remain opt-in in the startup settings?"
    ],
    "avoid": [
      "Do not rewrite the Rust/Win32/WebView2 architecture.",
      "Do not change committed plan behavior without a route-back review.",
      "Do not persist Private tab URLs, pinned private tabs or private recent history.",
      "Do not close or discard a pinned tab during bulk operations without an explicit pinned-close command.",
      "Do not force-close WebView2 processes or controllers for memory saving.",
      "Do not add automatic tab suspension under unreliable activity detection.",
      "Do not install extensions into or expose privileged chrome UI origin/profile.",
      "Do not use extension IDs by unsafe string prefix when authorizing chrome-extension URLs.",
      "Do not fetch favicons from the privileged UI or log/download/store untrusted page data outside the bounded local cache.",
      "Do not weaken bookmark URL validation, certificate checks, popup ownership, profile permissions, WebRTC permissions or the UI origin gate.",
      "Do not silently enable extensions/userscripts or add telemetry/network-at-startup behavior."
    ]
  }
}
```

## 12. Assumptions and Open Questions

### Assumptions to re-verify

- [assumed] WebView2 runtime 159 and the installed `webview2-com` bindings expose Profile7 extension add/list and environment option 6, but the real runtime must be probed before phase 4.
- [assumed] No official host API exists for extension browser-action popup invocation; re-audit bindings/runtime. If one exists, route back and revise phase 4.
- [assumed] `GetFavicon` returns a bounded stream shape that can be decoded without a new dependency.
- [assumed] Resume is conditional per interrupted download; `CanResume` decides availability.
- [assumed] Legacy `bookmarks.json`, `session.json` and prefs are user-owned and must be backed up before schema replacement.

### Open questions requiring gate confirmation

- [assumed] There is no separate native-extension plan artifact in this checkout, so this plan owns and consolidates section 11. The gate must accept or supply the prior plan path.
- [assumed] Browser-action toolbar popups/pinning may be impossible through public WebView2 APIs. Confirm that an honest unsupported entry is acceptable unless phase-4 probing proves otherwise.
- [assumed] BiliTranslate's exact target package is not in the repository; manual verification requires the user/tester to provide a candidate build and accounts.
- [assumed] Continue-on-clean-exit remains opt-in because current behavior opens a new tab after clean exit.

### Explicitly deferred

- Automatic tab suspension, until official supported lifecycle control plus reliable unsaved-document detection exists.
- CRX/Web Store downloading and installation; this plan supports managed unpacked MV3 directories.
- Extension API emulation or private `chrome.*` shims outside WebView2/Chromium's native implementation.
- Password manager, sync, telemetry, ad blocking and mobile targets.

## 13. Definition of Done

1. All six implementation phases land as separate verified commits; no push occurs.
2. Every pre-existing bookmark migrates in order with a verified backup and no lost actionable title/URL.
3. 80-bookmark overflow, nested folders, resize/DPI, keyboard, Escape, drag/drop and context actions pass E2E.
4. All four startup modes, pin restore/order/protection, mute, duplicate and bulk-close commands pass session/browser E2E.
5. Inactive startup tabs are metadata-only; only the active controller exists until activation.
6. Private tab URLs, pins and recent history are absent from persisted session data and restored Standard state remains intact.
7. New-tab shortcuts/background/layout and categorized settings work without startup network requests or clipping.
8. The extension fixture verifies manifest validation, install, content script, worker/storage, options, enable/disable/remove and userscript coexistence.
9. Extension code cannot navigate/message into the privileged UI or access an extension store belonging to another profile. Unsupported action-popup/BiliTranslate status is explicit.
10. Download pause/resume/cancel, speed/ETA/interruption, search, open/reveal and custom paths pass local E2E; collision/traversal protections remain.
11. Existing session, browser, popup, permission and call E2E suites all pass unchanged plus the new regression suites.
12. `cargo fmt`, strict Clippy, 63+ core tests, 13+ Windows tests, audit and privacy probe are green.
13. Performance is measured five runs and compared to the pinned baseline; regressions are disclosed.
14. `BROWSER_USABILITY_REPORT.md` distinguishes verified, manually untested and unsupported capabilities.
15. Windows x64 release has FileVersion 0.2.5.x matching the package, static CRT, working smoke test and recorded SHA-256.
