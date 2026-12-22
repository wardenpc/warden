; Warden installer (Inno Setup 6). Build with installer\build-installer.ps1,
; which passes the version from Cargo.toml as /DAppVersion=x.y.z.

; Security fixes this installer relies on (audit D4): CVE-2025-15595 (fixed after
; 6.2.1), private temp folder under SYSTEM (6.5), random temp names and a
; random uninstaller temp folder (6.6), RedirectionGuard against junctions
; planted by unprivileged users (6.7).
#if VER < EncodeVer(6, 7, 3)
  #error Build Warden's installer with Inno Setup 6.7.3 or later.
#endif

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
; Never change AppId: it links upgrades and the uninstaller to this app.
AppId={{B08B571C-A0CA-42D9-ABE4-E53DAB03409C}
AppName=Warden
AppVersion={#AppVersion}
AppVerName=Warden {#AppVersion}
AppPublisher=Warden
AppComments=A better way to optimize.
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\Warden
DefaultGroupName=Warden
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1607 (build 14393): warden.exe statically imports
; SetThreadDpiAwarenessContext, so it cannot start on 1507/1511 (Wave 3 audit).
MinVersion=10.0.14393
OutputDir=..\dist
OutputBaseFilename=Warden-Setup-{#AppVersion}
SetupIconFile=warden.ico
UninstallDisplayIcon={app}\warden.exe
UninstallDisplayName=Warden
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
; Warden holds this mutex while open; install/uninstall waits for it to close.
AppMutex=Warden.SingleInstance
; Held while an installer runs, so two can't run at once (the setup window checks the same names).
SetupMutex=Warden.Setup,Global\Warden.Setup
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "..\target\release\warden.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; DestName: "README.txt"; Flags: ignoreversion

[UninstallDelete]
; The protected copy of Intel's PresentMon that Warden's helper made for
; benchmarking (only Warden's own subfolder; the user's original is never touched).
Type: filesandordirs; Name: "{app}\presentmon"

[Icons]
Name: "{autoprograms}\Warden"; Filename: "{app}\warden.exe"
Name: "{autodesktop}\Warden"; Filename: "{app}\warden.exe"; Tasks: desktopicon

[Run]
; Started as the signed-in user (not elevated), same as launching it from Start.
Filename: "{app}\warden.exe"; Description: "Launch Warden"; Flags: postinstall nowait skipifsilent runasoriginaluser

[Code]
const
  EXIT_HAS_CHANGES = 10;
  EXIT_APP_OPEN = 3;
  EXIT_KEPT = 11;
  EXIT_DATA_KEPT = 12;
  EXIT_OTHER_ACCOUNT = 13;
  // Admin-only record of the warden.exe setup installed (audit M1): the
  // uninstaller runs only a copy that matches it.
  INSTALL_KEY = 'Software\Warden\Install';
  HASH_VALUE = 'WardenSha256';
  // Setup's exit code when the installed folder failed its check (audit
  // A3-03): silent installs don't report success then. Inno uses 1-8.
  EXIT_FOLDER_UNSAFE = 9;

var
  ChangesKept: Boolean;
  // A silent uninstall found changes in effect and kept them (and the data).
  SilentKept: Boolean;
  FolderCheckFailed: Boolean;
  // The uninstaller's checked copy of warden.exe, in its private {tmp}; empty
  // when the installed one can't be trusted (it is then never run).
  TrustedExe: String;

function WardenDataDir(): String;
begin
  Result := AddBackslash(GetEnv('LOCALAPPDATA')) + 'Warden';
end;

// Protected backups of machine-wide changes (admin-only folder, Warden 0.7+).
// Shown to the user only; Warden itself finds, checks and deletes it.
function ProtectedDir(): String;
begin
  Result := ExpandConstant('{commonappdata}\Warden');
end;

// Install folder (audit A3). warden.exe runs as administrator from it, so no
// other account may be able to change it. Lock first: before any file is
// copied, the folder is created with an administrators-only access list
// (setup's files inherit it), or an existing one must already be locked.
// Every check runs setup's own copy of warden.exe from {tmp}, never one from
// the install folder; a refusal's reason comes back in a file in {tmp}.
function SetupWarden(): String;
begin
  Result := ExpandConstant('{tmp}\warden.exe');
  if not FileExists(Result) then
    ExtractTemporaryFile('warden.exe');
end;

function RunInstallDirTool(Flag, Dir: String; var Reason: String): Boolean;
var
  Code: Integer;
  S: AnsiString;
  ResultFile: String;
begin
  Reason := '';
  ResultFile := ExpandConstant('{tmp}\install-dir-result.txt');
  DeleteFile(ResultFile);
  Result := Exec(SetupWarden(), Flag + ' "' + RemoveBackslashUnlessRoot(Dir) + '" "' + ResultFile + '"', ExpandConstant('{tmp}'), SW_HIDE,
    ewWaitUntilTerminated, Code) and (Code = 0);
  if not Result then
  begin
    if LoadStringFromFile(ResultFile, S) then
      Reason := UTF8Decode(S);
    if Reason = '' then
      Reason := 'Setup couldn''t check this folder.';
  end;
end;

// The folder page: read-only check, so the user can pick another folder.
// Inno also calls this during silent installs, where a message box would
// wait for someone forever; PrepareToInstall checks those.
function NextButtonClick(CurPageID: Integer): Boolean;
var
  Reason: String;
begin
  Result := True;
  if (CurPageID = wpSelectDir) and not WizardSilent() then
    if not RunInstallDirTool('--check-install-dir', WizardDirValue(), Reason) then
    begin
      MsgBox(Reason, mbError, MB_OK);
      Result := False;
    end;
end;

// Just before copying files (silent installs too): create the folder locked,
// or confirm an existing one is. Refusing here installs nothing.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Reason: String;
begin
  Result := '';
  if not RunInstallDirTool('--prepare-install-dir', ExpandConstant('{app}'), Reason) then
    Result := Reason;
end;

// After installing (setup runs elevated): confirm the folder and its files
// are still locked and that the installed warden.exe is the one setup
// carries; record its SHA-256 (admin-only key) for the uninstaller; then set
// up the protected backup folder, moving any Warden 0.6 backups into it
// (--init-store; best effort: Warden retries at its next elevated start).
// Everything runs setup's own copy.
procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
  Reason, Hash: String;
  Ok: Boolean;
begin
  if CurStep = ssPostInstall then
  begin
    RegDeleteValue(HKLM, INSTALL_KEY, HASH_VALUE);
    Ok := RunInstallDirTool('--verify-install-dir', ExpandConstant('{app}'), Reason);
    if Ok then
    begin
      try
        Hash := GetSHA256OfFile(SetupWarden());
        Ok := CompareText(Hash, GetSHA256OfFile(ExpandConstant('{app}\warden.exe'))) = 0;
      except
        Ok := False;
      end;
      if not Ok then
        Reason := 'The installed warden.exe isn''t the one setup carries.';
    end;
    if Ok then
      Ok := RegWriteStringValue(HKLM, INSTALL_KEY, HASH_VALUE, Hash);
    if Ok then
      Exec(SetupWarden(), '--init-store', ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code)
    else
    begin
      FolderCheckFailed := True;
      Log('Install folder check failed: ' + Reason);
      SuppressibleMsgBox('Warden was installed, but other accounts on this PC could change its folder, so Warden ' +
        'won''t ask for administrator permission from it:' + #13#10#13#10 + Reason + #13#10#13#10 +
        'Uninstall Warden, then install it again in Program Files.', mbError, MB_OK, IDOK);
    end;
  end;
end;

// Audit A3-03: Inno can't roll an install back after its last step, so a
// failed folder check leaves Warden installed (it then never asks for
// administrator permission from that folder) and setup reports it with its
// own exit code instead of success.
function GetCustomSetupExitCode(): Integer;
begin
  Result := 0;
  if FolderCheckFailed then
    Result := EXIT_FOLDER_UNSAFE;
end;

// Uninstall (elevated): never run the installed warden.exe itself. Copy it
// into the uninstaller's private {tmp}, and use the copy only if its SHA-256
// matches what setup recorded. The copy runs from {tmp}, so nothing planted
// beside the installed one (a DLL, warden.exe.local) is loaded either.
function CheckedWarden(): String;
var
  Expected, Copy: String;
begin
  Result := '';
  if not RegQueryStringValue(HKLM, INSTALL_KEY, HASH_VALUE, Expected) or (Expected = '') then
  begin
    Log('No record of the installed warden.exe');
    Exit;
  end;
  Copy := ExpandConstant('{tmp}\warden.exe');
  if not CopyFile(ExpandConstant('{app}\warden.exe'), Copy, False) then
  begin
    Log('warden.exe could not be copied to the uninstaller''s temporary folder');
    Exit;
  end;
  try
    if CompareText(GetSHA256OfFile(Copy), Expected) = 0 then
    begin
      Log('Running the checked copy of warden.exe: ' + Copy);
      Result := Copy;
    end
    else
      Log('warden.exe has changed since it was installed');
  except
    Log('warden.exe could not be read');
  end;
end;

function RevertResultFile(): String;
begin
  Result := AddBackslash(GetEnv('TEMP')) + 'warden-uninstall-revert.txt';
end;

function ReadRevertResult(): String;
var
  S: AnsiString;
begin
  Result := '';
  if LoadStringFromFile(RevertResultFile(), S) then
    Result := UTF8Decode(S);
  DeleteFile(RevertResultFile());
end;

// Uninstall, no answers possible (/SILENT or /VERYSILENT): Warden's changes
// and data (the records a reinstalled Warden undoes them with) stay; the log
// and a notice in the kept data folder say so.
// (The notice says changes are in effect, so only when that is known.)
procedure KeepSilently(Known: Boolean; Why: String);
var
  Code: Integer;
begin
  ChangesKept := True;
  SilentKept := True;
  Log('Silent uninstall: ' + Why + ' Warden''s records are kept in ' + WardenDataDir() + ' and ' + ProtectedDir() +
      '. To undo changes, install Warden again and choose Revert everything on its Overview page.');
  if not Known then
    Exit;
  if Exec(TrustedExe, '--uninstall-notice', ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) then
    Log('Notice written: Warden was uninstalled - changes still in effect.txt, in the kept data folder')
  else
    Log('No notice was written: no data folder was found, or it couldn''t be written to.');
end;

// Before anything is removed: offer to undo Warden's changes while its
// backups still exist. A silent uninstall shows nothing: no box in the
// uninstall part comes before its silent case.
function InitializeUninstall(): Boolean;
var
  Exe, Summary: String;
  Code: Integer;
  Checked: Boolean;
begin
  Result := True;
  ChangesKept := False;
  SilentKept := False;
  TrustedExe := '';
  // An antivirus may have taken it: then nothing can be checked or undone.
  if not FileExists(ExpandConstant('{app}\warden.exe')) then
  begin
    ChangesKept := True;
    if UninstallSilent() then
      KeepSilently(False, 'warden.exe is missing, so nothing was checked or undone.')
    else if MsgBox('Warden''s program file (warden.exe) is missing, so the uninstaller can''t check for changes ' +
         'still in effect or undo them.' + #13#10#13#10 +
         'To undo them, choose No, install Warden again and use Revert everything on its Overview page. Warden''s ' +
         'records of them stay in:' + #13#10 + WardenDataDir() + #13#10 + ProtectedDir() + #13#10#13#10 +
         'Uninstall anyway?', mbError, MB_YESNO or MB_DEFBUTTON2) = IDNO then
      Result := False;
    Exit;
  end;
  TrustedExe := CheckedWarden();
  Exe := TrustedExe;
  if Exe = '' then
  begin
    // Nothing from the install folder runs. Warden's changes and data stay.
    ChangesKept := True;
    if UninstallSilent() then
      KeepSilently(False, 'warden.exe isn''t the one setup installed, so it wasn''t run and nothing was undone.')
    else if MsgBox('Warden''s program file has changed since it was installed, or setup couldn''t confirm ' +
         'that its folder was safe, so the uninstaller won''t run it. Warden''s changes can''t be undone and its ' +
         'saved data can''t be deleted during this uninstall; they stay as they are.' + #13#10#13#10 +
         'Continue uninstalling?', mbError, MB_YESNO) = IDNO then
      Result := False;
    Exit;
  end;
  Code := -1;
  Checked := Exec(Exe, '--uninstall-check', ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code);

  if Checked and (Code = EXIT_APP_OPEN) then
  begin
    // A silent uninstall must not wait on a box nobody may see; Warden is
    // never closed for it. It stops, as Cancel does: nothing removed.
    if UninstallSilent() then
      Log('Warden is still open, so this silent uninstall stopped. Nothing was removed and Warden is still ' +
          'installed. Close Warden, then run the uninstaller again.')
    else
      MsgBox('Warden is still open. Close it, then run the uninstaller again.', mbError, MB_OK);
    Result := False;
    Exit;
  end;

  if Checked and (Code = 0) then
    Exit;
  Log('--uninstall-check answered ' + IntToStr(Code));
  // Any other answer isn't "nothing": the check itself failed.
  Checked := Checked and ((Code = EXIT_HAS_CHANGES) or (Code = EXIT_OTHER_ACCOUNT));

  if UninstallSilent() then
  begin
    if Checked then
      KeepSilently(True, 'Warden''s changes to Windows were NOT undone and are still in effect.')
    else
      KeepSilently(False, 'Warden couldn''t check for changes still in effect, so nothing was undone.');
    Exit;
  end;

  if not Checked then
  begin
    ChangesKept := True;
    if MsgBox('The uninstaller couldn''t check whether Warden still has changes in effect on this PC.' + #13#10#13#10 +
         'To be sure, choose No, open Warden and use Revert everything on its Overview page, then uninstall ' +
         'again.' + #13#10#13#10 +
         'Uninstall anyway? Any changes stay as they are.', mbError, MB_YESNO or MB_DEFBUTTON2) = IDNO then
      Result := False;
    Exit;
  end;

  // Another administrator's password was typed: the signed-in account's own
  // settings can't be changed from here, and undoing only the rest would
  // leave half behind.
  if Code = EXIT_OTHER_ACCOUNT then
  begin
    ChangesKept := True;
    if MsgBox('Warden has changes in the Windows account that is signed in. This uninstaller runs as a different ' +
         'administrator account, so it can''t undo them.' + #13#10#13#10 +
         'Choose No, open Warden and use Revert everything on its Overview page, then uninstall again.' + #13#10#13#10 +
         'Uninstall anyway? The changes stay as they are.', mbError, MB_YESNO or MB_DEFBUTTON2) = IDNO then
      Result := False;
    Exit;
  end;

  case MsgBox('Warden still has changes or records on this PC (for example tweaks, DNS, ' +
              'game priorities or startup apps). Game priorities Warden can''t confirm as its own ' +
              'are listed, never changed.' + #13#10#13#10 +
              'Yes: undo all of them now, then uninstall (recommended).' + #13#10 +
              'No: keep them and uninstall. They stay as they are, and you can change them ' +
              'back in Windows yourself.' + #13#10 +
              'Cancel: don''t uninstall.',
              mbConfirmation, MB_YESNOCANCEL) of
    IDCANCEL:
      Result := False;
    IDNO:
      ChangesKept := True;
    IDYES:
      begin
        Exec(Exe, '--revert-all', ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code);
        Summary := ReadRevertResult();
        if Code = 0 then
          MsgBox('Warden''s changes were undone.' + #13#10#13#10 + Summary, mbInformation, MB_OK)
        else if Code = EXIT_KEPT then
        begin
          // Some entries were deliberately left as they are (listed); keep the
          // data by default so a reinstalled Warden still knows about them.
          // (No line may start with '#': Inno's preprocessor reads it as a directive.)
          MsgBox('Warden undid the changes it could confirm as its own. Some were left as they are:' + #13#10#13#10 +
                 Summary, mbInformation, MB_OK);
          ChangesKept := True;
        end
        else if MsgBox('Some changes could not be undone:' + #13#10#13#10 + Summary + #13#10#13#10 +
                       'Uninstall anyway? (Choose No to keep Warden installed and try again from ' +
                       'its Overview page.)', mbError, MB_YESNO) = IDNO then
          Result := False
        else
          ChangesKept := True;
      end;
  end;
end;

// Before the program files are removed (warden.exe is still there to do it):
// optionally delete settings, History and backups. The deleting is done by
// warden.exe --delete-data, never here: it checks the protected folder's
// owner and permissions, deletes only Warden's own files there, never follows
// a link or junction, and stops if anything is unexpected. The uninstaller runs
// elevated, and both folders could have been tampered with by other programs.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Prompt, Exe, Summary: String;
  Default, Code: Integer;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    // The record of the installed warden.exe goes with it.
    RegDeleteKeyIncludingSubkeys(HKLM, INSTALL_KEY);
    RegDeleteKeyIfEmpty(HKLM, 'Software\Warden');
    Exit;
  end;
  // Only the checked copy ever runs (CheckedWarden); without one the data stays.
  if (TrustedExe = '') or (CurUninstallStep <> usUninstall) or not (DirExists(WardenDataDir()) or DirExists(ProtectedDir())) then
    Exit;
  // A silent uninstall asks nothing, so it keeps the data (with /SILENT alone
  // the prompt below would otherwise wait).
  if UninstallSilent() then
  begin
    if SilentKept then
      Log('Silent uninstall: Warden''s data was kept, with its records of changes.')
    else
      Log('Silent uninstall: Warden''s data was kept. No changes were in effect.');
    Exit;
  end;
  Prompt := 'Also delete Warden''s saved data (settings, History and backups)?' + #13#10#13#10 +
            WardenDataDir() + #13#10 + ProtectedDir();
  Default := MB_DEFBUTTON1;
  if ChangesKept then
  begin
    Prompt := Prompt + #13#10#13#10 + 'Some Warden changes are still in effect. The backups ' +
              'in these folders are what lets a reinstalled Warden undo them. Keeping them is recommended.';
    Default := MB_DEFBUTTON2;
  end;
  if MsgBox(Prompt, mbConfirmation, MB_YESNO or Default) <> IDYES then
    Exit;
  Exe := TrustedExe;
  if not FileExists(Exe) or not Exec(Exe, '--delete-data', ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code) then
  begin
    MsgBox('Warden''s data couldn''t be deleted, so it was left as it is:' + #13#10#13#10 +
           WardenDataDir() + #13#10 + ProtectedDir(), mbError, MB_OK);
    Exit;
  end;
  Summary := ReadRevertResult();
  if Code <> 0 then
    MsgBox('Some of Warden''s data was left as it is:' + #13#10#13#10 + Summary, mbInformation, MB_OK);
end;
