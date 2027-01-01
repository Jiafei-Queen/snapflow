; SnapFlow Windows Desktop Installer (Inno Setup 6.3+)
;
; Invoked via `./mach package windows`, which passes:
;   /DAppVersion=<version>
;   /DAppArch=x86_64|aarch64
;   /DStageDir=<staged files directory>
;   /DOutDir=<output directory>
;   /DOutputBaseFilename=<setup basename>
;   /DSetupIconFile=<path to snapflow.ico>

#if VER < 0x06030000
  #error "SnapFlow installer requires Inno Setup 6.3.0 or newer"
#endif

#ifndef AppName
  #define AppName "SnapFlow"
#endif
#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef AppArch
  #define AppArch "x86_64"
#endif
#ifndef StageDir
  #error "StageDir must be defined via /DStageDir=<dir>"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "SnapFlow-" + AppVersion + "-windows-" + AppArch + "-setup"
#endif
#ifndef SetupIconFile
  #define SetupIconFile "..\icons\app\windows\snapflow.ico"
#endif

#if AppArch == "aarch64"
  #define ArchAllowed "arm64"
  #define Arch64Bit "arm64"
#else
  #define ArchAllowed "x64compatible"
  #define Arch64Bit "x64compatible"
#endif

[Setup]
AppId={{E4A6F1C8-5B2D-4C9A-8E31-7B9D2A4F6C10}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=SnapFlow
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#Arch64Bit}
MinVersion=10.0.19041
OutputDir={#OutDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#SetupIconFile}
UninstallDisplayIcon={app}\snapflow-gui.exe
UninstallDisplayName={#AppName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "addtopath"; Description: "Add SnapFlow CLI to PATH"; GroupDescription: "Additional options:"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs uninsrestartdelete

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\snapflow-gui.exe"; IconFilename: "{app}\snapflow-gui.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\snapflow-gui.exe"; IconFilename: "{app}\snapflow-gui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\snapflow-gui.exe"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
const
  AutostartSubKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  AutostartValueName = 'SnapFlow';

function EnvPathRootKey(): Integer;
begin
  if IsAdminInstallMode then
    Result := HKEY_LOCAL_MACHINE
  else
    Result := HKEY_CURRENT_USER;
end;

function EnvPathSubKey(): String;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

function NormalizeDir(const Value: String): String;
begin
  Result := Lowercase(RemoveBackslashUnlessRoot(Trim(Value)));
end;

procedure AddToPath(const Dir: String);
var
  RootKey: Integer;
  SubKey: String;
  CurrentPath: String;
  Rest: String;
  Entry: String;
  SepPos: Integer;
  Target: String;
begin
  RootKey := EnvPathRootKey();
  SubKey := EnvPathSubKey();
  if not RegQueryStringValue(RootKey, SubKey, 'Path', CurrentPath) then
    CurrentPath := '';

  Target := NormalizeDir(Dir);
  Rest := CurrentPath;
  while Rest <> '' do
  begin
    SepPos := Pos(';', Rest);
    if SepPos > 0 then
    begin
      Entry := Copy(Rest, 1, SepPos - 1);
      Delete(Rest, 1, SepPos);
    end
    else
    begin
      Entry := Rest;
      Rest := '';
    end;
    if (Entry <> '') and (NormalizeDir(Entry) = Target) then
      Exit;
  end;

  if (CurrentPath <> '') and (Copy(CurrentPath, Length(CurrentPath), 1) <> ';') then
    CurrentPath := CurrentPath + ';';
  CurrentPath := CurrentPath + Dir;
  RegWriteExpandStringValue(RootKey, SubKey, 'Path', CurrentPath);
end;

procedure RemoveFromPath(const Dir: String);
var
  RootKey: Integer;
  SubKey: String;
  CurrentPath: String;
  NewPath: String;
  Rest: String;
  Entry: String;
  SepPos: Integer;
  Target: String;
  Changed: Boolean;
begin
  RootKey := EnvPathRootKey();
  SubKey := EnvPathSubKey();
  if not RegQueryStringValue(RootKey, SubKey, 'Path', CurrentPath) then
    Exit;

  Target := NormalizeDir(Dir);
  NewPath := '';
  Rest := CurrentPath;
  Changed := False;
  while Rest <> '' do
  begin
    SepPos := Pos(';', Rest);
    if SepPos > 0 then
    begin
      Entry := Copy(Rest, 1, SepPos - 1);
      Delete(Rest, 1, SepPos);
    end
    else
    begin
      Entry := Rest;
      Rest := '';
    end;

    if (Entry <> '') and (NormalizeDir(Entry) = Target) then
      Changed := True
    else if Entry <> '' then
    begin
      if NewPath <> '' then
        NewPath := NewPath + ';';
      NewPath := NewPath + Entry;
    end;
  end;

  if Changed then
    RegWriteExpandStringValue(RootKey, SubKey, 'Path', NewPath);
end;

procedure StopRunningSnapFlow(const AppDir: String);
var
  ExePath: String;
  ResultCode: Integer;
begin
  ExePath := AddBackslash(AppDir) + 'snapflow.exe';
  if FileExists(ExePath) then
  begin
    if Exec(ExePath, 'desktop stop', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0) then
      Exit;
  end;
  // Fallback while Windows single-instance named pipe IPC is not implemented yet.
  Exec('taskkill.exe', '/F /IM snapflow.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure RemoveAutostartIfOwned(const AppDir: String);
var
  CurrentValue: String;
  TargetPrefix: String;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, AutostartSubKey, AutostartValueName, CurrentValue) then
    Exit;
  TargetPrefix := AddBackslash(NormalizeDir(AppDir));
  if Pos(TargetPrefix, Lowercase(CurrentValue)) > 0 then
    RegDeleteValue(HKEY_CURRENT_USER, AutostartSubKey, AutostartValueName);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddToPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppDir: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    AppDir := ExpandConstant('{app}');
    StopRunningSnapFlow(AppDir);
    RemoveFromPath(AppDir);
    RemoveAutostartIfOwned(AppDir);
  end;
end;
