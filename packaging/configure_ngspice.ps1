#requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][string]$DllDir)

$ErrorActionPreference = 'Stop'
$Runtime = Join-Path $PSScriptRoot 'runtime'
$Destination = Join-Path $Runtime 'ngspice'
if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'DDEAsim.exe') -PathType Leaf) -or
    -not (Test-Path -LiteralPath (Join-Path $Runtime 'ddea_spice.exe') -PathType Leaf) -or
    ((Get-Item -LiteralPath $Runtime).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw '请在完整解压的 DDEAsim 便携版中运行，runtime 必须是本地普通目录。'
}
if (Test-Path -LiteralPath $Destination) {
    throw 'runtime\ngspice 已存在，不会覆盖。需要重新配置时，请另行解压到新目录。'
}

# 与 Windows 求解工作进程的固定摘要一致，不从工程、环境变量或用户参数接受替代摘要。
$Pins = @{
    'ngspice.dll' = 'e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576'
    'libomp140.x86_64.dll' = '644c49149f8a5d9275a83e9331a0adbd14620f930190e985d30b842107123597'
}
$Source = (Resolve-Path -LiteralPath $DllDir).ProviderPath
$Stage = Join-Path $Runtime ('.ngspice-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Stage | Out-Null
try {
    foreach ($Name in $Pins.Keys) {
        $File = Join-Path $Source $Name
        if (-not (Test-Path -LiteralPath $File -PathType Leaf)) {
            throw "缺少 $Name，请指定官方 ngspice 46 Win64 共享库的 dll-vs 目录。"
        }
        $Copy = Join-Path $Stage $Name
        [IO.File]::Copy($File, $Copy, $false)
        if ((Get-FileHash -LiteralPath $Copy -Algorithm SHA256).Hash -ne $Pins[$Name]) {
            throw "$Name 的 SHA-256 不匹配，已拒绝配置。"
        }
    }
    # 只发布校验完成的整对 DLL；目标目录在此期间被创建也不会覆盖。
    [IO.Directory]::Move($Stage, $Destination)
} finally {
    if (Test-Path -LiteralPath $Stage) {
        Remove-Item -LiteralPath $Stage -Recurse -Force
    }
}
Write-Host '本机 L2 依赖已配置在 runtime\ngspice。未授予原生信任，请勿重新打包分发此目录。'
