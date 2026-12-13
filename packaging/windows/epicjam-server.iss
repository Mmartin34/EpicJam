; EpicJam Server for Windows (Inno Setup 7, or 6.6+). Built by scripts/package-server-windows.sh,
; which stages the files in dist/windows-server: nmp-server.exe, ffmpeg.exe (minimal,
; cross-built in Docker) and clients/ (every client offered on "Join the jam").
;
; Layout:
;   {app}                         binaries (Program Files\EpicJam Server)
;   C:\ProgramData\EpicJam        data: users, secrets, certificate, sequences,
;                                 recordings (SYSTEM + Administrators only; on uninstall
;                                 the user is asked whether to delete it, kept by default)
;   C:\ProgramData\EpicJam\logs   server.log (readable by users)
; The server runs in the background as SYSTEM from a scheduled task started at boot
; (no console, survives logoff), at high priority for the audio engine.
; Over existing data the user chooses Update (keep it) or Clean install (delete it);
; the admin password is only asked for a first or clean install.

#ifndef AppVersion
  #define AppVersion "0.0.0-dev"
#endif
#define Stage "..\..\dist\windows-server"
#define TaskName "EpicJam Server"
#define DataDir "{commonappdata}\EpicJam"

[Setup]
AppId={{31C32429-60B6-4DC4-97FD-0037DD5C44CD}
AppName=EpicJam Server
AppVersion={#AppVersion}
AppVerName=EpicJam Server {#AppVersion}
AppPublisher=EpicJam
AppPublisherURL=https://github.com/Mmartin34/EpicJam
AppSupportURL=https://github.com/Mmartin34/EpicJam/issues
DefaultDirName={autopf}\EpicJam Server
DefaultGroupName=EpicJam
DisableProgramGroupPage=yes
OutputDir=..\..\dist
OutputBaseFilename=EpicJam-Server-Setup-{#AppVersion}-windows-x86_64
Compression=lzma2/max
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
; Dark wizard to match the app (dark bento). Needs Inno Setup 6.6+ (CI and
; scripts/package-server-windows.sh use Inno Setup 7).
#if Ver < EncodeVer(6, 6, 0)
  #error Inno Setup 6.6 or newer is needed for the dark wizard: install Inno Setup 7 (winget install --id JRSoftware.InnoSetup.7 -e)
#endif
WizardStyle=modern dark
; Letterbox around the pictures if the DPI changes their aspect: the app background.
WizardImageBackColor=#0b0d10
WizardSmallImageBackColor=#0b0d10
; Welcome page with the EpicJam picture (sources: wizard.svg, wizard-small.svg;
; 24-bit BMP, accepted by every Inno Setup version). Setup picks the best size for the DPI.
DisableWelcomePage=no
WizardImageFile=wizard-100.bmp,wizard-200.bmp
WizardSmallImageFile=wizard-small-100.bmp,wizard-small-200.bmp
LicenseFile=..\..\LICENSE
UninstallDisplayIcon={app}\nmp-server.exe
UninstallDisplayName=EpicJam Server
; The running server is stopped by PrepareToInstall below.
CloseApplications=no
; NMP_DATA_DIR is set machine-wide (see [Registry]).
ChangesEnvironment=yes

[Messages]
WelcomeLabel2=This will install [name/ver] on your computer: the low-latency jam server (audio mixing, web control room, video wall), with the clients your musicians download from it.%n%nIt runs in the background and starts with Windows.%n%nClick Next to continue.

[Tasks]
Name: "service"; Description: "Run the server in the background, also after a reboot (recommended)"
Name: "firewall"; Description: "Allow EpicJam through Windows Firewall (UDP 7400 audio, UDP 3478 video wall STUN, TCP 8080 control room)"

[Dirs]
Name: "{#DataDir}"; Flags: uninsneveruninstall
Name: "{#DataDir}\logs"; Flags: uninsneveruninstall

[Files]
Source: "{#Stage}\nmp-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\ffmpeg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\clients\*"; DestDir: "{app}\clients"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"

[Registry]
; Any start of nmp-server.exe (double-click, console, other scripts) uses the installed
; data. Without it the server would fall back to a new "data" folder in its working
; directory, with a new random admin password: the chosen one would seem not to work.
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"; ValueType: string; ValueName: "NMP_DATA_DIR"; ValueData: "{#DataDir}"; Flags: uninsdeletevalue

[INI]
Filename: "{group}\EpicJam control room.url"; Section: "InternetShortcut"; Key: "URL"; String: "https://localhost:8080/"

[Icons]
Name: "{group}\EpicJam server log"; Filename: "{#DataDir}\logs\server.log"
; Starts the background task again (after "Stop the server" in the control room);
; asks for elevation. Does nothing when it is already running.
Name: "{group}\Start EpicJam server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -WindowStyle Hidden -Command ""Start-Process -Verb RunAs -WindowStyle Hidden -FilePath schtasks.exe -ArgumentList '/Run /TN \""{#TaskName}\""'"""; IconFilename: "{app}\nmp-server.exe"; Tasks: service
Name: "{group}\Uninstall EpicJam Server"; Filename: "{uninstallexe}"

[Run]
; Data directory readable by SYSTEM and Administrators only (users.json, secret.key,
; TLS key); the logs stay readable by users for troubleshooting.
Filename: "{sys}\icacls.exe"; Parameters: """{#DataDir}"" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F"; Flags: runhidden waituntilterminated
Filename: "{sys}\icacls.exe"; Parameters: """{#DataDir}\logs"" /grant *S-1-5-32-545:(OI)(CI)RX"; Flags: runhidden waituntilterminated
; Admin account, server secret and TLS certificate (first install only; no-op later).
; The admin password chosen on the wizard page goes through a temporary file, never
; the command line (visible to other processes).
Filename: "{app}\nmp-server.exe"; Parameters: "{code:InitParams}"; StatusMsg: "Initializing the server data..."; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""EpicJam audio (UDP)"" dir=in action=allow protocol=UDP localport=7400 program=""{app}\nmp-server.exe"""; Tasks: firewall; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""EpicJam video STUN (UDP)"" dir=in action=allow protocol=UDP localport=3478 program=""{app}\nmp-server.exe"""; Tasks: firewall; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""EpicJam control room (TCP)"" dir=in action=allow protocol=TCP localport=8080 program=""{app}\nmp-server.exe"""; Tasks: firewall; Flags: runhidden waituntilterminated
; Background task: no time limit, runs on battery, restarts on failure, priority 1
; (high: the audio engine must not wait behind ordinary applications).
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command ""$a = New-ScheduledTaskAction -Execute '{app}\nmp-server.exe' -Argument '--data-dir \""{#DataDir}\"" --log-file \""{#DataDir}\logs\server.log\""'; $t = New-ScheduledTaskTrigger -AtStartup; $s = New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 5 -RestartInterval (New-TimeSpan -Minutes 1) -Priority 1; Register-ScheduledTask -TaskName '{#TaskName}' -Action $a -Trigger $t -Settings $s -User 'SYSTEM' -RunLevel Highest -Force | Out-Null; Start-ScheduledTask -TaskName '{#TaskName}'"""; StatusMsg: "Starting the server..."; Tasks: service; Flags: runhidden waituntilterminated
Filename: "https://localhost:8080/"; Description: "Open the control room"; Tasks: service; Flags: postinstall shellexec nowait skipifsilent
Filename: "{app}\nmp-server.exe"; Parameters: "--data-dir ""{#DataDir}"""; Description: "Start the server now (console window)"; Tasks: not service; Flags: postinstall nowait skipifsilent unchecked runascurrentuser

[UninstallRun]
Filename: "{sys}\schtasks.exe"; Parameters: "/End /TN ""{#TaskName}"""; RunOnceId: "EndTask"; Flags: runhidden waituntilterminated
Filename: "{sys}\schtasks.exe"; Parameters: "/Delete /TN ""{#TaskName}"" /F"; RunOnceId: "DeleteTask"; Flags: runhidden waituntilterminated
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM nmp-server.exe"; RunOnceId: "KillServer"; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""EpicJam audio (UDP)"""; RunOnceId: "FwAudio"; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""EpicJam video STUN (UDP)"""; RunOnceId: "FwStun"; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""EpicJam control room (TCP)"""; RunOnceId: "FwPanel"; Flags: runhidden waituntilterminated

[UninstallDelete]
Type: files; Name: "{group}\EpicJam control room.url"

[Code]
var
  AdminPassword: String;
  // The installer user typed the admin password (else a random one is generated).
  ChosenPassword: Boolean;
  // Data of a previous installation was found: Update or Clean install is asked.
  Reinstall: Boolean;
  ModePage: TInputOptionWizardPage;
  PasswordPage: TInputQueryWizardPage;

procedure RunHidden(const Exe, Params: String);
var
  Code: Integer;
begin
  Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

// Data from a previous installation (accounts at least).
function UsersExist: Boolean;
begin
  Result := FileExists(ExpandConstant('{#DataDir}\users.json'));
end;

// Clean install chosen over an existing installation: its data is deleted first.
function CleanInstall: Boolean;
begin
  Result := Reinstall and ModePage.Values[1];
end;

// The password page (and a new admin account) only for a fresh or clean install.
function NewAccounts: Boolean;
begin
  Result := (not Reinstall) or CleanInstall;
end;

procedure InitializeWizard;
begin
  Reinstall := UsersExist;
  ModePage := CreateInputOptionPage(wpLicense,
    'Existing installation', 'EpicJam Server is already installed on this computer',
    'Its data was found in ' + ExpandConstant('{#DataDir}') + ': accounts and passwords, ' +
    'recordings, uploaded sequences and certificate. How do you want to continue?',
    True, False);
  ModePage.Add('Update: keep all accounts, passwords, recordings and settings (recommended)');
  ModePage.Add('Clean install: delete all EpicJam data and start again with a new admin password');
  ModePage.Values[0] := True;

  PasswordPage := CreateInputQueryPage(wpSelectTasks,
    'Administrator password', 'Choose the password of the "admin" account',
    'You will log in to the control room as "admin" with this password (10 characters ' +
    'or more). Leave both fields empty to generate a random one, shown at the end.');
  PasswordPage.Add('Password:', True);
  PasswordPage.Add('Confirm the password:', True);
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := ((PageID = ModePage.ID) and not Reinstall) or
    ((PageID = PasswordPage.ID) and not NewAccounts);
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if (CurPageID = ModePage.ID) and CleanInstall then
    Result := MsgBox('Clean install: everything in ' + ExpandConstant('{#DataDir}') +
      ' will be permanently deleted (accounts, recordings, sequences, certificate, logs).' + #13#10#13#10 +
      'Continue?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES
  else if CurPageID = PasswordPage.ID then
  begin
    if PasswordPage.Values[0] <> PasswordPage.Values[1] then
    begin
      MsgBox('The two passwords are different.', mbError, MB_OK);
      Result := False;
    end
    else if (PasswordPage.Values[0] <> '') and (Length(PasswordPage.Values[0]) < 10) then
    begin
      MsgBox('The password needs at least 10 characters.', mbError, MB_OK);
      Result := False;
    end;
  end;
end;

function PasswordFile: String;
begin
  Result := ExpandConstant('{tmp}\admin-password.txt');
end;

// Parameters of `nmp-server --init`; writes the chosen password to a temporary file
// (deleted right after, and {tmp} is removed at the end of the setup anyway).
// On an update the accounts are kept as they are.
function InitParams(Param: String): String;
var
  Lines: TArrayOfString;
begin
  Result := '--data-dir "' + ExpandConstant('{#DataDir}') + '" --init';
  ChosenPassword := NewAccounts and (PasswordPage.Values[0] <> '');
  if ChosenPassword then
  begin
    SetArrayLength(Lines, 1);
    Lines[0] := PasswordPage.Values[0];
    if SaveStringsToUTF8File(PasswordFile, Lines, False) then
      Result := Result + ' --admin-password-file "' + PasswordFile + '"'
    else
      ChosenPassword := False;
  end;
end;

// Stop the running server so its files can be replaced (and, for a clean install,
// its data deleted), and drop old firewall rules so they are not duplicated.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Data: String;
begin
  RunHidden(ExpandConstant('{sys}\schtasks.exe'), '/End /TN "{#TaskName}"');
  RunHidden(ExpandConstant('{sys}\taskkill.exe'), '/F /IM nmp-server.exe');
  RunHidden(ExpandConstant('{sys}\netsh.exe'), 'advfirewall firewall delete rule name="EpicJam audio (UDP)"');
  RunHidden(ExpandConstant('{sys}\netsh.exe'), 'advfirewall firewall delete rule name="EpicJam video STUN (UDP)"');
  RunHidden(ExpandConstant('{sys}\netsh.exe'), 'advfirewall firewall delete rule name="EpicJam control room (TCP)"');
  Result := '';
  if CleanInstall then
  begin
    Data := ExpandConstant('{#DataDir}');
    Sleep(1000); // let the killed server release its files (log, recording)
    if not DelTree(Data, True, True, True) and DirExists(Data) then
      Result := 'Could not delete ' + Data + '. Close any program using files in it, then try again.';
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Text: AnsiString;
begin
  if CurStep = ssPostInstall then
  begin
    DeleteFile(PasswordFile);
    if LoadStringFromFile(ExpandConstant('{#DataDir}\initial-admin-password.txt'), Text) then
      AdminPassword := Trim(String(Text));
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
var
  Login: String;
begin
  if CurPageID <> wpFinished then
    Exit;
  if ChosenPassword then
    Login := 'First login: user "admin" with the password you chose.'
  else if AdminPassword <> '' then
    Login := 'First login: user "admin", password: ' + AdminPassword + #13#10 +
      'Change it on the Users page. It is also stored in ' +
      ExpandConstant('{#DataDir}') + '\initial-admin-password.txt until then.'
  else if not NewAccounts then
    Login := 'Updated: accounts, passwords, recordings and settings are kept.'
  else
    Exit;
  WizardForm.FinishedLabel.Caption := WizardForm.FinishedLabel.Caption + #13#10#13#10 +
    'Control room: https://localhost:8080 (accept the self-signed certificate once).' + #13#10 +
    Login;
  if WizardIsTaskSelected('service') then
    WizardForm.FinishedLabel.Caption := WizardForm.FinishedLabel.Caption + #13#10#13#10 +
      'After "Stop the server" in the control room: Start menu > EpicJam > Start EpicJam server.';
end;

// The data (accounts, recordings, sequences, certificate, secrets) survives an
// uninstallation unless the user asks to delete it. Kept in silent mode.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  Data := ExpandConstant('{#DataDir}');
  if UninstallSilent or not DirExists(Data) then
    Exit;
  if MsgBox('Also delete the EpicJam data in ' + Data + '?' + #13#10#13#10 +
      'Accounts and passwords, recordings, uploaded sequences, TLS certificate and logs ' +
      'will be permanently deleted.' + #13#10#13#10 +
      'Choose No to keep them for a later reinstallation.',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
  begin
    if not DelTree(Data, True, True, True) then
      MsgBox('Some files in ' + Data + ' could not be deleted. Remove the folder by hand.',
        mbError, MB_OK);
  end;
end;