# GitNexus Engineering Plan

> Task: Make RustChrome Windows popups, permissions, WebRTC media, per-site privacy and media-use UX reliable without weakening existing security.
> Evidence verified at commit 9902867e2fd1b1378af1b78d0491c86fd48a6119; GitNexus 1.6.12 index is fresh at HEAD with PDG enabled (11,142 nodes, 47,797 edges; strict graph caveat below).
> Evidence provenance schema 2; global dirty digest 0a9c85780067d9afcd0764f307b60891e3cee927ee11eaeb5ec7826d10fd82cd; cited-path manifest 14 sorted entries; exact generated plan path excluded.

## 1. Objective

[verified] Preserve the Rust + Win32 + WebView2 architecture while making `window.open`, permission changes, camera/microphone/screen access and WebRTC calls work through explicit, origin-scoped policy. The plan must retain the existing Standard/Private isolation, privileged UI boundary, stale-callback protections, popup/tab cleanup, certificate validation and deny-by-default behavior.

## 2. Current Behaviour

- [verified] `App::wire_events` handles `NewWindowRequested` by setting `Handled=true` and calling `new_tab(Some(uri), true)`. It does not call `GetDeferral`, set `NewWindow`, preserve the returned WindowProxy/opener, track a named context or wire `WindowCloseRequested` (`crates/rc-windows/src/app.rs:589`).
- [verified] The current-build probe reproduced the Messenger-class failure: `window.open("about:blank", "name")` returned no usable WindowProxy, a delayed assignment to its `location` threw, and no destination WebView existed.
- [verified] `Tab` has no popup owner/name/pending-request fields. `create_controller` takes the same environment but derives profile mode from current app state, not from the opener (`crates/rc-windows/src/app.rs:71-145`, `:382-430`; `crates/rc-windows/src/webview.rs:115-151`).
- [verified] `PermissionRequested` reads `SiteRule` once and sets only `Allow`/`Deny`. It does not set `SavesInProfile`, call `Profile4::SetPermissionState`, enumerate old profile states or expose a prompt (`crates/rc-windows/src/app.rs:609-632`).
- [verified] A controlled deny→allow probe remained `NotAllowedError` on the second `getUserMedia` call. This is consistent with the site rules being out of sync with WebView2's persisted non-default permission state.
- [verified] `SiteRule` is `{host, kind, allow}`. Input `"https"` is accepted as a host by `add_site_rule`, and origin/port-aware scopes and Ask/Allow-once/Reset states do not exist (`crates/rc-core/src/features.rs:380-449`; `crates/rc-windows/src/app.rs:1633-1655`).
- [verified] The installed bindings expose `ICoreWebView2Profile4::{SetPermissionState, GetNonDefaultPermissionSettings}`, `PermissionRequestedEventArgs3::SavesInProfile`, and `PermissionSettingCollectionView`.
- [verified] The anti-fingerprint script always replaces `enumerateDevices` with `[]`, and non-Strict mode replaces `RTCPeerConnection` with `iceTransportPolicy="relay"` (`crates/rc-core/src/privacy.rs:84-175`). The environment also globally passes `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` (`crates/rc-windows/src/webview.rs:67`).
- [verified] The local current-build WebRTC probe had no connected RTCPeerConnection state and zero devices. It could not establish a local peer even with fake media.
- [verified] WebView2 exposes `IsDocumentPlayingAudioChanged` and `ScreenCaptureStarting`, but no direct camera/microphone active-capture event in the installed bindings. Camera/microphone activity requires a page-side observer plus native polling; do not enable privileged `webview.postMessage` for content.
- [verified] The lock icon is a non-interactive `<span>` and no site-information panel exists. Existing settings rules only show Allow/Deny (`crates/rc-windows/assets/chrome.html:235-260`, `:300-370`).
- [verified] The existing E2E harness already provides a controlled HTTP server, CDP target lookup, privileged UI commands and rapid lifecycle checks (`scripts/windows_browser_e2e.mjs`), so no new test framework is needed.

## 3. Relevant Architecture

- [verified] One `App` owns a tab vector and stable active ID. Every content `ICoreWebView2` is created asynchronously from the shared environment, with `on_controller` wiring events and visibility (`crates/rc-windows/src/app.rs`).
- [verified] The privileged UI WebView is isolated at `rustchrome.internal`; ordinary content pages have host messaging disabled. Any permission/media UI must continue to communicate through the existing privileged bridge only.
- [verified] Standard and Private modes use distinct WebView2 profiles. Popup controllers must derive profile mode/name from the opener, not from a later global preference.
- [verified] Shared `rc-core` owns site-rule parsing and storage, while the Windows shell owns COM profile state and UI behavior.
- [verified] WebView2 supports popup assignment by `NewWindowRequestedEventArgs::SetNewWindow`; the target must be in the same environment and must not be manually navigated. The deferral keeps `window.open` alive until the target is assigned.
- [inferred] A popup should be represented as a normal tab with `TabKind::Popup`, not as a second native browser window. This preserves the existing one-window UX while retaining WebView2's WindowProxy/opener semantics.

## 4. GitNexus Findings

- [graph] `query popup NewWindow` located the sole popup path in `App::wire_events`; source verified that it is an independent-tab fallback, not a WebView2 target.
- [graph] `impact wire_events upstream depth 3` is critical: one direct dependent (`on_controller`) and 11 affected execution flows, including boot, recovery, close, cycle, mode switch and New Identity.
- [graph] `impact site_decision upstream depth 3` is critical: two direct callers and 14 flows across Windows permission handling and tab lifecycle.
- [graph] `impact create_controller upstream depth 3` is critical: two direct dependents and 11 processes; popup creation must reuse this owner contract rather than bypass it.
- [graph] `impact antifp_js upstream depth 3` has three direct dependents and is the shared Windows injection boundary.
- [graph] The refreshed PDG did not yield executable statement blocks at the callback anchors; it returned callgraph bridges only. This plan therefore uses source and COM API evidence for callback ordering, not fabricated statement edges.

## 5. Statement-Level PDG Findings

- [verified] In `wire_events`, popup callback order is currently: read `Uri` → `Handled=true` → `new_tab(uri)`. The required order is: acquire deferral → reserve/create target tab → wait for controller → `SetNewWindow(target)` → `Handled=true` → `Complete` exactly once.
- [verified] In `PermissionRequested`, the control path is request `Uri`/kind → `site_decision` → event `SetState`. The missing state mutation is the corresponding profile-origin state, and the missing async branch is Ask/once.
- [verified] In `reinstall_scripts`, the anti-fingerprint script is added before the first site navigation and never receives site policy. Per-site WebRTC selection must therefore be encoded in the document-start payload and reinstalled/reloaded when policy changes.
- [inferred] Popup deferrals, permission deferrals and controller callbacks must not own blocking message-pump waits. They complete on the UI thread after async readiness, with failure/cancellation arms calling completion.

## 6. Proposed Changes

### 6.1 Popup target and WindowProxy lifecycle

- [verified] Extend `Tab` in `crates/rc-windows/src/app.rs` with `popup_name`, `opener_id`, `is_popup`, and a small pending-popup-request queue holding COM event args/deferral. Do not store these outside `App`.
- [verified] Replace the `NewWindowRequested` handler in `App::wire_events` with a deferring flow:
  1. Read URI, name and user-initiated flag.
  2. Reserve a tab or reuse an existing named popup in the same opener/profile group.
  3. For a new target, create a controller but do not set `wants`/call `Navigate`.
  4. When the controller is ready, call `SetNewWindow(target_webview)`, set `Handled=true`, and complete the deferral.
  5. Let WebView2 perform the original navigation, including an initial `about:blank` and later assignments/redirects.
- [verified] Preserve `WindowProxy` behavior, opener/postMessage, COOP/CORS and same-origin restrictions by never simulating the popup with an independent `Navigate`.
- [verified] Wire `WindowCloseRequested` to close the owning tab. Add normal `close_tab` cleanup for pending popup requests and call their deferral completion on cancellation/failure.
- [verified] Named popup reuse is keyed by `{profile instance, opener group, name}`. Empty and `_blank` names always create a new target. `_self`/existing WebView2 semantics remain engine-owned.
- [verified] Add a popup timeout/closed-before-ready guard only to clean up leaked requests; it must not delay or replace a successful WebView2 navigation.

### 6.2 Controller creation for the opener profile

- [verified] Refactor `webview::create_controller` into a profile-aware helper accepting `ControllerProfile { in_private, profile_name }`. Read the opener's `ICoreWebView2Profile::{ProfileName, IsInPrivateModeEnabled}` and apply the same options to popup targets.
- [verified] Keep normal tabs using the current profile mode and preserve the legacy default Standard profile name.
- [verified] Reuse the exact `ICoreWebView2Environment` held by `App`; no separate environment or default browser popup is allowed.

### 6.3 Permission policy model and host/origin validation

- [verified] Evolve `rc_core::features::SiteRule` compatibly:
  - keep legacy `allow: bool` for old `sites.json`,
  - add `action` (`ask`, `allow`, `block`), defaulting from legacy allow/block on load.
  - keep `kind`; support `camera`, `microphone`, `notifications`, `autoplay`, `geolocation`, `sensors`, `clipboard`, `downloads`, `files`, `midi`, `windows`, `local_fonts`, `screen`.
  - add exact-origin scopes (`scheme://host[:port]`) plus host/subdomain scopes.
- [verified] Add `normalize_site_scope`, `origin_of`, and `site_policy` pure helpers. Reject a token like `https`, paths, credentials, malformed ports, userinfo and unknown schemes. Correct the existing permission-kind mapping (`10=local_fonts`, `11=midi`, `12=windows`).
- [verified] Add `PermissionAction::{Ask, AllowOnce, Allow, Block, Reset}` for transient UI commands. `AllowOnce` is not persisted and `Reset` removes exact policy while preserving all other data.
- [verified] Migrate old boolean rules once on load/save without deleting unrelated keys or profile data.

### 6.4 WebView2 permission synchronization

- [verified] Add a Windows permission manager in `app.rs` (or a small `permissions.rs`) that:
  - resolves a profile from a content tab;
  - calls `Profile4::GetNonDefaultPermissionSettings` at startup/profile creation;
  - reconciles settings against RustChrome rules;
  - calls `SetPermissionState` for Always allow, Block and Reset (`DEFAULT`);
  - maps errors into an explicit UI notice/diagnostic without silently granting.
- [verified] At `PermissionRequested`, determine exact requesting origin, kind and top-level/embedded frame source:
  - `Ask` → acquire deferral, mark request handled, enqueue a permission prompt with tab + origin + kind.
  - `AllowOnce` → `SetState(ALLOW)`, `SetSavesInProfile(false)`, complete.
  - `Allow` → `SetState(ALLOW)`, `SetSavesInProfile(true)`, sync profile state.
  - `Block`/no rule → `SetState(DENY)` and, for an explicit Block rule, persist; default no-rule remains deny but must not create a lasting native override unless policy says block.
- [verified] Wire frame permission events via `Frame3::add_PermissionRequested`; use the frame source/origin and set `Handled` to avoid duplicate top-level/inside-frame prompts.
- [verified] On navigation/source change, synchronize the page origin against matching site rules so a newly added Allow overrides an old profile Deny immediately.
- [verified] On rule removal/reset, enumerate non-default profile permissions and set matching origin/kind records to `DEFAULT`. Do not clear cookies, storage, autofill, bookmarks or browsing data.
- [verified] Capability gate `Profile4`, `PermissionRequestedEventArgs3` and frame interfaces. On an older runtime, keep deny-by-default/once behavior and visibly mark persistence unavailable; do not claim synchronization.

### 6.5 Site information and permission UI

- [verified] Convert the lock icon in `chrome.html` into a button that opens a `panel-site` sibling, included in panel height and scrim handling.
- [verified] Snapshot the active tab's URL/origin and:
  - site origin/host,
  - secure HTTP(S)/plain HTTP/internal-page label,
  - effective and persisted state for camera, microphone, autoplay, notifications and other supported kinds,
  - active media flags,
  - privacy profile,
  - any pending permission request.
- [verified] Add rows for Ask, Allow once, Always allow, Block and Reset. “Always/Block” update rules and profile state; “Reset” changes only the selected permission at the selected origin.
- [verified] Auto-open the site panel for an Ask request, with the permission kind and requesting origin. Include a reload-required hint when the page must retry getUserMedia.
- [verified] Keep the settings rule list, but validate scope, show action, and route all mutations through the same permission model.

### 6.6 Per-site privacy/WebRTC policy

- [verified] Add `PrivacyProfile::{Compatibility, Balanced, Strict}` and a `SitePrivacyRule { scope, profile }` store beside site rules, with exact-origin and host matching.
- [verified] Inject one policy-aware anti-fingerprint script generated by `rc-core::privacy`:
  - `Compatibility`: standard `RTCPeerConnection`, native `enumerateDevices`/device labels after permission, no relay-only override.
  - `Balanced`: preserve current WebRTC relay wrapper and empty/limited enumeration behavior.
  - `Strict`: retain API removal / restrictive behavior.
  - Scope the mode by the current origin in the wrapper; unrelated origins retain global mode.
- [verified] Remove the global WebView2 `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` switch. Preserve default deny permissions, tracking prevention, host bridge, certificate validation and UA consistency.
- [verified] Keep Standard `PrivacyProfile::Balanced` as the default. Compatibility requires an explicit exact-origin or host decision and a prominent warning. Global Strict is enforced unless an exact/host Compatibility exception is explicitly chosen.
- [verified] Keep the privacy probe; add checks proving Balanced still hides devices/relay-candidates while Compatibility restores standard APIs without changing global security controls.
- [inferred] Browser policy cannot be configured per origin through the current WebView2 environment API. The safe alternative is the per-document wrapper plus explicit permissions; document that a site-controlled script could choose not to use exposed APIs, but RustChrome will no longer block them globally.

### 6.7 Media activity and revocation

- [verified] Add an injected media observer (separate from the anti-fingerprint script) that wraps `getUserMedia`/`getDisplayMedia`, tracks only `audio`, `video`, `screen` booleans and `track.onended`, and exposes a single host-polled status function.
- [verified] The host polls only the active tab at a low interval and updates `Tab` fields. It never receives stream, device ID, label, URL, cookie or call data. Use a high-entropy invocation key already tied to the session and rotate on New Identity.
- [verified] Use `ICoreWebView2_8::IsDocumentPlayingAudio` as an additional `audio_playback` indicator. This is not mic capture.
- [verified] Use `ICoreWebView2_27::ScreenCaptureStarting` to ask/block/persist screen-sharing policy and mark capture pending. If interface unavailable, leave the browser picker/permission behavior and hide the “screen active” state rather than overclaiming.
- [verified] Add `revoke_media` which:
  - stops only tracks of the requested class through the observer;
  - sets the selected persistent permission to Block when “revoke” is chosen;
  - updates UI immediately;
  - does not clear cookies, storage, bookmarks, autofill or profile data.
- [verified] On normal tab close/window close, issue best-effort track stop before `Controller::Close`; do not block WebView2 callbacks. WebView2 process teardown remains the release fallback.

## 7. Implementation Sequence

1. **Characterize current failures.** Add the local opener, popup target, permission and fake-media tests before code. Confirm:
   - delayed `about:blank` popup has a null/dummy proxy,
   - old Deny blocks after rule Allow,
   - Balanced enumerate/ICE remain restricted.
2. **Introduce pure policy/state models.** Add compatibility migrations, origin validation, permission action and privacy-profile helpers in `rc-core`, plus Tab popup/media state types. No behavior change yet; unit tests must pass.
3. **Implement popup ownership.** Add profile-aware controller creation, deferrals, `SetNewWindow`, named reuse, WindowCloseRequested and all failure cleanup paths. Run popup E2E before any permission work.
4. **Implement permission profile synchronization.** Add Profile4 get/set/reset, Args3 `SavesInProfile`, frame permission handlers and prompt deferral. Keep denial and all security controls unchanged for no-rule cases.
5. **Build site permission panel.** Add lock button, panel, Ask/once/allow/block/reset actions, active origin info, supported-kind rows, prompt UI and rule-list migration.
6. **Implement per-site WebRTC/privacy policy.** Replace global relay flag with scoped injection, keep Balanced/Strict secure defaults, add Compatibility only for explicit scopes and reload/reinject on policy change.
7. **Add media indicators and revocation.** Wire observer polling, audio-playback/screen events, tab badges and panel state; stop tracks on explicit revoke/close.
8. **Expand E2E and CI.** Add popup, permission, WebRTC and profile-isolation scenarios; run with fake devices and no fake-ui auto-grant. Keep real-world service tests as a documented manual matrix.
9. **Documentation and release.** Update privacy/Windows/QA docs, verify the limitations, build the x64 release, run audit/smoke/privacy/static CRT/performance, and record SHA-256.

## 8. Test Strategy

### Pure/unit tests

- [verified] `crates/rc-core/src/features.rs`:
  - `https`, `javascript:`, path-only, userinfo and malformed ports are rejected.
  - `localhost:8443`, `https://example.test:8443`, IPv4 and valid subdomains normalize.
  - exact-origin rules outrank host/subdomain rules; port isolation is preserved.
  - old `{allow:true|false}` rules migrate to Allow/Block; Ask has no implicit allow.
- [verified] `crates/rc-core/src/privacy.rs`:
  - Compatibility keeps native `RTCPeerConnection`/`enumerateDevices`.
  - Balanced keeps relay wrapper and hidden enumeration.
  - Strict removes APIs.
  - exact origin overrides and unrelated hosts remain unchanged.
- [verified] `crates/rc-windows/src/app.rs` helper tests:
  - popup name reuse key,
  - one-time deferral completion,
  - stale/closed controller popup cleanup,
  - permission action → profile state/`SavesInProfile` mapping.

### Popup E2E — new `scripts/windows_call_e2e.mjs`

- Delayed `window.open("about:blank", name)` → assign `location` after 250 ms; `window.opener`, postMessage and named WindowProxy survive.
- Reopen the same named target and assert no duplicate tab; after `window.close` it disappears.
- `target="_blank"` link, redirect chain and third-party-style local auth popup each create a foreground target.
- Popup page opens another popup; verify opener IDs and close ownership.
- Close tab while its controller is initializing and fail forced controller creation; verify pending deferral completes, no orphan target, no blocked main app.

### Permission E2E

- Denied microphone and camera at first request become Allow once after UI choice; second request returns Ask/deny and does not persist.
- Always allow persists across app restart and profile collection contains Allow.
- Always allow → Block updates an existing profile decision without reinstall/profile deletion.
- Block → Reset sets `DEFAULT`; next request prompts.
- Removing a matching rule resets profile state for current and previously stored origins.
- Exact `https://localhost:portA` does not grant portB; host scope applies to subdomains only as configured.
- Same origin in Standard and Private profiles has independent grants.
- Invalid `"https"` and malformed rules are rejected.

### WebRTC/media E2E

- Start Windows test with `--use-fake-device-for-media-stream` but no `--use-fake-ui-for-media-stream`, so RustChrome permission handling remains authoritative.
- Compatibility origin: `getUserMedia({audio,video})` succeeds after explicit grant, `enumerateDevices()` returns audio/video devices, tracks are live.
- Two in-page `RTCPeerConnection` peers reach connected state and data channel/ICE with a locally valid path; audio/video tracks reach the remote peer.
- Balanced origin retains hidden enumeration/relay restriction; Strict has no `RTCPeerConnection`.
- Change permission/privacy profile and reload; effect changes immediately or UI says reload required.
- Revoke/Block stops active tracks, tab badge clears, and a retry is denied.
- Close tab/window and assert recorder/resource-release marker observes ended tracks/no live targets.
- Screen capture:
  - unit-test policy decision for `ScreenCaptureStarting`;
  - E2E only where CI's WebView2 can drive a picker;
  - otherwise run manual matrix and report unverified rather than faking.
- Audio output selection uses `setSinkId`/device labels only on runtimes exposing it; otherwise mark limited.

### Manual real-world matrix

- Facebook Messenger, Google Meet, Discord Web and Microsoft Teams Web: popup open, call page visible, named/auth redirects, permission prompt, mic/camera activity, remote audio, local video, hang-up, and no residual badge.
- No credentials, call IDs or media data in logs/screenshots. Record only Verified / Limited / Not tested and explain account/region limits.

## 9. Risk and Impact Analysis

- [verified] Highest risk is popup ownership: `SetNewWindow` must happen before deferral completion and the target must never be independently navigated. A wrong ordering reproduces the blank dummy window.
- [verified] Permission state is profile data. Over-broad `SetPermissionState` could silently grant sensitive access; every call must use exact kind/origin and explicit action, with unit tests and E2E.
- [verified] Reset/Ask must use `DEFAULT`, not `ALLOW`; Block uses `DENY`. “Allow once” must set `SavesInProfile=false`.
- [verified] The global ICE restriction prevents Compatibility calls, but removing it affects all pages. The per-origin script must retain the same relay restriction for Balanced and API removal for Strict before the change is accepted.
- [verified] A page can mutate JavaScript globals. Media activity is a UX indicator, not an authorization source; host permission state remains enforcement.
- [verified] Popup/permission deferrals are callback lifetimes; every branch must call completion exactly once. No message pump or wait is allowed inside either handler.
- [verified] Named-window and popup state touches tab activation, close, recovery and lazy controllers. Direct `wire_events` dependents are `on_controller` and all 11 lifecycle flows.
- [verified] Standard/Private permission state must remain profile-local. Resetting one profile must not clear the other or browsing data.
- [assumed] Profile4/Args3/Frame3/WebView2_27 are present in the release runtime. If capability checks fail, document/present the disabled feature rather than crash.

## 10. Files Expected to Change

| File | Symbols | Reason |
| --- | --- | --- |
| `crates/rc-windows/src/app.rs` | Tab, wire_events, popup/permission/media state, snapshot/commands | Popup target, permission decisions, active media, cleanup |
| `crates/rc-windows/src/webview.rs` | create_controller/profile helper | Same-environment/profile popup target |
| `crates/rc-windows/src/permissions.rs` (new) | permission/profile sync and profile API wrappers | Isolate Profile4 and deferral logic |
| `crates/rc-core/src/features.rs` | SiteRule, permission/privacy rule helpers | Origin-safe policy, migration, matching |
| `crates/rc-core/src/privacy.rs` | anti-fingerprint + media observer payloads | Per-origin WebRTC/device behavior |
| `crates/rc-windows/src/privacy.rs` | script generation wrappers | Install policy-aware payloads |
| `crates/rc-windows/src/chrome.rs` | Msg schema | Site/permission/media commands |
| `crates/rc-windows/assets/chrome.html` | lock button, site panel, media badges | Permission/compatibility UX |
| `scripts/windows_call_e2e.mjs` (new) | popup/permission/WebRTC harness | Reproducible call compatibility |
| `scripts/windows_browser_e2e.mjs` | shared regression selectors | Prevent regressions in existing tabs/security |
| `.github/workflows/ci.yml` | Windows call suite/artifacts | E2E integration |
| `docs/PRIVACY.md`, `docs/WINDOWS.md`, `docs/QA.md` | privacy/call limitations | Accurate WebRTC and permission behavior |
| `SESSION_FIX_REPORT.md` | final verification/report | Root causes, verified/manual matrix and SHA |

## 11. Reusable Implementation Context

```json
{
  "implementation_context": {
    "task_summary": "Implement WebView2-owned popup targets, synchronized per-origin permissions, scoped WebRTC/privacy modes and active-media UX without changing the Rust/Win32/WebView2 architecture.",
    "acceptance_criteria": [
      "window.open about:blank keeps a usable WindowProxy/opener and later navigation",
      "NewWindow target is on the same environment/profile and is never independently navigated",
      "Deferrals complete exactly once on success, cancellation and creation failure",
      "window.close, postMessage, named reuse, target=_blank, redirect/auth popup flows pass local E2E",
      "Permission deny/allow/ask/once/block/reset synchronizes with Profile4 immediately",
      "Site origin normalization handles hosts, subdomains, schemes and ports and rejects invalid tokens",
      "Permission reset preserves cookies, storage, bookmarks and profile",
      "Compatibility origin supports standard getUserMedia/enumerateDevices/RTCPeerConnection/ICE",
      "Balanced and Strict retain their privacy restrictions; Compatibility is explicit and origin-scoped",
      "Camera, mic, screen/audio activity is visible and revocable",
      "Standard and Private permission/profile state remains isolated",
      "Existing popup/tab/session/security tests continue to pass",
      "Windows release, SHA and verified/manual real-world matrix are reported"
    ],
    "evidence_provenance": {
  "schema_version": 2,
  "head_commit": "9902867e2fd1b1378af1b78d0491c86fd48a6119",
  "generated_plan_path": "docs/plans/2026-12-22-gitnexus-plan-webrtc-media-compatibility.md",
  "global_dirty_digest": {
    "algorithm": "sha256",
    "canonicalization": "gitnexus-evidence-provenance-v2 NUL-framed UTF-8 records",
    "value": "0a9c85780067d9afcd0764f307b60891e3cee927ee11eaeb5ec7826d10fd82cd"
  },
  "cited_path_manifest": [
    {
      "path": ".github/workflows/ci.yml",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:f8b750ba4e161d8c28a53008ebe05a512af6b453438b823a1b478789a6015996",
      "index_digest": "sha256:f8b750ba4e161d8c28a53008ebe05a512af6b453438b823a1b478789a6015996",
      "worktree_digest": "sha256:67f6bbdfb674d59497ebabf703df20075c35fc4375691bc56249d3ecdc07fa2c",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-core/src/features.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:3a30c9ee02d4e0b878a5dfc03f96f56c13e39251c6ca161b945360591c240041",
      "index_digest": "sha256:3a30c9ee02d4e0b878a5dfc03f96f56c13e39251c6ca161b945360591c240041",
      "worktree_digest": "sha256:3a30c9ee02d4e0b878a5dfc03f96f56c13e39251c6ca161b945360591c240041",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-core/src/privacy.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:4418459f338c32b0c517fab88bd36b1043d7ffac1b75254168c428dce07fdae9",
      "index_digest": "sha256:4418459f338c32b0c517fab88bd36b1043d7ffac1b75254168c428dce07fdae9",
      "worktree_digest": "sha256:ae42be93a61eaf888d2b3d5757d04768c97a05552f26a1967f1c3133c4f20e90",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-core/src/store.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:5687f3e9076ee4a1b6d7f21f6dd54baf612839dcaf658c2ef4696cedad351d68",
      "index_digest": "sha256:5687f3e9076ee4a1b6d7f21f6dd54baf612839dcaf658c2ef4696cedad351d68",
      "worktree_digest": "sha256:5687f3e9076ee4a1b6d7f21f6dd54baf612839dcaf658c2ef4696cedad351d68",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/assets/chrome.html",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:676a9b91742ff01ecf5f89e647cf0aaaeb8de10cfd00bd39dad3d0c018da0304",
      "index_digest": "sha256:676a9b91742ff01ecf5f89e647cf0aaaeb8de10cfd00bd39dad3d0c018da0304",
      "worktree_digest": "sha256:65c073109275440a9bf38dd8db291b6311de9d2d42851db107bc179435c3a553",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/src/app.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:f6439a6869f979a80fc538169ddcc1a5da01f3553b99a063d623f6fcb9d06bf5",
      "index_digest": "sha256:f6439a6869f979a80fc538169ddcc1a5da01f3553b99a063d623f6fcb9d06bf5",
      "worktree_digest": "sha256:f6439a6869f979a80fc538169ddcc1a5da01f3553b99a063d623f6fcb9d06bf5",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/src/chrome.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:6c2e38309522faa93159f36b58b7dae0cb53dc84b7299d067b2b4fa8f65aba1d",
      "index_digest": "sha256:6c2e38309522faa93159f36b58b7dae0cb53dc84b7299d067b2b4fa8f65aba1d",
      "worktree_digest": "sha256:115b9eb73ee383a037515c0c1bea5f46d082daa703d6fd1104bcae4ba543d2f1",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/src/privacy.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:9e2bbdda68b41950586c631ba026c19464ad1fe4ca8f62ddbf2389b0597fc91a",
      "index_digest": "sha256:9e2bbdda68b41950586c631ba026c19464ad1fe4ca8f62ddbf2389b0597fc91a",
      "worktree_digest": "sha256:1696a8a1265ca9080ecafa10eb9ab9580b884ec6865e7b5d5435f466567bae79",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/src/webview.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:65cba3ef806c0eaa761187c679fc49ab8abbc92dfea95468291ca7bca2b0c99a",
      "index_digest": "sha256:65cba3ef806c0eaa761187c679fc49ab8abbc92dfea95468291ca7bca2b0c99a",
      "worktree_digest": "sha256:1ea6656488f17e0f373e43abbc6c4d7682e99696e8ade2cb4d6db534fe713585",
      "untracked_digest": "absent"
    },
    {
      "path": "docs/PRIVACY.md",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:aa2010ce3dc77a6a49131afded09583486133dd6bb85d65f8df831692bccf863",
      "index_digest": "sha256:aa2010ce3dc77a6a49131afded09583486133dd6bb85d65f8df831692bccf863",
      "worktree_digest": "sha256:618b864727809190e8e38298b4fe0c0af4b93426392b800286f013ec77512dff",
      "untracked_digest": "absent"
    },
    {
      "path": "docs/QA.md",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:8554501d762ba81a5b0ed6478df6445963bf04800801db2a3cb44d7aebb0973c",
      "index_digest": "sha256:8554501d762ba81a5b0ed6478df6445963bf04800801db2a3cb44d7aebb0973c",
      "worktree_digest": "sha256:10ff76544bbf359ac4aa05c345ce83a641dbc55585ab6040ddd596c06517349a",
      "untracked_digest": "absent"
    },
    {
      "path": "docs/WINDOWS.md",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:b9a5726d08c036bb34b0556ef08ccb650821ad652b5c96c4081288439e11ceea",
      "index_digest": "sha256:b9a5726d08c036bb34b0556ef08ccb650821ad652b5c96c4081288439e11ceea",
      "worktree_digest": "sha256:5319d39cdfafa8fe3575d03901478899e3f6b2184d32c90bd50f54e822cb5606",
      "untracked_digest": "absent"
    },
    {
      "path": "scripts/session_e2e.mjs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:3d50dfb5171cf93a98b595af7e969f2081b22f1f3f1e70b21066c3cbdabbbb78",
      "index_digest": "sha256:3d50dfb5171cf93a98b595af7e969f2081b22f1f3f1e70b21066c3cbdabbbb78",
      "worktree_digest": "sha256:51ac7852067b5a34bf76d4bf40aa381b9c008a25f002529f518000566dce73e7",
      "untracked_digest": "absent"
    },
    {
      "path": "scripts/windows_browser_e2e.mjs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:747442933f590c388f62e49b3dbb22e804d6e12f7f212f3edfeec74a29af6389",
      "index_digest": "sha256:747442933f590c388f62e49b3dbb22e804d6e12f7f212f3edfeec74a29af6389",
      "worktree_digest": "sha256:3688e369d68d462b6af90e0515b17ca630f58d31a79fd56e53d4b5bfd6399c28",
      "untracked_digest": "absent"
    }
  ]
},
    "primary_symbols": [
      {"symbol":"App::wire_events","file":"crates/rc-windows/src/app.rs","lines":"460-660","role":"NewWindowRequested and PermissionRequested event handling"},
      {"symbol":"App::new_tab/start_controller/on_controller","file":"crates/rc-windows/src/app.rs","lines":"382-500","role":"async tab/controller lifecycle and visibility"},
      {"symbol":"features::SiteRule/site_decision","file":"crates/rc-core/src/features.rs","lines":"380-449","role":"shared permission policy and matching"},
      {"symbol":"rc_core::privacy::antifp_js","file":"crates/rc-core/src/privacy.rs","lines":"50-190","role":"device enumeration, WebRTC and anti-fingerprint injection"},
      {"symbol":"webview::create_controller","file":"crates/rc-windows/src/webview.rs","lines":"115-151","role":"same environment/profile controller creation"}
    ],
    "related_symbols": [
      {"symbol":"App::add_site_rule","relationship":"mutates SiteRule and sites.json","relevance":"must validate/sync exact origin and reset state"},
      {"symbol":"App::close_tab","relationship":"disposes content controllers","relevance":"popup deferrals/media cleanup"},
      {"symbol":"App::snapshot","relationship":"feeds chrome UI","relevance":"permission/media/site panel state"},
      {"symbol":"privacy::configure","relationship":"configures ordinary vs chrome WebView","relevance":"keep host messaging and security"},
      {"symbol":"chrome::Msg","relationship":"privileged message schema","relevance":"new trusted commands only"}
    ],
    "execution_path": [
      "page -> NewWindowRequested -> deferral -> reserve popup tab -> controller ready -> SetNewWindow -> WebView2 navigates/opener retained -> Complete",
      "permission request -> URI/kind/frame -> resolve exact/site policy -> Ask deferral or state/once/persisted decision -> profile sync",
      "site lock -> privileged UI command -> snapshot/profile refresh -> Ask/AllowOnce/Allow/Block/Reset",
      "site privacy policy -> tab script reinstall -> document-start WebRTC/media mode -> page call",
      "getUserMedia/getDisplayMedia -> observer + permission events -> low-rate host poll/native events -> tab badge/panel -> revoke"
    ],
    "pdg_constraints": [
      {"description":"Popup request and controller readiness are asynchronous; the WebView target must be assigned exactly once before deferral completion.","affected_statements":["crates/rc-windows/src/app.rs:589","crates/rc-windows/src/app.rs:430"],"implementation_consequence":"Represent the request in App state and complete on a controller callback; never use a detached Navigate for popup initialization."},
      {"description":"Permission policy mutates both the event decision and profile state.","affected_statements":["crates/rc-windows/src/app.rs:609","crates/rc-core/src/features.rs:442"],"implementation_consequence":"Use one action mapper for event state, SavesInProfile and Profile4 state; test all four mappings."},
      {"description":"WebRTC mode is controlled at document start before site code.","affected_statements":["crates/rc-core/src/privacy.rs:84","crates/rc-core/src/privacy.rs:158"],"implementation_consequence":"Generate a scope-aware script and reinstall/reload when policy changes; no post-load-only workaround."}
    ],
    "architectural_patterns": [
      {"pattern":"UI-thread COM ownership","example_location":"crates/rc-windows/src/app.rs:with_app","usage_guidance":"Keep args/deferrals in App thread state; never move them to a worker."},
      {"pattern":"Stable tab identity","example_location":"crates/rc-windows/src/app.rs:active_id","usage_guidance":"Popup ownership, deferral target and named reuse use tab IDs, not vector positions."},
      {"pattern":"Typed shared policy","example_location":"crates/rc-core/src/features.rs:SiteRule","usage_guidance":"Keep migration/matching in rc-core and COM application in Windows shell."},
      {"pattern":"Privileged UI bridge","example_location":"crates/rc-windows/src/chrome.rs:Msg","usage_guidance":"Add narrow commands; reject unknown fields; never enable messaging on content."}
    ],
    "files_to_modify": [
      {"file":"crates/rc-windows/src/app.rs","symbols":["Tab","wire_events","new_tab/on_controller","permission commands","media state"],"intended_change":"popup target/deferral, permission prompt, indicators"},
      {"file":"crates/rc-windows/src/permissions.rs","symbols":["PermissionManager","resolve/sync/reset"],"intended_change":"Profile4 state synchronization without blocking"},
      {"file":"crates/rc-core/src/features.rs","symbols":["SiteRule","SitePrivacyRule","normalize_site_scope"],"intended_change":"migratable origin/host policy"},
      {"file":"crates/rc-core/src/privacy.rs","symbols":["antifp_js","media observer"],"intended_change":"scoped WebRTC/device policy and boolean media state"},
      {"file":"crates/rc-windows/src/webview.rs","symbols":["create_controller"],"intended_change":"same opener profile and environment"},
      {"file":"crates/rc-windows/assets/chrome.html","symbols":["site panel"],"intended_change":"permission/privacy/media UX"}
    ],
    "tests": [
      {"file":"crates/rc-core/src/features.rs","scenarios":["invalid https token rejected","origin port isolated","old allow migration","subdomain specificity"]},
      {"file":"crates/rc-core/src/privacy.rs","scenarios":["Compatibility native APIs","Balanced relay/empty devices","Strict APIs absent","unrelated origin unchanged"]},
      {"file":"scripts/windows_call_e2e.mjs","scenarios":["about:blank popup proxy","delayed navigation","opener postMessage","named reuse/close","target blank/redirect/auth popup","popup init close/failure","deny/allow/reset/restart isolation","fake-media gUM and local ICE","track stop/revoke and media badge"]},
      {"file":"scripts/windows_browser_e2e.mjs","scenarios":["no regression in tab/session/security tests","permission command schema","diagnostics redaction"]},
      {"file":"docs/QA.md","scenarios":["manual Messenger/Meet/Discord/Teams matrix clearly marked"]},
      {"file":".github/workflows/ci.yml","scenarios":["call E2E runs against release exe with fake device and without fake UI"]}
    ],
    "verification_commands": [
      "cargo +stable-x86_64-pc-windows-msvc fmt --all --check",
      "cargo +stable-x86_64-pc-windows-msvc clippy -p rc-core -p rustchrome-win --all-targets",
      "cargo +stable-x86_64-pc-windows-msvc test -p rc-core",
      "cargo +stable-x86_64-pc-windows-msvc test -p rustchrome-win",
      "cargo +stable-x86_64-pc-windows-msvc build --release -p rustchrome-win",
      "node scripts\\session_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts\\windows_browser_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts\\windows_call_e2e.mjs target\\release\\rustchrome.exe",
      "python scripts\\privacy_check.py probe1.json probe2.json",
      "cargo audit"
    ],
    "risks": [
      "Completing a popup deferral twice or never completing it on controller failure",
      "Navigating a SetNewWindow target and destroying opener/postMessage semantics",
      "A broad profile permission call accidentally grants a sensitive capability for the wrong origin",
      "Removing global WebRTC engine flag without preserving Balanced/Strict script restrictions",
      "Camera/mic indicator spoofing or privacy-policy fields leaking through content",
      "Frame permission requests generating duplicate prompts",
      "Older WebView2 runtimes lacking Profile4/Args3/WebView2_27",
      "Automated fake-device ICE passing while a real service fails due to account/network/TURN policy"
    ],
    "assumptions": [
      "Current WebView2 runtime 159 exposes the required interfaces; implementation must capability-check them.",
      "The local fake-media/CDP suite can prove host permission and WebRTC state transitions, but authenticated service calls require manual verification.",
      "There is no native camera/mic active-use event; polling a best-effort observer is accepted as a UX indicator, while profile/event permission state is enforcement."
    ],
    "open_questions": [
      "Which authenticated real-world services are available to test at execution time?",
      "Does the installed CI WebView2 runtime allow getUserMedia with fake devices while RustChrome remains in charge of the prompt?",
      "Should Compatibility be named site-local and exact-origin-only in UI, with host-wide scope requiring a separate confirmation?",
      "What is the minimum supported WebView2 runtime for Profile4, Args3 and Frame3 in the release documentation?"
    ],
    "avoid": [
      "Do not independently Navigate a popup WebView assigned with SetNewWindow",
      "Do not use Messenger-specific URL or timing workarounds",
      "Do not enable web messaging on ordinary content",
      "Do not persist Allow once",
      "Do not reset/clear the entire browsing profile for permission reset",
      "Do not claim real camera/mic indicator data comes from a native API",
      "Do not report real-world service compatibility without an actual manual run",
      "Do not weaken certificate validation, COOP/CORS/sandbox or popup policy"
    ]
  }
}
```

## 12. Assumptions and Open Questions

- [assumed] WebView2 159 supports all planned interfaces; each call has a capability fallback and older-runtime message.
- [assumed] The local fake-device environment can exercise gUM/ICE without auto-granting permission; if it cannot, execution must use a documented host-side fixture instead of bypassing the app permission handler.
- [assumed] Active camera/microphone usage is not directly observable through the COM bindings. The observer is UX telemetry only; permission state is authoritative.
- [inferred] A per-origin document-start wrapper can preserve explicit Compatibility without changing certificate, sandbox or bridge behavior, because the privacy exception is evaluated before site code.
- [open] Authenticated tests for Messenger, Google Meet, Discord and Microsoft Teams cannot be promised without user accounts and an interactive session.
- [open] Screen-capture picker automation may be runtime/OS dependent. A capability/manual result is acceptable if documented.
- [open] Minimum supported WebView2 runtime version should be chosen from the interfaces that survive implementation tests and written into `docs/WINDOWS.md`.

## 13. Definition of Done

- Every popup receives a real WebView target from the same environment/profile; about:blank, delayed navigation, opener/postMessage, named reuse, target=_blank, redirect/auth popup and window.close pass local E2E.
- Deferrals complete exactly once for success, handled/cancelled and controller-failure paths; repeated/closed-during-init cases leave no orphan tab/controller.
- Denied → Allow, Allow → Block, Allow once, Block → Reset and restart persistence are verified for camera and microphone, in Standard and Private profiles.
- Rules reject invalid scope values, respect subdomains/ports/exact origins, and a reset does not alter cookies/storage/login/bookmarks.
- Site panel shows connection/origin, supported permission states, privacy profile and active media. Lock-icon controls are keyboard accessible.
- Compatibility origin supports getUserMedia, enumerateDevices, ICE, audio/video and data-channel/local peer calls; Balanced and Strict preserve their documented restrictions.
- Active mic/camera/screen/audio playback indicators clear after stop/revoke/tab close. No sensitive stream/device/URL/cookie data appears in diagnostics.
- Screen sharing passes where the runtime exposes `ScreenCaptureStarting`; otherwise a manual limitation is reported without claiming support.
- Existing session, popup-free navigation, tab visibility, renderer recovery, bridge security and privacy probe tests all remain green.
- Real-world service matrix is populated with Verified/Limited/Not tested and a reason; no unverified compatibility is labelled resolved.
- Format, Clippy,  tests, call/popup/permission E2E, audit, smoke, privacy probe, static CRT, build and SHA checks pass.
