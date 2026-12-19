# Remove the RustChrome Start Menu shortcut and portable install folder.
# Fixes the stale-shortcut half of issue #18 after a manual folder deletion.
$ErrorActionPreference = 'Stop'
$shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\RustChrome.lnk'
$dest = Join-Path $env:LOCALAPPDATA 'RustChrome'

if (Test-Path $shortcut) { Remove-Item $shortcut -Force }
if (Test-Path $dest) { Remove-Item $dest -Recurse -Force }
Write-Host 'RustChrome shortcut and install folder removed.'
