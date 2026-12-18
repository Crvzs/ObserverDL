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
#   2. stages binaries, verifies none import dynamic MSVC runtime DLLs
#      (VCRUNTIME140*, MSVCP140*, ...), and stages the unpacked extension/ and
#      legal notices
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

# Pure PowerShell PE import-table reader (no dumpbin dependency). Returns the
# DLL names referenced by the image's Import Directory.
function Convert-PeRvaToOffset {
    param(
        [uint32]$Rva,
        [object[]]$Sections,
        [int]$FileLength
    )
    foreach ($section in $Sections) {
        $span = $section.VirtualSize
        if ($section.SizeOfRawData -gt $span) { $span = $section.SizeOfRawData }
        $start = [uint64]$section.VirtualAddress
        $rva64 = [uint64]$Rva
        if ($rva64 -ge $start -and $rva64 -lt ($start + $span)) {
            $offset = [uint64]$section.PointerToRawData + ($rva64 - $start)
            if ($offset -ge [uint64]$FileLength) {
                throw "RVA mapping points outside the file"
            }
            return [int]$offset
        }
    }
    throw ("RVA 0x{0:X8} is not mapped by any PE section" -f $Rva)
}

function Get-PeImportNames {
    param([Parameter(Mandatory = $true)][string]$Path)

    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40) { throw "file is too small to be a PE image" }
    if ($bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) { throw "missing MZ signature" }

    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($peOffset -lt 0 -or ($peOffset + 24) -gt $bytes.Length) {
        throw "invalid PE header offset"
    }
    if ($bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45 -or
        $bytes[$peOffset + 2] -ne 0 -or $bytes[$peOffset + 3] -ne 0) {
        throw "missing PE signature"
    }

    $numberOfSections = [BitConverter]::ToUInt16($bytes, $peOffset + 6)
    $sizeOfOptionalHeader = [BitConverter]::ToUInt16($bytes, $peOffset + 20)
    $optionalOffset = $peOffset + 24
    if (($optionalOffset + $sizeOfOptionalHeader) -gt $bytes.Length) {
        throw "truncated optional header"
    }

    $magic = [BitConverter]::ToUInt16($bytes, $optionalOffset)
    if ($magic -eq 0x20B) {
        $dataDirectoryOffset = $optionalOffset + 112
    } elseif ($magic -eq 0x10B) {
        $dataDirectoryOffset = $optionalOffset + 96
    } else {
        throw ("unknown optional header magic 0x{0:X4}" -f $magic)
    }

    if (($dataDirectoryOffset + 12) -gt $bytes.Length) { throw "truncated data directories" }
    $numberOfRvaAndSizes = [BitConverter]::ToUInt32($bytes, $dataDirectoryOffset - 4)
    if ($numberOfRvaAndSizes -le 1) { throw "PE image has no import directory entry" }
    $importDirectoryRva = [BitConverter]::ToUInt32($bytes, $dataDirectoryOffset + 8)
    if ($importDirectoryRva -eq 0) { return @() }

    $sectionTableOffset = $optionalOffset + $sizeOfOptionalHeader
    if (($sectionTableOffset + ($numberOfSections * 40)) -gt $bytes.Length) {
        throw "truncated section table"
    }
    $sections = @()
    for ($index = 0; $index -lt $numberOfSections; $index++) {
        $entry = $sectionTableOffset + ($index * 40)
        $sections += [pscustomobject]@{
            VirtualSize = [uint64][BitConverter]::ToUInt32($bytes, $entry + 8)
            VirtualAddress = [uint64][BitConverter]::ToUInt32($bytes, $entry + 12)
            SizeOfRawData = [uint64][BitConverter]::ToUInt32($bytes, $entry + 16)
            PointerToRawData = [uint64][BitConverter]::ToUInt32($bytes, $entry + 20)
        }
    }

    $tableOffset = Convert-PeRvaToOffset -Rva $importDirectoryRva -Sections $sections -FileLength $bytes.Length
    $names = @()
    while (($tableOffset + 20) -le $bytes.Length) {
        $originalFirstThunk = [BitConverter]::ToUInt32($bytes, $tableOffset)
        $nameRva = [BitConverter]::ToUInt32($bytes, $tableOffset + 12)
        $firstThunk = [BitConverter]::ToUInt32($bytes, $tableOffset + 16)
        if ($originalFirstThunk -eq 0 -and $nameRva -eq 0 -and $firstThunk -eq 0) { break }
        if ($nameRva -eq 0) { throw "import descriptor is missing a DLL name RVA" }
        $nameOffset = Convert-PeRvaToOffset -Rva $nameRva -Sections $sections -FileLength $bytes.Length
        $end = $nameOffset
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
        if ($end -ge $bytes.Length) { throw "unterminated DLL name string" }
        $names += [System.Text.Encoding]::ASCII.GetString($bytes, $nameOffset, $end - $nameOffset)
        $tableOffset += 20
    }
    return $names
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

# Every shipped binary must statically link the MSVC C/C++ runtime so fresh
# Windows 10/11 installs need no Visual C++ Redistributable. Fail the release
# build if a binary imports any dynamic MSVC runtime DLL.
$forbiddenRuntimeRegex = '^(vcruntime|msvcp|msvcr|concrt|vccorlib|vcomp|mfc)'
foreach ($name in $binaries) {
    $staged = Join-Path $stage $name
    try {
        $imports = @(Get-PeImportNames -Path $staged)
    } catch {
        Fail "Could not parse PE imports for ${name}: $_"
    }
    if ($imports.Count -eq 0) {
        Fail "PE import table for $name is empty or unreadable"
    }
    $forbidden = @($imports | Where-Object { $_ -match $forbiddenRuntimeRegex })
    if ($forbidden.Count -gt 0) {
        Fail ("{0} imports forbidden MSVC runtime DLL(s): {1}. Static CRT linking (+crt-static) is required; see .cargo/config.toml." -f $name, ($forbidden -join ", "))
    }
}
Write-Host "Verified zero dynamic MSVC runtime imports for $($binaries.Count) release binaries."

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
