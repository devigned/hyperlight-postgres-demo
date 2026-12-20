# SPDX-License-Identifier: Apache-2.0
#
# Download, SHA-256-verify, and unpack prebuilt Hyperlight PostgreSQL 17.4 SMP
# artifacts on Windows (WHP x86-64) with PowerShell and built-in tar.exe
# (no Rust toolchain, Docker/Podman, or gh authentication required).

[CmdletBinding()]
param(
    [string]$Version = $(if ($env:HLPG_VERSION) { $env:HLPG_VERSION } else { 'latest' }),
    [ValidateSet('auto', 'whp', 'kvm', 'mshv', 'hvf')]
    [string]$Hypervisor = $(if ($env:HLPG_HYPERVISOR) { $env:HLPG_HYPERVISOR } else { 'auto' }),
    [string]$OutDir = $(if ($env:HLPG_OUT_DIR) { $env:HLPG_OUT_DIR } else { '' }),
    [string]$Repo = $(if ($env:HLPG_REPO) { $env:HLPG_REPO } else { 'devigned/hyperlight-postgres-demo' }),
    [string]$BaseUrl = $(if ($env:HLPG_BASE_URL) { $env:HLPG_BASE_URL } else { '' }),
    [switch]$WithKernel
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'

if (-not $OutDir) {
    if ($PSScriptRoot) {
        $candidateRoot = Split-Path -Parent $PSScriptRoot
        if (Test-Path (Join-Path $candidateRoot 'Cargo.toml')) {
            $OutDir = Join-Path $candidateRoot '.build'
        }
    }
    if (-not $OutDir) {
        $OutDir = '.build'
    }
}

if ($Hypervisor -eq 'auto') {
    $osArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
    if ($IsMacOS -and $osArch -eq 'Arm64') {
        $Hypervisor = 'hvf'
    } elseif ($IsLinux -and $osArch -eq 'X64') {
        if ((Test-Path '/dev/mshv') -and -not (Test-Path '/dev/kvm')) {
            $Hypervisor = 'mshv'
        } else {
            $Hypervisor = 'kvm'
        }
    } elseif ($osArch -eq 'X64') {
        $Hypervisor = 'whp'
    } else {
        throw "Unsupported host architecture '$osArch'; pass -Hypervisor whp|kvm|mshv|hvf explicitly."
    }
}

switch ($Hypervisor) {
    'whp' {
        $HostArchive = 'hyperlight-postgres-demo-windows-x86_64-whp.zip'
        $InitrdArch  = 'x86_64'
        $KernelArch  = 'x86_64'
        $BinName     = 'hyperlight-postgres-demo.exe'
    }
    'kvm' {
        $HostArchive = 'hyperlight-postgres-demo-linux-x86_64-kvm.tar.gz'
        $InitrdArch  = 'x86_64'
        $KernelArch  = 'x86_64'
        $BinName     = 'hyperlight-postgres-demo'
    }
    'mshv' {
        $HostArchive = 'hyperlight-postgres-demo-linux-x86_64-mshv.tar.gz'
        $InitrdArch  = 'x86_64'
        $KernelArch  = 'x86_64'
        $BinName     = 'hyperlight-postgres-demo'
    }
    'hvf' {
        $HostArchive = 'hyperlight-postgres-demo-macos-aarch64-hvf.tar.gz'
        $InitrdArch  = 'aarch64'
        $KernelArch  = 'arm64'
        $BinName     = 'hyperlight-postgres-demo'
    }
}

$InitrdFile    = "postgres17-$InitrdArch.cpio"
$InitrdArchive = "$InitrdFile.tar.gz"
$KernelFile    = "elfloader_hyperlight-smp-$KernelArch"
$KernelArchive = "$KernelFile.tar.gz"

if ($Repo -notmatch '^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+$' `
    -or ($Repo -split '/') -contains '.' `
    -or ($Repo -split '/') -contains '..') {
    throw "Invalid -Repo '$Repo' (expected owner/repo)"
}

$tag = ''
if ($Version -ne 'latest') {
    $tag = if ($Version.StartsWith('v')) { $Version } else { "v$Version" }
    if ($tag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z._-]+)?$' -or $tag.Contains('..')) {
        throw "Invalid -Version '$Version' (expected 'latest' or semver tag such as v0.1.0)"
    }
}

if (-not $BaseUrl) {
    if ($Version -eq 'latest') {
        $BaseUrl = "https://github.com/$Repo/releases/latest/download"
    } else {
        $BaseUrl = "https://github.com/$Repo/releases/download/$tag"
    }
}
$BaseUrl = $BaseUrl.TrimEnd('/')

if ($BaseUrl -match '[\s\x00-\x1F\x7F\?#\\]') {
    throw "Invalid -BaseUrl '$BaseUrl' (contains whitespace, control, query, fragment, or backslash characters)"
}
if ($BaseUrl.StartsWith('http://', [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "Insecure cleartext -BaseUrl '$BaseUrl' (only https:// and file:/// are permitted)"
}
if (-not ($BaseUrl.StartsWith('https://', [System.StringComparison]::OrdinalIgnoreCase) `
    -or $BaseUrl.StartsWith('file:///', [System.StringComparison]::OrdinalIgnoreCase))) {
    throw "Invalid -BaseUrl '$BaseUrl' (expected https:// or file:///)"
}
$rawAfterScheme = $BaseUrl.Substring($BaseUrl.IndexOf('://') + 3)
if ("/$rawAfterScheme/" -match '/\.\.?/') {
    throw "Dot-segment traversal is not allowed in -BaseUrl '$BaseUrl'"
}
$parsedBaseUri = $null
if (-not [System.Uri]::TryCreate($BaseUrl, [System.UriKind]::Absolute, [ref]$parsedBaseUri) `
    -or $parsedBaseUri.Scheme -notin @('https', 'file')) {
    throw "Invalid URI in -BaseUrl '$BaseUrl'"
}

function Download-Asset {
    param([string]$Asset, [string]$DestPath)
    $url = "$BaseUrl/$Asset"
    Write-Host "downloading $url ..."
    if ($url.StartsWith('file://')) {
        $localSrc = ([System.Uri]$url).LocalPath
        Copy-Item -LiteralPath $localSrc -Destination $DestPath -Force
        return
    }
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $DestPath
}

function Assert-AssetSha256 {
    param([string]$Asset, [string]$FilePath, [string[]]$SumsLines)
    $want = $null
    foreach ($raw in $SumsLines) {
        $parts = ($raw.Trim() -split '\s+', 2)
        if ($parts.Count -ge 2) {
            $name = $parts[1].Trim().TrimStart('*')
            if ($name.StartsWith('./')) { $name = $name.Substring(2) }
            if ($name -eq $Asset) {
                $want = $parts[0].ToLowerInvariant()
                break
            }
        }
    }
    if (-not $want -or $want -notmatch '^[0-9a-f]{64}$') {
        throw "No valid 64-hex SHA-256 entry for '$Asset' in SHA256SUMS"
    }
    $got = (Get-FileHash -LiteralPath $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($got -ne $want) {
        throw "SHA-256 mismatch for ${Asset}: expected $want, got $got"
    }
    Write-Host "verified $Asset (sha256=$got)"
}

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("hlpg-dl-" + [System.IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $tmp -Force | Out-Null

try {
    $sumsPath = Join-Path $tmp 'SHA256SUMS'
    Download-Asset -Asset 'SHA256SUMS' -DestPath $sumsPath
    $sumsLines = Get-Content -LiteralPath $sumsPath

    $hostPkgPath = Join-Path $tmp $HostArchive
    Download-Asset -Asset $HostArchive -DestPath $hostPkgPath
    Assert-AssetSha256 -Asset $HostArchive -FilePath $hostPkgPath -SumsLines $sumsLines

    $initrdPkgPath = Join-Path $tmp $InitrdArchive
    Download-Asset -Asset $InitrdArchive -DestPath $initrdPkgPath
    Assert-AssetSha256 -Asset $InitrdArchive -FilePath $initrdPkgPath -SumsLines $sumsLines

    if ($WithKernel) {
        $kernelPkgPath = Join-Path $tmp $KernelArchive
        Download-Asset -Asset $KernelArchive -DestPath $kernelPkgPath
        Assert-AssetSha256 -Asset $KernelArchive -FilePath $kernelPkgPath -SumsLines $sumsLines
    }

    $stageHost   = Join-Path $tmp 'unpack-host'
    $stageInitrd = Join-Path $tmp 'unpack-initrd'
    New-Item -ItemType Directory -Path $stageHost, $stageInitrd, $OutDir -Force | Out-Null

    if ($HostArchive.EndsWith('.zip')) {
        Expand-Archive -LiteralPath $hostPkgPath -DestinationPath $stageHost -Force
    } else {
        & tar -xzf $hostPkgPath -C $stageHost
        if ($LASTEXITCODE -ne 0) { throw "tar extraction failed for $HostArchive" }
    }

    & tar -xzf $initrdPkgPath -C $stageInitrd
    if ($LASTEXITCODE -ne 0) { throw "tar extraction failed for $InitrdArchive" }

    $stagedBin    = Join-Path $stageHost $BinName
    $stagedInitrd = Join-Path $stageInitrd $InitrdFile
    if (-not (Test-Path -LiteralPath $stagedBin))    { throw "$HostArchive did not contain $BinName" }
    if (-not (Test-Path -LiteralPath $stagedInitrd)) { throw "$InitrdArchive did not contain $InitrdFile" }

    $destBin    = Join-Path $OutDir $BinName
    $destInitrd = Join-Path $OutDir $InitrdFile
    Copy-Item -LiteralPath $stagedBin -Destination $destBin -Force
    Move-Item -LiteralPath $stagedInitrd -Destination $destInitrd -Force

    if ($WithKernel) {
        $stageKernel = Join-Path $tmp 'unpack-kernel'
        New-Item -ItemType Directory -Path $stageKernel -Force | Out-Null
        & tar -xzf $kernelPkgPath -C $stageKernel
        if ($LASTEXITCODE -ne 0) { throw "tar extraction failed for $KernelArchive" }
        Copy-Item -LiteralPath (Join-Path $stageKernel $KernelFile) -Destination (Join-Path $OutDir $KernelFile) -Force
    }

    if (Get-Command Unblock-File -ErrorAction SilentlyContinue) {
        Unblock-File -LiteralPath $destBin -ErrorAction SilentlyContinue
    }
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

$binDisplay    = Join-Path $OutDir $BinName
$initrdDisplay = Join-Path $OutDir $InitrdFile

Write-Host ""
Write-Host "Ready in ${OutDir}:"
Write-Host "  binary: $binDisplay"
Write-Host "  initrd: $initrdDisplay"
Write-Host ""
Write-Host "Note: Windows Hypervisor Platform must be enabled (run once as Administrator if needed):"
Write-Host "  Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform"
Write-Host ""
Write-Host "Run a 4-vCPU PostgreSQL 17.4 server:"
Write-Host "  & `"$binDisplay`" serve --cpus 4 --port 15432"
Write-Host ""
Write-Host "Connect from another terminal with psql:"
Write-Host "  psql -h 127.0.0.1 -p 15432 -U postgres"
Write-Host ""
Write-Host "Or run a one-shot parallel SQL query:"
Write-Host "  & `"$binDisplay`" sql --cpus 4 -q `"SELECT version(), current_setting('max_parallel_workers_per_gather');`""
