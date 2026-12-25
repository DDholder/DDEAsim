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

$Target = if ($env:CARGO_TARGET_DIR) {
    if ([IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR }
    else { Join-Path $RepoRoot $env:CARGO_TARGET_DIR }
} else { Join-Path $RepoRoot 'target' }
$Release = Join-Path $Target 'release'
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
# 在示例目录中试运行后，本机记录和自动另存的 L1 副本仍归用户所有。
function Copy-BundleFixtures([string]$SourceDir, [string]$DestDir) {
    New-Item -ItemType Directory -Path $DestDir | Out-Null
    foreach ($entry in Get-ChildItem -LiteralPath $SourceDir) {
        if ($entry.Name -eq '.ddea_runs' -or $entry.Name -match '\.circuit-l1(-\d+)?\.ddec$') {
            continue
        }
        if ($entry.PSIsContainer) {
            Copy-BundleFixtures $entry.FullName (Join-Path $DestDir $entry.Name)
        } else {
            Copy-Item -LiteralPath $entry.FullName -Destination $DestDir
        }
    }
}
Copy-BundleFixtures $Fixtures (Join-Path $Bundle 'fixtures')
# 自编试片保留分析配置引用的相对目录与原始字节。
$PcbFixtures = Join-Path $Bundle 'fixtures\pcb'
foreach ($item in @(
    'analytical\strip_50mm.json', 'studies\t01.json', 'studies\neck.json', 'studies\v07.json',
    'coupons\v02_window.kicad_pcb', 'studies\v02.json', 'coupons\v05_thermal.kicad_pcb', 'studies\v05.json',
    'coupons\v09_four_layer.kicad_pcb', 'studies\v09.json', 'coupons\v10_loop.kicad_pcb', 'studies\v10.json'
)) {
    $destination = Join-Path $PcbFixtures $item
    [IO.Directory]::CreateDirectory((Split-Path -Parent $destination)) | Out-Null
    Copy-Item -LiteralPath (Join-Path $RepoRoot "tests\pcb\$item") -Destination $destination
}
# EKA 的独立源工程及原许可同目录提供，按清单逐件核对，排除其他第三方研究资料。
$PcbRoot = Join-Path $RepoRoot 'tests\pcb'
foreach ($entry in Get-Content -LiteralPath (Join-Path $PcbRoot 'SHA256SUMS') -Encoding UTF8) {
    if ($entry -notmatch '^([0-9a-f]{64})  (EKA-Buck-ab8d1e7/(?:KiCad/.+|LICENSE|README.md)|Buck负载实测.csv)$') { continue }
    $expected = $Matches[1]
    $relative = $Matches[2]
    $source = Join-Path $PcbRoot $relative
    if ((Get-FileHash -LiteralPath $source).Hash -ne $expected) { throw "EKA 演示原件校验失败 $relative" }
    $destination = Join-Path $PcbFixtures $relative
    [IO.Directory]::CreateDirectory((Split-Path -Parent $destination)) | Out-Null
    Copy-Item -LiteralPath $source -Destination $destination
}
foreach ($section in 'gnd', 'l101', 'l201') {
    foreach ($variant in 'a', 'b') {
        $relative = "studies\t04-$section-$variant.json"
        Copy-Item -LiteralPath (Join-Path $PcbRoot $relative) -Destination (Join-Path $PcbFixtures $relative)
    }
}
# 保留原验收工况的独立副本。工作台从空白电路启动，以下工况仅供手动打开。
$Example = Join-Path $Bundle 'fixtures\a3\v06_buck_coupled'
$Initial = Join-Path $Example 'buck_coupled.ddec'
$Circuit = Get-Content -LiteralPath $Initial -Encoding UTF8 -Raw | ConvertFrom-Json
$Change = $Circuit.experiment.step
$Circuit.experiment.PSObject.Properties.Remove('step')
$Device = $Circuit.components | Where-Object id -EQ 'Q1'
$Device.type = 'IGBT'
$Device | Add-Member -NotePropertyName thresholdVoltage -NotePropertyValue 5
$Circuit.experiment | Add-Member -NotePropertyName gateVoltage -NotePropertyValue 15
Write-Manifest $Initial $Circuit
$PwmExample = Get-Content -LiteralPath $Initial -Encoding UTF8 -Raw | ConvertFrom-Json
$PwmExample.experiment.endTime = 0.001
$Command = [ordered]@{ id = 'Step_PWM'; type = 'Step'; stepTime = 0.0004; initialValue = 0.2; finalValue = 0.7 }
$PwmExample.experiment | Add-Member -NotePropertyName dutySource -NotePropertyValue $Command
Write-Manifest (Join-Path $Example 'buck_pwm_step.ddec') $PwmExample
$Load = $Circuit.components | Where-Object id -EQ $Change.component
$Source = [ordered]@{ id = 'Step_load'; type = 'Step'; stepTime = $Change.time; initialValue = $Load.value; finalValue = $Change.value }
$Load.type = 'VariableResistor'
$Load.PSObject.Properties.Remove('value')
$Load | Add-Member -NotePropertyName resistanceSource -NotePropertyValue $Source.id
$Circuit.experiment | Add-Member -NotePropertyName signals -NotePropertyValue @($Source)
Write-Manifest (Join-Path $Example 'buck_load_step.ddec') $Circuit
Copy-Item -LiteralPath (Join-Path $RepoRoot 'tests\platform\fixtures\pi.ddea') -Destination (Join-Path $Bundle 'fixtures')
$Pfc = Join-Path $Bundle 'fixtures\pfc'
New-Item -ItemType Directory -Path $Pfc | Out-Null
foreach ($case in 'warm', 'cold', 'fault') {
    Copy-Item -LiteralPath (Join-Path $RepoRoot "tests\g3\pfc\$case.json") -Destination $Pfc
}
# 明确列出模型卡和合成示范库，不探测或下载打包机上的原厂模型、求解器。
$P4 = Join-Path $Bundle 'fixtures\p4'
New-Item -ItemType Directory -Path $P4 | Out-Null
foreach ($file in 'csd18543q3a.json', 'csd18543q3a-fast.json', 'double.json', 'demo.lib') {
    Copy-Item -LiteralPath (Join-Path $RepoRoot "tests\platform\p4\$file") -Destination $P4
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'configure_ti.ps1') -Destination $Bundle
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'configure_ngspice.ps1') -Destination $Bundle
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

# 递归复制的界面、示例或可选工具链也不得夹带本机求解库或原厂模型。
foreach ($file in Get-ChildItem -LiteralPath $Bundle -File -Force -Recurse) {
    if ($file.FullName -match '[\\/]\.ddea_runs[\\/]' -or $file.Name -eq 'input.cir') {
        throw "禁止随包分发本机运行记录或求解网表：$($file.FullName)"
    }
    if ($file.Name -in 'ngspice.dll', 'libomp140.x86_64.dll', 'CSD18543Q3A.LIB') {
        throw "禁止随包分发本机 L2 依赖：$($file.FullName)"
    }
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    $Bundle, $Archive, [System.IO.Compression.CompressionLevel]::Optimal, $true, [System.Text.Encoding]::UTF8
)
Write-Host "[打包] 已生成 $Archive"
