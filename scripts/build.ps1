# Release build. Remaps machine-specific paths out of the binary so that
# no local user or folder name ends up in the shipped files.
param([switch]$NoBundle)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
$env:Path = "$cargoHome\bin;$env:Path"

# CARGO_ENCODED_RUSTFLAGS separates flags with 0x1F, so paths may contain spaces.
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$root=."
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$rustupHome=rustup"
    "--remap-path-prefix=$env:USERPROFILE=home"
) -join [char]0x1f

Set-Location $root
if ($NoBundle) { pnpm tauri build --no-bundle } else { pnpm tauri build }
exit $LASTEXITCODE
