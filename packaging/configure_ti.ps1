#requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][string]$ModelPath)

$ErrorActionPreference = 'Stop'
$Fixtures = Join-Path $PSScriptRoot 'fixtures'
$P4 = Join-Path $Fixtures 'p4'
$Destination = Join-Path $P4 'CSD18543Q3A.LIB'
foreach ($Directory in $Fixtures, $P4) {
    if (-not (Test-Path -LiteralPath $Directory -PathType Container) -or
        ((Get-Item -LiteralPath $Directory).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw '请在完整解压的 DDEAsim 便携版中运行，fixtures 和 p4 必须是普通目录。'
    }
}
if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'DDEAsim.exe') -PathType Leaf) -or
    -not (Test-Path -LiteralPath (Join-Path $P4 'csd18543q3a.json') -PathType Leaf)) {
    throw '缺少 DDEAsim.exe 或默认模型卡，请重新解压完整便携包。'
}
if (Test-Path -LiteralPath $Destination) {
    throw 'fixtures\p4\CSD18543Q3A.LIB 已存在，不会覆盖。需要重新配置时，请另行解压到新目录。'
}

# 只读一次原件；仅在计算摘要时将 CRLF 转成 LF，落盘保留原字节。
$Expected = 'fa4ef72177bc7691b956ef047985e6fc0a490ae1e12d41295c787e6e51dba170'
$Source = Get-Item -LiteralPath $ModelPath
if ($Source -isnot [IO.FileInfo] -or $Source.Length -gt 64KB) {
    throw '请指定从 TI SLPM286 解压的 CSD18543Q3A.LIB 原件。'
}
$Bytes = [IO.File]::ReadAllBytes($Source.FullName)
$Utf8 = [Text.UTF8Encoding]::new($false, $true)
$Normalized = $Utf8.GetBytes($Utf8.GetString($Bytes).Replace("`r`n", "`n"))
$Sha = [Security.Cryptography.SHA256]::Create()
try {
    $Digest = [BitConverter]::ToString($Sha.ComputeHash($Normalized)).Replace('-', '')
} finally {
    $Sha.Dispose()
}
if ($Digest -ne $Expected) {
    throw 'CSD18543Q3A.LIB 的 SHA-256 不匹配，已拒绝配置。请核对 TI 原件及版本。'
}

# 同目录暂存后发布；即使此时目标已被创建也不覆盖。
$Stage = Join-Path $P4 ([IO.Path]::GetRandomFileName())
$Stream = [IO.File]::Open($Stage, [IO.FileMode]::CreateNew)
try {
    try {
        $Stream.Write($Bytes, 0, $Bytes.Length)
    } finally {
        $Stream.Dispose()
    }
    [IO.File]::Move($Stage, $Destination)
} finally {
    [IO.File]::Delete($Stage)
}
Write-Host '已在本机配置 TI CSD18543Q3A 原厂模型，未授予原生信任。请勿重新打包分发此目录。'
