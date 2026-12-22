# Privacy and security in RustChrome

This document describes what the two shells actually do, and how it was measured.
It is deliberately conservative: it lists the gaps next to the wins.

RustChrome is **not** an anonymity tool and not a Tor Browser. It is a small
browser with a privacy-first configuration, a scripted hardening layer, and a
test harness that measures what a page can see.

## What was reviewed

| Area | Linux (WebKitGTK 4.1) | Windows (WebView2) |
|---|---|---|
| User agent | engine default, never overridden | Chrome-like UA built from the installed runtime, `Edg/` removed, **UA client hints disabled** |
| Canvas | per-session seeded noise | same shared script |
| WebGL | live, vendor/renderer coerced; denied in Strict | same |
| Screen size | reported as-is (see "contradictions") | same |
| hardwareConcurrency / deviceMemory | pinned to 8 / 8 | same |
| Language | script `en-US,en` + `webkit_web_context_set_preferred_languages` | script + `--accept-lang=en-US,en` |
| Time zone | UTC in `getTimezoneOffset`, `Intl`, `Date#toString` | same |
| WebRTC | live, relay-only requested from script; removed in Strict | scoped site profile: Compatibility uses native ICE, Balanced uses relay-only and hides devices, Strict removes WebRTC |
| Media devices | `enumerateDevices()` emptied, all permissions denied | deny by default; Compatibility reveals ordinary device enumeration only for the explicitly selected origin |
| Permissions | every request denied | deny/ask by default with persistent, profile-scoped per-origin rules and a site permission panel |
| Cookies / third-party storage | `NoThirdParty` accept policy + ITP enabled | tracking prevention: strict |
| DNS prefetch | `enable-dns-prefetching(false)` | `--dns-prefetch-disable` |
| Hyperlink auditing (`ping`) | `enable-hyperlink-auditing(false)` | `--no-pings` |
| Session cleanup | **ephemeral WebKit context**: nothing is written to disk at all | Private Session: only the InPrivate profile is cleared on exit. Standard Session: data is kept |
| Local storage / IndexedDB / service workers | in memory only (ephemeral) | Private Session: in the in-private profile, cleared on exit |
| Cache | memory only | Private Session: isolated profile cache, cleared on exit |
| Tracking behaviour | ITP; no per-request counts available | Microsoft's tracking-prevention list; no counts available |
| New identity | clears only the active session, closes every tab, **rotates the canvas seed** | same |
| Native extensions | not available; userscripts are separately consented | opt-in; MV3 only in Standard content profile, with a separate privileged UI profile |
| Automatic tab suspension | none | none; uncertain activity or unsaved state never triggers forced suspension |

### Deliberate design decisions

* **No user-agent lie.** The GTK build used to present a Firefox UA while running
  WebKit. That is a stronger fingerprint than a common one, so both shells now
  report an engine-consistent UA. On Windows the UA is rebuilt from the installed
  runtime version and client hints are disabled, so the header, the hints and the
  script cannot disagree.
* **No pinned screen size.** Pinning `screen` to 1280×800 while the real window
  can be resized or maximised produces a detectable contradiction
  (`outerWidth > screen.width`). Real values are reported and the test asserts
  that the client area still fits on screen.
* **Canvas noise is seeded per session, not fixed.** A fixed noise pattern is a
  stable cross-session identifier — worse than no noise. The seed is drawn at
  startup and on New Identity, so repeated reads inside a session are identical
  (sites keep working) and a new session hashes differently.
* **WebRTC weakening is scoped to an explicitly selected origin.** On Windows,
  Balanced remains the compatibility/privacy default. A site must be changed to
  Compatibility before native device enumeration and standard ICE are exposed.
  Strict removes the WebRTC APIs. Camera, microphone and screen access still
  require an Ask/Allow decision; a privacy profile never implies permission.
* **The media activity UI reports only booleans.** It records whether audio,
  video or screen tracks are live for a tab. It does not store device names,
  tracks, call identifiers, URLs, cookies or media payloads.
* **Extensions are explicit trust.** They are disabled by default. Enabling them
  requires a restart, and third-party code is installed only into the Standard
  content profile; the privileged browser UI has a separate profile. Existing
  userscripts remain independently consented and domain-scoped.
* **Request filtering on Windows** is initially off. The built-in rules run locally. A manual list refresh contacts pgl.yoyo.org over HTTPS and exposes your network address. It sends no page URL, cookie or history. Custom rules and Standard exceptions persist in blocking.json. Private exceptions stay in memory. The separate Windows DNS link does not apply or verify an encrypted resolver.
* **Favicon caching is local.** WebView2 favicon bytes are cached under the
  browser UI directory. Bookmark metadata rejects remote favicon URLs so
  rendering the bookmark bar does not add third-party requests.
* **No certificate-validation bypass anywhere.** There is no
  `server-certificate-error-detected` handler that accepts, and no `--ignore-*`
  flag.

## How it was tested

`crates/rc-core/src/privacy.rs` carries one probe script used by both shells. It
reports what a page can read: UA, languages, time zone (three ways), core count,
memory, screen/window dimensions, plugin count, DNT, WebGL vendor/renderer, canvas
hash twice, WebRTC availability.

* Windows: `rustchrome.exe --privacy-probe <file>`
* Linux: `RUSTCHROME_PROBE=<file> xvfb-run … dbus-run-session -- ./rustchrome`

CI launches the browser **twice per platform** (two separate processes, so two
seeds) and runs `scripts/privacy_check.py` over the two reports. The checker
asserts the properties RustChrome claims and marks anything it cannot observe as
`skip`, never as `pass`.

Command:

```
python3 scripts/privacy_check.py probe1.json probe2.json
```

### Results — run 42895531862, both platforms green

| Check | Linux (WebKitGTK 4.1) | Windows (WebView2 131.0.2903.86) |
|---|---|---|
| canvas stable within a session | pass `f3e75182` = `f3e75182` | pass `caa575b6` = `caa575b6` |
| canvas changes between sessions | pass `f3e75182` → `3e039ea9` | pass `caa575b6` → `3cc1139e` |
| time zone is UTC, offset 0 | pass | pass |
| `Date#toString` agrees with UTC | pass `… GMT+0000 (Coordinated Universal Time)` | pass (same) |
| languages pinned | pass `en-US,en` | pass `en-US,en` |
| memory / cores | pass `8 / 8` | pass `8 / 8` |
| DNT header value | pass `1` | pass `1` |
| client area fits the screen | pass `1280×1024 / 1280×703` | pass `1024×768 / 1020×728` |
| WebGL renderer coerced | pass `Generic / Generic Renderer` | pass `Generic / Generic Renderer` |
| storage APIs | skip (probe runs on an opaque origin) | skip (same) |
| WebRTC candidate policy | skip (not observable from script) | skip (same) |

Both platforms: **18/18 checks passed, 0 failed** (3 of them explicit skips).

Observed platform differences, stated rather than smoothed over:

* WebKitGTK does not expose `RTCPeerConnection` on an opaque origin, so WebRTC
  availability could not be measured there. WebView2 does expose it.
* Plugin count is 5 on both, but they are not the same plugins.
* The Linux UA is WebKit's own (`X11; Ubuntu … Version/60.5 Safari/605.1.15`),
  the Windows UA is a Chromium UA without `Edg/`.

## Claim-by-claim status

Every privacy statement the project makes, what implements it, and how far it has
actually been checked. "Verified" means an automated test observes it. "Partial"
means the code enforces it but nothing measures the outcome. "Not implemented"
means the project does not claim it at all.

| Claim | Implementation | Status |
| --- | --- | --- |
| No telemetry, no analytics, no crash pings | there is no code that sends anything except the pages you open | **Verified by construction** — no HTTP client exists outside the engine |
| No history database | no history module or file exists | **Verified by absence** |
| Private Session by default | ephemeral `WebKitContext` on Linux; InPrivate tabs plus `ClearBrowsingDataAll` on Windows | **Partial** — enforced by configuration, and the probe cannot read storage APIs on its opaque origin, so it reports `skip` |
| Canvas noise is per-session | seeded shim, salt rotated on every launch | **Verified** — probe: stable within a session, different across sessions |
| User agent matches the engine | UA derived from the runtime version, never a hard-coded foreign browser | **Verified** — probe asserts engine consistency |
| Normalised screen, cores, memory, language, timezone | injected payload plus engine switches | **Verified** — probe compares two sessions |
| WebGL and WebRTC neutralised in Strict mode | WebKitGTK settings; WebView2 feature removal | **Verified on Windows** — the local call E2E observes device hiding, Strict API removal and Compatibility ICE/media/data-channel success |
| Third-party cookies off, ITP / tracking prevention on | cookie manager policy and profile setting | **Partial** — set on both engines, not measured against a real third-party request |
| Ad and tracker blocking | none | **Not implemented** — not claimed anywhere |
| IP address protection | none | **Not implemented** — stated plainly in the README |
| Permissions denied by default | Linux denies every request; Windows consults per-site rules | **Verified on Windows** — the call E2E drives Ask, Allow once, Always allow, Block, Reset, restart persistence and profile isolation |
| New Identity wipes data and rotates the salt | clears the data store, reseeds, reopens one tab | **Partial** — implemented on both shells, exercised manually |

Anything marked partial is a known gap in *verification*, not in intent. The
distinction matters: a claim that is enforced but never observed is one refactor
away from being untrue.

## What this does not prove

* It does not prove the browser is unlinkable. The probe measures what *this page
  in this run* sees; real fingerprinting uses far more surface (fonts, GPU
  timing, TLS/JA3, audio, client hints on other platforms).
* Font enumeration and GPU model are not normalised on either platform.
* Tracker blocking cannot be counted: neither engine exposes how many requests
  ITP or tracking prevention stopped, so the dashboard shows none.
* Local ICE connectivity is verified on Windows. Public STUN/TURN reachability,
  firewall traversal and service-specific call behavior require manual tests
  in a real network and are not claimed by the local probe.
* The WebRTC privacy profiles are injected at document start. WebView2 does not
  expose a native per-origin WebRTC feature switch, so the supported alternatives
  remain Compatibility, Balanced and Strict script policies plus native
  permission enforcement.
* Downloads, TLS and the network stack were not part of this task's measurements.

## Reproducing locally

```
# Windows
.\target\release\rustchrome.exe --privacy-probe probe1.json   # twice
python scripts\privacy_check.py probe1.json probe2.json

# Linux
RUSTCHROME_PROBE=$PWD/probe1.json ./target/release/rustchrome  # twice, under X
python3 scripts/privacy_check.py probe1.json probe2.json
```
