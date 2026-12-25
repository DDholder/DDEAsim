[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$OutDir = "",
    [string]$LlvmMingwDir = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot "target\packages"
}

$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Invoke-Checked {
    param(
        [string]$FilePath,
        [string[]]$Arguments,
        [string]$WorkingDirectory
    )
    Push-Location $WorkingDirectory
    try {
        & $FilePath @Arguments
        if ($LASTEXITCODE -ne 0) {
            throw "Command failed with exit code ${LASTEXITCODE}: $FilePath $($Arguments -join ' ')"
        }
    }
    finally {
        Pop-Location
    }
}

function Find-Executable {
    param(
        [string]$Name,
        [string[]]$Fallbacks = @()
    )
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd -and (Test-Path $cmd.Source)) {
        return $cmd.Source
    }
    foreach ($candidate in $Fallbacks) {
        if ($candidate -and (Test-Path $candidate)) {
            return (Resolve-Path $candidate).Path
        }
    }
    return $null
}

if (-not $SkipBuild) {
    Write-Host "[packaging] Building UI workspace (pnpm -r --if-present build)..."
    Invoke-Checked -FilePath "pnpm" -Arguments @("-r", "--if-present", "build") -WorkingDirectory $RepoRoot

    Write-Host "[packaging] Building Rust release workspace (cargo build --release --workspace --locked)..."
    Invoke-Checked -FilePath "cargo" -Arguments @("build", "--release", "--workspace", "--locked") -WorkingDirectory $RepoRoot
}

$ReleaseDir = Join-Path $RepoRoot "target\release"
$UiDistDir = Join-Path $RepoRoot "ui\packages\workbench\dist"
$FixturesDir = Join-Path $RepoRoot "tests\app\fixtures"

$RequiredBinaries = @(
    "desktop_host.exe",
    "ddea.exe",
    "ddea_worker.exe",
    "ddea_spice.exe",
    "ddea_diff.exe",
    "ddea_llc.exe",
    "ddea_cblock_runner.exe",
    "ddea_g1_firmware.dll"
)

foreach ($bin in $RequiredBinaries) {
    $binPath = Join-Path $ReleaseDir $bin
    if (-not (Test-Path $binPath)) {
        throw "Required release binary missing: $binPath. Run cargo build --release --workspace --locked first."
    }
}

if (-not (Test-Path (Join-Path $UiDistDir "index.html"))) {
    throw "UI dist missing: $(Join-Path $UiDistDir 'index.html'). Run pnpm -r --if-present build first."
}

if (-not (Test-Path $FixturesDir)) {
    throw "Fixtures directory missing: $FixturesDir"
}

$OptionalWebView2Loader = Join-Path $ReleaseDir "WebView2Loader.dll"
$HasWebView2Loader = Test-Path $OptionalWebView2Loader

$BundledLlvmMingwSource = $null
if (-not [string]::IsNullOrWhiteSpace($LlvmMingwDir)) {
    if (-not (Test-Path $LlvmMingwDir)) {
        throw "Specified -LlvmMingwDir does not exist: $LlvmMingwDir"
    }
    $BundledLlvmMingwSource = (Resolve-Path $LlvmMingwDir).Path
} elseif (Test-Path (Join-Path $PSScriptRoot "toolchain\llvm-mingw")) {
    $BundledLlvmMingwSource = (Resolve-Path (Join-Path $PSScriptRoot "toolchain\llvm-mingw")).Path
}

$HostClang = Find-Executable -Name "clang.exe" -Fallbacks @("C:\Program Files\LLVM\bin\clang.exe")
$HostLldb = Find-Executable -Name "lldb.exe" -Fallbacks @("C:\Program Files\LLVM\bin\lldb.exe")
$HostMsvcCl = Find-Executable -Name "cl.exe"

$DetectedToolchain = if ($BundledLlvmMingwSource) {
    "clang-mingw-bundled"
} elseif ($HostClang) {
    "clang"
} elseif ($HostMsvcCl) {
    "msvc"
} else {
    "none"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Add-Type -AssemblyName System.IO.Compression.FileSystem

$Bundles = @(
    @{
        Name = "DDEACircuit"
        Mode = "circuit"
        CmdName = "DDEACircuit.cmd"
    },
    @{
        Name = "DDEAControl"
        Mode = "control"
        CmdName = "DDEAControl.cmd"
    }
)

foreach ($bundle in $Bundles) {
    $bundleFolderName = "$($bundle.Name)-win-x64"
    $bundleDir = Join-Path $OutDir $bundleFolderName
    $zipPath = Join-Path $OutDir "$bundleFolderName.zip"

    Write-Host "[packaging] Staging $bundleFolderName..."
    if (Test-Path $bundleDir) {
        Remove-Item -Recurse -Force $bundleDir
    }
    if (Test-Path $zipPath) {
        Remove-Item -Force $zipPath
    }
    New-Item -ItemType Directory -Force -Path $bundleDir | Out-Null

    # 1. Runtime binaries
    foreach ($bin in $RequiredBinaries) {
        Copy-Item -Path (Join-Path $ReleaseDir $bin) -Destination (Join-Path $bundleDir $bin) -Force
    }
    if ($HasWebView2Loader) {
        Copy-Item -Path $OptionalWebView2Loader -Destination (Join-Path $bundleDir "WebView2Loader.dll") -Force
    }

    # 2. Launcher .cmd + standalone single-editor bundle.json
    $cmdContent = "@echo off`r`nsetlocal`r`n`"%~dp0desktop_host.exe`" --mode $($bundle.Mode) --peer-unavailable %*`r`n"
    [System.IO.File]::WriteAllText((Join-Path $bundleDir $bundle.CmdName), $cmdContent, $Utf8NoBom)

    $bundleJsonObj = [ordered]@{
        mode = $bundle.Mode
        standalone = $true
        peerUnavailable = $true
    }
    $bundleJson = ($bundleJsonObj | ConvertTo-Json -Depth 4) + "`n"
    [System.IO.File]::WriteAllText((Join-Path $bundleDir "bundle.json"), $bundleJson, $Utf8NoBom)

    # 3. Web UI dist -> ui/
    $targetUiDir = Join-Path $bundleDir "ui"
    New-Item -ItemType Directory -Force -Path $targetUiDir | Out-Null
    Copy-Item -Path (Join-Path $UiDistDir "*") -Destination $targetUiDir -Recurse -Force

    # 4. Built-in fixtures -> fixtures/
    $targetFixturesDir = Join-Path $bundleDir "fixtures"
    New-Item -ItemType Directory -Force -Path $targetFixturesDir | Out-Null
    Copy-Item -Path (Join-Path $FixturesDir "*") -Destination $targetFixturesDir -Recurse -Force

    # 5. C Toolchain config -> toolchain/toolchain.json (plus optional bundled llvm-mingw)
    $targetToolchainDir = Join-Path $bundleDir "toolchain"
    New-Item -ItemType Directory -Force -Path $targetToolchainDir | Out-Null

    $llvmBundled = $false
    $bundledRelClang = $null
    $bundledRelLldb = $null
    if ($BundledLlvmMingwSource) {
        $targetLlvmDir = Join-Path $targetToolchainDir "llvm-mingw"
        Copy-Item -Path $BundledLlvmMingwSource -Destination $targetLlvmDir -Recurse -Force
        $llvmBundled = $true
        if (Test-Path (Join-Path $targetLlvmDir "bin\clang.exe")) {
            $bundledRelClang = "toolchain/llvm-mingw/bin/clang.exe"
        }
        if (Test-Path (Join-Path $targetLlvmDir "bin\lldb.exe")) {
            $bundledRelLldb = "toolchain/llvm-mingw/bin/lldb.exe"
        }
    }

    $toolchainConfig = [ordered]@{
        schemaVersion = "1.0"
        bundled = $llvmBundled
        llvmMingwPresent = $llvmBundled
        detectedToolchain = $DetectedToolchain
        clangPath = if ($bundledRelClang) { $bundledRelClang } else { $HostClang }
        lldbPath = if ($bundledRelLldb) { $bundledRelLldb } else { $HostLldb }
        msvcClPath = $HostMsvcCl
        profiles = [ordered]@{
            debug = @("-O0", "-g")
            release = @("-O2")
        }
    }
    $toolchainJsonPath = Join-Path $targetToolchainDir "toolchain.json"
    $toolchainJson = ($toolchainConfig | ConvertTo-Json -Depth 5) + "`n"
    [System.IO.File]::WriteAllText($toolchainJsonPath, $toolchainJson, $Utf8NoBom)

    # 6. Third-party license inventory
    $genArgs = @(
        "-B",
        (Join-Path $PSScriptRoot "generate_licenses.py"),
        "--repo-root", $RepoRoot,
        "--out-dir", $bundleDir,
        "--toolchain-json", $toolchainJsonPath
    )
    if ($HasWebView2Loader) {
        $genArgs += "--webview2-loader-bundled"
    }
    if ($llvmBundled) {
        $genArgs += "--llvm-mingw-bundled"
    }
    Invoke-Checked -FilePath "python" -Arguments $genArgs -WorkingDirectory $RepoRoot

    # 7. Portable zip archive
    Write-Host "[packaging] Archiving $zipPath..."
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $bundleDir,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $true
    )
}

Write-Host "[packaging] Done. Packages generated under $OutDir"
