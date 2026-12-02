# Writes the machine description that benchmark baselines belong to: bench/MACHINE_<tag>.txt
# usage: ./scripts/record_machine.ps1 win11
# UNVERIFIED: written without a PowerShell/Windows machine to run it on.
param([Parameter(Mandatory = $true)][string]$Tag)
$ErrorActionPreference = 'Stop'
$root = (git rev-parse --show-toplevel).Trim()
$out = Join-Path $root "bench/MACHINE_$Tag.txt"
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$os = Get-CimInstance Win32_OperatingSystem
$lines = @(
    "recorded: $((Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))",
    "os: $($os.Caption) build $($os.BuildNumber)",
    "cpu: $($cpu.Name.Trim())",
    "physical_cores: $($cpu.NumberOfCores)",
    "logical_cores: $($cpu.NumberOfLogicalProcessors)",
    "ram_mb: $([math]::Round($os.TotalVisibleMemorySize / 1024))",
    "--- rustc -vV"
) + (rustc -vV)
Set-Content -Path $out -Value $lines -Encoding ascii
Write-Host "wrote $out"
