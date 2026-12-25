; Inno Setup script for tizenctl.
; Built in CI:  ISCC.exe /DAppVersion=1.2.3 installer\tizenctl.iss
; Installs per user by default (no admin prompt); the wizard offers all-users too.

#ifndef AppVersion
  #define AppVersion "0.0.0-dev"
#endif
#ifndef SourceDir
  #define SourceDir "..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

#define AppName "tizenctl"
#define RepoUrl "https://github.com/W1nt3rR/tizenctl"
#define RunKey "Software\Microsoft\Windows\CurrentVersion\Run"

[Setup]
; Never change: the updater (crates/core/src/update.rs) finds installed copies by it.
AppId={{8C1F5E2A-4B7D-4E8A-9C3F-2D6B1A7E9F40}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=W1nt3rR
AppPublisherURL={#RepoUrl}
AppSupportURL={#RepoUrl}/issues
AppUpdatesURL={#RepoUrl}/releases
DefaultDirName={autopf}\{#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename={#AppName}-{#AppVersion}-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
LicenseFile=..\LICENSE
UninstallDisplayIcon={app}\tizenctl-tray.exe
UninstallDisplayName={#AppName}
ChangesEnvironment=yes
CloseApplications=no
UsedUserAreasWarning=no

[Tasks]
Name: "autostart"; Description: "Start the tray app when I sign in"; GroupDescription: "Options:"
Name: "addtopath"; Description: "Add tizenctl.exe to PATH (use it from any terminal)"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\tizenctl-tray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\tizenctl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\tizenctl"; Filename: "{app}\tizenctl-tray.exe"; Comment: "Monitor brightness for Samsung Tizen monitors"
Name: "{autoprograms}\tizenctl - set up monitors"; Filename: "{cmd}"; Parameters: "/k ""{app}\tizenctl.exe"" setup"; WorkingDir: "{app}"; Comment: "Find and pair Samsung monitors"

[Registry]
; Same value the app's own "Start with Windows" toggle uses, so both stay in sync.
Root: HKCU; Subkey: "{#RunKey}"; ValueType: string; ValueName: "tizenctl"; ValueData: """{app}\tizenctl-tray.exe"""; Tasks: autostart; Flags: uninsdeletevalue; Check: WantAutostart
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{code:PathWithApp}"; Tasks: addtopath; Check: NeedsAddPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\tizenctl-tray.exe"; Description: "Start tizenctl now"; Flags: nowait postinstall skipifsilent
; After a silent update, start the tray app again if it was running: as the user who
; started the update, not as the administrator an all-users install elevates to.
Filename: "{app}\tizenctl-tray.exe"; Flags: nowait runasoriginaluser; Check: RestartTray

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM tizenctl-tray.exe"; Flags: runhidden; RunOnceId: "StopTray"

[Code]
const
  { The tray app's main window class (MAIN_CLASS in crates/tray/src/app.rs). }
  TrayClass = 'TizenCtlTrayMain';
  WMClose = $0010; { WM_CLOSE }

var
  TrayWasRunning: Boolean;

{ A silent install is an update ("Update and restart" or `tizenctl update`). }
function RestartTray: Boolean;
begin
  Result := WizardSilent and TrayWasRunning;
end;

{ "Start with Windows" can be turned off in the app after it was chosen here. An
  update repeats the choices of the install before it without asking, so it only
  renews the entry while there is one. }
function WantAutostart: Boolean;
begin
  Result := not WizardSilent or (WizardForm.PrevAppDir = '') or
    RegValueExists(HKEY_CURRENT_USER, '{#RunKey}', 'tizenctl');
end;

function NeedsAddPath(Dir: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Path) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';') = 0;
end;

{ The user's Path with the app folder added. No stray ';' when Path was empty or
  missing, and none doubled when it already ends in one. }
function PathWithApp(Param: string): string;
var
  Path: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Path) then
    Path := '';
  if (Path <> '') and (Path[Length(Path)] <> ';') then
    Path := Path + ';';
  Result := Path + ExpandConstant('{app}');
end;

procedure RemoveFromPath(Dir: string);
var
  Path: string;
  I: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Path) then
    exit;
  I := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';');
  if I = 0 then
    exit;
  { Position I in ';'+Path+';' is the separator before Dir, i.e. Dir starts at Path[I]. }
  if I > 1 then
    Delete(Path, I - 1, Length(Dir) + 1)
  else
    Delete(Path, I, Length(Dir) + 1);
  RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Path);
end;

{ Stop a running tray app so its exe can be replaced during an upgrade. Ask it to
  quit first, so it removes its tray icon; then make sure. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Wnd: HWND;
  I, RC: Integer;
begin
  Wnd := FindWindowByClassName(TrayClass);
  TrayWasRunning := Wnd <> 0;
  if TrayWasRunning then
  begin
    PostMessage(Wnd, WMClose, 0, 0);
    I := 0;
    while (I < 50) and (FindWindowByClassName(TrayClass) <> 0) do
    begin
      Sleep(100);
      I := I + 1;
    end;
    Sleep(300);
  end;
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM tizenctl-tray.exe', '', SW_HIDE, ewWaitUntilTerminated, RC);
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveFromPath(ExpandConstant('{app}'));
    { The app can also enable autostart itself; remove that too. }
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunKey}', 'tizenctl');
  end;
end;
