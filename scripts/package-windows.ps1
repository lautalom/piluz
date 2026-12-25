#Requires -Version 7.0
<#
.SYNOPSIS
Package a built piluz.exe for Windows x86_64: a portable ZIP, a .tar.zst, and checksums.

.DESCRIPTION
Both archives hold piluz.exe, LICENSE and THIRD_PARTY_NOTICES.md at the root. rune-update looks
for piluz.exe there when it unpacks the .tar.zst, which is skipped when zstd is not installed.

Set PILUZ_WIN_CERT_PFX to the path of a .pfx file, and PILUZ_WIN_CERT_PASSWORD to its password if
it has one, to sign piluz.exe with signtool. Without PILUZ_WIN_CERT_PFX it stays unsigned.

.PARAMETER Bin
The built executable. Defaults to target\release\piluz.exe.

.PARAMETER Version
Defaults to the workspace version in Cargo.toml.

.PARAMETER Out
The output directory. Defaults to dist\windows.
#>
param(
    [string]$Bin = "",
    [string]$Version = "",
    [string]$Out = ""
)

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$root = Split-Path -Parent $PSScriptRoot

function Get-WorkspaceVersion {
    $manifest = Get-Content -Raw -LiteralPath (Join-Path $root 'Cargo.toml')
    $section = [regex]::Match($manifest, '(?ms)^\[workspace\.package\]\s*$(.*?)(?=^\[|\z)')
    [regex]::Match($section.Groups[1].Value, '(?m)^version\s*=\s*"([^"]*)"').Groups[1].Value
}

function Find-SignTool {
    $command = Get-Command signtool -CommandType Application -ErrorAction Ignore | Select-Object -First 1
    if ($command) { return $command.Source }
    # The Windows SDK does not put signtool on PATH.
    $kits = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    if (-not $kits) { return $null }
    Get-ChildItem -Path (Join-Path $kits 'Windows Kits/10/bin/10.*/x64/signtool.exe') -ErrorAction Ignore |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}

function Get-Sha256([string]$Path) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

if (-not $Bin) { $Bin = Join-Path $root 'target' 'release' 'piluz.exe' }
if (-not $Version) { $Version = Get-WorkspaceVersion }
if (-not $Out) { $Out = Join-Path $root 'dist' 'windows' }

if ($Version -cnotmatch '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?\z') {
    throw "package-windows: invalid version: '$Version'"
}
if (-not (Test-Path -LiteralPath $Bin -PathType Leaf)) {
    throw "package-windows: no such file: $Bin"
}

$null = New-Item -ItemType Directory -Force -Path $Out
$Out = (Resolve-Path -LiteralPath $Out).ProviderPath
# Everything is built in $stage, on the same volume as $Out, and moved at the end. A run that fails
# before the moves leaves earlier outputs as they were.
$stage = Join-Path $Out ".staging.$([guid]::NewGuid().ToString('N'))"
$payload = Join-Path $stage 'payload'
$files = 'piluz.exe', 'LICENSE', 'THIRD_PARTY_NOTICES.md'
$base = "piluz-$Version-windows-x86_64"
$sums = Join-Path $stage 'SHA256SUMS.txt'

try {
    $null = New-Item -ItemType Directory -Path $payload
    $exe = Join-Path $payload 'piluz.exe'
    Copy-Item -LiteralPath $Bin -Destination $exe
    foreach ($name in 'LICENSE', 'THIRD_PARTY_NOTICES.md') {
        Copy-Item -LiteralPath (Join-Path $root $name) -Destination $payload
    }

    if ($env:PILUZ_WIN_CERT_PFX) {
        if (-not (Test-Path -LiteralPath $env:PILUZ_WIN_CERT_PFX -PathType Leaf)) {
            throw 'package-windows: PILUZ_WIN_CERT_PFX does not name a file'
        }
        $signtool = Find-SignTool
        if (-not $signtool) { throw 'package-windows: PILUZ_WIN_CERT_PFX is set but signtool was not found' }
        $signArgs = @('sign', '/fd', 'sha256', '/tr', 'http://timestamp.digicert.com', '/td', 'sha256',
            '/f', $env:PILUZ_WIN_CERT_PFX)
        if ($env:PILUZ_WIN_CERT_PASSWORD) { $signArgs += '/p', $env:PILUZ_WIN_CERT_PASSWORD }
        # The arguments hold the password, so they stay out of every message.
        & $signtool @signArgs $exe
        if ($LASTEXITCODE -ne 0) { throw "package-windows: signtool failed with exit code $LASTEXITCODE" }
    }
    else {
        Write-Host 'package-windows: PILUZ_WIN_CERT_PFX is not set, piluz.exe is not signed'
    }

    $artifacts = @("$base.zip")
    $contents = $files | ForEach-Object { Join-Path $payload $_ }
    Compress-Archive -LiteralPath $contents -DestinationPath (Join-Path $stage "$base.zip") -CompressionLevel Optimal -Force

    if (Get-Command zstd -CommandType Application -ErrorAction Ignore) {
        # Relative paths, because GNU tar takes the `C:` of an absolute one for a host name. The tar
        # goes through a file, because PowerShell before 7.4 decodes piped bytes as text.
        Push-Location -LiteralPath $payload
        try {
            tar --format=ustar -cf ../payload.tar @files
            if ($LASTEXITCODE -ne 0) { throw "package-windows: tar failed with exit code $LASTEXITCODE" }
            zstd -q -19 -o "../$base.tar.zst" ../payload.tar
            if ($LASTEXITCODE -ne 0) { throw "package-windows: zstd failed with exit code $LASTEXITCODE" }
        }
        finally {
            Pop-Location
        }
        $artifacts += "$base.tar.zst"
    }
    else {
        Write-Host "package-windows: zstd was not found, skipping $base.tar.zst"
    }

    # LF line endings and no byte order mark, so `sha256sum -c` can read the list.
    $lines = $artifacts | ForEach-Object { "$(Get-Sha256 (Join-Path $stage $_))  $_`n" }
    [System.IO.File]::WriteAllText($sums, -join $lines, [System.Text.UTF8Encoding]::new($false))

    $listed = @([System.IO.File]::ReadAllLines($sums))
    if ($listed.Count -ne $artifacts.Count) { throw 'package-windows: SHA256SUMS.txt is incomplete' }
    foreach ($line in $listed) {
        $hash, $name = $line -split '  ', 2
        if ($hash -cnotmatch '^[0-9a-f]{64}\z' -or $hash -cne (Get-Sha256 (Join-Path $stage $name))) {
            throw "package-windows: checksum mismatch for $name"
        }
    }

    # Every step succeeded. Each move replaces the earlier file, checksums last. When one cannot be
    # replaced, such as a ZIP another program has open, the script stops there and the earlier
    # SHA256SUMS.txt stays.
    foreach ($name in $artifacts + 'SHA256SUMS.txt') {
        [System.IO.File]::Move((Join-Path $stage $name), (Join-Path $Out $name), $true)
    }
    # A .tar.zst from an earlier run is not in the new list, so it goes when this run made none.
    $stale = Join-Path $Out "$base.tar.zst"
    if ("$base.tar.zst" -notin $artifacts -and (Test-Path -LiteralPath $stale)) {
        Remove-Item -Force -LiteralPath $stale
    }
}
finally {
    if (Test-Path -LiteralPath $stage) { Remove-Item -Recurse -Force -LiteralPath $stage }
}
Write-Host "package-windows: wrote $($artifacts -join ', ') and SHA256SUMS.txt to $Out"
