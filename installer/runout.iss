; Builds dist\Runout-Setup.exe: ISCC installer\runout.iss, after cargo build --release -p runout.
; For the current user only, so Windows does not ask for an administrator.
#define Version GetVersionNumbersString("..\target\release\runout.exe")

[Setup]
AppId={{6C0B7E7E-5B0F-4E0B-9C55-0E6B2C5B9A31}
AppName=Runout
AppVersion={#Version}
AppVerName=Runout
VersionInfoVersion={#Version}
DefaultDirName={localappdata}\Programs\Runout
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
DisableDirPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
OutputDir=..\dist
OutputBaseFilename=Runout-Setup
SetupIconFile=..\assets\runout.ico
UninstallDisplayIcon={app}\runout.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no

[Files]
Source: "..\target\release\runout.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\*"; DestDir: "{app}\assets"; Excludes: "*.md,*.ico"; Flags: ignoreversion recursesubdirs

[InstallDelete]
; Pictures of earlier versions that this one no longer has.
Type: filesandordirs; Name: "{app}\assets"

[Icons]
Name: "{autoprograms}\Runout"; Filename: "{app}\runout.exe"; Comment: "A record player on your desktop"

[Run]
Filename: "{app}\runout.exe"; Description: "Start Runout"; Flags: nowait postinstall skipifsilent

[Registry]
; Written only by the settings window. This removes it with the program and does nothing else.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Runout"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueType: none; ValueName: "Runout"; Flags: uninsdeletevalue dontcreatekey

[UninstallRun]
Filename: "{app}\runout.exe"; Parameters: "--quit"; Flags: runhidden; RunOnceId: "Quit"

[UninstallDelete]
Type: files; Name: "{localappdata}\Runout\log.txt"
Type: files; Name: "{localappdata}\Runout\log.old.txt"
Type: files; Name: "{localappdata}\Runout\settings.json"
Type: files; Name: "{localappdata}\Runout\settings.json.new"
Type: files; Name: "{localappdata}\Runout\settings.json.old"
Type: dirifempty; Name: "{localappdata}\Runout"

[Code]
// A running copy would keep its files locked.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  if FileExists(ExpandConstant('{app}\runout.exe')) then
    Exec(ExpandConstant('{app}\runout.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;
