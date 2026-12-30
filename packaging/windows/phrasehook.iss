; The phrasehook installer for Windows (Inno Setup 7): a per-user install that needs no
; administrator rights.
;
; - Installs phrasehook.exe and phrasehookw.exe into %LOCALAPPDATA%\Programs\phrasehook.
; - Adds a Start menu shortcut (and, if asked, a desktop one) that opens the settings window, and
;   phrasehook to the user's PATH for the command line.
; - Stops a running daemon for an upgrade, and starts it again afterwards.
; - Uninstalling removes the login startup entry if it runs this copy and the PATH entry if Setup
;   added it. It ends the settings window if it is open or in the tray, and asks before deleting
;   settings and downloaded models.
;
; packaging/windows/build.ps1 compiles it:
;   ISCC.exe /DAppVersion=<version> /DArch=<x64|arm64> /DTarget=<platform triple> /DBinDir=<dir>
;            /DOutputDir=<dir> phrasehook.iss

#ifndef AppVersion
  #error Define AppVersion, e.g. /DAppVersion=0.1.0
#endif
#ifndef Arch
  #error Define Arch: x64 or arm64
#endif
#ifndef Target
  #error Define Target, the platform triple, e.g. /DTarget=x86_64-pc-windows-msvc
#endif
#ifndef BinDir
  #error Define BinDir, the folder holding the release phrasehook.exe and phrasehookw.exe
#endif
#ifndef OutputDir
  #define OutputDir "..\..\target\dist"
#endif

#if Arch == "arm64"
  #define ArchId "arm64"
#elif Arch == "x64"
  ; x64 also installs on ARM64 Windows, which runs it emulated.
  #define ArchId "x64compatible"
#else
  #error Arch must be x64 or arm64
#endif

#define Root AddBackslash(SourcePath) + "..\.."
; Keep the Start menu shortcut ID in sync with the toast notifier in src/actions.blood.
#define AppUserModelID "io.github.spinualexandru.phrasehook"
#define Repo "https://github.com/spinualexandru/phrasehook"

[Setup]
; Never change AppId: it is how an upgrade finds the installed copy.
AppId={{0A60517C-BFE4-4721-8DF9-F976ECD3909D}
AppName=phrasehook
AppVersion={#AppVersion}
AppPublisher=Alex Spinu
AppPublisherURL={#Repo}
AppSupportURL={#Repo}/issues
AppUpdatesURL={#Repo}/releases
DefaultDirName={autopf}\phrasehook
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed={#ArchId}
ArchitecturesInstallIn64BitMode={#ArchId}
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=phrasehook-{#AppVersion}-{#Target}-setup
SetupIconFile={#Root}\assets\brand\icons\phrasehook.ico
UninstallDisplayIcon={app}\phrasehookw.exe
UninstallDisplayName=phrasehook
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
ChangesEnvironment=yes
; The settings window hides to the tray when asked to close, so it may need ending.
CloseApplications=force
RestartApplications=no

[Tasks]
Name: path; Description: "Add phrasehook to &PATH, for the command line"
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinDir}\phrasehook.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\phrasehookw.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\THIRD_PARTY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\third-party\*"; DestDir: "{app}\third-party"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\phrasehook"; Filename: "{app}\phrasehookw.exe"; Comment: "Choose your wake phrases and what they do"; AppUserModelID: "{#AppUserModelID}"
Name: "{autodesktop}\phrasehook"; Filename: "{app}\phrasehookw.exe"; Comment: "Choose your wake phrases and what they do"; AppUserModelID: "{#AppUserModelID}"; Tasks: desktopicon

[Run]
Filename: "{app}\phrasehookw.exe"; Description: "{cm:LaunchProgram,phrasehook}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Written by phrasehook for its notifications, not by Setup.
Type: files; Name: "{localappdata}\phrasehook\phrasehook.png"

[Code]
const
  EnvironmentKey = 'Environment';
  PathOwnershipKey = 'Software\{#AppUserModelID}.Setup';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  AumidKey = 'Software\Classes\AppUserModelId\{#AppUserModelID}';
  RegSz = 1;
  PathStringTypes = $10000006; { RRF_NOEXPAND or RRF_RT_REG_SZ or RRF_RT_REG_EXPAND_SZ }
  ErrorFileNotFound = 2;

var
  RestartDaemon: Boolean;

type
#if Ver < EncodeVer(7, 0, 0)
  RegistryPointer = LongInt;
#else
  RegistryPointer = NativeInt;
#endif

function RegGetValueW(Key: RegistryPointer; Subkey, Value: String; Flags: Cardinal;
  var ValueType: Cardinal; Data, DataSize: RegistryPointer): Integer;
  external 'RegGetValueW@advapi32.dll stdcall';

{ Run the installed phrasehook.exe with Params, hidden; its exit code, or -1 if it can't run. }
function Phrasehook(const Params: String): Integer;
var
  Exe: String;
begin
  Result := -1;
  Exe := ExpandConstant('{app}\phrasehook.exe');
  if FileExists(Exe) then
    if not Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, Result) then
      Result := -1;
  Log(Format('phrasehook %s: exit code %d', [Params, Result]));
end;

{ Whether the login startup entry runs this copy of phrasehook. }
function StartupEntryRunsThisCopy: Boolean;
var
  Line, Exe, NextChar: String;
  P: Integer;
begin
  Result := False;
  if not RegQueryStringValue(HKCU, RunKey, 'phrasehook', Line) then
    Exit;
  Line := TrimLeft(Line);
  if Copy(Line, 1, 1) = '"' then
  begin
    Delete(Line, 1, 1);
    P := Pos('"', Line);
    NextChar := Copy(Line, P + 1, 1);
    if (P = 0) or ((NextChar <> '') and (NextChar <> ' ') and (NextChar <> #9)) then
      Exit;
  end else begin
    P := 1;
    while P <= Length(Line) do
    begin
      if (Line[P] = ' ') or (Line[P] = #9) then
        Break;
      Inc(P);
    end;
  end;
  Exe := Copy(Line, 1, P - 1);
  Result := SameText(Exe, ExpandConstant('{app}\phrasehookw.exe')) or
    SameText(Exe, ExpandConstant('{app}\phrasehook.exe'));
end;

{ An upgrade can't replace the executables while the daemon runs them: stop it, and the launcher
  that would restart it, and start it again once installed. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if StartupEntryRunsThisCopy and (Phrasehook('status') = 0) then
  begin
    RestartDaemon := True;
    if Phrasehook('service stop') <> 0 then
      Result := 'phrasehook''s background service would not stop. Stop it with "phrasehook ' +
        'service stop", then run Setup again.';
  end;
end;

{ Preserve the registry value's type so literal percent signs stay literal. }
function WriteUserPath(const Paths: String): Boolean;
var
  Status: Integer;
  ValueType: Cardinal;
begin
  Status := RegGetValueW(HKCU, EnvironmentKey, 'Path', PathStringTypes, ValueType, 0, 0);
  Result := False;
  if (Status = 0) and (ValueType = RegSz) then
    Result := RegWriteStringValue(HKCU, EnvironmentKey, 'Path', Paths)
  else if (Status = 0) or (Status = ErrorFileNotFound) then
    Result := RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', Paths);
  if not Result then
    Log('Could not update the user PATH.');
end;

procedure SetOnPath(Add: Boolean);
var
  Paths, Dir, Entry, Scan, Part: String;
  I, Offset: Integer;
  Quoted: Boolean;
begin
  Dir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  { Older installers did not record ownership. Leave their existing entries alone. }
  if not Add and not RegValueExists(HKCU, PathOwnershipKey, Dir) then
    Exit;
  if not RegQueryStringValue(HKCU, EnvironmentKey, 'Path', Paths) and
    RegValueExists(HKCU, EnvironmentKey, 'Path') then
  begin
    Log('Could not read the user PATH.');
    Exit;
  end;
  Entry := Dir;
  if Pos(';', Dir) > 0 then
    Entry := '"' + Dir + '"';

  { A final separator lets the loop handle the last entry like the others. }
  Scan := Paths + ';';
  Offset := 1;
  Quoted := False;
  for I := 1 to Length(Scan) do
  begin
    if Scan[I] = '"' then
      Quoted := not Quoted;
    if (Scan[I] <> ';') or Quoted then
      Continue;
    Part := Copy(Scan, Offset, I - Offset);
    if Add then
    begin
      if SameText(RemoveBackslashUnlessRoot(RemoveQuotes(Trim(Part))), Dir) then
        Exit;
    end else if Part = Entry then
    begin
      { Remove one exact occurrence, leaving the other entries and their separators intact. }
      if Offset = 1 then
        Delete(Paths, Offset, Length(Entry) + 1)
      else
        Delete(Paths, Offset - 1, Length(Entry) + 1);
      if not WriteUserPath(Paths) then
        Exit;
      Break;
    end;
    Offset := I + 1;
  end;

  if Add then
  begin
    if Quoted then
    begin
      Log('Could not append to the user PATH because it has an unterminated quote.');
      Exit;
    end;
    if Paths <> '' then
      Paths := Paths + ';';
    if not RegWriteDWordValue(HKCU, PathOwnershipKey, Dir, 1) then
    begin
      Log('Could not record ownership of the PATH entry.');
      Exit;
    end;
    if WriteUserPath(Paths + Entry) then
      Exit;
  end;
  if not RegDeleteValue(HKCU, PathOwnershipKey, Dir) then
    Log('Could not clear ownership of the PATH entry.');
  RegDeleteKeyIfEmpty(HKCU, PathOwnershipKey);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep = ssPostInstall then
  begin
    SetOnPath(WizardIsTaskSelected('path'));
    if RestartDaemon then
      Exec(ExpandConstant('{app}\phrasehook.exe'), 'service start', '', SW_HIDE, ewNoWait, Code);
  end;
end;

{ End the Name processes that run from this copy's folder; how many there were. Path is empty
  for a process of another user's, which this copy isn't running for. }
function EndRunning(const Services: Variant; const Name: String): Integer;
var
  Processes, Process: Variant;
  Dir, Path: String;
  I: Integer;
begin
  Result := 0;
  Dir := Uppercase(AddBackslash(ExpandConstant('{app}')));
  Processes := Services.ExecQuery('SELECT * FROM Win32_Process WHERE Name = ''' +
    Name + '''');
  for I := 0 to Processes.Count - 1 do
  begin
    Process := Processes.ItemIndex(I);
    if VarIsNull(Process.ExecutablePath) then
      Continue;
    Path := Process.ExecutablePath;
    if Pos(Dir, Uppercase(Path)) = 1 then
    begin
      Result := Result + 1;
      try
        Process.Terminate(1);
      except
        { Gone already, since the query. }
      end;
    end;
  end;
end;

{ End whatever still runs from this copy's folder, and wait for it to be gone: Uninstall can't
  delete a program that runs, and would leave it there, running. That is the settings window,
  which hides in the tray when closed and has no other way to be told to quit (Setup's
  CloseApplications doesn't apply to Uninstall), and a daemon that the startup entry didn't
  start. The launcher goes first: it would start the daemon again. }
procedure EndRunningCopies;
var
  Locator, Services: Variant;
  Tries, Running: Integer;
begin
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Services := Locator.ConnectServer('.', 'root\CIMV2');
    for Tries := 1 to 25 do
    begin
      Running := EndRunning(Services, 'phrasehookw.exe');
      Running := Running + EndRunning(Services, 'phrasehook.exe');
      if Running = 0 then
        Break;
      Log(Format('Ended %d phrasehook process(es) still running.', [Running]));
      Sleep(200);
    end;
  except
    Log('Could not end running phrasehook processes: ' + GetExceptionMessage);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  case CurUninstallStep of
    usUninstall:
      begin
        { While phrasehook.exe is still there to do it. }
        if StartupEntryRunsThisCopy then
          Phrasehook('service uninstall');
        EndRunningCopies;
        SetOnPath(False);
        RegDeleteKeyIncludingSubkeys(HKCU, AumidKey);
      end;
    usPostUninstall:
      if not UninstallSilent and (MsgBox('Also delete your phrasehook settings and downloaded ' +
        'models?' + #13#10#13#10 + ExpandConstant('{userappdata}\phrasehook') + #13#10 +
        ExpandConstant('{localappdata}\phrasehook'), mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2) = IDYES) then
      begin
        DelTree(ExpandConstant('{userappdata}\phrasehook'), True, True, True);
        DelTree(ExpandConstant('{localappdata}\phrasehook'), True, True, True);
      end;
  end;
end;
