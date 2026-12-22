# Quality assurance

What RustChrome is tested against, what the numbers are, and what is known to be
broken. Everything below comes from a GitHub Actions run on a real operating
system — ubuntu-22.04 and windows-2022 — not from a developer machine.

Two workflows:

* `.github/workflows/ci.yml` — build, package, functional smoke test, privacy
  probe on both platforms.
* `.github/workflows/qa.yml` — the gates and the measurements: `cargo fmt
  --check`, `cargo clippy -- -D warnings`, `cargo test`, release build, `cargo
  audit`, a memory/idle-CPU/startup measurement, and a real-website
  compatibility run.

Nothing is skipped to obtain a green run. When a gate fails, the failure is
reported and the code is fixed.

## What is actually exercised

| Area | How | Platform |
|---|---|---|
| Clean compilation | `cargo build --release` with no warnings (`-D warnings` via clippy) | both |
| Formatting | `cargo fmt --all -- --check` | both |
| Unit tests | `cargo test` — core logic only | both |
| Dependency advisories | `cargo audit` against the RustSec database | both |
| Startup | the browser logs `startup_ms` itself, first finished load | both |
| Memory | summed RSS/working set of the whole process tree | both |
| Idle CPU | two samples five seconds apart, no interaction | both |
| Navigation, multi-tab, shutdown | smoke test: launch, create tab, navigate, verify status 0, exit 0 | both |
| Real websites | `RUSTCHROME_COMPAT` loads example.com, Wikipedia, Hacker News and rust-lang.org, records status and title — 4/4 loaded, correct titles | Windows only |
| Anti-fingerprinting | privacy probe, two fresh sessions, 18 invariants | both |
| Session cleanup | probe asserts storage is empty in a fresh session | both |
| Session/profile persistence | cookies, localStorage and IndexedDB across restart, mode switch and scoped New Identity | Windows |
| Popup calls and window ownership | about:blank popup, delayed navigation, opener/postMessage, named reuse, redirect/nested popup and rapid close | Windows |
| Permission synchronization | Ask/once/Always/Block/Reset, restart persistence and Standard/Private isolation | Windows |
| WebRTC | fake devices, local ICE, connected peers, live remote audio/video, data channel, media Stop and policy profiles | Windows |
| Bookmarks | 80-item overflow, folders, migration backup, resize/DPI, keyboard, favicon cache and management | Windows |
| Startup/pins | four startup modes, active restore, lazy controllers, Standard pin restore and Private pin exclusion | Windows |
| Tab controls | context menu, duplicate, pinned close protection, mute isolation and custom shortcuts | Windows |
| MV3 extensions | local folder review, CRX3 signatures, translation fixture, storage, options, toolbar and UI isolation | Windows |
| Downloads | custom folder, pause/resume/cancel, speed/ETA/reason, search/open/reveal and restart history | Windows |

## Measurements

Run 42908753713, both jobs green. Four-core runners, software rendering, no GPU,
default start page.

| | Linux (ubuntu-22.04) | Windows (windows-2022) |
|---|---|---|
| Processes in the tree | 3 | 8 |
| Memory, whole tree | 474 MB | 306–313 MB |
| Memory, 5 s apart | unchanged | +7 MB |
| Idle CPU, 5 s window | ~0.4 % of one core | ~1.9 % of one core |
| Startup (first load finished) | 1.9 s | 7.8 s |
| Executable size | see CI artifact | 1.13 MB |

Read those honestly:

* **Summed resident memory overcounts.** Shared libraries and shared heap are
  counted once per process, so the true unique cost is lower than the total.
  Proportional set size would be the right metric and neither platform's shell
  makes it easy to get, so the number above is an upper bound on a sum, not a
  precise footprint.
* **The Linux figure is dominated by a fresh `google.com`.** A blank window
  measures much lower; the number here is "browser plus one real page".
* **Windows startup is 7.8 s on this hardware.** Almost all of it is WebView2
  runtime initialisation on a cold CI VM with no profile — the same build starts
  noticeably faster on a warm machine. It is not a good number, and it is the
  number we have.
* Both figures are software-rendered. Hardware compositing is untested.

## What is not covered

* **GUI automation is Windows-focused.** The WebView2 E2E suites exercise the
  trusted HTML UI and browser content through CDP. The GTK shell still has no
  equivalent full GUI interaction suite.
* **No GTK shell tests.** `src/main.rs` has zero unit tests — the browser logic
  that lives there (tab bookmarks, zoom bookmarks, dialogs) is only covered by
  compilation.
* **Website compatibility runs on Windows only.** The Linux job has no
  equivalent mode yet.
* **No accessibility testing.** Linux CI logs an AT-SPI warning because no
  accessibility bus exists on the runner; that is the extent of what is known
  about a11y.
* **No certificate tests.** Certificate validation is the engine's; there is no
  code path that weakens it, but nothing verifies that either.
* **No long-running soak test.** Memory is sampled for ten seconds, not hours.
* **No authenticated service matrix.** Messenger, Meet, Discord Web and Teams
  Web cannot be verified by the controlled local suites because they require
  user accounts and real calling infrastructure.
* **No public TURN verification.** Local ICE proves normal peer APIs and live
  media tracks, not enterprise firewall traversal or a particular TURN service.
* **No authenticated extension/service matrix.** The MV3 fixture verifies the
  supported WebView2 extension surface, not BiliTranslate or Web Store packages.
* **No native extension action-popup API.** RustChrome can pin an exact
  options/action page launcher, but does not claim popup-event compatibility.
* **No automatic tab suspension.** Safe unsaved-document detection and supported
  background lifecycle control are not reliable enough to suspend pages.
* **No GPU paths.** CI runs software rendering, so hardware compositing,
  hardware video decode and GPU WebGL behaviour are untested.

## Known bugs and unsupported features

Reported honestly. Nothing here is a roadmap promise.

### Bugs

1. **Linux ignores per-site permission rules.** The rules are stored and the
   Windows shell enforces them; the GTK shell still denies every permission
   request unconditionally.
2. **Linux has no settings UI for site rules, and only a partial one for session
   mode.** The "Clear data on exit" menu item selects the session mode, which
   takes full effect at the next launch. Site-rule preferences are read but have
   no control.
3. **Recently-closed depth differs.** 20 entries in the shared core, 10 in the
   GTK shell's own list.
4. **Linux downloads have no manager.** A completion dialog only: no list, no
   cancel, no progress, no resume.
5. **Userscript consent is local policy, not a sandbox.** A script enabled for
   a domain still has that page's privileges; the domain scope limits when it
   runs, not what it can do after consent.
6. **No "restore session?" prompt.** Crash recovery is silent: if the last run
   ended badly and restore is enabled, the tabs come back without asking.
7. **Private Session on Windows is an isolated InPrivate profile, not the
   Linux-style ephemeral context.** Private data is cleared on exit, while
   the separate Standard profile is never touched by Private cleanup.
8. **Linux bookmarks remain flat in the GTK UI.** The shared store and Windows
   UI support folders; Linux still consumes the backward-compatible flat view.

### 0.2.5 runs

CI: https://github.com/RustChrome/RustChrome/actions/runs/50513594212 (Linux + Windows, pass)
QA: https://github.com/RustChrome/RustChrome/actions/runs/50513594214 (Linux + Windows, pass)

### Fixes in 0.2.5 (development)

- **#16 (Linux):** the system title bar and its window controls are unchanged;
  a dedicated toolbar **New tab** button and a clear tab-strip **+** ensure new
  tabs are always reachable. The setup page was redesigned.
- **#18 (Windows):** setup sets the Start Menu shortcut's working directory to a
  path that always exists, so deleting the app folder no longer makes Explorer
  open. `scripts/uninstall-windows.ps1` removes the shortcut and install folder.

- **PR #17 (security):** bookmark titles/URLs are HTML-escaped on the internal
  bookmarks page and only HTTP(S) links are clickable; `javascript:` and other
  schemes render as inert text. Regression tests added.
- New-user setup scripts and landing page added (`scripts/setup-*.{sh,ps1}`,
  `site/index.html`, `docs/SETUP.md`).

### Fixes prepared for 0.2.4 (local, not published)

- **#11 (enhancement):** Added GronnFalk as a built-in search engine preset in `rc-core` (shared by Windows shell); the Linux shell now reads `prefs.engine`, gets a **Search engine** menu, and builds its new-tab form from the active engine template.
- **#12 (bug, Linux):** Ignore WebKit "Frame load interrupted" load failures to avoid false error pages when navigation is superseded/downloaded.
- **#13 (bug, Windows):** Removed literal `</style>` text from `chrome.html` comment and made theme injection use a concatenated closing tag to avoid layout breakage/parsing issues.
- **Verification (local):** `cargo fmt --check` passed; `cargo clippy --all-targets -- -D warnings` passed; `cargo test -p rc-core` passed (47 tests); shell tests passed (8, interactive GTK harness run with a display); Linux release build passed; privacy probe passed 18/18 checks. Windows build/tests are expected to be green in CI (see CI for authoritative cross-platform results).

### Unsupported, by design or by absence

* No GPU/hardware acceleration verification — untested, may be used or not
  depending on the engine.
* Linux has userscripts only. Windows supports opt-in local MV3 folders and verified CRX3 packages. Store acquisition and native browser-action popup dispatch remain unavailable.
* No password manager, no autofill, no sync, no accounts, no telemetry.
* Windows has optional document resource filtering and session counters. It does not cover worker traffic, cosmetic filtering or video ads. See the [Windows upgrade report](WINDOWS-UPGRADE.md) for the test matrix and workload procedure.
* No Tor integration and no claim of anonymity. IP address is untouched.
* No macOS or Android target.
* No PDF viewer beyond what the engine renders inline.
* Linux packaging is a tarball; no `.deb`, `.rpm`, Flatpak or AppImage is
  produced by CI.
