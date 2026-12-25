#ifndef BundleDir
  #define BundleDir "..\..\target\packages\DDEAsim-win-x64"
#endif

[Setup]
AppId={{D9E2C1A4-7B83-4E12-A510-1F8C3D2E0003}
AppName=DDEAsim
AppVersion=0.1.0
AppPublisher=DDEAsim
DefaultDirName={autopf}\DDEAsim
DefaultGroupName=DDEAsim
AllowNoIcons=yes
OutputDir=..\..\target\packages\installers
OutputBaseFilename=DDEAsim-win-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest

; 编译前需安装简体中文语言文件。
[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; Flags: unchecked

[Files]
Source: "{#BundleDir}\*"; DestDir: "{app}"; Excludes: "ngspice.dll,libomp140.x86_64.dll,CSD18543Q3A.LIB"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\DDEAsim"; Filename: "{app}\DDEAsim.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\DDEAsim"; Filename: "{app}\DDEAsim.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\DDEAsim.exe"; Description: "启动 DDEAsim"; Flags: nowait postinstall skipifsilent
