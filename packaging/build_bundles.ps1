[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [Alias('OutputDir')][string]$OutDir = '',
    [string]$LlvmMingwDir = ''
)

$ErrorActionPreference = 'Stop'
$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path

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

$Latest = Join-Path $RepoRoot 'Release'
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = $Latest
}
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
if ($OutDir.TrimEnd('\', '/') -eq $Latest) {
    # 在同一卷的全新目录中完成打包和解压检查。失败时保留正在使用的发布版。
    $Stage = Join-Path $RepoRoot ('.release-stage-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $Stage | Out-Null
    $Lock = $null
    try {
        # 同一工作树只允许一个发布者，句柄关闭或进程退出时由系统清除锁文件。
        try {
            $Lock = [IO.FileStream]::new((Join-Path $RepoRoot '.release-stage-lock'), [IO.FileMode]::CreateNew,
                [IO.FileAccess]::Write, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose)
        } catch [IO.IOException] {
            throw '无法取得发布锁，请检查是否已有发布任务正在运行。'
        }
        & $PSCommandPath -OutDir $Stage -SkipBuild:$SkipBuild -LlvmMingwDir $LlvmMingwDir
        Invoke-Checked 'python' @('-B', '-X', 'utf8', (Join-Path $PSScriptRoot 'verify_bundles.py'),
            '--output-dir', $Stage, 'VerifyBundle.test_layout')
        Invoke-Checked 'python' @('-B', '-X', 'utf8', (Join-Path $PSScriptRoot 'publish_release.py'), $Stage)
    } finally {
        if ($Lock) { $Lock.Dispose() }
        if (Test-Path -LiteralPath $Stage) {
            $item = Get-Item -LiteralPath $Stage -Force
            if ($item.Parent.FullName -eq $RepoRoot -and $item.FullName -eq $Stage -and
                -not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                Remove-Item -LiteralPath $Stage -Recurse -Force
            }
        }
    }
    return
}

# 显式指定的验收目录只允许首次写入，防止改动冻结候选或在正式包内嵌套打包。
if ($OutDir.StartsWith($Latest + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw '独立验收目录不能位于 Release 内。'
}
$Bundle = Join-Path $OutDir 'DDEAsim-win-x64'
$Archive = Join-Path $OutDir 'DDEAsim-win-x64.zip'
$Checksum = Join-Path $OutDir 'SHA256SUMS.txt'
if ((Test-Path -LiteralPath $Bundle) -or (Test-Path -LiteralPath $Archive) -or (Test-Path -LiteralPath $Checksum)) {
    throw "验收目录已存在便携包，请指定空目录或省略 -OutDir 以更新 Release。"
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
# 发布示例由编辑器编译器生成，打包时只读核验，不再修改原理图或注入隐式驱动。
foreach ($Name in 'high_side_pwm','gate_rc','divider','energy','closed_loop_buck','buck_step','cell','two_cells','adc_isr_pwm','overcurrent_protection','eka-buck-2phase') {
    $Example = Join-Path $Bundle "fixtures\wired\$Name.ddec"
    $Circuit = Get-Content -LiteralPath $Example -Encoding UTF8 -Raw | ConvertFrom-Json
    if ($Circuit.experiment.wiringVersion -ne 2 -or -not $Circuit.experiment.wiring) {
        throw "示例 $Name 缺少接线图。"
    }
}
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
$Hash = (Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText($Checksum, "$Hash  DDEAsim-win-x64.zip`n", [Text.UTF8Encoding]::new($false))
Write-Host "[打包] 已生成 $Archive"
