; Inno Setup 6 installer script for AllinOne (personal build of Zalux, GPL-3.0)
; User-level install into %LOCALAPPDATA%\Programs\AllinOne — no Administrator prompt.

#ifndef MyAppVersion
  #define MyAppVersion "1.0.0"
#endif

[Setup]
AppId={{5B2D7E41-9C3A-4F68-A1D2-7E6F0C4B9A35}
AppName=AllinOne
AppVersion={#MyAppVersion}
AppVerName=AllinOne {#MyAppVersion}
AppPublisher=kienlt90
DefaultDirName={autopf}\AllinOne
DefaultGroupName=AllinOne
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=AllinOne-Setup-x64
SetupIconFile=..\..\assets\zalux.ico
UninstallDisplayIcon={app}\allinone.exe
UninstallDisplayName=AllinOne
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\..\target\release\allinone.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\zalux.ico"; DestDir: "{app}"; DestName: "allinone.ico"; Flags: ignoreversion
Source: "..\..\assets\zalux.png"; DestDir: "{app}"; DestName: "allinone.png"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\allinone-windows-x64\bin\ffmpeg.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\allinone-windows-x64\bin\ffprobe.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\allinone-windows-x64\bin\FFMPEG-LICENSE.txt"; DestDir: "{app}\bin"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\AllinOne"; Filename: "{app}\allinone.exe"; IconFilename: "{app}\allinone.ico"; AppUserModelID: "kienlt90.allinone"
Name: "{autodesktop}\AllinOne"; Filename: "{app}\allinone.exe"; IconFilename: "{app}\allinone.ico"; AppUserModelID: "kienlt90.allinone"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\kienlt90.allinone"; ValueType: string; ValueName: "DisplayName"; ValueData: "AllinOne"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\kienlt90.allinone"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\allinone.png"; Flags: uninsdeletekey

[Run]
Filename: "{app}\allinone.exe"; Description: "{cm:LaunchProgram,AllinOne}"; Flags: nowait postinstall skipifsilent runasoriginaluser
