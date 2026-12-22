<p align="center">
  <img src="assets/logo-512.png" width="104" alt="RustChrome logo">
</p>

<h1 align="center">RustChrome</h1>

<p align="center">
  <b>A fast, private, Chrome‑familiar browser — written in Rust, shipped as one small binary.</b><br>
  No telemetry. No accounts. No sync servers. Open source, MIT.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT"></a>
  <img src="https://img.shields.io/badge/platform-linux%20x86__64%20%7C%20windows%20x64-lightgrey" alt="Platforms">
  <img src="https://img.shields.io/badge/built%20with-Rust-orange" alt="Rust">
  <img src="https://img.shields.io/badge/binary-small-success" alt="Small binary">
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="RustChrome" width="920">
</p>

---

See the [Windows guide](docs/WINDOWS.md) for installation and the [upgrade report](docs/WINDOWS-UPGRADE.md) for measured performance, compatibility and known limits.

### The idea

Chrome's interface, without Chrome's appetite for your data.

RustChrome gives you the browser you already know how to use — tabs, omnibox, bookmarks,
a familiar toolbar — and pairs it with a privacy posture you usually have to install
a dozen extensions to approach. It's a single small binary on top of your system's
web engine (WebKitGTK on Linux, Microsoft Edge WebView2 on Windows), starts quickly,
and stays light when idle.

It is not another Blink fork. It's a lean, honest shell that treats your machine as
yours: pages render with the platform engine, everything else is written here in Rust.

---

### What you get

| | |
|---|---|
| **Chrome‑grade muscle memory** | Tab strip with rounded active tabs, "+" where you expect it, pill omnibox, star, profile bubble, ⋮ menu. |
| **Real tabs** | Pin, mute, duplicate, drag to reorder, search and restore. Windows also has named session groups and a vertical tab list. |
| **Bookmarks that stay put** | Responsive overflow, nested folders, edit/move/import/export, favicons and migration backup. |
| **Page zoom** | Ctrl +/−/0 adjusts the active page. In Windows Standard Session, use the menu to remember zoom for a site. |
| **Find in page** | Ctrl+F, live highlighting, Esc to dismiss. |
| **Themes** | Light, Dark, Graphite, Sepia, Midnight and Nord — a shared palette on both engines, remembered between sessions. |
| **Search choices** | Built-in engines (DuckDuckGo, Google, Bing, Brave, Startpage, GronnFalk) plus custom engines. |
| **Downloads** | Configurable folder, pause/resume/cancel, speed/ETA/search/open/reveal and history. |
| **Extensions** | Opt-in local MV3 directories and verified CRX3 packages on Windows. Review permissions and pin declared extension pages. Userscripts have separate consent. |
| **Windows protection** | Optional domain and resource filters with site exceptions, local rules and a manually refreshed domain list. |

---

### Privacy, by default

Most browsers sell you privacy as a settings page. Here it's the state the browser
boots into.

**One generic machine, every session.** A fixed 1280×800 screen, 1× pixel ratio,
2 cores, 4 GB RAM, English-only, UTC clock, zero plugins, canvas reads salted with
per‑session noise (stable while the session lasts, different every launch, so the salt
cannot be used to recognise you next time), WebGL and WebRTC neutralised in **Strict
mode**, media devices closed, every permission prompt denied. The user agent matches the
rendering engine — WebKitGTK identifies as WebKit, WebView2 as Chromium — because a
browser that lies about its engine is a fingerprint of its own. Sites see "a browser",
not "you".

This makes you one of many. It is **not** anonymity: it does not hide your IP address,
and it is not Tor.

**Private Session by default.** Standard and Private profiles are isolated. Closing a
Private Session clears only its cookies, localStorage, IndexedDB, service workers and
cache; saved Standard logins are untouched. Switch to Standard in Settings to stay
signed in. Need a clean slate mid-session? **⋮ → New identity** asks for confirmation,
clears only the active profile, rotates the canvas salt and opens one fresh tab.

**No browsing-history database.** Standard crash recovery stores open-tab URLs;
Private Session never persists tab or recently-closed URLs. There is no history
database to sync.

**Zero telemetry.** No analytics, no crash pings, no update checks, no "anonymous usage
statistics". The only connections made are the pages you ask for.

---

![RustChrome on Windows 11](docs/screenshot-windows.png)

### Install

New users can start at the [landing page](https://rustchrome.github.io/RustChrome/)
or the [setup guide](docs/SETUP.md). The browser also opens a first-run
setup tab automatically; reopen it from ⋮ → First-run setup. Troubleshooting and known issues live in the
**[wiki](https://github.com/RustChrome/RustChrome/wiki)**.

**Windows 10/11 — portable.** Download `rustchrome-0.2.5-x86_64-windows.zip` from
the [releases page](https://github.com/RustChrome/RustChrome/releases) (or run
[`scripts/setup-windows.ps1`](scripts/setup-windows.ps1), which verifies the
SHA-256 and creates a Start Menu shortcut). Unzip anywhere and run
`rustchrome.exe` — nothing is written to the registry. The Microsoft Edge WebView2
Runtime is required: it ships with Windows 11 and current Windows 10. The build
links a static C runtime, so no Visual C++ redistributable is needed. Build steps
and limitations: [`docs/WINDOWS.md`](docs/WINDOWS.md).

**Linux.** Grab `rustchrome-0.2.5-x86_64-linux.tar.gz` and its `.sha256` from the
[releases page](https://github.com/RustChrome/RustChrome/releases), or run
[`scripts/setup-linux.sh`](scripts/setup-linux.sh). Manual install:

```bash
sha256sum -c rustchrome-0.2.5-x86_64-linux.tar.gz.sha256
tar xzf rustchrome-0.2.5-x86_64-linux.tar.gz
cd rustchrome-0.2.5-x86_64-linux
./rustchrome
```

Requires GTK3 and WebKitGTK 4.1 (`gtk3`, `webkit2gtk-4.1`).

What the protections actually do, and claim-by-claim verification status:
[`docs/PRIVACY.md`](docs/PRIVACY.md). Known bugs and what is untested:
[`docs/QA.md`](docs/QA.md). How the code is organised:
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md). Attack surface and its weaknesses:
[`docs/SECURITY-REVIEW.md`](docs/SECURITY-REVIEW.md). Measured performance, and how
to read it: [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md).

<details>
<summary><b>Build from source</b></summary>

```bash
# Arch:    sudo pacman -S rust gtk3 webkit2gtk-4.1
# Ubuntu:  sudo apt install build-essential librust-gtk-3-dev libwebkit2gtk-4.1-dev
cargo build --release
./target/release/rustchrome
```
</details>

<details>
<summary><b>Environment switches</b></summary>

| Variable | Effect |
| --- | --- |
| `RUSTCHROME_START_URL` | comma‑separated URLs to open (default `https://www.google.com/`) |
| `RUSTCHROME_HWACCEL` | `never` / `always` / `ondemand` — memory vs GPU compositing |
| `RUSTCHROME_LEAN` | WebKit `DocumentViewer` cache model |
| `RUSTCHROME_UI_ZOOM` | fixed interface zoom at start |
</details>

---

### Documentation

| Document | What it answers |
| --- | --- |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | how the two shells and the shared core fit together, and why |
| [`docs/PRIVACY.md`](docs/PRIVACY.md) | every privacy claim with its verification status: verified, partial, or not implemented |
| [`docs/QA.md`](docs/QA.md) | what is tested, what is not, and the known bugs |
| [`docs/SECURITY-REVIEW.md`](docs/SECURITY-REVIEW.md) | threat model, what the browser controls, what is still weak |
| [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md) | measured memory, CPU and startup — and how to read them |
| [`docs/RELEASE.md`](docs/RELEASE.md) | how a release is built, verified and published |
| [`docs/WINDOWS.md`](docs/WINDOWS.md) | Windows requirements and limitations |

Supported today: **Linux x86_64** (GTK3 + WebKitGTK 4.1) and **Windows 10/11 x86_64**
(Win32 + WebView2). macOS and Android are not supported; see `ROADMAP.md`.

### Linux engine notes

- **Rust**, GTK3, WebKitGTK — ~1.8k lines, one file, no framework.
- **Fast where it counts:** ~0.5 s cold start, ~0% idle CPU, ~380 MB with a page open
  (≈320 MB in low‑memory mode). The idle number came from killing WebKitGTK's
  overlay‑scrollbar repaint loop, which quietly burns ~19% CPU in most WebKit shells.
- The browser has no privileged daemon or injected network proxy. Both engines manage child processes.

---

### Roadmap

See the [roadmap](ROADMAP.md) for future work and the [Windows upgrade report](docs/WINDOWS-UPGRADE.md) for current support.

---

### Contributing

Issues and PRs welcome — especially from people who know WebKitGTK corners better than
we do. Keep it small, keep it honest, keep it dependency‑light.

**License:** MIT. Do what you like; attribution appreciated.
