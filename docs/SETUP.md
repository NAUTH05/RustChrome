# Set up RustChrome 0.2.5

On first launch the browser opens `about:rustchrome-setup`, a quick-start page
that shows your current theme, search engine, session mode and privacy setting
and points to the real controls. Reopen it from ⋮ → First-run setup.

The public landing page is https://rustchrome.github.io/RustChrome/.

New here? Start at the [landing page](../site/index.html) or follow the short
paths below. Builds are attached to the GitHub release tagged `v0.2.5`.

## Linux (x86_64)

```bash
curl -fsSL https://raw.githubusercontent.com/RustChrome/RustChrome/development/scripts/setup-linux.sh | bash
```

Or, from a checkout: `bash scripts/setup-linux.sh`. Requirements: GTK3 and
WebKitGTK 4.1 (`gtk3`, `webkit2gtk-4.1`). The script verifies the published
`.sha256` before installing to `~/.local/share/rustchrome/app-0.2.5`, links
`~/.local/bin/rustchrome` and writes a desktop entry.

Manual: download `rustchrome-0.2.5-x86_64-linux.tar.gz` and its `.sha256`, run
`sha256sum -c`, extract, then `./rustchrome`.

## Windows (x64)

In PowerShell:

```powershell
irm https://raw.githubusercontent.com/RustChrome/RustChrome/development/scripts/setup-windows.ps1 | iex
```

Or, from a checkout: `powershell -ExecutionPolicy Bypass -File scripts\setup-windows.ps1`.
The portable zip is verified with SHA-256 and extracted to
`%LOCALAPPDATA%\RustChrome`; a Start Menu shortcut is created with a stable working
directory. Remove both with [`scripts/uninstall-windows.ps1`](scripts/uninstall-windows.ps1). The Microsoft Edge
WebView2 Runtime is required (built into Windows 11 and current Windows 10).

## From source

```bash
cargo build --release          # Linux
cargo build --release -p rustchrome-win   # Windows
```

See [Building](wiki/Building.md) and [Windows](WINDOWS.md) for dependencies and
known limitations.
