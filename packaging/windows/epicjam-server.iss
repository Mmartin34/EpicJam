; EpicJam Server for Windows (Inno Setup 6). Built by scripts/package-server-windows.sh,
; which stages the files in dist/windows-server: nmp-server.exe, ffmpeg.exe (minimal,
; cross-built in Docker) and clients/ (every client offered on "Join the jam").
;
; Layout:
;   {app}                         binaries (Program Files\EpicJam Server)
;   C:\ProgramData\EpicJam        data: users, secrets, certificate, sequences,
;                                 recordings (SYSTEM + Administrators only; kept on uninstall)
;   C:\ProgramData\EpicJam\logs   server.log (readable by users)
; The server runs in the background as SYSTEM from a scheduled task started at boot
; (no console, survives logoff), at high priority for the audio engine.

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
WizardStyle=modern
LicenseFile=..\..\LICENSE
UninstallDisplayIcon={app}\nmp-server.exe
UninstallDisplayName=EpicJam Server
; The running server is stopped by PrepareToInstall below.
CloseApplications=no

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

[INI]
Filename: "{group}\EpicJam control room.url"; Section: "InternetShortcut"; Key: "URL"; String: "https://localhost:8080/"

[Icons]
Name: "{group}\EpicJam server log"; Filename: "{#DataDir}\logs\server.log"
Name: "{group}\Uninstall EpicJam Server"; Filename: "{uninstallexe}"

[Run]
; Data directory readable by SYSTEM and Administrators only (users.json, secret.key,
; TLS key); the logs stay readable by users for troubleshooting.
Filename: "{sys}\icacls.exe"; Parameters: """{#DataDir}"" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F"; Flags: runhidden waituntilterminated
Filename: "{sys}\icacls.exe"; Parameters: """{#DataDir}\logs"" /grant *S-1-5-32-545:(OI)(CI)RX"; Flags: runhidden waituntilterminated
; Admin account, server secret and TLS certificate (first install only; no-op later).
Filename: "{app}\nmp-server.exe"; Parameters: "--data-dir ""{#DataDir}"" --init"; StatusMsg: "Initializing the server data..."; Flags: runhidden waituntilterminated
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

procedure RunHidden(const Exe, Params: String);
var
  Code: Integer;
begin
  Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

// Upgrade: stop the running server so its files can be replaced, and drop old
// firewall rules so they are not duplicated.
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  RunHidden(ExpandConstant('{sys}\schtasks.exe'), '/End /TN "{#TaskName}"');
  RunHidden(ExpandConstant('{sys}\taskkill.exe'), '/F /IM nmp-server.exe');
  RunHidden(ExpandConstant('{sys}\netsh.exe'), 'advfirewall firewall delete rule name="EpicJam audio (UDP)"');
  RunHidden(ExpandConstant('{sys}\netsh.exe'), 'advfirewall firewall delete rule name="EpicJam video STUN (UDP)"');
  RunHidden(ExpandConstant('{sys}\netsh.exe'), 'advfirewall firewall delete rule name="EpicJam control room (TCP)"');
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Text: AnsiString;
begin
  if CurStep = ssPostInstall then
    if LoadStringFromFile(ExpandConstant('{#DataDir}\initial-admin-password.txt'), Text) then
      AdminPassword := Trim(String(Text));
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and (AdminPassword <> '') then
    WizardForm.FinishedLabel.Caption := WizardForm.FinishedLabel.Caption + #13#10#13#10 +
      'Control room: https://localhost:8080 (accept the self-signed certificate once).' + #13#10 +
      'First login: user "admin", password: ' + AdminPassword + #13#10 +
      'Change it on the Users page. It is also stored in ' +
      ExpandConstant('{#DataDir}') + '\initial-admin-password.txt until then.';
end;