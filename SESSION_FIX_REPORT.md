# RustChrome v0.2.5 — stability, security and UX report

Date: 2026-12-22  
Branch: `fix/stability-security-ux`  
Base: `3e41afae426fa08bba3f64792031ef1c7fd2a9de`

## Summary

RustChrome's Standard and Private profiles are now isolated. The Windows and
Linux shells clear only the active Private context, and explicit New Identity
operations clear only the active mode. Navigation is keyed by WebView2
navigation IDs, foreground tabs hide old content immediately, renderer failures
recover once, and the privileged UI/userscript trust boundaries are validated.

No production dependency was added.

## Security review: before and after

| Severity | Before | Verified fix |
| --- | --- | --- |
| HIGH 9/10 | The privileged Windows UI accepted messages from any source and did not cancel external navigation. A replacement document could invoke browser commands. | `chrome::Origin` allows only the exact virtual-host bootstrap or explicit inline fallback. `WebMessageReceivedEventArgs::Source` is checked and external navigation is cancelled. Ordinary content cannot dispatch a privileged command. See `crates/rc-windows/src/chrome.rs:12` and `app.rs:285`. |
| HIGH 9/10 | Every local userscript ran in every frame. Linux accepted plain/downgraded HTTP downloads and enabled downloaded code immediately. | Scripts are disabled unless explicitly enabled for domains. A host-check wrapper runs only in matching frames; legacy scripts default off. Linux requires HTTPS and disallows HTTP redirects. See `store.rs:298` and `src/main.rs:1921`. |
| MEDIUM 10/10 | Linux Private exit/New Identity cleared `WebContext::default()`, the persistent Standard context, rather than `self.ctx`. | Cleanup receives the active WebContext. Standard window close only marks Standard crash metadata clean. See `src/main.rs:2690`. |
| MEDIUM 10/10 | Windows Private exit and New Identity cleared every discovered profile, including the persistent UI/Standard profile. | Controllers use an explicit Standard profile; cleanup is filtered by `IsInPrivateModeEnabled`. Private operations never receive the Standard profile. See `app.rs:2204` and `app.rs:2750`. |

Additional security work:

- Bookmark imports, loads, merges, exports and rendered links share one absolute
  HTTP(S) policy. Unsafe schemes and credential-bearing authorities are rejected.
- Unknown privileged UI message fields reject the whole JSON message.
- Diagnostics contain event, tab ID, numeric status, reason and timestamp only;
  URLs, query strings, cookies, headers and page content are not accepted.
- Certificate validation remains unchanged. No `--ignore-certificate-errors`
  switch or certificate bypass was added.

## Root causes and fixes

### Session persistence

Before:

- `run_shutdown()` cleared every profile returned by `profiles()`.
- The persistent UI profile was included in Private cleanup.
- `SessionState` was saved in Private mode, including open and recently closed URLs.
- New Identity cleared both profiles.
- Linux cleared `WebContext::default()` rather than the active context.

After:

- Standard cookies, localStorage and IndexedDB survive multiple restarts.
- Private exit clears only the InPrivate profile and does not change
  `session.json`.
- Switching modes closes tabs and starts blank, preventing URL/history transfer.
- New Identity confirms and clears only the active mode.
- `keep_session` and `autoclear` remain inverse values, including migrated
  preference files.

### Navigation

Before:

- Navigation completion had no `NavigationId` guard.
- Any `OPERATION_CANCELED` triggered an automatic retry.
- Any other failure used `NavigateToString(error_html)`, adding a history entry.
- The error page had no Retry action.

After:

- `NavigationStarting` and `NavigationCompleted` exchange the WebView2
  navigation ID and stale completions return without mutating state.
- Cancellation and user Stop are not treated as network failures and are not
  retried.
- Genuine errors map to actionable text and are rendered in the failed history
  entry without a history-only document.
- The Retry button performs one explicit `location.replace`.

Evidence: the pre-fix E2E observed history `5/4`, no Retry and a required second
Back. The fixed test observes `4/4`, a working Retry, one Back and one Forward.
The separately reported real-world intermittent failure was not reproduced by
the 12-case controlled probe; the verified stale/history mechanisms are fixed,
but the exact original remote status remains unobserved.

### New-tab visibility and activation

Before:

- The active index changed before the new controller existed.
- The old controller remained visible.
- Closing a tab to the left of the active tab could change which tab was active.
- Window title and content were not updated on tab activation.

After:

- `active_id` is authoritative; indices are derived.
- Existing controllers are hidden before a foreground controller is created.
- Pending tabs show a native loading placeholder and tab spinner.
- Activation sets visibility, focus, zoom, title and UI state together.
- Crash-restored inactive tabs are lazy and create controllers only when selected.

The pre-fix stress probe reproduced stale visibility in 12/12 foreground
creation cycles. The final E2E verifies rapid create/switch/close, close-left and
exactly one visible controller.

### WebView2 lifecycle

- Controllers whose tab disappeared are closed as soon as creation completes.
- Renderer/frame process failures recreate a controller once; repeated crashes
  end in a manual recovery state instead of a loop.
- Late userscript registration callbacks are discarded against a generation ID.
- Completed download operations are removed from live COM storage.
- `WM_APP` messages defer recovery and cleanup waits outside WebView callbacks.
- State and session writes are coalesced to avoid repeated UI JSON and disk IO.

## UX and performance

Five-run median, same machine, one-tab release:

| Metric | Before | After | Change |
| --- | ---: | ---: | ---: |
| Startup | 515 ms | 465 ms | -50 ms / -9.7% |
| RSS after 10 s | 400,088 KB | 412,724 KB | +3.2%, within 10% budget |
| Idle CPU / 5 s | 78 ms | 78 ms | unchanged |
| Idle CPU, one core | 1.56% | 1.56% | unchanged |
| WebView2 process count | 8 | 8 | unchanged |

`scripts/measure.ps1` now records five-run medians and stops only explicitly
tracked child PIDs.

## Dependency and version review

- `serde` 1.0.229, `serde_core` and `serde_derive` moved to 1.0.230.
- Yanked `pin-project-lite` 0.2.17 moved to 0.2.19.
- `cargo audit` reports **0 vulnerabilities**.
- Remaining audit warnings:
  - `proc-macro-error` 1.0.4 is unmaintained through the Linux GTK/glib
    toolchain; no fixed package release is available.
  - `glib` 0.18.5 has RUSTSEC-2024-0429 for `VariantStrIter`; RustChrome does
    not use `VariantStrIter`. A GTK/glib major migration was not mixed into this
    Windows stability fix because it could not be verified on this host.
- `windows` 0.62.2 remains; newer 0.101 is a major API update with no current
  RustSec finding requiring it.
- Windows resource metadata now reports FileVersion `0.2.5.0` and
  ProductVersion `0.2.5`, and the build script asserts resource/Cargo agreement.

## Verification

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | passed |
| `cargo clippy -p rc-core -p rustchrome-win --all-targets` | passed |
| Core unit tests | 56 passed |
| Windows helper/unit tests | 11 passed |
| Session/profile E2E | all checks passed, including 3-restart persistence, Private preservation, scoped New Identity and lazy crash restore |
| Navigation/tab/lifecycle/security E2E | all checks passed, including Retry/history, 10 rapid create/close cycles, renderer crash, origin rejection and userscripts |
| Privacy probe | 18/18 checks passed |
| Smoke test | exit 0, `OK` result |
| Dynamic CRT check | passed, no dynamic CRT imports |
| Release build | passed |

Windows release:

- `target/release/rustchrome.exe`
- Version: `0.2.5.0`
- Size: 1,278,464 bytes
- Final release SHA-256:
  `735E906C7585663D87F48674941359712423590A372F4868E7564B915E78EEB0`

## Commits

1. `152776b` — isolated Standard/Private profiles and session metadata.
2. `9cb8d10` — navigation IDs, cancellation handling, Retry and history safety.
3. `3f38e0f` — active tab ID, immediate visibility and loading placeholder.
4. `f75d2bc` — bounded renderer recovery and lifecycle cleanup.
5. `0c3ac27` — privileged UI origin and bookmark URL validation.
6. `6527c1e` — userscript consent, domain scope and HTTPS-only Linux install.
7. `f6d3efd` — coalesced state/session writes, lazy restore, metadata and CI.
8. Plan commit: `e58e6db`.
9. Follow-up review fixes: keep Linux runtime WebContext mode frozen until
   restart, preserve the old default Windows Standard profile, and allow one
   recovery per completed navigation generation.

An isolated upgrade probe wrote cookies, localStorage and IndexedDB with the
base-commit `3e41afa` executable, terminated that process without its clean-up
path, then opened the same `%LOCALAPPDATA%` with the final executable. All three
stores survived (`true,true,true`).

## Remaining risks / explicitly unverified

- The Linux shell source was updated, but this Windows host could not run the
  GTK/WebKitGTK build. Linux CI is updated and remains the authoritative build
  for that shell.
- The GTK-only dependency advisories remain package warnings; no affected
  `VariantStrIter` use was found in this repository.
- A userscript remains arbitrary code inside its approved domain; the policy is
  not a sandbox.
- The exact remote status behind the original intermittent network complaint was
  not reproduced. The verified callback/history defects are fixed and covered,
  but a remote-site-specific incident should be considered unverified until
  captured with sanitized diagnostics.
- Linux session-mode changes intentionally take effect on the next launch;
  the active WebKit context is never changed underneath live tabs.

## Web popup, media permission and WebRTC compatibility follow-up

### Root causes

- `NewWindowRequested` was treated as a normal tab command: the opener request
  was marked handled and a newly created WebView independently navigated from
  the initial URI. That produced an unusable WindowProxy for
  `window.open("about:blank")` workflows and allowed the asynchronous popup
  navigation relationship to be lost.
- Site rules only affected the next `PermissionRequested` callback. WebView2's
  persisted Deny/Allow state remained unchanged, so changing a rule did not
  reliably change a later microphone or camera request.
- `enumerateDevices()` was globally replaced with an empty list and every
  non-Strict `RTCPeerConnection` was forced to relay-only ICE. The Windows
  environment also always passed a global non-proxied-UDP restriction. Those
  policies prevented ordinary local call negotiation even when a site had
  media permission.

### Verified implementation

- Popup creation now takes a WebView2 deferral, creates the destination
  controller in the opener's environment/profile, assigns it with
  `SetNewWindow`, and does not navigate the assigned target independently.
  Named reuse, redirects, nested popups, delayed `about:blank` navigation,
  opener/postMessage, `window.close` and target="_blank" are covered.
- Popup deferrals and queued requests are owned by the destination tab and
  completed exactly once on assignment, creation failure, cancellation or
  close. Rapid popup creation/close leaves no extra controller targets.
- Camera, microphone and other managed permissions use profile-aware
  `SetPermissionState`. Ask defers; Allow once avoids profile persistence;
  Always allow/block updates the profile; Reset returns it to Default.
  Standard and Private rules use separate scopes.
- The lock panel exposes connection identity and Camera, Microphone, Autoplay,
  Notifications and other managed permissions with Ask, Allow once, Always
  allow, Block and Reset controls. Screen capture follows the same user
  decision model.
- Per-origin privacy rules provide:
  - Compatibility: native device enumeration and standard ICE;
  - Balanced: hidden device enumeration and relay-only connection policy;
  - Strict: WebRTC constructor removal.
  These rules do not grant camera, microphone or screen permission.
- Tabs show camera, microphone, screen and audio activity. The observer exposes
  boolean state only, and the site panel Stop action ends captured tracks.
  Closing a tab attempts the same best-effort cleanup.

### Regression evidence

Final local verification on WebView2 `159.0.4402.72`:

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | passed |
| Clippy with `-D warnings` | passed |
| `rc-core` tests | 63 passed |
| Windows unit tests | 13 passed |
| Session/profile E2E | all checks passed |
| Navigation/tab/lifecycle/security E2E | all checks passed, including two independent renderer recoveries |
| Popup/permission/media/WebRTC E2E | all checks passed twice |
| Popup cases | usable WindowProxy, delayed about:blank, opener/postMessage, named reuse, redirect, nested popup, rapid close and target blank |
| Permission cases | Ask, once, Always, Block, Reset, restart persistence and Private isolation |
| Screen capture | controlled Ask/Block path; actual picker selection remains manual-only |
| WebRTC | 7 fake devices, connected local peers, live remote audio/video tracks and open data channel |
| Privacy profiles | Balanced exposes 0 devices; Strict removes RTCPeerConnection |
| Privacy probe | 18/18 passed, 0 failed |
| `cargo audit` | 0 vulnerabilities; 2 existing GTK dependency warnings |
| Smoke/static CRT/version | passed; no dynamic CRT; FileVersion 0.2.5.0 |

The five-run release median on the same Windows host changed from the previous
stability pass as follows:

| Metric | Before | After | Change |
| --- | ---: | ---: | ---: |
| Startup | 465 ms | 435 ms | -30 ms / -6.5% |
| RSS at 10 s | 412,724 KB | 405,668 KB | -1.7% |
| Process count | 8 | 8 | unchanged |
| Idle CPU / 5 s | 78 ms | 94 ms | +16 ms / +0.32 percentage points of one core |

The media observer intentionally polls at a low rate because ordinary content
cannot receive or use the privileged UI bridge. Startup and memory improved;
the idle-CPU increase is within the 10% RSS requirement but exceeds the old
CPU baseline and should remain visible in future measurements rather than
being described as an improvement.

Final executable:

- `target/release/rustchrome.exe`
- Version: `0.2.5.0`
- Size: 1,442,816 bytes
- SHA-256:
  `A425C0CDBBB8755510543F6274B6838188588D0039C4C69B05B28A8EE47F6800`

### Explicitly not verified

- Facebook Messenger, Google Meet, Discord Web and Microsoft Teams Web require
  authenticated/manual sessions; none is claimed as service-level verified.
- Public STUN/TURN infrastructure, enterprise firewall traversal and actual
  remote human calls were not tested.
- Audio output-device selection and service-specific screen picker behavior are
  WebView2/service dependent and were not asserted by the local suite.
- The Linux shell retains its WebKitGTK-specific permission and WebRTC
  limitations; this report's popup/media verification is Windows WebView2 only.
