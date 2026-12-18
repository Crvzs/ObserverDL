# Builds ObserverDL release artifacts: per-user installer, portable zip, and
# SHA256SUMS.txt.
#
#   powershell -File scripts/build-release.ps1
#   powershell -File scripts/build-release.ps1 -ResolverPubKeyHex <hex>
#   powershell -File scripts/build-release.ps1 -SkipInstaller
#
# What it does:
#   1. builds release binaries (observerdl, observerdl-native-host,
#      observerdl-cli, bundle-signer), optionally embedding the Ed25519 resolver
#      public key from -ResolverPubKeyHex or OBSERVERDL_RESOLVER_PUBKEY_HEX
#   2. stages binaries, the unpacked extension/, and legal notices
#   3. zips the portable build with portable.flag as
#      ObserverDL-<version>-win64-portable.zip
#   4. compiles installer/observerdl.iss with Inno Setup 6 when ISCC.exe is
#      available (or skips with -SkipInstaller)
#   5. writes dist/SHA256SUMS.txt covering every produced artifact
#
# The build itself performs no network requests when dependencies are already
# cached; it never downloads yt-dlp or FFmpeg (those are on-demand in-app).

[CmdletBinding()]
param(
    [string]$Version = "",

    [string]$ResolverPubKeyHex = "",

    [switch]$SkipBuild,

    [switch]$SkipInstaller,

    [string]$InnoCompiler = ""
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Fail($message) {
    Write-Error $message
    exit 1
}

if (-not $Version) {
    $match = Select-String -Path "Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1
    if (-not $match) { Fail "Could not read the workspace version from Cargo.toml" }
    $Version = $match.Matches[0].Groups[1].Value
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    Fail "Version '$Version' is not a three-part number; Inno Setup and Winget need one."
}

if (-not $ResolverPubKeyHex -and $env:OBSERVERDL_RESOLVER_PUBKEY_HEX) {
    $ResolverPubKeyHex = $env:OBSERVERDL_RESOLVER_PUBKEY_HEX
}
if ($ResolverPubKeyHex) {
    $ResolverPubKeyHex = $ResolverPubKeyHex.Trim()
    if ($ResolverPubKeyHex -notmatch '^[0-9a-fA-F]+$' -or $ResolverPubKeyHex.Length -ne 64) {
        Fail "-ResolverPubKeyHex must be a 64-character hex Ed25519 public key"
    }
}

$dist = Join-Path $root "dist"
$stage = Join-Path $dist "stage"
$portableStage = Join-Path $dist "portable-stage"

Remove-Item $dist -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $stage, $portableStage | Out-Null

# ---------------------------------------------------------------------------
# 1. Release binaries
# ---------------------------------------------------------------------------
if (-not $SkipBuild) {
    Write-Host "Building ObserverDL $Version release binaries..."
    if ($ResolverPubKeyHex) {
        $env:OBSERVERDL_RESOLVER_PUBKEY_HEX = $ResolverPubKeyHex
    }
    & cargo build --release --locked --workspace --bins
    if ($LASTEXITCODE -ne 0) { Fail "cargo build --release failed" }
}

$binaries = @(
    "observerdl.exe",
    "observerdl-native-host.exe",
    "observerdl-cli.exe",
    "bundle-signer.exe"
)
foreach ($name in $binaries) {
    $built = Join-Path $root "target\release\$name"
    if (-not (Test-Path $built)) { Fail "Missing release binary $built" }
    Copy-Item $built (Join-Path $stage $name) -Force
}

# ---------------------------------------------------------------------------
# 2. Unpacked extension and legal notices
# ---------------------------------------------------------------------------
$extensionSrc = Join-Path $root "extension"
if (-not (Test-Path (Join-Path $extensionSrc "chromium\manifest.json"))) {
    Fail "Missing extension/chromium/manifest.json"
}
if (-not (Test-Path (Join-Path $extensionSrc "firefox\manifest.json"))) {
    Fail "Missing extension/firefox/manifest.json"
}
Copy-Item $extensionSrc (Join-Path $stage "extension") -Recurse -Force

$docs = @("LICENSE", "NOTICE", "THIRD_PARTY.md", "SOURCE-OFFER.md")
foreach ($doc in $docs) {
    $src = Join-Path $root $doc
    if (-not (Test-Path $src)) { Fail "Missing legal document $doc" }
    Copy-Item $src (Join-Path $stage $doc) -Force
}

# ---------------------------------------------------------------------------
# 3. Portable stage (sibling portable.flag enables self-contained data\ mode)
# ---------------------------------------------------------------------------
Copy-Item (Join-Path $stage "*") $portableStage -Recurse -Force
Set-Content -Path (Join-Path $portableStage "portable.flag") -Value "" -Encoding ASCII

$portable = Join-Path $dist "ObserverDL-$Version-win64-portable.zip"
Compress-Archive -Path (Join-Path $portableStage "*") -DestinationPath $portable -CompressionLevel Optimal
if (-not (Test-Path $portable)) { Fail "Portable zip was not created" }

# ---------------------------------------------------------------------------
# 4. Per-user Inno Setup installer (optional when ISCC is unavailable)
# ---------------------------------------------------------------------------
$setupExe = Join-Path $dist "ObserverDL-$Version-win64-setup.exe"
$installerBuilt = $false

if (-not $SkipInstaller) {
    if (-not $InnoCompiler) {
        $candidates = @(
            "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
            "C:\Program Files\Inno Setup 6\ISCC.exe",
            (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
        )
        $InnoCompiler = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    }
    if (-not $InnoCompiler -or -not (Test-Path $InnoCompiler)) {
        Write-Warning "Inno Setup 6 (ISCC.exe) not found; skipping installer. Pass -InnoCompiler or install JRSoftware.InnoSetup, or use -SkipInstaller to silence this warning."
    } else {
        Write-Host "Compiling the per-user installer..."
        & $InnoCompiler "/DMyAppVersion=$Version" "/DStageDir=$stage" "/DOutputDir=$dist" "installer\observerdl.iss"
        if ($LASTEXITCODE -ne 0) { Fail "Inno Setup compilation failed" }
        if (-not (Test-Path $setupExe)) { Fail "Inno Setup did not produce $setupExe" }
        $installerBuilt = $true
    }
}

# ---------------------------------------------------------------------------
# 5. Checksums
# ---------------------------------------------------------------------------
$artifacts = @()
if ($installerBuilt) { $artifacts += $setupExe }
$artifacts += $portable

$lines = foreach ($file in $artifacts) {
    $hash = (Get-FileHash $file -Algorithm SHA256).Hash
    "$hash  $(Split-Path -Leaf $file)"
}
$checksums = Join-Path $dist "SHA256SUMS.txt"
Set-Content -Path $checksums -Value $lines -Encoding ASCII

Write-Host ""
Write-Host "Built ObserverDL ${Version}:"
foreach ($file in $artifacts) {
    Write-Host "  $file"
}
Write-Host "  $checksums"
if (-not $installerBuilt) {
    Write-Host "  (installer skipped; portable zip only)"
}
