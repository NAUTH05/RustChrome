# Windows upgrade review

The starting point was clean branch `feat/daily-usability-upgrade` at `9ce5145a736245efefffe99dd38532235e9bc331`. The release binary matched the usability report. Session and WebRTC changes from the earlier stability report are part of this baseline.

The previous [usability report](../BROWSER_USABILITY_REPORT.md) is historical. The [Windows guide](WINDOWS.md) explains how to use the new controls. This report covers the Windows build. The shared preference defaults are additive. Linux was not built or tested here.

## Reference decisions

Inspected [Madify source](https://github.com/madriztra/Madify-Source/tree/6ed25b139268ca6454a7b3d246092366fe0b895f) at `6ed25b139268ca6454a7b3d246092366fe0b895f` (MIT, copyright 2026 madriztra) and [Madify distribution](https://github.com/madriztra/Madify/tree/c0c33cb3f9d6da092f80226f305f8afe07510a68) at `c0c33cb3f9d6da092f80226f305f8afe07510a68`. The latter contains release notes, support documentation and images. It has no separate engine source or license file. RustChrome remains MIT. No Madify code, images or binaries were copied.

| Reference | RustChrome decision | Reason |
| --- | --- | --- |
| Native GDI+ interface and delayed engine in app, ui and shell | Keep WebView2 chrome and lazy inactive restore | Existing keyboard, accessibility, DPI and profile boundaries. A second UI toolkit has no measured benefit here. |
| Named groups, side tabs and pinning in app and ui | Adapt the interaction, retain stable tab IDs | Low overhead, no changes to WebRTC or tab lifetime. |
| Extension launcher, management and popup in ext | Adapt toolbar controls and permission review. Keep explicit declared page fallback | Profile7 lacks genuine browser-action dispatch and activeTab grants. |
| Store fetch, key hash, external archive unpacking in crx | Reject direct acquisition and replace trust checks | Matching a public key cannot establish archive integrity. No supported store integration was established. |
| Request filters in engine | Adapt typed interception and use host boundaries | Avoid modifying players, injecting cosmetic scripts or touching document navigation. |
| DNS presets in ui and Local State mutation in engine | Reject editing the live Chromium profile or passing experimental switches | Unstable private schema, unclear enforcement, risk to profile data. |
| Download operations in dl and defaults in store | Retain existing native pause, resume, safe filename policy and atomic persistence | Already handles these workflows and dangerous file types. |
| Reader, picture-in-picture, per-view zoom | Prefer user-initiated operations on the active page | No permanent script or timer. Page support varies. |
| Sleep, memory ceiling, animated wallpapers, runtime overrides and updater | Reject | Interruptions, idle overhead or an inappropriate trust boundary. |

## Layout and input

No screenshot came through with the text attachment. The old executable reproduced a measurable regression. At a 1,120 CSS pixel viewport, the address icon sat 3.5 px above the input center, the search input was 88 px left of center and the footer was 307 px left. The effect remained at different simulated pixel densities. A composing Enter also lost focus.

The toolbar and the New Tab page each have one HTML input in different WebViews. The Win32 host sets the bounds of these views. There is no second native edit control. The toolbar icon used an absolute 1 px top offset while padding, the default line box and minimum height determined the input height. The New Tab form was a 584 px block in a 760 px parent. Centering the parent’s text left the block itself aligned to the start. The fixed footer inherited its horizontal position inside that parent. A fixed-height, vertically centered body also made content difficult to reach in short windows.

The icon now uses the midpoint of the address field. Explicit line height, symmetric vertical spacing, selectable text and a shrinkable flex child preserve the input and caret. The form has automatic inline margins. The footer follows the content in normal flow and the body can grow. The logo and buttons adapt to narrow windows. Composition handling keeps Enter available to the IME. A ready message from the trusted UI requests the first state after its listener exists. This addresses the intermittently empty strip seen on launch. Bookmark overflow is measured in a scheduled layout pass when its container changes size. In Settings, a grid replaces a bookmark editor row which measured 519 px inside a 403 px panel. Recheck measured 403 px with both buttons reachable.

[Before](measurements/layout-before.png) and [after](measurements/layout-after.png) show the two WebView captures stacked at their native pixel sizes. Both were captured from disposable Standard sessions. The empty tab strip in the first capture is the intermittent initial state problem.

### Geometry evidence

- The test uses rendered bounding boxes, center offsets, hit testing and non-overlap. It exercised 480, 800 and 1,120 CSS px at device scale factors 1, 1.25, 1.5, 1.75 and 2. The final icon vertical error and rounded horizontal offsets were 0 px in these cases.
- The additional --window run moved the test window to each of three 1,920 × 1,080 displays. It checked resize, maximize and restore against actual Win32 DPI and the two WebView widths. All three screens were set to 96 DPI. This is native 100% coverage with emulation for 125% through 200%. Real mixed-DPI transitions remain unverified. No system scaling was changed.
- Both inputs accepted “Tiếng Việt – Hà Nội” via CDP. The test checked the caret and a synthetic composing Enter with a selection. Native Telex/VNI composition, candidates and clipboard round trips require separate manual checks. The test leaves the system clipboard untouched.

## Extension compatibility and security

The enable switch remains off by default. An environment restart is required. With extension support enabled, the trusted UI uses RustChromeUI. WebView2 Profile7 owns the Standard content installation. Private content, the host command channel and independently consented userscripts remain separate. There is no extension code in the UI. The presence of a WebView2 JavaScript object in content is not authorization. Posting a command from the action document could not create a tab.

| Path | Result and boundary |
| --- | --- |
| Local developer directory | MV3 only. Developer mode unlocks review for an unsigned folder. Contents are copied into a fresh managed directory. Changing the source cannot change the reviewed copy. A manifest key from a directory is rejected. |
| CRX3 | A bounded parser checks envelope lengths, signed data and every proof with ring. Supported algorithms are RSA PKCS#1 v1.5 with SHA-256 and P-256 ECDSA with SHA-256. The signed 16-byte ID must match the SHA-256 prefix of the developer’s DER public key. The manifest key is bound to that signer and the returned WebView2 ID must match. No trust in a store or publisher is inferred. |
| Archive and folder checks | 50 MiB package and total file bytes, 1,000 entries, 1 MiB envelope and central directory limits, 512 KiB manifest. Reject overlapping entries, ZIP64, archive comments, encrypted entries, links, junctions, reparse attributes, parent paths, Windows device names, alternate streams, ambiguous separators and duplicate file destinations. Managed writes use new files. |
| Compatibility checks | Name and version, supported permissions, optional access, content script targets, icons, worker, action, options and other declared resources are reviewed. Unrecognized permissions, wildcard resource filenames and unresolved localized names can reject otherwise valid Chrome packages. Validation is a supported subset. WebView2 makes the final compatibility decision. |
| Consent and rollback | A worker stages files. No native installation runs before approval. Cancellation and rejected input release the temporary directory. If native identity or catalog commit fails, the host asks WebView2 to remove the new installation and reports removal errors. This is compensating rollback. WebView2 and the file system have no shared transaction. Power loss during commit, simultaneous local file mutation and forced API failures were not tested. |
| Manager | The menu and puzzle button lead to the same settings section. The toolbar uses small local PNGs or initials. Pin order persists. Overflow entries remain in the puzzle menu. Reload cycles the managed copy. No source-directory watch or periodic update service runs. |
| Action and options | An enabled installed ID and its exact declared path are required. The fallback opens a regular content tab. Closing releases that tab’s controller. It cannot provide native browser-action invocation, an anchored Chrome popup, temporary activeTab grants or guaranteed Chrome-only APIs. |
| Acquisition and updates | No supported store acquisition path was established. Store URLs and mirrors are not used. The staged manifest drops update_url. A duplicate signed ID is rejected. WebView2 has no demonstrated atomic swap that preserves storage and can roll back. Update checks and in-place updates remain unavailable. Removing an extension can lose its data. |

The local translation fixture used a content script, extension messaging, a service worker, storage, a request to a loopback translation endpoint, an options page and a declared popup document. It worked alongside an approved userscript. The suite installed a generated RSA package and compared its real runtime ID, verified and canceled an ECDSA package, and rejected modified bytes, a signed wrong ID, a truncated envelope, a signed escaping entry, a junction and MV2. It also exercised approval, three close/reopen cycles, pin order, overflow, restart, Private isolation and removal. The production BiliTranslate package and its remote API were not tested.

## Protection, network and data

- Optional WebView2 document filters cover scripts, images, stylesheets and pings. With filtering off no matching request filters are registered. One compiled domain map handles host suffixes on label boundaries and per-resource bit masks. An allow match wins. Exact page hosts and their subdomains are skipped, as are selected authentication, CAPTCHA, payment and WebRTC providers. This is a hostname policy, not a public-suffix or ownership classifier. Sibling domains may require explicit exceptions.
- Top-level documents, media, XHR, fetch and worker-originated traffic are outside this filter. Blocking a third-party script can still affect a site. The site information panel provides a host exception and a session counter. No cosmetic engine, injected filtering script, player modification or universal video advertising claim is included.
- A manual download uses WinHTTP on a worker, fixed HTTPS host pgl.yoyo.org, normal certificate checks, no redirects, cookies, authentication or browser history. The provider sees the connecting IP. The 384 KiB cap, timeouts, HTTP 200, UTF-8 and 500–15,000 valid domain lines guard cache replacement. Validated data is synced and replaced in the same directory. Invalid responses leave the old cache and active rules intact. The optional list is downloaded directly by the user, never redistributed in the binary. The initial local rules work offline.
- The Windows DNS button opens network settings. Configure providers and custom encrypted templates there where supported. This WebView2 host cannot prove the resolver used for a request. DNS navigation failures give troubleshooting guidance. No changes were made to Chromium Local State, system DNS, certificate checks, sandboxing or site isolation. Per-site WebRTC Compatibility, Balanced and Strict retain their previous behavior.
- The preference file and per-record extension catalog use schema version 2 with defaults for earlier data. Original files are backed up as prefs.json.bak and extensions.json.bak before migration when present. A new blocking.json is version 1. The downloadable domain cache is filters-v1.txt. Standard site exceptions and opt-in origin zoom persist. Private exceptions and group names stay in memory. Reverting metadata requires closing RustChrome first, saving a copy of the current file and restoring the matching backup in the RustChrome data directory. Metadata backups do not restore removed WebView2 extension storage. No login store was migrated.

## Workflows and performance design

The tab context menu edits group membership and color. Collapsing hides inactive members visually. The vertical list reuses the strip and is opened from the header. It is a drawer, not a permanent sidebar. Dragging preserves active IDs and separate pinned ordering. Search, duplicate, recently closed, pinned restoration, media indicators, nested bookmarks, import/export, folder moves, custom search engines, shortcut bindings, startup modes, download controls and safe open/reveal behavior remain in use. The group metadata is session-only. Reader mode copies text into a reversible dialog on demand. Picture-in-picture uses a user gesture on an eligible video. The System palette follows the WebView color-scheme signal. Theme changes avoid reloading live sites.

The host shares one runtime query and preference load, avoids rewriting identical UI HTML, waits for UI readiness, coalesces state, skips closed tab-search results and fetches userscript manager entries on demand. Settings lists render only when visible. The media timer stops on internal-only windows. Background restore remains lazy. No live tab is suspended, unloaded or discarded by these features. No manual working-set trim or WebView2 process termination is used for measurements.

## Release measurements

The [raw samples](measurements/windows-workload.csv) compare 9ce5145 with the release build on Windows 11 build 26200, a Core i5-11400H with 12 logical processors and WebView2 159.0.4402.72. [The workload script](../scripts/windows_workload.mjs) alternated extension support off and on with no user extensions installed. Each mode had five complete launches per build. Each launch used a fresh Standard profile with setup complete and a local debugging port for the test. The script opened 1, 5 and 12 New Tab pages, then closed 11. It waited 4.5 seconds at the first stage and 1.5 seconds at later stages before sampling five seconds of CPU time across RustChrome and its child processes.

Median startup to the first successful navigation went from **614 to 631 ms** with extensions off and **688 to 583 ms** with them on. The CSV repeats each launch time across that launch’s four stages. The table shows baseline → release medians.

| Extensions | Tabs | RSS (KiB) | Private (KiB) | CPU (ms per 5 s) | Handles | Processes |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Off | 1 | 404,460 → 406,084 | 179,652 → 187,172 | 125 → 125 | 3,443 → 3,443 | 8 → 8 |
| Off | 5 | 635,904 → 630,000 | 313,856 → 310,468 | 47 → 63 | 4,687 → 4,681 | 12 → 12 |
| Off | 12 | 1,037,216 → 1,028,688 | 509,432 → 509,288 | 94 → 63 | 6,898 → 6,885 | 19 → 19 |
| Off | 12 → 1 | 452,804 → 457,188 | 241,812 → 250,680 | 94 → 109 | 3,652 → 3,650 | 8 → 8 |
| On | 1 | 415,928 → 410,844 | 188,276 → 187,184 | 4,516 → 172 | 3,637 → 3,632 | 8 → 8 |
| On | 5 | 646,176 → 641,760 | 318,956 → 319,092 | 63 → 47 | 4,879 → 4,868 | 12 → 12 |
| On | 12 | 1,046,756 → 1,035,912 | 511,344 → 520,604 | 63 → 16 | 7,091 → 7,070 | 19 → 19 |
| On | 12 → 1 | 463,284 → 459,940 | 243,308 → 243,960 | 156 → 78 | 3,850 → 3,861 | 8 → 8 |

No comparable median RSS or private memory measurement increased by more than 10%. With extensions off, one-tab idle CPU was unchanged and startup was 17 ms slower. With extensions on, one-tab baseline CPU ranged from 156 to 4,828 ms. That variability limits conclusions about the improvement. The workload used internal pages, so these numbers cannot predict the cost of running third-party extensions or playing media.

In a separate call test, three bursts of eight popup opens and closes returned to five page targets and eight processes each time. Baseline RSS grew from 438,004 to 516,400 KiB, private memory from 232,164 to 301,860 KiB and handles from 3,525 to 3,736. Release RSS grew from 430,212 to 499,312 KiB, private memory from 232,476 to 295,764 KiB and handles from 3,531 to 3,738. Resource use remained elevated after closing popups. A longer run is needed to determine whether it stabilizes.

## Verification and remaining gaps

The Windows release build is `target/release/rustchrome.exe`, version 0.2.5, 2,915,840 bytes. Its SHA-256 is `CD86FEA9B9811747C2E649093CCC52A428085EDD5EA3F9099464E77B8E798D0E`. These values describe the local build. The executable is excluded from source control.

- Formatting, Clippy and 99 Rust tests passed. The smoke test passed. The privacy probe passed 18 checks and skipped relay-only enforcement and storage on an opaque origin. The dependency audit reported existing warnings for glib (RUSTSEC-2024-0429) and proc-macro-error (RUSTSEC-2024-0370).
- Seven of eight Windows end-to-end suites passed on the final run. They covered sessions, bookmarks, navigation and recovery, calls and popups, extensions, geometry and preferences, and request filtering. A background Web Audio clock advanced during the test. The filter tests covered the offline cache, exceptions, allow rules, invalid settings and disabling protection. An earlier manual HTTPS refresh returned 3,580 domains.
- The download suite had passed on earlier runs. On final reruns the local server received the request but the download failed to start. A diagnostic run reproduced WebView2 status 9 on both the baseline and the release. The cause remains unresolved. Pause, resume, cancellation and persistence could not be reconfirmed on this build.
- The call fixture used simulated media and local ICE. Public page checks during development reached YouTube, Bilibili, Facebook, Messenger and Discord. Meet redirected to a Workspace landing page. Signed-in flows, remote calls, long-running playback and production extension compatibility remain unverified.
