# 从已核对的 XicTools 源码包在新的 target 目录构建参考程序。仅供本地独立验证。
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Archive
)
$ErrorActionPreference = 'Stop'
$repo=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
$root=Join-Path $repo ('target/pcb/references/fasthenry/local-' + [guid]::NewGuid().ToString('N'))
$tar=(Get-Item -LiteralPath $Archive).FullName
[IO.Directory]::CreateDirectory($root) | Out-Null
Push-Location -LiteralPath $root
try {
if ((Get-FileHash -LiteralPath $tar).Hash -ne '12C0070E19A1771DF4EA1FDDE0CA6EEEA547F5D115431CE32D861585480F28B2') {throw 'FastHenry 源码归档不匹配'}
if ((tar -tzf $tar | Where-Object { $_ -notmatch '^fasthenry-3.0wr/' -or $_ -match '\.\.' })) {throw '归档路径异常'}
if (-not (Test-Path -LiteralPath 'fasthenry-3.0wr/src')) { tar -xzf $tar fasthenry-3.0wr/src/fasthenry fasthenry-3.0wr/src/sparse fasthenry-3.0wr/README fasthenry-3.0wr/README.mit }

$main=@('induct','gmres','savemat_mod','readGeom','joelself','writefastcap','SetupMulti','calcp','SetupComputePsi','mulSetup','BreakupSeg','Precond','addgroundplane','findpaths','fillM','cx_ludecomp','parse_command_line','default_opts','Prec_cost','hole','dist_betw_fils','mutual','newPrecond','deg_mutual','barnoldi','regurgitate','solver','resusage','mulGlobal','mulDo','mulMulti','mulLocal','mulMats','direct','fh_alloc','capsolve','find_nonuni_path','read_tree','contact')
$sp=@('spAllocate','spBuild','spFactor','spOutput','spSolve','spUtils','spCompat','spFortran')
$files=($main| ForEach-Object {"fasthenry-3.0wr/src/fasthenry/$_.c"})+($sp| ForEach-Object {"fasthenry-3.0wr/src/sparse/$_.c"})

$utf=[Text.UTF8Encoding]::new($false)
[IO.Directory]::CreateDirectory((Join-Path $root 'compat/sys')) | Out-Null
[IO.File]::WriteAllText((Join-Path $root 'compat/sys/time.h'),@"
#include <time.h>
struct timeval {long tv_sec;long tv_usec;};
struct timezone {int unused;};
static int gettimeofday(struct timeval *v, struct timezone *tz) {
    struct timespec n;
    (void)tz;
    timespec_get(&n, TIME_UTC);
    v->tv_sec=(long)n.tv_sec;
    v->tv_usec=(long)(n.tv_nsec/1000);
    return 0;
}
"@,$utf)
[IO.File]::WriteAllText((Join-Path $root 'compat/unistd.h'),@"
#include <io.h>
#include <string.h>
#include <process.h>
#define getpid _getpid
#define gethostname(a,b) (strcpy(a,"local"),0)
"@,$utf)

$output=clang.exe -O2 -std=gnu11 -fcommon -DFOUR -DNO_RUSAGE -DSPARSE_SOLVER -D_CRT_SECURE_NO_WARNINGS -D_USE_MATH_DEFINES -Dstrncasecmp=_strnicmp -Dstrcasecmp=_stricmp -Icompat -Wno-deprecated-non-prototype -o fast-reference.exe @files 2>&1
$exit=$LASTEXITCODE
$output | ForEach-Object { "$_" } | Where-Object { $_ -match 'error|fatal|unresolved' } | Select-Object -Unique -First 18
if ($exit -ne 0) { $output | ForEach-Object { "$_" } | Select-Object -Last 8;throw '本机参考求解器编译失败'} else { Get-FileHash fast-reference.exe | Select-Object -ExpandProperty Hash }
$binary=Join-Path $root 'fast-reference.exe'
if (!(Test-Path -LiteralPath $binary)) { throw '缺少已编译的参考程序' }
foreach ($case in 'square','plane') {
    $wd=Join-Path $root $case
    [IO.Directory]::CreateDirectory($wd)|Out-Null
    $inputPath=(Get-Item -LiteralPath (Join-Path $PSScriptRoot ($case+".inp"))).FullName
    Push-Location -LiteralPath $wd
    try {
      & $binary $inputPath | Out-File -Encoding utf8 -FilePath "run.log"
      if ($LASTEXITCODE -ne 0) { Get-Content -Tail 10 -LiteralPath "run.log"; throw "参考算例失败 $case" }
      Get-Content -LiteralPath "Zc.mat" -Encoding utf8
    } finally { Pop-Location }
}

Write-Output ("参考数据已保存至 " + $root)
} finally {
    Pop-Location
}
