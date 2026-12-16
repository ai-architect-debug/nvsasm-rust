# Build using the optional project-local Rust installation, without global PATH changes.
# Keep native argument separators such as `--` intact (no advanced parameter binding).
$CargoArgs = $args
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$oldRustup = $env:RUSTUP_HOME
$oldCargo = $env:CARGO_HOME
$exit = 1
Push-Location $root
try {
    $localCargo = Join-Path $root '.tools/cargo/bin/cargo.exe'
    if (Test-Path -LiteralPath $localCargo) {
        $env:RUSTUP_HOME = Join-Path $root '.tools/rustup'
        $env:CARGO_HOME = Join-Path $root '.tools/cargo'
        & $localCargo @CargoArgs
    } else {
        & cargo @CargoArgs
    }
    $exit = $LASTEXITCODE
} finally {
    $env:RUSTUP_HOME = $oldRustup
    $env:CARGO_HOME = $oldCargo
    Pop-Location
}
exit $exit
