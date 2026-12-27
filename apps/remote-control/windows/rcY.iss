; Inno Setup 7. Pass the absolute path to the portable EXE as /DBinary=...
#if !Is64BitPEImage(Binary)
  #error Expected a 64-bit remote-control.exe
#endif
#ifndef AppVersion
  #define AppVersion GetFileProductVersionString(Binary)
#endif

[Setup]
AppId=rcY
AppName=rcY
AppVersion={#AppVersion}
AppPublisher=YChen0317
AppPublisherURL=https://github.com/YChen0317/rcY
SetupArchitecture=x64
ArchitecturesAllowed=x64os
MinVersion=10.0
PrivilegesRequired=admin
DefaultDirName={autopf}\rcY
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallDisplayName=rcY
UninstallDisplayIcon={app}\remote-control.exe
CreateUninstallRegKey=ReadyToRegister
SetupIconFile=..\assets\icon.ico
SetupMutex=Global\rcY-Setup
RestartApplications=no
OutputBaseFilename=rcY-v{#AppVersion}-windows-x64-setup
VersionInfoVersion={#GetVersionNumbersString(Binary)}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoTextVersion={#AppVersion}
WizardStyle=modern dynamic
ShowLanguageDialog=no
Compression=lzma2/fast

[Languages]
Name: en; MessagesFile: "compiler:Default.isl"
Name: zh; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[CustomMessages]
en.Directory=rcY requires its own folder in Program Files. Move any portable copy out of this folder first.
zh.Directory=rcY 需要使用 Program Files 下的独立目录。请先把该目录中的便携版移到别处。
en.Busy=Exit rcY from the system tray and close any remaining sessions, then try again.
zh.Busy=请从托盘退出 rcY 并关闭剩余会话后重试。
en.Service=Could not manage the rcY background service. Check the service status and retry.
zh.Service=后台服务操作失败，请检查 rcY 服务状态后重试。
en.Copy=Could not save or verify the rcY executable.
zh.Copy=无法保存或验证 rcY 程序文件。
en.Repair=Run rcY Setup to restore the missing program before removing its background service.
zh.Repair=请重新运行 rcY 安装包补齐程序文件，再卸载后台服务。

[Files]
Source: "..\..\..\LICENSE"; DestDir: "{app}"; DestName: "rcY-LICENSE.txt"; Flags: ignoreversion
Source: "{#Binary}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{commonprograms}\rcY"; Filename: "{app}\remote-control.exe"; Check: NeedShortcut

[Code]
const
  SetupKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\rcY_is1';
  ServiceKey = 'SYSTEM\CurrentControlSet\Services\remote-control';

var
  Paused, HasBackup: Boolean;

function AppExe: String;
begin
  Result := ExpandConstant('{app}\remote-control.exe');
end;

{ Keep the original shortcut and its uninstall record across upgrades.
  Recreating it would delete the shortcut if this upgrade rolls back. }
function NeedShortcut: Boolean;
begin
  Result := not FileExists(ExpandConstant('{commonprograms}\rcY.lnk'));
end;

procedure Service(Action: String);
var
  Code: Integer;
begin
  if not RegKeyExists(HKLM, ServiceKey) then exit;
  if not Exec(AppExe, 'setup-service ' + Action, ExpandConstant('{app}'),
              SW_HIDE, ewWaitUntilTerminated, Code) then
    RaiseException(SysErrorMessage(Code));
  Log(Format('setup-service %s returned %d', [Action, Code]));
  if (Action = 'pause') and (Code = 10) then
    Paused := True
  else if Code <> 0 then
    RaiseException(CustomMessage('Service'));
end;

procedure Resume;
begin
  if Paused then begin
    Service('resume');
    Paused := False;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  { /DIR must not redirect an elevated service to a user-writable directory. }
  if (CompareText(ExpandConstant('{app}'), ExpandConstant('{autopf}\rcY')) <> 0) or
     ((FileExists(AppExe) or not NeedShortcut) and not RegKeyExists(HKLM, SetupKey)) then begin
    Result := CustomMessage('Directory');
    exit;
  end;
  if FileExists(AppExe) then
    try
      if not HasBackup then begin
        HasBackup := CopyFile(AppExe, ExpandConstant('{tmp}\previous.exe'), True);
        if not HasBackup then RaiseException(CustomMessage('Copy'));
      end;
      Service('pause');
    except
      Result := GetExceptionMessage;
    end;
end;

{ Inno evaluates this after copying files, while it can still roll back.
  Exceptions from BeforeInstall and AfterInstall do not abort Setup. }
function ReadyToRegister: Boolean;
begin
  if CompareText(GetSHA256OfFile(AppExe), '{#GetSHA256OfFile(Binary)}') <> 0 then
    RaiseException(CustomMessage('Copy'));
  Resume;
  Result := True;
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if Step = ssPostInstall then HasBackup := False;
end;

procedure DeinitializeSetup;
var
  Previous: String;
begin
  { Also runs on cancellation, copy failure or a failed service restart. }
  if not HasBackup then exit;
  Previous := ExpandConstant('{tmp}\previous.exe');
  try
    if not FileExists(AppExe) or (GetSHA256OfFile(AppExe) <> GetSHA256OfFile(Previous)) then begin
      if FileExists(AppExe) and not Paused then Service('pause');
      if not CopyFile(Previous, AppExe, False) then RaiseException(CustomMessage('Copy'));
    end;
  finally
    Resume;
  end;
end;

procedure RemoveStartupEntries;
var
  Users: TArrayOfString;
  I: Integer;
  Key, Value: String;
begin
  { The user who enabled the service can differ from the elevated admin. }
  if RegGetSubkeyNames(HKU, '', Users) then
    for I := 0 to GetArrayLength(Users) - 1 do begin
      Key := Users[I] + '\Software\Microsoft\Windows\CurrentVersion\Run';
      if RegQueryStringValue(HKU, Key, 'remote-control', Value) and
         (CompareText(Value, '"' + AppExe + '" lobby --hidden') = 0) then
        RegDeleteValue(HKU, Key, 'remote-control');
    end;
end;

procedure RemoveInstalledService;
var
  FileHandle: TFileStream;
  Command: String;
begin
  if not FileExists(AppExe) then begin
    if RegQueryStringValue(HKLM, ServiceKey, 'ImagePath', Command) and
       (Pos(Lowercase(AppExe), Lowercase(Command)) > 0) then
      RaiseException(CustomMessage('Repair'));
    exit;
  end;
  Service('pause');
  try
    { Check for open windows before removing the service or any files. }
    try
      FileHandle := TFileStream.Create(AppExe, fmOpenReadWrite or fmShareDenyNone);
      FileHandle.Free;
    except
      RaiseException(CustomMessage('Busy'));
    end;
    Service('remove');
    Paused := False;
  finally
    Resume;
  end;
end;

{ The updater can retire a running EXE before the old lobby exits. Remove
  only verified backups, leaving unrelated files in Program Files intact. }
procedure RemoveRetiredProgram;
var
  I: Integer;
  Previous, FileName: String;
begin
  if not RegQueryStringValue(HKLM, SetupKey, 'rcYPreviousSHA256', Previous) then exit;
  for I := 0 to 4 do begin
    FileName := AppExe + '.old';
    if I > 0 then FileName := FileName + '.' + IntToStr(I);
    try
      if FileExists(FileName) and (CompareText(GetSHA256OfFile(FileName), Previous) = 0) then
        DeleteFile(FileName);
    except
      Log(GetExceptionMessage);
    end;
  end;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  LockPath: String;
  Size: Int64;
begin
  if Step <> usUninstall then exit;
  try
    RemoveInstalledService;
  except
    SuppressibleMsgBox(GetExceptionMessage, mbError, MB_OK, IDOK);
    Abort;
  end;
  RemoveStartupEntries;
  RemoveRetiredProgram;
  { Startup cleanup can create an empty lock next to the executable. }
  LockPath := ExpandConstant('{app}\update.lock');
  if FileSize64(LockPath, Size) and (Size = 0) then DeleteFile(LockPath);
end;
