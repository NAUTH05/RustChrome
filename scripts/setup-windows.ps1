# RustChrome 0.2.5 setup for Windows x64. Verifies the published checksum.
$ErrorActionPreference = 'Stop'
$Version = '0.2.5'
$Base = "https://github.com/RustChrome/RustChrome/releases/download/v$Version"
$Zip = "rustchrome-$Version-x86_64-windows.zip"
$Tmp = Join-Path $env:TEMP "rustchrome-$Version"
$Dest = Join-Path $env:LOCALAPPDATA 'RustChrome'
New-Item -ItemType Directory -Force -Path $Tmp, $Dest | Out-Null

Write-Host "Downloading RustChrome $Version..."
Invoke-WebRequest -Uri "$Base/$Zip" -OutFile (Join-Path $Tmp $Zip)
Invoke-WebRequest -Uri "$Base/$Zip.sha256" -OutFile (Join-Path $Tmp "$Zip.sha256")

$expected = ((Get-Content (Join-Path $Tmp "$Zip.sha256") -Raw) -split '\s+')[0].ToLowerInvariant()
$actual = (Get-FileHash (Join-Path $Tmp $Zip) -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actual -ne $expected) { throw "SHA-256 mismatch: expected $expected, got $actual" }

Expand-Archive -Path (Join-Path $Tmp $Zip) -DestinationPath $Dest -Force
$exe = Join-Path $Dest 'rustchrome.exe'
$shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\RustChrome.lnk'
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut($shortcut)
$link.TargetPath = $exe
# Keep the working directory somewhere that always exists. If the app folder is
# deleted, a shortcut whose working directory points at it makes Windows open
# Explorer instead of failing cleanly (issue #18).
$link.WorkingDirectory = $env:WINDIR
$link.IconLocation = "$exe,0"
$link.Save()

Write-Host "RustChrome $Version installed to $Dest"
Write-Host "Start Menu shortcut: $shortcut"
Write-Host "To remove both the shortcut and the app folder, run scripts\\uninstall-windows.ps1"
