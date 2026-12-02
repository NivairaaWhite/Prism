# Builds the release executables and packs them into dist\prism-<version>-windows-<arch>.zip plus a SHA-256 file.
# usage (PowerShell 5.1 or 7):  .\scripts\package.ps1
# UNVERIFIED: written without a Windows machine to run it on. After running it, check the result with
#   dumpbin /dependents dist\...\prism_hello.exe     (only Windows system DLLs, no VCRUNTIME140.dll)
$ErrorActionPreference = 'Stop'
$root = (git rev-parse --show-toplevel).Trim()
Set-Location $root
$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'x64' }
$name = "prism-$version-windows-$arch"
cargo build --release --locked -p prism-games
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
$dist = Join-Path $root 'dist'
$stage = Join-Path $dist $name
Remove-Item $stage, "$stage.zip", "$stage.zip.sha256" -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
foreach ($b in 'prism_hello', 'prism_demo', 'prism_arena') {
    Copy-Item "target\release\$b.exe" $stage
    $size = (Get-Item "$stage\$b.exe").Length
    "{0,-12} {1,9:N0} bytes" -f $b, $size
    if ($size -gt 2MB) { Write-Warning "$b.exe is over the 2 MB target" }
}
if (Test-Path LICENSE) { Copy-Item LICENSE $stage } else { Write-Warning 'no LICENSE file in the repository; the package ships without one' }
@"
Prism $version - a small deterministic 2D game engine, example games.

  prism_hello.exe   the smallest possible game
  prism_demo.exe    platformer          (--help lists every option)
  prism_arena.exe   top-down arena game (--help lists every option)

Nothing needs installing. Double-click an executable or run it from a terminal.
Headless check (no window):  prism_demo.exe --headless --autopilot --frames 600
Unsigned executable: Windows SmartScreen may warn on first run ("More info", then "Run anyway").
"@ | Set-Content -Encoding ascii (Join-Path $stage 'README.txt')
Compress-Archive -Path $stage -DestinationPath "$stage.zip" -Force
$hash = (Get-FileHash "$stage.zip" -Algorithm SHA256).Hash.ToLower()
"$hash  $name.zip" | Set-Content -Encoding ascii "$stage.zip.sha256"
Get-Item "$stage.zip" | Select-Object Name, Length
$hash
