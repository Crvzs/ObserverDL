# Packages clean, upload-ready browser extension archives under dist/:
#   - dist/observerdl-chromium-cws-<version>.zip  (Chrome Web Store; "key" stripped)
#   - dist/observerdl-firefox-amo-<version>.zip   (Firefox AMO; gecko.id preserved)
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-extension.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-extension.ps1 -Version 0.1.1
#
# Only runtime files are copied (manifest.json, background.js, content.js,
# popup.html, popup.js, popup.css, icons/icon{16,32,48,128}.png). The on-disk
# extension/chromium/manifest.json is never modified; "key" is stripped only
# from the staged copy inside the CWS archive. Manifest versions are synced to
# the workspace Cargo.toml version (three-part semver).

[CmdletBinding()]
param(
    [string]$Version = ""
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Fail([string]$message) {
    Write-Error $message
    exit 1
}

if (-not $Version) {
    $match = Select-String -Path "Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1
    if (-not $match) { Fail "Could not read the workspace version from Cargo.toml" }
    $Version = $match.Matches[0].Groups[1].Value.Trim()
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    Fail "Version '$Version' is not a three-part semver (X.Y.Z)."
}

$runtimeFiles = @(
    "manifest.json",
    "background.js",
    "content.js",
    "popup.html",
    "popup.js",
    "popup.css",
    "icons/icon16.png",
    "icons/icon32.png",
    "icons/icon48.png",
    "icons/icon128.png"
)

$iconSizes = @{
    "icons/icon16.png" = 16
    "icons/icon32.png" = 32
    "icons/icon48.png" = 48
    "icons/icon128.png" = 128
}

function Assert-PngDimensions([string]$Path, [int]$Expected) {
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 24) { throw "$Path is too small to be a PNG" }
    $signature = @(0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
    for ($index = 0; $index -lt 8; $index++) {
        if ($bytes[$index] -ne $signature[$index]) { throw "$Path is not a PNG" }
    }
    [uint32]$width = ([uint32]$bytes[16] -shl 24) -bor ([uint32]$bytes[17] -shl 16) -bor ([uint32]$bytes[18] -shl 8) -bor [uint32]$bytes[19]
    [uint32]$height = ([uint32]$bytes[20] -shl 24) -bor ([uint32]$bytes[21] -shl 16) -bor ([uint32]$bytes[22] -shl 8) -bor [uint32]$bytes[23]
    if ($width -ne [uint32]$Expected -or $height -ne [uint32]$Expected) {
        throw "$Path is ${width}x${height}, expected ${Expected}x${Expected}"
    }
}

function Stage-Extension {
    param(
        [string]$Browser,
        [string]$StageDir,
        [bool]$StripKey,
        [bool]$RequireGeckoId
    )

    $sourceRoot = Join-Path (Join-Path $root "extension") $Browser
    foreach ($relative in $runtimeFiles) {
        $source = Join-Path $sourceRoot $relative
        if (-not (Test-Path $source -PathType Leaf)) {
            Fail "Missing runtime extension file: $source"
        }
        $destination = Join-Path $StageDir $relative
        $parent = Split-Path -Parent $destination
        if (-not (Test-Path $parent)) {
            New-Item -ItemType Directory -Force -Path $parent | Out-Null
        }
        Copy-Item $source $destination -Force
        if ($iconSizes.ContainsKey($relative)) {
            Assert-PngDimensions -Path $destination -Expected $iconSizes[$relative]
        }
    }

    $manifestPath = Join-Path $StageDir "manifest.json"
    $manifest = Get-Content $manifestPath -Raw | ConvertFrom-Json
    if ($manifest.manifest_version -ne 3) { Fail "$Browser manifest is not Manifest V3" }
    $manifest.version = $Version

    if ($StripKey) {
        # Chrome Web Store rejects uploads containing "key" in manifest.json.
        $manifest.PSObject.Properties.Remove("key")
        if ($manifest.PSObject.Properties.Name -contains "key") {
            Fail "Failed to strip key from packaged $Browser manifest"
        }
    }

    if ($RequireGeckoId) {
        $geckoId = $manifest.browser_specific_settings.gecko.id
        if (-not $geckoId) {
            Fail "$Browser manifest is missing browser_specific_settings.gecko.id"
        }
    }

    $json = ($manifest | ConvertTo-Json -Depth 20) + "`n"
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($manifestPath, $json, $utf8NoBom)
}

$dist = Join-Path $root "dist"
if (-not (Test-Path $dist)) {
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
}

$stagingRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("observerdl-ext-" + [guid]::NewGuid().ToString("N"))
$chromiumStage = Join-Path $stagingRoot "chromium"
$firefoxStage = Join-Path $stagingRoot "firefox"
New-Item -ItemType Directory -Force -Path $chromiumStage, $firefoxStage | Out-Null

try {
    Stage-Extension -Browser "chromium" -StageDir $chromiumStage -StripKey $true -RequireGeckoId $false
    Stage-Extension -Browser "firefox" -StageDir $firefoxStage -StripKey $false -RequireGeckoId $true

    $chromiumZip = Join-Path $dist "observerdl-chromium-cws-$Version.zip"
    $firefoxZip = Join-Path $dist "observerdl-firefox-amo-$Version.zip"
    Compress-Archive -Path (Join-Path $chromiumStage "*") -DestinationPath $chromiumZip -CompressionLevel Optimal -Force
    Compress-Archive -Path (Join-Path $firefoxStage "*") -DestinationPath $firefoxZip -CompressionLevel Optimal -Force

    foreach ($archive in @($chromiumZip, $firefoxZip)) {
        if (-not (Test-Path $archive -PathType Leaf)) { Fail "Archive was not created: $archive" }
        if ((Get-Item $archive).Length -le 0) { Fail "Archive is empty: $archive" }
    }

    Write-Host "Packaged ObserverDL $Version browser extension archives:"
    Write-Host "  $chromiumZip"
    Write-Host "  $firefoxZip"
} finally {
    if (Test-Path $stagingRoot) {
        Remove-Item $stagingRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
