; Windows installer (Inno Setup 6). Build the release first, then:
;   iscc /DAppVersion=0.2.0 packaging\windows\clarix.iss
; The installer is NOT code-signed: Windows SmartScreen will warn until a
; code-signing certificate is added.
;
; Data (database, media, backups, logs) lives in %APPDATA%\com.clarix.app and
; is left alone by upgrades and by uninstall.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
; Keep this AppId for every release so that a new installer upgrades in place.
AppId={{7E0C2B4A-5D1F-4C57-9B7A-2C6E0F3A91D4}
AppName=Clarix
AppVersion={#AppVersion}
AppPublisher=MG Enterprise
DefaultDirName={autopf}\Clarix
DefaultGroupName=Clarix
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SourceDir=..\..
OutputDir=target\installer
OutputBaseFilename=clarix-setup-{#AppVersion}
SetupIconFile=assets\icon.ico
UninstallDisplayIcon={app}\clarix.exe
Compression=lzma2
SolidCompression=yes
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"
Name: "autostart"; Description: "Start Clarix when someone signs in to Windows"; Flags: unchecked
Name: "firewall"; Description: "Allow other devices on a private network to reach this PC on port 7420 (main PC only)"; Flags: unchecked

[Files]
Source: "target\release\clarix.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "assets\icon.png"; DestDir: "{app}\assets"; Flags: ignoreversion

[Icons]
Name: "{group}\Clarix"; Filename: "{app}\clarix.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Clarix"; Filename: "{app}\clarix.exe"; WorkingDir: "{app}"; Tasks: desktopicon
Name: "{commonstartup}\Clarix"; Filename: "{app}\clarix.exe"; WorkingDir: "{app}"; Tasks: autostart

[Run]
; Removed first so that running the installer again does not add a second rule.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""Clarix controller"""; Flags: runhidden; Tasks: firewall
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""Clarix controller"" dir=in action=allow protocol=TCP localport=7420 profile=private,domain"; Flags: runhidden; Tasks: firewall
Filename: "{app}\clarix.exe"; Description: "Start Clarix"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""Clarix controller"""; Flags: runhidden; RunOnceId: "ClarixFirewall"
