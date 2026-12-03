# One-line-per-metric measurements of a release executable, written to bench/MEASURE_<tag>.txt:
# executable size, startup median of 10, peak memory, CPU use and the frame-time p50 / p99 / max / spread the
# game prints with --frame-report.
#
#   usage: .\scripts\measure.ps1 -Tag win11_demo -Exe target\release\prism_demo.exe -Seconds 300 `
#              -GameArgs '--autopilot','--frames','18000','--frame-report'
#   idle cost of a static scene:  .\scripts\measure.ps1 -Tag win11_idle -Exe target\release\prism_hello.exe -Seconds 15
#
# UNVERIFIED: written without a Windows machine to run it on. The run ends when the game exits or after -Seconds.
param(
    [Parameter(Mandatory = $true)][string]$Tag,
    [Parameter(Mandatory = $true)][string]$Exe,
    [Parameter(Mandatory = $true)][int]$Seconds,
    [string[]]$GameArgs = @()
)
$ErrorActionPreference = 'Stop'
$root = (git rev-parse --show-toplevel).Trim()
$out = Join-Path $root "bench/MEASURE_$Tag.txt"

$startup = 1..10 | ForEach-Object {
    (Measure-Command { & $Exe --headless --frames 1 *> $null }).TotalMilliseconds
} | Sort-Object
$startupMedian = $startup[5]

$log = [System.IO.Path]::GetTempFileName()
$errLog = [System.IO.Path]::GetTempFileName()
$argLine = if ($GameArgs.Count -gt 0) { @{ ArgumentList = $GameArgs } } else { @{} }
$p = Start-Process -FilePath $Exe @argLine -PassThru -RedirectStandardOutput $log -RedirectStandardError $errLog
$sw = [System.Diagnostics.Stopwatch]::StartNew()
$peak = 0; $cpu = [TimeSpan]::Zero; $lastWall = 0.0
while (-not $p.HasExited -and $sw.Elapsed.TotalSeconds -lt $Seconds) {
    $p.Refresh()
    $peak = [math]::Max($peak, $p.PeakWorkingSet64)
    $cpu = $p.TotalProcessorTime
    $lastWall = $sw.Elapsed.TotalSeconds
    Start-Sleep -Milliseconds 250
}
if (-not $p.HasExited) { $p.Kill() } else { $p.WaitForExit() }
$wall = [math]::Max($lastWall, 0.001)
$cpuPct = 100.0 * $cpu.TotalSeconds / $wall

$text = (Get-Content $log -Raw) + (Get-Content $errLog -Raw)
$m = [regex]::Match($text, 'frame times: .*p50 ([0-9.]+) ms p99 ([0-9.]+) ms max ([0-9.]+) ms spread ([0-9.]+)')
$lines = @(
    "# measured $(Get-Date -Format yyyy-MM-dd) with $(Split-Path $Exe -Leaf) $GameArgs",
    "executable_size_bytes $((Get-Item $Exe).Length)",
    ("startup_median_ms {0:N3}" -f $startupMedian),
    "peak_memory_kb $([math]::Round($peak / 1KB))",
    ("cpu_percent_of_one_core {0:N2} (over {1:N1} s)" -f $cpuPct, $wall)
)
if ($m.Success) {
    $lines += "frame_p50_ms $($m.Groups[1].Value)", "frame_p99_ms $($m.Groups[2].Value)",
              "frame_max_ms $($m.Groups[3].Value)", "frame_spread_p99_over_p50 $($m.Groups[4].Value)"
} else {
    $lines += '# no frame report: pass --frames N --frame-report to a harness game for p50/p99/max'
}
Set-Content -Path $out -Value $lines -Encoding ascii
$lines
Remove-Item $log, $errLog -ErrorAction SilentlyContinue
