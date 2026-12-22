param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [Parameter(Mandatory = $true)][string]$Out,
  [int]$Runs = 5
)

$exePath = (Resolve-Path $Exe).Path
$results = @()
$oldLocal = $env:LOCALAPPDATA
$oldLog = $env:RUSTCHROME_STARTUP_LOG

function Get-TreeIds([int]$RootId) {
    # Windows keeps the original parent PID when the parent exits. A recycled
    # PID must never attribute an unrelated application to this benchmark.
    $start = (Get-Process -Id $RootId -ErrorAction Stop).StartTime
    $all = Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" |
        Where-Object { $_.CreationDate -ge $start } |
        Select-Object ProcessId, ParentProcessId
    $ids = @($RootId)
    $frontier = @($RootId)
    while ($frontier.Count -gt 0) {
        $next = @()
        foreach ($processId in $frontier) {
            foreach ($child in ($all | Where-Object ParentProcessId -eq $processId)) {
                if ($ids -notcontains $child.ProcessId) {
                    $ids += $child.ProcessId
                    $next += $child.ProcessId
                }
            }
        }
        $frontier = $next
    }
    return $ids
}

function Get-TreeStats([int[]]$Ids) {
    $rss = 0
    $cpu = 0.0
    foreach ($processId in $Ids) {
        $process = Get-Process -Id $processId -ErrorAction SilentlyContinue
        if ($process) {
            $rss += $process.WorkingSet64
            $cpu += $process.TotalProcessorTime.TotalMilliseconds
        }
    }
    [pscustomobject]@{ Rss = $rss; Cpu = $cpu; Count = $Ids.Count }
}

try {
    for ($run = 1; $run -le $Runs; $run++) {
        $root = Join-Path $env:TEMP ("rc-measure-" + [Guid]::NewGuid().ToString("N"))
        New-Item -ItemType Directory $root | Out-Null
        $startupLog = Join-Path $root "startup.log"
        $env:LOCALAPPDATA = $root
        $env:RUSTCHROME_STARTUP_LOG = $startupLog
        $process = Start-Process -FilePath $exePath -PassThru
        Start-Sleep -Seconds 5
        try {
            $ids = Get-TreeIds $process.Id
            $before = Get-TreeStats $ids
        } catch {
            if (!$process.HasExited) { $process.CloseMainWindow() | Out-Null }
            if ($process.WaitForExit(15000)) { Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue }
            throw
        }
        Start-Sleep -Seconds 5
        $ids = Get-TreeIds $process.Id
        $after = Get-TreeStats $ids
        $startup = $null
        if (Test-Path $startupLog) {
            $hit = Get-Content $startupLog | Select-String '^startup_ms=' | Select-Object -First 1
            if ($hit) { $startup = [int]($hit.ToString().Split("=")[1]) }
        }
        $results += [pscustomobject]@{
            Run = $run
            StartupMs = $startup
            RssKb10s = [math]::Round($after.Rss / 1kb)
            Processes = $after.Count
            IdleCpuMs5s = [math]::Round($after.Cpu - $before.Cpu)
            IdleCpuPercent = [math]::Round(($after.Cpu - $before.Cpu) / 50, 2)
        }
        $children = @(Get-Process -Id $ids -ErrorAction SilentlyContinue | Where-Object {
            $_.ProcessName -eq 'msedgewebview2' -and $_.StartTime -ge $process.StartTime
        })
        $process.CloseMainWindow() | Out-Null
        if (!$process.WaitForExit(15000)) { throw "Browser did not close normally. Kept $root" }
        foreach ($child in $children) {
            if (!$child.HasExited -and !$child.WaitForExit(15000)) { throw "WebView2 still running. Kept $root" }
        }
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 1
    }
} finally {
    $env:LOCALAPPDATA = $oldLocal
    $env:RUSTCHROME_STARTUP_LOG = $oldLog
}

function Get-Median([object[]]$Values) {
    $sorted = @($Values | Where-Object { $_ -ne $null } | Sort-Object)
    if ($sorted.Count -eq 0) { return $null }
    $sorted[[math]::Floor($sorted.Count / 2)]
}

$median = [ordered]@{
    date_utc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    os = [Environment]::OSVersion.VersionString
    cpus = $env:NUMBER_OF_PROCESSORS
    runs = $Runs
    exe_bytes = (Get-Item $exePath).Length
    startup_ms = Get-Median @($results.StartupMs)
    rss_kb_10s = Get-Median @($results.RssKb10s)
    process_count = Get-Median @($results.Processes)
    idle_cpu_ms_5s = Get-Median @($results.IdleCpuMs5s)
    idle_cpu_percent_one_core = Get-Median @($results.IdleCpuPercent)
}

if ($null -eq $median.startup_ms -or $median.startup_ms -le 0) {
    throw "performance run did not capture startup_ms"
}
$localBaseline = Join-Path $PSScriptRoot "performance-baseline-windows.json"
if (Test-Path $localBaseline) {
    $baseline = Get-Content $localBaseline -Raw | ConvertFrom-Json
    $startupLimit = [math]::Ceiling($baseline.startup_ms * (1 + $baseline.startup_tolerance))
    $rssLimit = [math]::Ceiling($baseline.rss_kb_10s * (1 + $baseline.rss_tolerance))
    $idleLimit = [math]::Ceiling($baseline.idle_cpu_ms_5s * (1 + $baseline.idle_tolerance))
    if ($median.startup_ms -gt $startupLimit) {
        throw "startup median exceeded baseline: $($median.startup_ms) > $startupLimit ms"
    }
    if ($median.rss_kb_10s -gt $rssLimit) {
        throw "RSS median exceeded baseline: $($median.rss_kb_10s) > $rssLimit KB"
    }
    if ($median.idle_cpu_ms_5s -gt $idleLimit) {
        throw "idle CPU median exceeded baseline: $($median.idle_cpu_ms_5s) > $idleLimit ms"
    }
}
if ($median.rss_kb_10s -gt 512000) {
    throw "RSS median exceeded 500 MiB: $($median.rss_kb_10s) KB"
}

$median.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" } | Set-Content $Out
$results | Format-Table -AutoSize
Get-Content $Out
