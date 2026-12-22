# GitNexus Engineering Plan

> Task: Harden and stabilize RustChrome v0.2.5 across session isolation, navigation, tab lifecycle, security, performance and Windows release QA.
> Evidence verified at commit 3e41afae426fa08bba3f64792031ef1c7fd2a9de; GitNexus index refreshed this session with `gitnexus analyze --index-only --pdg .` (1.6.12, 5,122 nodes, 11,546 edges).
> Evidence provenance schema 2; global dirty digest b5de15127d444e9e9964ca6e1c1d9bdc42ed9e0388278b6fc6a72c31d2234861; cited-path manifest 19 sorted entries; exact generated plan path excluded.

## 1. Objective

[verified] Deliver incremental, test-gated fixes that preserve Standard login state, fully isolate Private state, make navigation/tab activation deterministic, harden the privileged UI and userscript boundaries, and produce a verified Windows release. Correctness and security precede performance tuning; no behavior is declared fixed without a reproducer and regression test.

## 2. Current Behaviour

- [verified] Standard/Private controllers are selected by `SetIsInPrivateModeEnabled`, but the recent shutdown fix collects both persistent and InPrivate profiles and clears every collected profile (`crates/rc-windows/src/app.rs:1948`, `:2431`). Private exit therefore deletes Standard data; the current E2E test incorrectly expects that deletion (`scripts/session_e2e.mjs:197`).
- [verified] Linux uses an ephemeral context only when private, but `clear_session_data` obtains `WebContext::default()` rather than `self.ctx` (`src/main.rs:835`, `:2653`). Private exit and New Identity can clear the unrelated Standard store and fail to clear the active ephemeral identity.
- [verified] Private URLs are persisted by `App::persist_session` and closed-tab handling without a mode guard on Windows, and by `persist_session` on Linux (`crates/rc-windows/src/app.rs:1086`, `:1516`; `src/main.rs:1708`). Session restore is also loaded without a mode guard on both shells.
- [verified] `App::on_nav_completed` recognizes only `OPERATION_CANCELED`, ignores navigation IDs, retries up to twice, and renders every other failure with `NavigateToString` (`crates/rc-windows/src/app.rs:963`). This mechanism cannot distinguish stale completion events and inserts an error document/navigation where the original history entry should remain.
- [verified] The local 12-case redirect/interruption probe did not reproduce the intermittent network symptom, so that report remains unverified. However, stale callbacks and error-page history pollution are source-verified root-cause candidates.
- [verified] Foreground `new_tab` updates the active index before asynchronous controller creation. The old controller remains visible until the user explicitly activates another tab; the 12/12 local stress probe reproduced the stale visible page (`crates/rc-windows/src/app.rs:349-446`).
- [verified] Closing a tab to the left of the active tab does not decrement the active index, while creation and callbacks also identify selection by index. Renderer failure only changes the title and leaves the failed controller (`crates/rc-windows/src/app.rs:1063-1117`).
- [verified] The privileged UI accepts all `WebMessageReceived` commands without `Source` validation and logs but never cancels external navigation (`crates/rc-windows/src/app.rs:273-315`). Ordinary webviews have messaging disabled, but the privileged view is the trust boundary.
- [verified] Every discovered userscript is injected into all frames on both shells without consent or domain scope (`crates/rc-core/src/store.rs:263`; `src/main.rs:2030`). Linux downloads scripts over an accepted `http...` URL and follows redirects.
- [verified] Windows bookmarks are rendered as links without shared URL validation; Linux alone has `safe_bookmark_href`. Import parsers reject only a narrow, case-sensitive set (`crates/rc-core/src/features.rs:54-121`, `crates/rc-windows/src/pages.rs:130`).
- [verified] Strict/restore settings are present in the Windows HTML but are not wired and `restore_session` is not in the state snapshot (`crates/rc-windows/assets/chrome.html:301-322`, `:440-470`).
- [verified] `app.rc` reports 0.1.0.0 while Cargo and the runtime report 0.2.5 (`crates/rc-windows/assets/app.rc:6-21`).

## 3. Relevant Architecture

- [verified] `rc-core` owns shared preferences, session JSON, bookmark parsing and userscript discovery. Both shells consume it (`crates/rc-core/src/store.rs`, `crates/rc-core/src/features.rs`, `crates/rc-core/src/lib.rs`).
- [verified] The Windows shell owns one `App` on the UI thread, a privileged chrome WebView, and one controller per tab. WebView2 callbacks capture tab IDs, then return through `with_app` (`crates/rc-windows/src/app.rs`).
- [verified] The chrome document is served from the virtual origin `https://rustchrome.internal/chrome.html`; `NavigateToString` is the fallback (`crates/rc-windows/src/chrome.rs:67-101`).
- [verified] WebView2 controller options already support explicit profile names and InPrivate mode; the current environment and user-data folder are shared (`crates/rc-windows/src/webview.rs:54-151`).
- [verified] Linux separately owns a WebKit `WebContext` per app, but its history/session cleanup is not scoped by mode (`src/main.rs`).
- [inferred] Keep the current multi-controller model. Correctness work should not replace WebView2/WebKit or add a framework.

## 4. GitNexus Findings

- [graph] `query navigation/cancellation/error/retry` identified the process `On_nav_completed -> retry_navigation`; source verified that this is the sole automatic retry path.
- [graph] `detect-changes scope:all` reports the existing session work changes 7 files, 36 symbols and 51 execution flows at critical risk.
- [graph] `impact App.new_tab direction:downstream depth:3` reports 7 direct dependencies and 44 depth-3 affected symbols across 41 processes. Direct callers to account for are boot, close-tab, keyboard, UI command, mode switch, New Identity and reopen-closed paths.
- [graph] `impact run_shutdown direction:upstream depth:3` resolves one caller: `dispatch`. Callback-driven `on_nav_completed` has no resolved callgraph caller; source inspection found the `NavigationCompleted` closure.
- [graph] Graph flow output was truncated (14 walks and 429 callees), and its security query was noisy. All load-bearing security claims are source-verified instead.
- [verified] Microsoft WebView2's current generated bindings expose `NavigationId`, `ProfileName`, `IsInPrivateModeEnabled`, process-failure kind/reason/exit code, and message `Source`; no dependency is needed to use them.

## 5. Statement-Level PDG Findings

- [graph] The `new_tab` PDG anchored at the active-index mutation reaches the owner block and 7 direct callback/caller symbols. Planning consequence: selection and visibility must change atomically in one stable-ID operation, and all direct callers must use it.
- [graph] The `run_shutdown` PDG bridge resolves only `dispatch -> run_shutdown`; the statement-level guard slice was sparse. Planning consequence: profile selection must be a pure, unit-testable decision before any COM call.
- [graph] PDG for `on_nav_completed` did not map useful blocks at the available line anchors, and the CLI lacks `pdg_query`/`explain`. No taint-safety claim is based on PDG absence.
- [inferred] Navigation correctness requires `NavigationStarting.NavigationId` and `NavigationCompleted.NavigationId` to be stored per tab; `operation canceled` is insufficient because the callback may belong to a superseded request.

## 6. Proposed Changes

### 6.1 Session/profile isolation

- [verified] In `crates/rc-windows/src/webview.rs`, `crates/rc-windows/src/app.rs`: introduce a `SessionProfile` argument and explicit stable Standard profile name. Keep Private controllers InPrivate and separate from the Standard profile.
- [verified] Replace `profiles()`/blanket `clear_profiles()` with scoped profile selection: shutdown clears only InPrivate profiles, explicit New Identity clears only the active mode's profile, and Standard exit clears nothing.
- [verified] Make `SessionState` persistence mode-aware. Private mode uses in-memory `SessionState` only; it never writes tabs, closed URLs or dirty state. A Standard `session.json` is not modified by a Private run.
- [verified] Mode switching requires confirmation, closes controllers, starts a blank tab, and does not transfer Private URLs/history into Standard metadata. Keep Standard storage intact.
- [verified] Linux `clear_session_data` must receive the active `WebContext`/data manager. Private exit uses the ephemeral manager; Standard close does not delete data and marks only Standard session metadata clean.
- [verified] New Identity confirmation names the scope. Standard Identity preserves bookmarks/settings/download files but clears only Standard web data. Private Identity clears only Private data and preserves Standard logins.

### 6.2 Navigation state and history

- [verified] Add a small pure navigation state object per `Tab` in `crates/rc-windows/src/app.rs`: desired URL, latest `NavigationId`, loading and error state.
- [verified] Capture the ID in `NavigationStarting` and `NavigationCompleted`; ignore callbacks whose ID is not current.
- [verified] Remove automatic retries on cancellation. `OPERATION_CANCELED` for a superseded/load interruption is not a failure; no loop retries it.
- [verified] Map genuine `COREWEBVIEW2_WEB_ERROR_STATUS` values to actionable messages. Preserve certificate validation and never ignore TLS errors.
- [verified] Replace `NavigateToString(error_html)` with in-place error rendering that does not add history. Add a functional user-initiated Retry which re-navigates with `location.replace`.
- [verified] Keep app-owned new-tab/privacy/setup navigation distinguishable from site navigation and never let their completions overwrite site state.

### 6.3 Tab activation and controller lifecycle

- [verified] Make `active_tab_id: Option<u64>` authoritative and derive the active index. Adjust close/reorder logic by ID, including closing a tab to the left of the active tab.
- [verified] On foreground creation and activation, immediately hide all existing controllers, invalidate the content area, and display a native loading placeholder until the selected controller is ready.
- [verified] In `on_controller`, close stale controllers whose tab ID no longer exists; otherwise set bounds, visibility and focus from `active_tab_id`.
- [verified] Support background tabs without changing selection. Restore Standard crash tabs in order, lazily create inactive controllers until selected, and recreate the saved active tab first.
- [verified] Parse `ProcessFailedEventArgs2`; recover renderer/frame failures once, continue on utility/GPU exits, and provide a manual Retry state after recovery fails. Browser-process exit follows a bounded recreate path, never a loop.
- [verified] Track script-registration generation so late script-ID callbacks cannot leak stale scripts. Remove completed download operations.

### 6.4 Privileged bridge and URL security

- [verified] In `App::on_chrome_ready`, return an explicit origin/mode from `chrome::load`; allow only that exact chrome bootstrap/fallback and cancel all other chrome navigation.
- [verified] Validate `WebMessageReceivedEventArgs::Source` and sender before parsing or dispatching a command. Disable messaging on unexpected committed sources.
- [verified] Keep `SetIsWebMessageEnabled(false)` for all ordinary webviews and add E2E attempts to navigate the chrome and call privileged commands from a content page.
- [verified] Move bookmark URL validation into `rc-core`: allow only absolute `http://`/`https://` URLs with a nonempty authority. Apply it to import, merge/load, export and Windows/Linux rendering.

### 6.5 Userscript consent and domain scope

- [verified] Add a small serialized userscript-policy model in `crates/rc-core/src/store.rs`: file, enabled, and one or more host rules. Files without an explicit enabled policy are disabled; no global wildcard.
- [verified] Add consent UI for the file/source and domains. Existing scripts migrate to disabled with a visible notice rather than silently acquiring new privileges.
- [verified] Inject a script only when the current document's host matches its policy. Scope every frame independently. Windows tracks stale script generations; Linux removes prior managed scripts before re-installing.
- [verified] Linux installation requires HTTPS and disallows redirects to non-HTTPS. Download, show the source and requested domains, then require explicit consent before enablement.

### 6.6 UX, performance and diagnostics

- [verified] Coalesce `push_state`/UI snapshots and session-disk writes onto the UI thread; avoid redirect-by-redirect disk writes. Keep rapid state changes deterministic.
- [verified] Wire strict/restore toggles, expose `restore_session`, and apply strict script changes immediately. Confirm session-mode changes in the UI.
- [verified] Add opt-in structured JSON-lines diagnostics (event code, tab ID, navigation ID, status/kind/reason, timing), rotating at a small limit. Never record URLs, query strings, cookies, headers or page text.
- [verified] Remove raw URL values from diagnostic smoke trace. Measure with the safe per-PID process-tree cleanup in `scripts/measure.ps1`.

### 6.7 Dependencies, metadata and reports

- [verified] Update compatible lock entries (`serde`, `pin-project-lite`) and test the GTK/WebKit direct dependency migration needed to remove the `glib 0.18.5` RUSTSEC-2024-0429 warning. Do not upgrade the Windows `windows` crate solely for freshness; no vulnerability currently requires it.
- [verified] Update `app.rc` to 0.2.5.0 and add a CI assertion against `CARGO_PKG_VERSION`.
- [verified] Update `SESSION_FIX_REPORT.md`, privacy/setup docs and release QA with verified before/after evidence and residual risks.

## 7. Implementation Sequence

1. **Re-anchor and characterize.** Preserve all current dirty work. Run current core/Windows tests, the 12/12 tab-visibility repro, the existing session E2E and 5-run performance medians. Correct the session E2E expectation so it first fails on Standard data loss.
2. **Extract pure state decisions.** Add testable profile-clear scope, active-tab close/select, navigation-ID and userscript-domain helpers. No production behavior changes yet. Commit only passing unit tests/helpers.
3. **Isolate profiles and session history.** Implement Windows scoped profiles, mode-aware session persistence, scoped New Identity/switch confirmation, and the Linux active-context cleanup. Run the expanded session E2E; stop if Standard data is not preserved.
4. **Make navigation deterministic.** Add IDs/generations, cancellation handling, status mapping and in-place retry page. Add local redirect, delayed/interrupted, failure, Retry, Back/Forward and reload tests.
5. **Make tab visibility deterministic.** Add stable `active_tab_id`, placeholder, hide-before-create, focus, close-left and background/lazy controller behavior. Run rapid create/switch/close E2E repeatedly.
6. **Harden lifecycle and diagnostics.** Add renderer recovery, script-generation cleanup, download-operation cleanup, controller-close accounting and sanitized diagnostics. Exercise renderer crash and target-count cleanup.
7. **Harden the trust boundaries.** Validate chrome origin/navigation, shared bookmark URL rules, userscript policies/HTTPS/download consent, and strict/restore wiring. Run the origin/userscript security E2E.
8. **Optimize and measure.** Add UI/session save coalescing and lazy background restore only after correctness tests pass. Compare 5-run medians to the baseline and reject regressions over 10% without evidence of benefit.
9. **Audit dependencies and version.** Update lock files/direct GTK dependencies only as verified, rerun `cargo audit`, and fix metadata/build assertion.
10. **Release and report.** Format, Clippy, unit tests, privacy probe, navigation/tab/session/security E2E, static CRT check, Windows release build, version/hash capture and final report. Refresh GitNexus index and run review.

## 8. Test Strategy

- [verified] Update `crates/rc-core/src/store.rs` tests for policy migration, synchronized settings and userscript domain/consent defaults.
- [verified] Update `crates/rc-core/src/features.rs` tests for mixed-case dangerous schemes, missing authorities, malformed imported bookmarks and mode-aware session behavior.
- [verified] Add pure Windows helper tests in `crates/rc-windows/src/app.rs` (or a new small `state.rs`) for stale navigation IDs, canceled/superseded events, active-ID close behavior, and profile-scope selection.
- [verified] Expand `scripts/session_e2e.mjs`:
  - Standard cookie/localStorage/IndexedDB survives at least 3 window/menu restarts.
  - Start Private after saving Standard: Private data is distinct and Private exit cannot delete Standard state.
  - Private does not change `session.json`; no Private URL appears in closed/reopen state after restart.
  - Standard/Private mode switch opens a blank tab and neither profile inherits the other history; Standard login remains available on returning.
  - New Identity affects only the active mode, with exact confirmation scope.
- [verified] Add/extend a Windows E2E with a controlled HTTP server:
  - 302/auth-like redirects, slow/interrupted navigation, rapid navigate/reload/Back/Forward, genuine connection/DNS failure, Retry, and unchanged history depth.
  - 50 repeated foreground/background creation, rapid switch/close, exactly one visible content WebView, and address/title/nav controls matching the active tab.
  - close before controller callback and assert no live orphan target/controller.
  - CDP `Page.crash`, bounded recovery, and no duplicate controller targets.
  - privileged chrome external navigation cancellation and message-source rejection; ordinary-page `chrome.webview` unavailable.
  - userscript disabled by default, explicit enable only on matching hosts, and HTTPS installer redirect rejection.
- [verified] Commands: `cargo fmt --all --check`; `cargo clippy -p rc-core -p rustchrome-win --all-targets`; `cargo test -p rc-core`; `cargo test -p rustchrome-win`; `cargo build --release -p rustchrome-win`; `node scripts\session_e2e.mjs`; `cargo audit`; `python scripts\privacy_check.py`.
- [assumed] Linux CI can compile/test the GTK dependency migration; local Windows work cannot prove it.

## 9. Risk and Impact Analysis

- [verified] Highest risk: profile cleanup. An incorrect scope silently deletes user logins; tests must write distinct Standard/Private markers and verify both survive/wipe in the intended direction.
- [verified] Highest concurrency risk: asynchronous `on_controller` and `on_nav_completed`. Stable IDs and bounded state transitions are mandatory; never trust numeric position across an awaited callback.
- [verified] Renderer/browser recovery can loop if repeated `ProcessFailed` events recreate controllers. Keep a one-shot per-tab recovery budget and preserve a manual terminal state.
- [verified] Userscript migration changes implicit behavior: previously present scripts will be disabled until consent. This is intentional to satisfy the security requirement and must be communicated prominently.
- [verified] Major GTK/glib upgrades are Linux-only and can be API-breaking. Keep this as a separate tested commit; do not mix with Windows lifecycle work.
- [verified] Coalesced state updates can starve the UI if a coalesce flag is not reset on every path. Put a single `flush_state` message and a unit/timeout E2E around it.
- [verified] `NavigateToString` fallback for chrome is a real startup requirement; origin checks must permit only the explicit fallback rather than broadly allowing empty/data URLs.
- [verified] Direct dependents: `new_tab` callers, `dispatch` shutdown, navigation event closures, profile cleanup, shared prefs, Linux menu/cleanup, bookmark pages/importers and userscript installers must all be covered.
- [verified] Performance baseline sample: startup 577 ms, 402,124 KB RSS after 10 s, 8 processes, 250 ms idle CPU over 5 s (5% one core). It is one sample and must be replaced by 5-run medians.

## 10. Files Expected to Change

| File | Symbols | Reason |
| ---- | ------- | ------ |
| `crates/rc-windows/src/app.rs` | App, Tab, navigation, cleanup, activation, recovery | Core correctness/lifecycle fixes |
| `crates/rc-windows/src/webview.rs` | controller options/environment | Named profiles and controller creation mode |
| `crates/rc-windows/src/chrome.rs` | load/message model | Expected privileged origin |
| `crates/rc-windows/src/pages.rs` | error/bookmark/userscript pages | Retry and safe rendering |
| `crates/rc-windows/src/privacy.rs` | settings/script helpers | Scope/host guards and security invariants |
| `crates/rc-windows/src/window.rs` | paint/placeholder | Visible loading state |
| `crates/rc-windows/assets/chrome.html` | controls/render/confirm | Activation, mode and policy UX |
| `crates/rc-windows/src/diagnostics.rs` (new) | sanitized logger | Structured local diagnostics |
| `crates/rc-core/src/store.rs` | Prefs, UserscriptPolicy | Settings/userscript consent |
| `crates/rc-core/src/features.rs` | SessionState/bookmarks | Mode-aware history and URL validation |
| `crates/rc-core/src/lib.rs` | URL normalization helpers | Cross-shell consistency |
| `src/main.rs` | GTK session/user scripts/cleanup | Linux parity and active-context security |
| `scripts/session_e2e.mjs` | end-to-end harness | Session/navigation/tab/security regressions |
| `scripts/measure.ps1` | measurement harness | Safe PID-scoped cleanup and medians |
| `.github/workflows/ci.yml` | Windows/Linux checks | Security E2E, audit, version/performance reporting |
| `Cargo.toml`, `Cargo.lock` | dependencies | Advisory/yanked-package remediation |
| `crates/rc-windows/assets/app.rc` | version resource | Match 0.2.5 |
| `SESSION_FIX_REPORT.md`, `docs/WINDOWS.md`, `docs/PRIVACY.md`, `docs/QA.md` | reports/docs | Verified final behavior and limits |

## 11. Reusable Implementation Context

```json
{
  "implementation_context": {
    "task_summary": "Incrementally harden profile isolation, navigation, tab/controller lifecycle, privileged UI security, userscripts, performance, tests and Windows release without replacing the architecture.",
    "acceptance_criteria": [
      "Standard cookies, localStorage and IndexedDB survive at least 3 restarts",
      "Private exit and New Identity never modify Standard data",
      "Private URLs/closed history are never persisted",
      "Session mode and clear-on-exit remain synchronized and switching is confirmed",
      "Foreground/background tab activation, visibility, title, URL and controls agree",
      "Stale navigation callbacks and cancellations do not generate false errors or corrupt history",
      "Genuine failures show a meaningful in-place error with a working Retry",
      "Privileged UI navigation/messages are origin-checked; content messaging stays disabled",
      "Bookmarks and userscripts are validated, consented and domain-scoped",
      "Renderer failures recover once or present a manual retry state",
      "Diagnostics omit URLs, credentials, cookies and page data",
      "Format, Clippy, tests, E2E, audit, privacy probe and static CRT/release checks pass",
      "Windows executable metadata is 0.2.5 and before/after performance is recorded"
    ],
    "evidence_provenance": {
  "schema_version": 2,
  "head_commit": "3e41afae426fa08bba3f64792031ef1c7fd2a9de",
  "generated_plan_path": "docs/plans/2026-12-22-gitnexus-plan-stability-security-ux.md",
  "global_dirty_digest": {
    "algorithm": "sha256",
    "canonicalization": "gitnexus-evidence-provenance-v2 NUL-framed UTF-8 records",
    "value": "b5de15127d444e9e9964ca6e1c1d9bdc42ed9e0388278b6fc6a72c31d2234861"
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
      "state": "unstaged",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:3b4de956d5202dd2d62ec2877689d3e1f952a094d582da74f5092e372f3c13d4",
      "index_digest": "sha256:3b4de956d5202dd2d62ec2877689d3e1f952a094d582da74f5092e372f3c13d4",
      "worktree_digest": "sha256:e53c63b62c12eb4254506647c517825f5b33bd562edce9d6dd13bf40a8f7d973",
      "untracked_digest": "absent"
    },
    {
      "path": "Cargo.lock",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:0a11f74098161c7de1d4295e1bb286e08e9fca60096da7ed9ede1f6fdf977c33",
      "index_digest": "sha256:0a11f74098161c7de1d4295e1bb286e08e9fca60096da7ed9ede1f6fdf977c33",
      "worktree_digest": "sha256:93e63413032a2c2ffb7bcd842906bbb8d2169d4123fcc823d37d7cc48ffd7430",
      "untracked_digest": "absent"
    },
    {
      "path": "Cargo.toml",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:e6912ff402016f085c1983745371ed5cf93d7f20efa25180169a8e44ec18435c",
      "index_digest": "sha256:e6912ff402016f085c1983745371ed5cf93d7f20efa25180169a8e44ec18435c",
      "worktree_digest": "sha256:edc5b42211527af26f764bfc518fc055e2820da57db5c0b704dc43557cdcc4ba",
      "untracked_digest": "absent"
    },
    {
      "path": "SESSION_FIX_REPORT.md",
      "object_kind": {
        "head": "absent",
        "index": "absent",
        "worktree": "absent",
        "untracked": "regular"
      },
      "state": "untracked",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "absent",
      "index_digest": "absent",
      "worktree_digest": "absent",
      "untracked_digest": "sha256:6453eefd9a94734c0fd3e038971f943f02acc06c3a9702cff1fc39017a76a857"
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
      "head_digest": "sha256:c49cce6fccb1dba01959cb01d205fd022c29a7841336e12f20dfbf8c463c0e42",
      "index_digest": "sha256:c49cce6fccb1dba01959cb01d205fd022c29a7841336e12f20dfbf8c463c0e42",
      "worktree_digest": "sha256:758541fd3c56068bda911574bec37a550d06d7f6345c7a34b3b3bcf5dcc46638",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-core/src/lib.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:8bffb4418c2babea14aa9662636484b3b74abb61142985be1ef1f4165868d34e",
      "index_digest": "sha256:8bffb4418c2babea14aa9662636484b3b74abb61142985be1ef1f4165868d34e",
      "worktree_digest": "sha256:968046d39e1203685eec429165917948070aaa273573d0be1c198603a6fdab1a",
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
      "state": "unstaged",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:8db4aa090c412a0fd417cf689c3f66d6a56da78213dd3b45ff28912c32245605",
      "index_digest": "sha256:8db4aa090c412a0fd417cf689c3f66d6a56da78213dd3b45ff28912c32245605",
      "worktree_digest": "sha256:d130d576f570b74f963097bb5b30ab4aae625a5bc629ae274303abd06f37107e",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/Cargo.toml",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:67e0a7bb94cc806fba5c04862ccba788f016f9521dd25f6025f2152d9142783c",
      "index_digest": "sha256:67e0a7bb94cc806fba5c04862ccba788f016f9521dd25f6025f2152d9142783c",
      "worktree_digest": "sha256:f15ffbf6e7edbf1e38be6a31ed03ffaea251f9aa957459c1003ef524ad237e7a",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/assets/app.rc",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:ad72e0c309ece6e320364214d780623c9cd6895cddf252acbe217f6fcf3d03ee",
      "index_digest": "sha256:ad72e0c309ece6e320364214d780623c9cd6895cddf252acbe217f6fcf3d03ee",
      "worktree_digest": "sha256:297b1e71fa35f2b3a437ad571c2f97d6cb9426a7e7a5bb9c02eaa18a15117642",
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
      "head_digest": "sha256:da2898ab403b6cc036ad6cd8b6b228b99a112f83b57660a3e1ae502347ab3809",
      "index_digest": "sha256:da2898ab403b6cc036ad6cd8b6b228b99a112f83b57660a3e1ae502347ab3809",
      "worktree_digest": "sha256:0126c0dd0078e77eee76aa630bc041073773a99d7a6030ff429b02205862e705",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/build.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:5b3ea3e17b8b5e675926815212dc06368930ae182102e8456792e0b62a3a5fb1",
      "index_digest": "sha256:5b3ea3e17b8b5e675926815212dc06368930ae182102e8456792e0b62a3a5fb1",
      "worktree_digest": "sha256:8b16ec96417180cf796a421721d5215e33b35fbeb83128330210774b67c2ec8c",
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
      "state": "unstaged",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:7a395a4147b7ac6a0ebfbd640c52685c5a72228be3c26c0e60025b2b9e1d4e26",
      "index_digest": "sha256:7a395a4147b7ac6a0ebfbd640c52685c5a72228be3c26c0e60025b2b9e1d4e26",
      "worktree_digest": "sha256:951106dd0542a30ab24e8d1f787a468b8762cc568afc3634a3c851966dafb0c5",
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
      "head_digest": "sha256:c26f0c5201cab70b29da6f41d1a00212785a644b6bcf95b618119d599219fe70",
      "index_digest": "sha256:c26f0c5201cab70b29da6f41d1a00212785a644b6bcf95b618119d599219fe70",
      "worktree_digest": "sha256:c832050cde31617d0c8eb05f96557f83a2015a52fb52e721f5a7790a5a7476d0",
      "untracked_digest": "absent"
    },
    {
      "path": "crates/rc-windows/src/pages.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:3f7a4f13a4fda611759b1072dadbcda148ae0e72f1045595fd6f93939e90533f",
      "index_digest": "sha256:3f7a4f13a4fda611759b1072dadbcda148ae0e72f1045595fd6f93939e90533f",
      "worktree_digest": "sha256:7804b1e8836e3508e0b4cc6c97f08cfc0fba7b100416d706d6048ff85368ea47",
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
      "head_digest": "sha256:9b3fc1a03026d25d01645f0c5eee29c3f69b1d495a7685b8b19b63ec835d26fb",
      "index_digest": "sha256:9b3fc1a03026d25d01645f0c5eee29c3f69b1d495a7685b8b19b63ec835d26fb",
      "worktree_digest": "sha256:1f4c7f76f067f3ca2ec74ea12462609c793623e4a376dd5ce5dbef227693e126",
      "untracked_digest": "absent"
    },
    {
      "path": "scripts/measure.ps1",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "clean",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:94cab5e7c9a47dc8191476164206aa98e10447f60df51558c84d6649a928c605",
      "index_digest": "sha256:94cab5e7c9a47dc8191476164206aa98e10447f60df51558c84d6649a928c605",
      "worktree_digest": "sha256:ee090a883d2dfff5afe717a4731ee053b122ef217cacfba6fc7ec5bc47d1d896",
      "untracked_digest": "absent"
    },
    {
      "path": "scripts/session_e2e.mjs",
      "object_kind": {
        "head": "absent",
        "index": "absent",
        "worktree": "absent",
        "untracked": "regular"
      },
      "state": "untracked",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "absent",
      "index_digest": "absent",
      "worktree_digest": "absent",
      "untracked_digest": "sha256:1a24d46e38bedbed715caa43c54bebdf33e716c53b075326fea6669b366ff9dd"
    },
    {
      "path": "src/main.rs",
      "object_kind": {
        "head": "regular",
        "index": "regular",
        "worktree": "regular",
        "untracked": "absent"
      },
      "state": "unstaged",
      "rename_from": null,
      "rename_to": null,
      "head_digest": "sha256:f22438165545176d6127fe4b09a885dc2478dd14161234d1c84639e91ed5d122",
      "index_digest": "sha256:f22438165545176d6127fe4b09a885dc2478dd14161234d1c84639e91ed5d122",
      "worktree_digest": "sha256:fb31b68b3a5206460193692b22210e2e8dc37b0d3a4a9df09758bed100e35236",
      "untracked_digest": "absent"
    }
  ]
},
    "primary_symbols": [
      {"symbol":"App::new_tab","file":"crates/rc-windows/src/app.rs","lines":"349-381","role":"asynchronous tab creation and active selection"},
      {"symbol":"App::on_controller","file":"crates/rc-windows/src/app.rs","lines":"383-446","role":"controller readiness and visibility"},
      {"symbol":"App::on_nav_completed","file":"crates/rc-windows/src/app.rs","lines":"963-1061","role":"navigation result, retry and error-page state"},
      {"symbol":"App::on_chrome_ready","file":"crates/rc-windows/src/app.rs","lines":"258-325","role":"privileged chrome message/navigation trust boundary"},
      {"symbol":"run_shutdown","file":"crates/rc-windows/src/app.rs","lines":"2431-2465","role":"profile cleanup and process termination"}
    ],
    "related_symbols": [
      {"symbol":"App::activate","relationship":"CALLS SetIsVisible and push_state","relevance":"active selection after readiness"},
      {"symbol":"App::profiles","relationship":"USED_BY shutdown/New Identity","relevance":"current over-broad scope"},
      {"symbol":"Prefs::set_json","relationship":"SYNCHRONIZES keep_session/autoclear","relevance":"session setting contract"},
      {"symbol":"SessionState","relationship":"WRITTEN_BY both shells","relevance":"Private history leakage"},
      {"symbol":"load_userscripts","relationship":"USED_BY Windows reinstall","relevance":"unscoped injection"},
      {"symbol":"clear_session_data","relationship":"CALLED_BY Linux exit/New Identity","relevance":"wrong WebContext"},
      {"symbol":"parse_netscape_html/parse_chrome_json","relationship":"IMPORTS bookmarks","relevance":"unsafe URL schemes"},
      {"symbol":"chrome::load","relationship":"CREATES trusted UI origin","relevance":"expected origin constant"}
    ],
    "execution_path": [
      "UI command -> on_ui_message -> new_tab/activate/close",
      "new_tab -> create_controller async -> on_controller -> relayout/push_state",
      "Navigate -> NavigationStarting -> NavigationCompleted -> state/error/retry",
      "WM_CLOSE -> dispatch -> run_shutdown -> scoped clear -> save session -> Close controllers -> DestroyWindow",
      "Chrome webview -> WebMessageReceived -> on_ui_message privileged command",
      "GTK delete/New Identity -> clear_session_data(current/default context) -> callback"
    ],
    "pdg_constraints": [
      {"description":"Selection mutation controls on_controller visibility and all new_tab callers.","affected_statements":["crates/rc-windows/src/app.rs:366","crates/rc-windows/src/app.rs:415"],"implementation_consequence":"Use stable active tab ID and apply it atomically before and after async creation."},
      {"description":"run_shutdown is owned by dispatch and pumps asynchronous COM callbacks.","affected_statements":["crates/rc-windows/src/app.rs:2431","crates/rc-windows/src/app.rs:2380"],"implementation_consequence":"Keep blocking/waiting outside WebView2 handlers and select profiles through a pure guard."},
      {"description":"Navigation completion must be keyed to the navigation whose ID began under the latest requested generation.","affected_statements":["crates/rc-windows/src/app.rs:487","crates/rc-windows/src/app.rs:507","crates/rc-windows/src/app.rs:963"],"implementation_consequence":"Reject stale IDs before mutating loading, wants or error state."}
    ],
    "architectural_patterns": [
      {"pattern":"UI-thread callback re-entry","example_location":"crates/rc-windows/src/app.rs:with_app","usage_guidance":"Keep COM use on the UI thread; defer waits by posted WM_APP messages."},
      {"pattern":"Typed shared stores","example_location":"crates/rc-core/src/store.rs:Prefs","usage_guidance":"Extend serde-default typed models; preserve unknown-file repair behavior."},
      {"pattern":"Shared core for URL/security policy","example_location":"crates/rc-core/src/features.rs","usage_guidance":"Validate once and call from both shells."},
      {"pattern":"No production dependency expansion","example_location":"Cargo.toml","usage_guidance":"Use existing serde/windows/WebView2/WebKit and std; avoid a web or logging framework."}
    ],
    "files_to_modify": [
      {"file":"crates/rc-windows/src/app.rs","symbols":["App","Tab","shutdown","New Identity","navigation events"],"intended_change":"stable IDs, scoped profiles, navigation state and recovery"},
      {"file":"crates/rc-windows/src/webview.rs","symbols":["create_controller"],"intended_change":"explicit profile options"},
      {"file":"crates/rc-core/src/store.rs","symbols":["Prefs","UserscriptPolicy"],"intended_change":"mode invariants and consent policy"},
      {"file":"crates/rc-core/src/features.rs","symbols":["SessionState","bookmark parsing"],"intended_change":"mode-aware persistence and safe URLs"},
      {"file":"src/main.rs","symbols":["clear_session_data","persist_session","userscripts","New Identity"],"intended_change":"Linux profile/security parity"}
    ],
    "tests": [
      {"file":"crates/rc-core/src/store.rs","scenarios":["legacy contradictory prefs -> synchronized","userscript with no consent -> disabled","domain policy matches exact/subdomain only"]},
      {"file":"crates/rc-core/src/features.rs","scenarios":["unsafe bookmark schemes/authorities -> rejected","Private session -> no disk save","closed list cap and standard recovery unchanged"]},
      {"file":"crates/rc-windows/src/app.rs","scenarios":["stale NavigationId ignored","cancel does not error/retry","close-left preserves active ID","profile scope excludes Standard on Private exit"]},
      {"file":"scripts/session_e2e.mjs","scenarios":["three Standard restarts","Private cannot erase Standard","mode switch isolation","scoped New Identity","Private session metadata unchanged"]},
      {"file":"scripts/windows_browser_e2e.mjs","scenarios":["redirect/interruption/network failure/retry/history","rapid tab create/switch/close/visibility","renderer crash recovery/cleanup","chrome origin and userscript scope"]}
    ],
    "verification_commands": [
      "cargo +stable-x86_64-pc-windows-msvc fmt --all --check",
      "cargo +stable-x86_64-pc-windows-msvc clippy -p rc-core -p rustchrome-win --all-targets",
      "cargo +stable-x86_64-pc-windows-msvc test -p rc-core",
      "cargo +stable-x86_64-pc-windows-msvc test -p rustchrome-win",
      "cargo +stable-x86_64-pc-windows-msvc build --release -p rustchrome-win",
      "node scripts\\session_e2e.mjs target\\release\\rustchrome.exe",
      "node scripts\\windows_browser_e2e.mjs target\\release\\rustchrome.exe",
      "cargo audit",
      "python scripts\\privacy_check.py probe1.json probe2.json"
    ],
    "risks": [
      "An over-broad ClearBrowsingDataAll call deletes user logins",
      "WebView2 callbacks can be stale across rapid navigation/controller creation",
      "Error HTML can alter history if implemented as navigation",
      "Renderer recovery may loop after repeated process failures",
      "Existing userscripts become disabled until consent; migration messaging is required",
      "GTK/glib upgrade may require Linux-only API adjustment and CI verification",
      "State coalescing can hide transient UI transitions if not tested"
    ],
    "assumptions": [
      "Check the installed WebView2 E2E runtime supports named profiles and all ICoreWebView2ProcessFailedEventArgs2 fields before relying on them.",
      "Check Linux CI for GTK 0.19/webkit2gtk 3.1 compatibility; the local Windows host cannot build the Linux shell.",
      "Confirm the in-place error renderer leaves history length unchanged under the installed WebView2 runtime.",
      "Re-baseline performance with 5 runs before comparing optimization."
    ],
    "open_questions": [
      "What exact real-world WebView2 status value produced the intermittent user report; the controlled probe has not reproduced it.",
      "Can any existing userscript metadata provide safe domain hints, or must all legacy scripts be explicitly reconfigured?",
      "Is the GTK migration patch-only and compile-clean, or should a residual advisory remain documented after a tested migration attempt?"
    ],
    "avoid": [
      "Do not clear the Standard profile during Private shutdown or Private New Identity",
      "Do not auto-retry cancellation, use infinite retries, ignore certificate errors, or weaken permission/tracking settings",
      "Do not log full URLs, headers, cookies, credentials or page text",
      "Do not add production dependencies solely for logging, policy or test harnesses",
      "Do not treat callback absence in the graph as proof of dead code",
      "Do not mix the GTK dependency migration into Windows state-machine commits"
    ]
  }
}
```

## 12. Assumptions and Open Questions

- [assumed] The installed WebView2 runtime supports the documented named-profile and process-failure APIs. Verify in the first E2E profile test.
- [assumed] Existing userscripts have no trustworthy consent/domain metadata, so secure migration must disable and require re-consent.
- [assumed] Linux dependency migration compiles in Linux CI; the local host can verify only Windows.
- [assumed] A 5-run median is sufficiently stable to compare startup/RAM/idle CPU on the same machine.
- [assumed] The reported intermittent network failure is probably callback interruption/error-history interaction, but it is not reproduced and must not be reported as resolved until the new controlled test captures it.
- [inferred] Performance changes are secondary; stopping a regression is acceptable if correctness/security requires additional small state.

## 13. Definition of Done

- Standard session cookie/localStorage/IndexedDB data survives three restarts and Private exit/New Identity.
- Private state never modifies Standard session/profile data; `session.json` is unchanged by Private runs.
- Windows and Linux mode/clear setting values are synchronized; mode/New Identity confirmations state exact scope.
- Every stale navigation callback is rejected by ID; cancellations do not show errors; redirects, Back, Forward, Reload and Retry pass controlled E2E.
- A genuine failure shows status-specific text and an in-place working Retry; no extra history entry is introduced.
- Rapid tab E2E produces exactly one visible content controller, correct active tab/title/URL/nav controls, no stale target/controller and no index-shift regression.
- Renderer crash E2E recovers once or ends in a manual Retry state without loops.
- Privileged chrome rejects external navigation and untrusted-origin messages; ordinary pages cannot invoke bridge commands.
- Imported/manual bookmarks reject unsafe schemes; userscripts are off by default, consented, HTTPS-installed and domain-restricted.
- Diagnostics pass a test proving they contain no URL/query/cookie/header/page data.
- RustSec audit has no vulnerability; remaining advisory/yanked state, if any, is either removed or explicitly documented as a verified platform residual with no affected code path.
- `cargo fmt`, Clippy, all unit tests, privacy probe, session/browser E2E, static CRT check and release build pass.
- `rustchrome.exe` reports version 0.2.5, has a recorded SHA-256/size, and before/after performance medians are in the final report.
