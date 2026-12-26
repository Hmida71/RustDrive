; RustDrive installer (Inno Setup 6)
; Build with build.ps1, or directly:
;   ISCC.exe installer\RustDrive.iss
; Input files come from ..\build-out (made by build.ps1).

#define AppName "RustDrive"
#define AppVersion "0.4.0"
#define AppPublisher "RustDrive"
#define AppURL "https://rustdriveapp.github.io/"
#define AppExe "RustDrive.exe"

[Setup]
AppId={{8E5F2C19-3A7B-4D1E-9C44-5B8A1D7E2F91}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}
VersionInfoVersion=0.4.0.0
VersionInfoCompany={#AppPublisher}
VersionInfoDescription={#AppName} Installer
VersionInfoProductName={#AppName}
VersionInfoProductVersion=0.4.0.0
VersionInfoCopyright=Copyright (C) 2026 {#AppPublisher}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=admin
OutputDir=..\dist
OutputBaseFilename=RustDrive-Setup
SetupIconFile=..\assets\logo.ico
UninstallDisplayIcon={app}\logo.ico
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
CloseApplications=yes
RestartApplications=no
#ifdef SignToolCmd
SignTool=rustdrive $f
SignedUninstaller=yes
#endif

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: checkedonce
Name: "autostart"; Description: "Start RustDrive with Windows (hidden in the tray)"; GroupDescription: "Startup:"; Flags: checkedonce

[Files]
Source: "..\build-out\RustDrive.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\build-out\logo.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\build-out\logo.png"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\build-out\vendor\rclone.exe"; DestDir: "{app}\vendor"; Flags: ignoreversion
Source: "..\build-out\vendor\winfsp.msi"; DestDir: "{app}\vendor"; Flags: ignoreversion
Source: "..\build-out\vendor\LICENSE-rclone.txt"; DestDir: "{app}\vendor"; Flags: ignoreversion
Source: "..\build-out\vendor\LICENSE-winfsp.txt"; DestDir: "{app}\vendor"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\logo.ico"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\logo.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Parameters: "--autostart on"; Flags: runhidden waituntilterminated; Tasks: autostart; StatusMsg: "Enabling start with Windows..."
Filename: "{app}\{#AppExe}"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent

[Code]
function WinFspInstalled(): Boolean;
begin
  Result :=
    FileExists(ExpandConstant('{commonpf32}\WinFsp\bin\winfsp-x64.dll')) or
    FileExists(ExpandConstant('{commonpf64}\WinFsp\bin\winfsp-x64.dll')) or
    FileExists(ExpandConstant('{commonpf}\WinFsp\bin\winfsp-x64.dll'));
end;

function InstallWinFsp(): Boolean;
var
  Msi: String;
  ResultCode: Integer;
begin
  Result := True;
  if WinFspInstalled() then
    Exit;
  Msi := ExpandConstant('{app}\vendor\winfsp.msi');
  if not FileExists(Msi) then
  begin
    Result := False;
    Exit;
  end;
  Result :=
    Exec('msiexec.exe', '/i "' + Msi + '" /qn /norestart', '',
      SW_HIDE, ewWaitUntilTerminated, ResultCode) and
    (ResultCode = 0) and
    WinFspInstalled();
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if not InstallWinFsp() then
      MsgBox('RustDrive could not install WinFsp, the disk driver needed for the local drive.' + #13#10 + #13#10 +
        'Run the installer again and accept the administrator prompt. If it still fails, ' +
        'install WinFsp manually from:' + #13#10 + ExpandConstant('{app}\vendor\winfsp.msi'),
        mbError, MB_OK);
  end;
end;

[UninstallRun]
Filename: "{app}\{#AppExe}"; Parameters: "--no-autostart"; Flags: runhidden waituntilterminated; RunOnceId: "ClearAutostart"
