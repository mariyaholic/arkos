#ifndef MyAppVersion
  #define MyAppVersion "0.2.0"
#endif
#ifndef ArkosExePath
  #define ArkosExePath "..\target\release\arkos.exe"
#endif

[Setup]
AppId={{A7E4C91B-3F2D-4B8E-9A61-7C3D5E2F1B84}
AppName=Arkos
AppVersion={#MyAppVersion}
AppPublisher=Mariyaholic
AppPublisherURL=https://github.com/mariyaholic/arkos
UninstallDisplayIcon={app}\arkos.exe
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\Arkos
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\target\installer
OutputBaseFilename=arkos-{#MyAppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
RestartApplications=no
; Inno Setup broadcasts WM_SETTINGCHANGE after installation and uninstallation.
ChangesEnvironment=yes

[Files]
Source: "{#ArkosExePath}"; DestDir: "{app}"; DestName: "arkos.exe"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\user-guide.md"; DestDir: "{app}\docs"; Flags: ignoreversion

[Tasks]
Name: "addtopath"; Description: "Add Arkos to PATH"; Flags: checkedonce
Name: "dailyupdate"; Description: "Check for Arkos updates daily"; Flags: unchecked

[Run]
Filename: "{app}\arkos.exe"; Parameters: "update --set-policy daily"; Tasks: dailyupdate; Check: MaySetDailyPolicy; Flags: runhidden runasoriginaluser waituntilterminated

[UninstallRun]
; Remove the scheduled quiet snapshot (arkos schedule install). Harmless when none exists.
Filename: "{sys}\schtasks.exe"; Parameters: "/Delete /TN ""\mariyaholic\Arkos quiet snapshot"" /F"; Flags: runhidden; RunOnceId: "RemoveArkosQuietSnapshot"

[Code]
const
  UserEnvironmentKey = 'Environment';
  MachineEnvironmentKey = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  PathOwnerKey = 'Software\mariyaholic\Arkos';
  PathOwnerValue = 'AddedPath';
  TaskKillProcessNotFound = 128;

var
  Upgrading: Boolean;

procedure InitializeWizard;
begin
  Upgrading := GetPreviousData('Installed', '') = '1';
end;

procedure RegisterPreviousData(PreviousDataKey: Integer);
begin
  SetPreviousData(PreviousDataKey, 'Installed', '1');
end;

function MaySetDailyPolicy: Boolean;
begin
  Result := not Upgrading;
end;

procedure StopRunningArkos;
var
  Attempt, ExitCode: Integer;
  TaskKill: String;
begin
  TaskKill := ExpandConstant('{sys}\taskkill.exe');
  for Attempt := 1 to 6 do begin
    if Exec(TaskKill, '/IM arkos.exe', '', SW_HIDE, ewWaitUntilTerminated, ExitCode) and
      (ExitCode = TaskKillProcessNotFound) then
      Exit;
    Sleep(250);
  end;
  Exec(TaskKill, '/IM arkos.exe /F', '', SW_HIDE, ewWaitUntilTerminated, ExitCode);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningArkos;
  Result := '';
end;

procedure GetEnvironmentLocation(var Root: Integer; var Key: String);
begin
  if IsAdminInstallMode then begin
    Root := HKLM;
    Key := MachineEnvironmentKey;
  end else begin
    Root := HKCU;
    Key := UserEnvironmentKey;
  end;
end;

function NormalizePath(Value: String): String;
begin
  Result := Trim(Value);
  if (Length(Result) >= 2) and (Result[1] = '"') and
    (Result[Length(Result)] = '"') then
    Result := Copy(Result, 2, Length(Result) - 2);
  Result := RemoveBackslashUnlessRoot(Result);
end;

function FindPathEntry(const PathValue, Entry: String; var First, Last: Integer): Boolean;
var
  Wanted: String;
begin
  Wanted := NormalizePath(Entry);
  First := 1;
  while First <= Length(PathValue) do begin
    Last := First;
    while Last <= Length(PathValue) do begin
      if PathValue[Last] = ';' then
        Break;
      Last := Last + 1;
    end;
    if CompareText(NormalizePath(Copy(PathValue, First, Last - First)), Wanted) = 0 then begin
      Result := True;
      Exit;
    end;
    First := Last + 1;
  end;
  Result := False;
end;

procedure RemoveOwnedPath;
var
  Root, First, Last: Integer;
  Key, Entry, PathValue: String;
begin
  GetEnvironmentLocation(Root, Key);
  if not RegQueryStringValue(Root, PathOwnerKey, PathOwnerValue, Entry) then
    Exit;

  if RegQueryStringValue(Root, Key, 'Path', PathValue) and
    FindPathEntry(PathValue, Entry, First, Last) then begin
    if First > 1 then
      First := First - 1
    else if Last <= Length(PathValue) then
      Last := Last + 1;
    Delete(PathValue, First, Last - First);
    if PathValue = '' then begin
      if not RegDeleteValue(Root, Key, 'Path') then begin
        Log('Could not remove Arkos from PATH.');
        Exit;
      end;
    end else if not RegWriteExpandStringValue(Root, Key, 'Path', PathValue) then begin
      Log('Could not remove Arkos from PATH.');
      Exit;
    end;
  end;

  RegDeleteValue(Root, PathOwnerKey, PathOwnerValue);
  RegDeleteKeyIfEmpty(Root, PathOwnerKey);
end;

procedure AddToPath;
var
  Root, First, Last: Integer;
  Key, Entry, Previous, PathValue: String;
begin
  GetEnvironmentLocation(Root, Key);
  Entry := ExpandConstant('{app}');
  if Pos(';', Entry) <> 0 then begin
    Log('Arkos cannot add an installation directory containing a semicolon to PATH.');
    Exit;
  end;

  if RegQueryStringValue(Root, PathOwnerKey, PathOwnerValue, Previous) and
    (CompareText(Previous, Entry) <> 0) then begin
    RemoveOwnedPath;
    if RegValueExists(Root, PathOwnerKey, PathOwnerValue) then
      Exit;
  end;

  PathValue := '';
  RegQueryStringValue(Root, Key, 'Path', PathValue);
  if FindPathEntry(PathValue, Entry, First, Last) then
    Exit;

  if PathValue <> '' then
    PathValue := PathValue + ';';
  if not RegWriteStringValue(Root, PathOwnerKey, PathOwnerValue, Entry) then begin
    Log('Could not record the PATH entry for Arkos.');
    Exit;
  end;
  if not RegWriteExpandStringValue(Root, Key, 'Path', PathValue + Entry) then begin
    Log('Could not add Arkos to PATH.');
    RegDeleteValue(Root, PathOwnerKey, PathOwnerValue);
    RegDeleteKeyIfEmpty(Root, PathOwnerKey);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddToPath;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir, Prompt: String;
  Purge, PurgeLedger: Boolean;
begin
  if CurUninstallStep = usUninstall then begin
    StopRunningArkos;
    RemoveOwnedPath;
  end;

  if CurUninstallStep = usPostUninstall then begin
    DataDir := ExpandConstant('{localappdata}\mariyaholic\shimatsu');
    if not DirExists(DataDir) then
      Exit;
    PurgeLedger := ExpandConstant('{param:PURGE|0}') = '1';
    if UninstallSilent then
      Purge := PurgeLedger
    else begin
      Prompt := 'Remove Arkos settings, logs, update and schedule state, and locks from ' + DataDir + '?' + #13#10#13#10 +
        'This removes arkos.toml, logs, update-state.json, schedule.json, and locks.' + #13#10;
      if PurgeLedger then
        Prompt := Prompt + '/PURGE=1 also deletes shimatsu.sqlite, the snapshot ledger shared with DupliCut.'
      else
        Prompt := Prompt + 'The shared shimatsu.sqlite snapshot ledger is preserved unless you pass /PURGE=1.';
      Purge := MsgBox(Prompt,
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
    end;
    if not Purge then
      Exit;
    if FileExists(DataDir + '\arkos.toml') and not DeleteFile(DataDir + '\arkos.toml') then
      Log('Could not remove Arkos settings.');
    if FileExists(DataDir + '\update-state.json') and not DeleteFile(DataDir + '\update-state.json') then
      Log('Could not remove Arkos update state.');
    if FileExists(DataDir + '\update-state.json.lock') and not DeleteFile(DataDir + '\update-state.json.lock') then
      Log('Could not remove Arkos update state lock.');
    if FileExists(DataDir + '\schedule.json') and not DeleteFile(DataDir + '\schedule.json') then
      Log('Could not remove Arkos schedule state.');
    if FileExists(DataDir + '\schedule.json.lock') and not DeleteFile(DataDir + '\schedule.json.lock') then
      Log('Could not remove Arkos schedule state lock.');
    if DirExists(DataDir + '\logs') and not DelTree(DataDir + '\logs', True, True, True) then
      Log('Could not remove Arkos logs.');
    if DirExists(DataDir + '\locks') and not DelTree(DataDir + '\locks', True, True, True) then
      Log('Could not remove Arkos locks.');
    if PurgeLedger and FileExists(DataDir + '\shimatsu.sqlite') and not DeleteFile(DataDir + '\shimatsu.sqlite') then
      Log('Could not remove the shared Shimatsu ledger.');
  end;
end;
