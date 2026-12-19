# RustChrome wiki

RustChrome is a small, privacy-first desktop browser written in Rust. It uses the
engine your system already has instead of shipping one: **GTK3 + WebKitGTK 4.1** on
Linux, **Win32 + WebView2** on Windows. MIT licensed, no telemetry, no accounts, no
sync server, no history database.

**Current release: 0.2.5** — [download](https://github.com/RustChrome/RustChrome/releases/latest).
Full release. Known limitations are still listed in [Known Issues](Known-Issues).

## Start here

| Page | What it covers |
| --- | --- |
| [Installation](Installation) | Download, verify, and set up on Linux or Windows |
| [Landing page](https://rustchrome.github.io/RustChrome/) | Public new-user site |
| [Setup guide](https://github.com/RustChrome/RustChrome/blob/development/docs/SETUP.md) | One-command installers and manual steps |
| [Docs index](https://github.com/RustChrome/RustChrome/blob/development/docs/DOCS.md) | Every canonical doc and wiki page |
| [Building](Building) | Build from source, dependencies, tests |
| [Privacy](Privacy) | What the protections actually do, and what they do not |
| [Known Issues](Known-Issues) | Every bug we know about, and everything untested |
| [Troubleshooting](Troubleshooting) | It will not start, blank window, rendering glitches |
| [Roadmap](Roadmap) | What is shipped, next, and deliberately not planned |
| [Contributing](Contributing) | Gates, code rules, how to send a patch |
| [Architecture](Architecture) | How the two shells and the shared core fit together |
| [Performance](Performance) | Measured numbers, and why they are what they are |

The canonical versions of the privacy and QA documents live in the repository under
[`docs/`](https://github.com/RustChrome/RustChrome/tree/main/docs). This wiki is the
front door; if the two ever disagree, the repository is right.

## What it is not

Not Tor. It does not hide your IP address. There is no ad blocker, no password
manager, no extension store, no macOS or Android build. Saying that up front saves
everyone an issue report.
