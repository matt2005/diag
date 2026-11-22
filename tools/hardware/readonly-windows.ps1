# Phase 3 runner: runs the read-only hardware tests against a real adapter on Windows.
# Read only. The tests never send a frame. Runs a prebuilt 32-bit test executable, built in
# Docker with the hardware-readonly feature:
#   docker run --rm -e CARGO_HOME=/tmp/cargo -v "$PWD:/project" -w /project opencardev-windows-i686 \
#     bash -c 'RUSTFLAGS="-C target-feature=+crt-static" cargo test --locked -p opencardev-transports \
#       --target i686-pc-windows-gnu --features hardware-readonly --test hardware_readonly --no-run'
#
# Both paths are required, so nothing is picked up by default:
#   -Exe     the hardware_readonly-*.exe from target\i686-pc-windows-gnu\debug\deps
#   -Driver  the 05.00 DLL (opendiag32.dll), for example C:\OpenDIAG\opendiag32.dll
#   -Config  a driver config that names the adapter's COM port (the first CDC port carries
#            protocol traffic). Pass a scratch copy so a personal opendiag.ini is not edited.
#   -Filter  optional test name filter, for example open_read_version
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Driver,
    [Parameter(Mandatory)][string]$Config,
    [string]$Filter = ""
)

$ErrorActionPreference = "Stop"
foreach ($path in @($Exe, $Driver, $Config)) {
    if (-not (Test-Path -LiteralPath $path)) { throw "not found: $path" }
}

$env:OPENCARDEV_J2534_DRIVER = (Resolve-Path -LiteralPath $Driver).Path
$env:OPENDIAG_DRIVER_CONFIG = (Resolve-Path -LiteralPath $Config).Path
Write-Output "driver: $($env:OPENCARDEV_J2534_DRIVER)"
Write-Output "config: $($env:OPENDIAG_DRIVER_CONFIG)"

if ($Filter) {
    & $Exe $Filter --nocapture
} else {
    & $Exe --nocapture
}
exit $LASTEXITCODE
