# RustChrome for Windows

Windows build of RustChrome: a native Win32 window driving the Microsoft Edge
WebView2 (Chromium) engine. The Linux GTK3/WebKitGTK build is unchanged and
still lives in this repository's root package.

Status: **beta (0.2.5)**. It compiles, launches and renders on Windows; treat it
as a working browser shell under active development, not a finished product.

## Requirements

| | |
|---|---|
| OS | Windows 10 (1809+) x64, Windows 11 x64 |
| Engine | Microsoft Edge **WebView2 Runtime** (Evergreen) |
| C runtime | none — the CRT is linked statically |

The WebView2 Runtime is preinstalled on Windows 11 and on Windows 10 1803+ with
the November 2022 update, but it is **not** guaranteed on clean Windows 10, LTSC
or Windows Server installs. RustChrome checks for it at startup and shows an
actionable message instead of crashing if it is missing.

If it is missing: download the Evergreen Bootstrapper from
<https://developer.microsoft.com/microsoft-edge/webview2/> and run it, then
start RustChrome again.

The runtime auto-updates through Microsoft Edge. RustChrome cannot pin its
version; a Chromium update can change rendering and fingerprint behaviour
without a RustChrome release.

## Install (portable)

1. Run `scripts\setup-windows.ps1` (or download
   `rustchrome-0.2.5-x86_64-windows.zip` from the 0.2.5 release assets).
2. Verify the SHA-256 against the `.sha256` file next to the zip; the setup
   script does this for you.
3. Extract anywhere and run `rustchrome.exe`. No admin rights.
   See [SETUP.md](SETUP.md) for the one-command install and Start Menu shortcut;
   use `scripts\uninstall-windows.ps1` to remove both.

## Build from source

Requires the MSVC toolchain (`x86_64-pc-windows-msvc`), Visual Studio 2022
Build Tools with the C++ workload, and the Windows SDK.

```powershell
cargo build --release -p rustchrome-win
# -> target\release\rustchrome.exe
```

The GUI subsystem is enabled in release builds, so no console window appears.
Use a debug build if you want stdout.

### Smoke test

```powershell
$env:RUSTCHROME_SMOKE_OUT = "$PWD\smoke.txt"
.\target\release\rustchrome.exe --smoke-test
Get-Content smoke.txt    # "OK url=... runtime=..."
```

It creates the window, starts WebView2, loads a page, and exits 0 only after the
engine reports a completed navigation. A watchdog fails the run after 60s.

## What it does

Tabs support close, reopen, duplicate, pin, mute, context actions and Ctrl+Tab
cycling. Startup pages, lazy pinned restore, nested bookmarks with responsive
overflow, customizable new-tab shortcuts/favorites, downloads with
pause/resume/search/open controls, categorized settings, userscripts and opt-in
MV3 extensions are part of the Windows shell. Popups, permissions and WebRTC call
APIs remain native WebView2 shell behavior.

## Where your data lives

| Path | Contents |
|---|---|
| `%LOCALAPPDATA%\RustChrome\prefs.json` | settings |
| `%LOCALAPPDATA%\RustChrome\bookmarks.json` | bookmarks |
| `%LOCALAPPDATA%\RustChrome\session.json` | Standard pinned/startup metadata; never Private browsing history |
| `%LOCALAPPDATA%\RustChrome\downloads.json` | completed/interrupted download history |
| `%LOCALAPPDATA%\RustChrome\extensions.json` | managed MV3 extension metadata and pin order |
| `%LOCALAPPDATA%\RustChrome\userscripts\` | discovered `.js` files; disabled until approved for explicit domains |
| `%LOCALAPPDATA%\RustChrome\UserData\` | WebView2 user-data folder containing the isolated Standard and InPrivate profiles |
| configured folder or `%USERPROFILE%\Downloads` | downloads |

## Daily browser controls

The bookmark bar measures the available CSS width, then exposes every hidden
top-level item in a scrollable overflow menu. Folders, resize/DPI recalculation,
keyboard navigation, Escape and ID-based edit/delete/move/open commands share a
versioned tree. The legacy flat array is backed up to `bookmarks.json.bak` before
migration.

Settings → On startup controls the default page, Continue, specific page and
multiple-page modes. Standard pins restore lazily before the normal startup tab;
Private pins and browsing history never persist. Tab context actions target stable
IDs and protect pinned tabs during bulk close. Per-tab mute uses WebView2 native
state and remains isolated from other controllers.

The generated new-tab page is local-first: user shortcuts, favorite bookmarks,
light/dark layout and an optional local PNG/JPEG/WebP background. It performs no
startup network request.

## Everyday controls

Search Settings by keyword. Appearance includes a System palette that follows the color scheme reported by the UI WebView. Right-click a regular tab to create or join a named group. Click its colored label to collapse it. The active tab stays visible. Group names and membership last for the current window. Drag within the pinned or regular set to reorder. Enable **Vertical tabs** in Settings → Tabs to replace the strip with a list opened from the header. Ctrl+Shift+A still searches tabs.

Use the menu to open text-only Reader mode on an article or to start picture-in-picture for an eligible playing video. Click the button on the video page to grant the required gesture. Sites and runtimes can decline PiP. Zoom applies to the current tab. Standard Session can remember or forget a separate zoom for an exact origin. Settings → Performance counts content controllers separately from the browser interface. Background tabs stay running.

## Extensions

1. Choose Standard Session. Turn on **Enable native extensions** in Settings → Extensions and restart. Enabling the environment uses a dedicated RustChromeUI profile. Extensions belong to Standard content. Userscript consent is separate.
2. Enter an absolute local path to a signed CRX3 file. For an unsigned MV3 directory, first check **Developer mode**. RustChrome takes a managed copy. Only use packages from authors you trust.
3. Click **Review** and check the name, version, signer ID, requested permissions and injection sites. Cancel or choose **Approve and install**. A valid signature identifies the key that signed those bytes. It provides no assurance that the author is trustworthy.
4. Open the puzzle menu to pin or unpin. Manage order, options, enablement, reload and removal in Settings. Reload cycles the installed copy. Editing the original folder does not update that copy. The toolbar launches the declared extension page in a content tab. An action that depends on a Chrome popup or temporary activeTab grant may fail.

Web Store URLs, automatic downloads and in-place updates are unsupported. Removing an extension can erase its storage. See the [compatibility report](WINDOWS-UPGRADE.md) before relying on a specific package.

## Request filtering and DNS

In Settings → Privacy and security, **Block ads and trackers** enables local rules. The optional **Download** button fetches Peter Lowe’s list directly from pgl.yoyo.org. Updates are manual. One custom rule per line matches a domain and subdomains. Add a resource type or use @@ to allow an exception. For example, these rules block scripts from ads.example.org except on its static host.

    ads.example.org$script
    @@static.ads.example.org

The other supported types are $image, $style and $ping. A bare domain matches all four. Open site information next to the address to see the session total or allow the current host, then reload the page. Standard exceptions persist. Private exceptions end with the session. Filter settings and downloaded lists are shared browser preferences. The Windows settings link opens the OS network configuration. RustChrome cannot verify encrypted DNS use for an individual request.

## Privacy model on Windows

**Session modes.** "Clear data on exit: on" is a Private Session and "off" is a
Standard Session; they are one setting. A Standard Session keeps cookies,
localStorage and IndexedDB across restarts. Cookies without an expiry date and
`sessionStorage` still end when the browser closes, so sites that rely on them
ask you to sign in again. Switching modes closes every tab and starts blank.
Standard and Private profiles are isolated: exiting Private Session only clears
the Private profile and never deletes a saved Standard login.

Private tabs are created with `IsInPrivateModeEnabled`; their cookies and site
data are separate from Standard Session and cleared before a clean exit.
Standard tabs use the persistent profile. On top of that:

* strict tracking prevention (WebView2's highest level);
* sensitive permissions are Ask/deny by default. The lock button shows origin
  identity, connection state and controls for Ask, Allow once, Always allow,
  Block and Reset. Changes synchronize with the active WebView2 profile;
  profile-state Reset does not delete cookies or browsing storage;
* general autofill and password saving disabled;
* per-site privacy profiles. Balanced is the default and preserves relay-only
  WebRTC with device enumeration hidden. Compatibility permits native device
  enumeration and standard ICE for an explicitly authorized origin. Strict
  removes WebRTC from that origin. None of these profiles grants camera,
  microphone or screen permission;
* "New identity" asks for confirmation, clears only the active session profile,
  and restarts with one tab.

### Calls, popups and media activity

JavaScript popup requests are created with a deferred `NewWindowRequested`
handler. The destination controller uses the opener's environment and profile
and is assigned with `SetNewWindow`, preserving `window.opener`, WindowProxy,
`postMessage`, named reuse and asynchronous navigation from `about:blank`.
Popup cancellation, controller failure and tab close all complete the deferral
once. Screen capture is handled through the same Ask/Allow/Block model.

The tab strip identifies camera, microphone, screen and audio activity. The lock
panel's Stop action ends the tab's captured tracks; closing a tab also attempts
best-effort track cleanup. Activity state contains booleans only.

The automated call suite verifies local popup ownership, redirects, named reuse,
popup close, permissions, media indicators, screen-capture blocking, two local
WebRTC peers, live audio/video remote tracks, ICE connection, and data-channel
operation. It does not authenticate to external services or prove public STUN,
TURN or network/firewall traversal.

### Honest limitations vs the Linux build

* WebKitGTK can switch WebGL and WebRTC off **in the engine**. WebView2 has no
  public per-origin WebRTC policy API, so its Compatibility/Balanced/Strict
  behavior is applied in document-start JavaScript and paired with native profile
  permission state. Sensitive permissions are not weakened by that script.
* Client hints (`Sec-CH-UA*`) are a Chromium-only fingerprint surface; the UA
  override pins the major version, but the surface does not exist on Linux so
  the two builds are not byte-for-byte comparable.
* Font metrics cannot be normalised.
* Facebook Messenger, Google Meet, Discord Web and Microsoft Teams Web require
  authenticated/manual sessions. Local WebRTC success does not verify service
  support for those products.
* Fingerprint parity with Tor Browser is not claimed on either platform.
* "Lightweight" on Windows means startup and RAM, not disk: Chromium is already
  installed system-wide for Edge and is shared, but it is not small.

## Known gaps

* Downloads go to `%USERPROFILE%\Downloads`; a redirected/relocated Downloads
  folder (KnownFolder) is not followed yet.
* No drag-to-reorder for tabs, no session restore, no per-site zoom memory.
* No ad/tracker blocking beyond tracking prevention.
* The UI is HTML in its own WebView2 (one extra renderer process, ~40-70 MB).
