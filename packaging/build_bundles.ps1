[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [Alias('OutputDir')][string]$OutDir = '',
    [string]$LlvmMingwDir = ''
)

$ErrorActionPreference = 'Stop'
$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot 'target\packages'
}
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$Name = 'DDEAsim-win-x64'
$Bundle = Join-Path $OutDir $Name
$Archive = Join-Path $OutDir "$Name.zip"
# 不清空输出目录；保留历史包及用户可能在解压目录中保存的工程。
if ((Test-Path -LiteralPath $Bundle) -or (Test-Path -LiteralPath $Archive)) {
    throw "目标已存在：$Bundle 或 $Archive。请用 -OutDir 指定新的输出目录。"
}

function Invoke-Checked([string]$FilePath, [string[]]$Arguments) {
    Push-Location -LiteralPath $RepoRoot
    try {
        & $FilePath @Arguments
        if ($LASTEXITCODE -ne 0) {
            throw "命令执行失败（退出码 ${LASTEXITCODE}）：$FilePath $($Arguments -join ' ')"
        }
    } finally {
        Pop-Location
    }
}

function Write-Manifest([string]$Path, $Value) {
    $json = ($Value | ConvertTo-Json -Depth 5) + "`n"
    [System.IO.File]::WriteAllText($Path, $json, [System.Text.UTF8Encoding]::new($false))
}

if (-not $SkipBuild) {
    Write-Host '[打包] 构建工作台与原生发布程序…'
    Invoke-Checked 'pnpm' @('-r', '--if-present', 'build')
    Invoke-Checked 'cargo' @('build', '--release', '--workspace', '--locked')
}

$Release = Join-Path $RepoRoot 'target\release'
$Ui = Join-Path $RepoRoot 'ui\packages\workbench\dist'
$Fixtures = Join-Path $RepoRoot 'tests\app\fixtures'
$Tools = @(
    'ddea.exe', 'ddea_worker.exe', 'ddea_spice.exe', 'ddea_diff.exe',
    'ddea_llc.exe', 'ddea_cblock_runner.exe', 'ddea_g1_firmware.dll'
)
foreach ($file in @('desktop_host.exe') + $Tools) {
    if (-not (Test-Path -LiteralPath (Join-Path $Release $file) -PathType Leaf)) {
        throw "发布目录 $Release 缺少 $file，请先构建完整工作区。"
    }
}
if (-not (Test-Path -LiteralPath (Join-Path $Ui 'index.html') -PathType Leaf)) {
    throw "未找到工作台构建产物：$Ui。"
}
$Loader = Join-Path $Release 'WebView2Loader.dll'
$HasLoader = Test-Path -LiteralPath $Loader -PathType Leaf

$DefaultLlvm = Join-Path $PSScriptRoot 'toolchain\llvm-mingw'
if (-not $LlvmMingwDir -and (Test-Path -LiteralPath $DefaultLlvm -PathType Container)) {
    $LlvmMingwDir = $DefaultLlvm
}
if ($LlvmMingwDir) {
    $LlvmMingwDir = (Resolve-Path -LiteralPath $LlvmMingwDir).Path
    if (-not (Test-Path -LiteralPath (Join-Path $LlvmMingwDir 'bin\clang.exe') -PathType Leaf)) {
        throw "指定的 LLVM-MinGW 工具链缺少 bin\clang.exe：$LlvmMingwDir。"
    }
}

Write-Host "[打包] 准备统一工作台：$Bundle"
New-Item -ItemType Directory -Path $Bundle | Out-Null
$Runtime = Join-Path $Bundle 'runtime'
New-Item -ItemType Directory -Path $Runtime | Out-Null
Copy-Item -LiteralPath (Join-Path $Release 'desktop_host.exe') -Destination (Join-Path $Bundle 'DDEAsim.exe')
foreach ($file in $Tools) {
    Copy-Item -LiteralPath (Join-Path $Release $file) -Destination $Runtime
}
if ($HasLoader) {
    Copy-Item -LiteralPath $Loader -Destination $Bundle
}
Copy-Item -LiteralPath $Ui -Destination (Join-Path $Bundle 'ui') -Recurse
Copy-Item -LiteralPath $Fixtures -Destination (Join-Path $Bundle 'fixtures') -Recurse
Copy-Item -LiteralPath (Join-Path $RepoRoot 'tests\platform\fixtures\pi.ddea') -Destination (Join-Path $Bundle 'fixtures')
$Pfc = Join-Path $Bundle 'fixtures\pfc'
New-Item -ItemType Directory -Path $Pfc | Out-Null
foreach ($case in 'warm', 'cold', 'fault') {
    Copy-Item -LiteralPath (Join-Path $RepoRoot "tests\g3\pfc\$case.json") -Destination $Pfc
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot '使用说明.txt') -Destination $Bundle
Write-Manifest (Join-Path $Bundle 'bundle.json') ([ordered]@{
    name = 'DDEAsim'
    mode = 'circuit'
    standalone = $false
    peerUnavailable = $false
})

# 便携包不能固化打包机的绝对路径。没有随包工具链时，在目标机器上探测。
$Toolchain = Join-Path $Bundle 'toolchain'
New-Item -ItemType Directory -Path $Toolchain | Out-Null
$Bundled = [bool]$LlvmMingwDir
if ($Bundled) {
    Copy-Item -LiteralPath $LlvmMingwDir -Destination (Join-Path $Toolchain 'llvm-mingw') -Recurse
}
$ToolchainPath = Join-Path $Toolchain 'toolchain.json'
Write-Manifest $ToolchainPath ([ordered]@{
    schemaVersion = '1.0'
    bundled = $Bundled
    llvmMingwPresent = $Bundled
    detectedToolchain = if ($Bundled) { 'clang-mingw-bundled' } else { 'host-auto' }
    clangPath = if ($Bundled) { 'toolchain/llvm-mingw/bin/clang.exe' } else { $null }
    lldbPath = if (Test-Path -LiteralPath (Join-Path $Toolchain 'llvm-mingw\bin\lldb.exe')) { 'toolchain/llvm-mingw/bin/lldb.exe' } else { $null }
    msvcClPath = $null
    profiles = [ordered]@{ debug = @('-O0', '-g'); release = @('-O2') }
})

$GenArgs = @(
    '-B', '-X', 'utf8', (Join-Path $PSScriptRoot 'generate_licenses.py'),
    '--repo-root', $RepoRoot, '--out-dir', $Bundle, '--toolchain-json', $ToolchainPath
)
if ($HasLoader) { $GenArgs += '--webview2-loader-bundled' }
if ($Bundled) { $GenArgs += '--llvm-mingw-bundled' }
Invoke-Checked 'python' $GenArgs

Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    $Bundle, $Archive, [System.IO.Compression.CompressionLevel]::Optimal, $true, [System.Text.Encoding]::UTF8
)
Write-Host "[打包] 已生成 $Archive"
