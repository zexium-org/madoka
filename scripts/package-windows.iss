; Inno Setup script for the Windows installer.
; The asset name must not contain the self-update target token
; (`windows-x86_64`); `self_update` picks the first asset whose name
; contains the target, so the portable zip has to stay the only match.
;
; Usage (from the repository root):
;   ISCC.exe /DAppVersion=<version> /DSourceDir=<profile dir> ^
;     /DIconFile=<icon.ico> /DOutputDir=<dir> /DOutputBaseFilename=<name> ^
;     scripts\package-windows.iss

#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef SourceDir
  #error SourceDir is required
#endif
#ifndef OutputBaseFilename
  #error OutputBaseFilename is required
#endif

[Setup]
; Keep this AppId stable across releases so upgrades replace the old install.
AppId={{46BBCE34-93D3-49AC-B9F2-F088444F9CA8}
AppName=Madoka Launcher
AppVersion={#AppVersion}
AppPublisher=Madoka Team
AppPublisherURL=https://zexium.org/madoka
AppSupportURL=https://github.com/zexium-org/madoka/issues
AppUpdatesURL=https://github.com/zexium-org/madoka/releases
DefaultDirName={localappdata}\Programs\Madoka Launcher
DefaultGroupName=Madoka Launcher
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
; Per-user install: no administrator rights, and the built-in self-updater
; can replace the executables in place (it refuses unwritable locations).
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
UninstallDisplayName=Madoka Launcher
UninstallDisplayIcon={app}\Madoka-Launcher.exe

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\Madoka-Launcher.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Madoka-Browser.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Madoka Launcher"; Filename: "{app}\Madoka-Launcher.exe"
Name: "{autodesktop}\Madoka Launcher"; Filename: "{app}\Madoka-Launcher.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Madoka-Launcher.exe"; Description: "{cm:LaunchProgram,Madoka Launcher}"; Flags: nowait postinstall skipifsilent
