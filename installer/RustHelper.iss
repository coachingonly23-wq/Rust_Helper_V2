#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

[Setup]
AppId={{7E8E6A4B-5C31-4B2A-9D1C-9B2F4D0F506A}
AppName=Rust Helper
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppVersion}
AppPublisher=Rust Helper
DefaultDirName={autopf}\RustHelper
DefaultGroupName=Rust Helper
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
OutputDir=..\dist
OutputBaseFilename=RustHelper-Setup
SetupIconFile=..\resources\app.ico
UninstallDisplayIcon={app}\RustHelper.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
CloseApplicationsFilter=RustHelper.exe

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\RustHelper.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Rust Helper"; Filename: "{app}\RustHelper.exe"
Name: "{autodesktop}\Rust Helper"; Filename: "{app}\RustHelper.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\RustHelper.exe"; Description: "{cm:LaunchProgram,Rust Helper}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\schtasks.exe"; Parameters: "/Delete /TN ""RustHelper"" /F"; Flags: runhidden; RunOnceId: "RemoveStartupTask"
