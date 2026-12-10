; Clipper installer. Needs Inno Setup 6.3 or newer (x64os).
;   ISCC /DAppVersion=1.2.3 /DStage=C:\path\to\stage\Clipper /O<outdir> clipper.iss
; Stage holds the finished layout (clipper.exe, clipper-recorder.exe, ffmpeg.exe, models\, licenses\).
; Setup flags used by the app's updater:  /SILENT /SUPPRESSMSGBOXES /NORESTART /UPDATE=1

#ifndef AppVersion
  #error Pass the version: /DAppVersion=1.2.3
#endif
#ifndef Stage
  #error Pass the staged folder: /DStage=C:\path\to\Clipper
#endif
; Version resources must be numeric, so "1.2.3-rc1" becomes "1.2.3".
#define NumVer Copy(AppVersion, 1, Pos("-", AppVersion + "-") - 1)

[Setup]
; Never change. It is how Windows and later installers recognize this app.
AppId={{E2C76F0D-0F39-44D4-85B9-9B09E278442C}
AppName=Clipper
AppVersion={#AppVersion}
AppPublisherURL=https://github.com/big-b-automotive/clipper
AppSupportURL=https://github.com/big-b-automotive/clipper/issues
VersionInfoVersion={#NumVer}.0
VersionInfoProductName=Clipper
DefaultDirName={localappdata}\Programs\Clipper
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
; Windows 11 (the README's requirement).
MinVersion=10.0.22000
WizardStyle=modern
SetupIconFile=..\crates\clipper-app\icons\icon.ico
UninstallDisplayIcon={app}\clipper.exe
Compression=lzma2/max
SolidCompression=yes
OutputBaseFilename=Clipper-{#AppVersion}-setup
; We stop the recorder ourselves (see PrepareToInstall); Restart Manager would only ask about it.
CloseApplications=no
RestartApplications=no
SetupLogging=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start Clipper with Windows"; GroupDescription: "Startup:"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Clipper"; Filename: "{app}\clipper.exe"
Name: "{autodesktop}\Clipper"; Filename: "{app}\clipper.exe"; Tasks: desktopicon

[Registry]
; The recorder alone starts with Windows (no window). Not written on updates: if the user turned
; it off in the app, the update must not turn it back on, and if it is on it is already there.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Clipper"; ValueData: """{app}\clipper-recorder.exe"""; Tasks: autostart; Check: not IsUpdateRun

[Run]
Filename: "{app}\clipper.exe"; Description: "Open Clipper"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent runasoriginaluser; Check: not IsUpdateRun
; An update restarts the app by itself, so recording resumes without the user doing anything.
Filename: "{app}\clipper.exe"; WorkingDir: "{app}"; Flags: nowait runasoriginaluser; Check: IsUpdateRun

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunName = 'Clipper';

var
  TasksShown: Boolean;

function IsUpdateRun: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

{ Asks a running recorder to quit and waits. True when none is left (or none is installed). }
function QuitRecorder(AppDir: String): Boolean;
var
  Exe: String;
  Code: Integer;
begin
  Result := True;
  Exe := AppDir + '\clipper-recorder.exe';
  if not FileExists(Exe) then
    Exit;
  Result := Exec(Exe, '--quit', AppDir, SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not QuitRecorder(ExpandConstant('{app}')) then
    Result := 'Clipper is still running and could not be closed.'#13#10#13#10'Quit it from its tray icon, then run setup again.';
end;

{ Running setup by hand over an install where the user switched autostart off in the app should
  not offer it pre-checked. }
procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpSelectTasks) and not TasksShown then
  begin
    TasksShown := True;
    if FileExists(ExpandConstant('{app}\unins000.exe')) and not RegValueExists(HKCU, RunKey, RunName) then
      WizardSelectTasks('!autostart');
  end;
end;

function InitializeUninstall: Boolean;
begin
  Result := QuitRecorder(ExpandConstant('{app}'));
  if not Result then
    MsgBox('Clipper is still running and could not be closed.'#13#10#13#10'Quit it from its tray icon, then uninstall again.', mbError, MB_OK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Value: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    { Only our own entry: a Clipper started from some other folder keeps its autostart. }
    if RegQueryStringValue(HKCU, RunKey, RunName, Value) then
      if Pos(Lowercase(ExpandConstant('{app}')) + '\', Lowercase(RemoveQuotes(Value))) = 1 then
        RegDeleteValue(HKCU, RunKey, RunName);
  end
  else if (CurUninstallStep = usDone) and not UninstallSilent then
    MsgBox('Clipper was removed.'#13#10#13#10'Your clips (Videos\Clipper) and settings (%APPDATA%\Clipper) were kept. Delete those folders yourself if you no longer want them.', mbInformation, MB_OK);
end;
