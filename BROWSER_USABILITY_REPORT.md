# RustChrome — browser functionality and daily usability report

Date: 2026-12-23
Branch: `feat/daily-usability-upgrade`
Target architecture: Rust + Win32 + WebView2
Release baseline: the previously verified v0.2.5 session/WebRTC build

## Summary

The browser now has responsive bookmark overflow and nested bookmark
management, configurable startup modes, persistent Standard pinned tabs,
target-specific tab context actions and mute state, a local customizable new-tab
page, categorized settings, opt-in native Manifest V3 extensions, and a
download manager with native pause/resume controls.

The work shipped in six incremental phases. No production dependency was added.
Automatic tab suspension was deliberately omitted because safe proof of
unsaved content/activity is not available through the current WebView2 public
API.

## Verified features

### Bookmarks

- Legacy flat `bookmarks.json` arrays migrate to a versioned nested tree.
- The original file is backed up to `bookmarks.json.bak` before replacement.
- Bookmark/folder IDs are stable across save, move, rename and delete.
- Chrome and Netscape imports preserve folders and ordering.
- Netscape export retains folders.
- The bar measures real CSS width at resize and high-DPI changes; all hidden
  top-level entries move into a scrollable overflow menu.
- Keyboard focus, folder submenus and Escape close are implemented.
- Titles and URLs are rendered with text nodes/escaping and HTTP(S) validation.
- Favicons are captured through WebView2, size-bounded, cached locally and never
  fetched by the privileged UI.

Evidence: the 80-bookmark Windows E2E verified migration, backup, overflow,
scroll, resize, 2x DPI, nested create/edit/move/delete, local favicon cache and
preserved legacy data.

### Startup and pinned tabs

- New-tab, Continue, specific-page and multiple-page startup modes are
  supported.
- Startup URLs are normalized, validated, de-duplicated and capped.
- Only the selected restored tab gets a WebView2 controller initially.
- Standard pinned tabs restore before the normal startup tab; their URL, mute
  and favicon state are retained.
- Private pinned tabs and Private browsing URLs are never persisted.
- Ordinary close and bulk close protect pinned tabs.
- Pinned tabs stay grouped at the beginning and support drag reorder.

Evidence: the session E2E verified pinned protection/restore, all startup modes,
active restoration, lazy controller count, Standard/Private switches and
temporary Private pins.

### Tab controls, audio and customization

- Tab context menu: New, Reload, Duplicate, Pin, Mute, Close, Close other,
  Close right, Reopen, Bookmark and Copy URL.
- Bulk close commands compute stable ID lists and skip pinned tabs.
- WebView2 native mute is target-controller only and survives Standard restart.
- Custom keyboard bindings are parsed, conflict-checked and used in both the
  UI and content WebView accelerator handlers.
- The new-tab page supports local shortcuts, favorite bookmarks, layout and an
  embedded local PNG/JPEG/WebP background up to 2 MB.
- Settings are organized into 13 addressable categories and remain vertically
  scrollable without requiring a native window rewrite.

Evidence: the browser E2E verified the complete context menu, mute isolation,
duplicate, pin protection for both bulk-close variants, shortcuts, favorites,
13 settings categories and rapid tab create/close.

### Extensions

- Native extension execution is disabled by default for startup performance.
- Users enable it explicitly and restart.
- When enabled, the privileged chrome moves to a dedicated `RustChromeUI`
  profile; Standard content retains its existing persistent profile.
- Unpacked Manifest V3 directories are copied through bounded validation:
  - MV3 only;
  - no symlinks;
  - no absolute/escaping manifest paths;
  - 50 MB and 1,000-file limits;
  - all referenced files must exist.
- Profile7 provides install/list/enable/remove. The catalog stores metadata only.
- Options/action pages require an exact enabled extension ID and exact allowed
  relative page.
- Userscripts remain separately consented and domain-scoped.

Evidence: the extension E2E verified real WebView2 MV3 install, content scripts,
service worker storage/runtime manifest access, options page, enable/disable,
remove, userscript coexistence, pinned page launcher and absence of extension
content-script injection into the privileged UI.

### Downloads

- Configurable absolute download directory.
- Native Pause, Resume and CanResume.
- Cancel, interruption reason, speed, ETA, progress and completion state.
- Searchable completed/interrupted history across restart.
- Open downloaded file and Show in containing folder.
- Existing filename sanitization and collision protection remain in the path.

Evidence: the download E2E used a throttled 4 MB local response and verified
pause stability, resume, cancellation reason, ETA/speed fields, custom-folder
write, search, Open/Show actions and restart history.

## Security and compatibility boundaries

Preserved:

- Standard login/session persistence and Standard/Private isolation.
- Popup ownership, `about:blank` WindowProxy and deferrals.
- WebRTC, camera/microphone permission synchronization and Stop behavior.
- Privileged UI origin/message validation.
- Certificate validation and tracking prevention.
- Bookmark URL validation.
- Userscript consent/domain restrictions.

New boundaries:

- Extensions cannot be installed in Private Session.
- The extension-enabled privileged UI is profile-isolated.
- Extension navigation does not use prefix matching; it requires an exact
  installed ID and exact declared options/action path.
- Remote favicon URLs are not accepted in the bookmark UI.
- Automatic tab suspension is not implemented. RustChrome never force-closes a
  WebView2 renderer to claim memory savings.

Unsupported/limited:

- WebView2's public host API does not expose a browser-action popup event in
  the installed binding. RustChrome pins an exact options/action page launcher;
  it does not claim native popup invocation.
- CRX/Web Store installation is not implemented.
- BiliTranslate, Facebook Messenger, Google Meet, Discord Web and Microsoft
  Teams Web were not authenticated/manual tested.
- Public STUN/TURN and external firewall traversal were not tested.
- Linux remains the WebKitGTK shell; the new native MV3 behavior is Windows-only.

## Regression verification

Final local results:

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | passed |
| `cargo clippy -p rc-core -p rustchrome-win --all-targets -- -D warnings` | passed |
| `rc-core` tests | 76 passed |
| Windows unit tests | 19 passed |
| Session/startup/pin E2E | all passed |
| Browser/tab/lifecycle/security E2E | all passed |
| Bookmark E2E | all passed |
| Native MV3 extension E2E | all passed |
| Download E2E | all passed |
| Popup/permission/media/WebRTC E2E | all passed |
| Privacy probe | 18/18 passed, 0 failed |
| Dependency audit | 0 vulnerabilities; 2 existing GTK dependency warnings |
| Smoke test | passed |
| Static CRT check | passed |

## Performance

Five-run median, Windows 12-core host, same release executable:

| Metric | Previous verified baseline | Final | Change |
| --- | ---: | ---: | ---: |
| Startup | 435 ms | 570 ms | +135 ms / +31.0% |
| RSS at 10 s | 405,668 KB | 402,808 KB | -0.7% |
| Idle CPU / 5 s | 94 ms | 141 ms | +50.0% |
| Idle CPU, one core | 1.88% | 2.81% | +0.93 pp |
| Process count | 8 | 8 | unchanged |

Native extension execution is opt-in to avoid its environment cost for users who
do not install extensions. Startup is still slower than the previous 0.2.5
baseline because the privileged chrome contains substantially more settings,
bookmark and extension UI. A repeated sample showed high host idle-CPU variance;
the table reports the latest 141 ms median run rather than
claiming a universal improvement.

## Release artifact

- `target/release/rustchrome.exe`
- File version: `0.2.5.0`
- Size: 1,949,696 bytes
- SHA-256:
  `B0EF4CD07ED5C3074E13D792D4D0CB395C0CF004A97429BDF5E80755E8D58BBA`

## Commits

1. `7df6ae7` — implementation plan.
2. `68cf765` — bookmark overflow, tree migration and management.
3. `d62177b` — startup modes, pinned tabs and session records.
4. `156becf` — tab context/audio controls and customization.
5. `560b375` — native MV3 extension system.
6. `c6cf2d4` — downloads and performance controls.
7. Final review fixes: safe download opening, future-schema backup protection,
   import deduplication, mode-switch/redirect persistence, extended E2E/CI
   coverage and performance gates.

Documentation-only final commit follows this report.
