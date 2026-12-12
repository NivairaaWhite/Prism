# Median wall-clock time (ms) of N headless one-frame starts of a release binary.
# usage: ./scripts/startup_median.ps1 [-Exe target\release\prism_demo.exe] [-Runs 10]
# UNVERIFIED: written without a PowerShell/Windows machine to run it on.
param([string]$Exe = 'target\release\prism_demo.exe', [int]$Runs = 10)
$t = 1..$Runs | ForEach-Object {
    (Measure-Command { & $Exe --headless --frames 1 *> $null }).TotalMilliseconds
} | Sort-Object
$median = $t[[int][math]::Floor($Runs / 2)]
"startup_median_ms {0:N3} (min {1:N3}, max {2:N3}, {3} runs)" -f $median, $t[0], $t[-1], $Runs
