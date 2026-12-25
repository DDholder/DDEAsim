#ifndef BundleDir
  #define BundleDir "..\..\target\packages\DDEACircuit-win-x64"
#endif

#define MyAppName "DDEACircuit"
#define MyAppVersion "0.1.0"
#define MyAppPublisher "DDEAsim"
#define MyAppExeName "desktop_host.exe"
#define MyAppArgs "--mode circuit --peer-unavailable"

[Setup]
AppId={{D9E2C1A4-7B83-4E12-A510-1F8C3D2E0001}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\DDEAsim\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
LicenseFile={#BundleDir}\THIRD_PARTY_LICENSES.md
OutputDir=..\..\target\packages\installers
OutputBaseFilename=DDEACircuit-win-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BundleDir}\desktop_host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ddea.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ddea_worker.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ddea_spice.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ddea_diff.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ddea_llc.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ddea_cblock_runner.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ddea_g1_firmware.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#BundleDir}\DDEACircuit.cmd"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\bundle.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\THIRD_PARTY_LICENSES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\licenses.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\ui\*"; DestDir: "{app}\ui"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#BundleDir}\fixtures\*"; DestDir: "{app}\fixtures"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#BundleDir}\toolchain\*"; DestDir: "{app}\toolchain"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Parameters: "{#MyAppArgs}"; WorkingDir: "{app}"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Parameters: "{#MyAppArgs}"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Parameters: "{#MyAppArgs}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
