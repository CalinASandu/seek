# Builds the Seek installer: target\installer\release\bundle\nsis\Seek_<version>_x64-setup.exe
# The installer ships seek-service.exe next to the app and registers SeekService (runs as SYSTEM).
# Next to it goes latest.json, which installed copies read to find the update. Both go on the GitHub release.
# Needs the update signing key (%USERPROFILE%\.tauri\seek.key). Installed copies accept no other key.
# Native tools (cargo, pnpm) write progress to stderr; failures are detected via $LASTEXITCODE.
$ErrorActionPreference = "Continue"
# Shipped builds get the fully optimised profile; everyday builds keep the fast one in Cargo.toml.
$env:CARGO_PROFILE_RELEASE_LTO = "thin"
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "1"
$env:CARGO_PROFILE_RELEASE_INCREMENTAL = "false"
$root = Split-Path $PSScriptRoot -Parent
$key = Join-Path $env:USERPROFILE ".tauri\seek.key"
if (-not (Test-Path $key)) { throw "The update signing key is missing: $key. Restore it from your backup." }
# Own target folder: the dev service and window run from target\release and lock those files.
$env:CARGO_TARGET_DIR = Join-Path $root "target\installer"
Push-Location $root
try {
    cargo build --release -p seek-service
    if ($LASTEXITCODE -ne 0) { throw "service build failed" }
    # Tauri's externalBin expects the target triple in the file name; it installs it as seek-service.exe.
    $bin = Join-Path $root "app\src-tauri\binaries"
    New-Item -ItemType Directory -Force $bin | Out-Null
    Copy-Item "target\installer\release\seek-service.exe" (Join-Path $bin "seek-service-x86_64-pc-windows-msvc.exe") -Force -ErrorAction Stop
    Push-Location app
    try {
        $env:TAURI_SIGNING_PRIVATE_KEY = $key
        # The installer-only config adds externalBin, so normal builds never need the copied binary.
        # --ci: the key has no password, so don't ask for one.
        pnpm tauri build --ci --config src-tauri/tauri.installer.conf.json
        if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }
    } finally {
        Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY
        Pop-Location
    }
    $version = (Get-Content "app\src-tauri\tauri.conf.json" -Raw | ConvertFrom-Json).version
    $out = Join-Path $root "target\installer\release\bundle\nsis"
    $name = "Seek_${version}_x64-setup.exe"
    $latest = [ordered]@{
        version   = $version
        platforms = @{ "windows-x86_64" = [ordered]@{
            signature = (Get-Content "$out\$name.sig" -Raw -ErrorAction Stop).Trim()
            url       = "https://github.com/CalinASandu/seek/releases/download/v$version/$name"
        } }
    } | ConvertTo-Json -Depth 4
    # Without a byte-order mark: the updater can't read JSON that starts with one.
    [IO.File]::WriteAllText("$out\latest.json", $latest)
    "installer: $out\$name"
    "update info: $out\latest.json"
    "publish both: gh release create v$version `"$out\$name`" `"$out\latest.json`" --title `"Seek $version`" --notes-file <notes.md>"
} finally {
    Pop-Location
}
