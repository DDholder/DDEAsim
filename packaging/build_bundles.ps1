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
# 按冻结清单核对源板、主图、工作簿及许可，只复制特定演示资料。
$PcbFixtures = Join-Path $Bundle 'fixtures\pcb'
Invoke-Checked 'python' @('-B', '-X', 'utf8', (Join-Path $PSScriptRoot 'pcb_assets.py'), $PcbFixtures)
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
# 控制候选只附带明确列出的原始输入。运行记录、编译缓存和用户改动副本不随包。
$ControlSource = Join-Path $RepoRoot 'tests\control\unified'
$ControlDest = Join-Path $Bundle 'fixtures\unified'
$ControlFiles = [ordered]@{
    independent = @('second-order.ddea', 'local-signals.ddea', 'buck-controller.ddea')
    continuous = @('pi.ddea', 'rc-pi.ddec')
    joint = @(
        'm2.ddec', 'm2-control.ddea', 'm2-pid.ddec', 'm3.ddec', 'controller.ddea',
        'controller-pid.ddea', 'dual.ddec', 'dual-controller.ddea', 'buck-model.json',
        'injection-buck.ddec', 'light.ddec', 'reference.json', 'injection.json', 'injection-extended.json',
        'injection-plant.json', 'injection-closed.json', 'injection-light.json', 'injection-limited.json',
        'native.c', 'native.h', 'native.ddea', 'native-dual.json', 'vectors.json'
    )
    sweep = @('external-hz.json','external-synthetic.json')
    study = @('llc-batch.json', 'pfc-batch.json', 'llc-feedback.json', 'pfc-gain.json',
              'pfc-previous-mean.json','pfc-timed.json')
}
foreach ($kind in @('llc', 'pfc')) {
    $grid = Get-Content -Raw -Encoding utf8 -LiteralPath (Join-Path $ControlSource "study\$kind-batch.json") | ConvertFrom-Json
    foreach ($row in $grid.cases) {
        if ($row.study -cnotmatch "^$kind-[a-z0-9-]+\.json$" -or $row.study -cne "$($row.caseId).json") {
            throw "专项样例标识或相对路径无效。"
        }
        $ControlFiles.study += $row.study
    }
}
foreach ($section in $ControlFiles.Keys) {
    $dest = Join-Path $ControlDest $section
    New-Item -ItemType Directory -Path $dest -Force | Out-Null
    foreach ($file in $ControlFiles[$section]) {
        Copy-Item -LiteralPath (Join-Path $ControlSource "$section\$file") -Destination $dest
    }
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
Invoke-Checked 'python' @('-B', '-X', 'utf8', (Join-Path $PcbFixtures 'offline_demo.py'), '--check')
# 三维模型及归属独立于板级工况，要求 Vite 成品与已核对的 GLB 原件逐字节相同。
Invoke-Checked 'python' @('-B', '-X', 'utf8', (Join-Path $PSScriptRoot 'pcb_models3d.py'), '--stage', $Bundle)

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
