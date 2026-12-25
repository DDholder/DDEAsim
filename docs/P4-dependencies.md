# P4 · Windows x64 求解库

本地验证使用 [ngspice 46 官方发布目录](https://sourceforge.net/projects/ngspice/files/ng-spice-rework/old-releases/46/)的 VS 共享库包，不使用命令行程序。仅取下列两个 DLL 和接口头文件，不安装、不加入系统 `PATH`，不随仓库分发。发布目录提供包摘要；解包后的摘要为本次实测值。求解库没有 Authenticode 签名，配套 OpenMP DLL 的 Microsoft Corporation 签名在验证机上有效。

| 文件 | SHA-256 |
| --- | --- |
| `ngspice-46_dll_64.7z` | `5c03f25709d6ea7d1e58a82ebe7c1e6eb5177f266787466bf0c716791ba26e4c` |
| `dll-vs/ngspice.dll` | `e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576` |
| `dll-vs/libomp140.x86_64.dll` | `644c49149f8a5d9275a83e9331a0adbd14620f930190e985d30b842107123597` |
| `include/ngspice/sharedspice.h` | `ffb40ac58ce54227cc617d6ae35494b72fad2b45ed83f311dab7d633113d302a` |

## 本地复现

在仓库根目录用 PowerShell、`curl.exe` 和支持 7z 的 `tar.exe` 执行（目录应为空或已受信）：

```powershell
$dir = (New-Item -ItemType Directory -Force target/p4-deps/46).FullName
$pkg = Join-Path $dir 'ngspice-46_dll_64.7z'
curl.exe --proto '=https' -fsSL --max-time 60 -o $pkg 'https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/old-releases/46/ngspice-46_dll_64.7z'
if ($LASTEXITCODE -or (Get-FileHash $pkg).Hash -ne '5c03f25709d6ea7d1e58a82ebe7c1e6eb5177f266787466bf0c716791ba26e4c') { throw 'ngspice download or hash check failed' }
tar.exe -xf $pkg -C $dir Spice64_dll/dll-vs Spice64_dll/include
if ($LASTEXITCODE) { throw 'ngspice extraction failed' }
$dll = Join-Path $dir 'Spice64_dll/dll-vs/ngspice.dll'
Get-FileHash $dll, (Join-Path $dir 'Spice64_dll/dll-vs/libomp140.x86_64.dll'), (Join-Path $dir 'Spice64_dll/include/ngspice/sharedspice.h') | Format-List
```

加载前逐项比对上表；两个 DLL 必须同目录，任一变化均需重新核验。适配器在独立进程内先加载 OpenMP，再加载 `$dll`，两次均使用绝对路径和 `LoadLibraryExW` 的 `LOAD_LIBRARY_SEARCH_SYSTEM32`（`0x800`），不开放其他相邻 DLL 搜索。原生接口实测：输入 10 V、两只 1 kΩ 串联分压，`.op` 后 `ngGet_Vec_Info("v(mid)")` 返回 5.000000000000 V。

**启动脚本限制**：官方 46 Windows DLL 虽导出 `ngSpice_nospinit`，但在 `ngSpice_Init` 前调用它实测触发 `0xC0000005`。仅对上表指定摘要的 Windows 求解库，适配器跳过 `ngSpice_nospinit` 和 `ngSpice_nospiceinit`，改用以下隔离措施：

- 每次作业使用新的私有工作目录。子进程检查 `SPICE_SCRIPTS`、`SPICE_LIB_DIR`、`SPICE_USERINIT_DIR`、`HOME`、`USERPROFILE` 均为 `.`。
- 在求解器初始化前，用 `create_new` 独占创建 `spinit`、`.spiceinit`、`spice.rc` 三个空占位文件；任一名称已存在或创建失败即拒绝运行。用 `share_mode(0)` 禁止其他打开操作读取、写入或替换占位文件，持有句柄直至作业结束，并通过 `FILE_FLAG_DELETE_ON_CLOSE` 在关闭时删除。找不到 `spinit` 的警告符合预期。

这只隔离启动脚本查找，不是执行任意网表的安全沙箱。更换构建或平台前复核源码 `src/misc/ivars.c`、`src/frontend/cpitf.c`、`src/sharedspice.c` 及实际搜索行为。

## 分发前待办

[46 源码包](https://sourceforge.net/projects/ngspice/files/ng-spice-rework/old-releases/46/ngspice-46.tar.gz/download)（SHA-256 `a0d1699af1940b06649276dcd6ff5a566c8c0cad01b2f7b5e99dedbb4d64c19b`）的 `COPYING` 以 Modified BSD 为主，但列有 KLU、numparam（LGPL）、OSDI（MPL 2.0）、XSPICE table（GPL）等例外，不能按单一 BSD 许可打包。发布前按实际链接和随附组件核对许可证、版权与免责声明、对应源码及替换/重链接义务；另核验 OpenMP 运行库再分发授权和器件模型来源。未完成前不捆绑 DLL、代码模型或外部模型。
