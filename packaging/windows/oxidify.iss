; The Windows installer, built with Inno Setup 6.3 or later from a release
; binary (the release workflow does this on every tag):
;
;   iscc /DVersion=0.3.0 /DArch=x86_64 /DBinary=...\oxidify.exe ^
;        /DRuntimeDir=... /DOutputDir=dist packaging\windows\oxidify.iss
;
; Arch is x86_64 or aarch64, as in the Rust target triple, so the installer
; is named like the zip next to it. It needs no administrator rights: the
; program goes to the user's own Programs folder with a Start menu entry,
; and a running copy is closed before an update replaces it.

#ifndef Version
  #error Version must be defined on the ISCC command line
#endif
#ifndef Arch
  #error Arch must be defined on the ISCC command line (x86_64 or aarch64)
#endif
#ifndef Binary
  #error Binary must be defined on the ISCC command line
#endif
#ifndef OutputDir
  #error OutputDir must be defined on the ISCC command line
#endif
#ifndef RuntimeDir
  #error RuntimeDir must be defined on the ISCC command line
#endif
#if Arch == "aarch64"
  #define InnoArch "arm64"
#elif Arch == "x86_64"
  #define InnoArch "x64compatible"
#else
  #error Unsupported Windows architecture
#endif

#define AppName "Oxidify"
#define AppExeName "oxidify.exe"
#define OxidifyAppGuid "7E9C4B61-3A28-4E75-9C0D-6F1B2A48D915"

[Setup]
; Never change: this is how Windows tells an update from a new program.
AppId={{{#OxidifyAppGuid}}
AppName={#AppName}
AppVersion={#Version}
AppVerName={#AppName} {#Version}
AppPublisher=Master0fFate
AppPublisherURL=https://github.com/Master0fFate/oxidify
AppSupportURL=https://github.com/Master0fFate/oxidify/issues
AppUpdatesURL=https://github.com/Master0fFate/oxidify/releases
SetupMutex=OxidifySetup-{#OxidifyAppGuid}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed={#InnoArch}
ArchitecturesInstallIn64BitMode={#InnoArch}
MinVersion=10.0
LicenseFile=..\..\LICENSE
OutputDir={#OutputDir}
#ifdef FastLocal
  #pragma message "Packaging a local installer (solid lzma2/fast)"
OutputBaseFilename=oxidify-v{#Version}-{#Arch}-pc-windows-msvc-setup-local
Compression=lzma2/fast
#else
OutputBaseFilename=oxidify-v{#Version}-{#Arch}-pc-windows-msvc-setup
Compression=lzma2/max
#endif
SetupIconFile=oxidify.ico
SolidCompression=yes
WizardStyle=modern
; First ask recent releases to run their orderly shutdown. `force` remains
; necessary for older releases, which interpret the close request as
; close-to-tray and therefore keep the executable locked.
CloseApplications=force
RestartApplications=no
UninstallDisplayIcon={app}\{#AppExeName}
VersionInfoVersion={#Version}.0

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: "{#Binary}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RuntimeDir}\node.exe"; DestDir: "{app}\runtime"; Flags: ignoreversion
Source: "{#RuntimeDir}\node-LICENSE.txt"; DestDir: "{app}\runtime"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\NOTICE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\third_party\yt-dlp\NOTICE"; DestDir: "{app}"; DestName: "yt-dlp-NOTICE.txt"; Flags: ignoreversion
Source: "..\..\third_party\yt-dlp\LICENSE"; DestDir: "{app}"; DestName: "yt-dlp-LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Code]
const
  UninstallKey = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{{#OxidifyAppGuid}}_is1';
  ProcessSynchronizeAccess = $00100000;
  ProcessNotFound = 87; { ERROR_INVALID_PARAMETER }
  WaitObjectSignaled = 0; { WAIT_OBJECT_0 }

function OpenProcess(DesiredAccess: DWORD; InheritHandle: BOOL; ProcessId: DWORD): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(ObjectHandle: THandle; Milliseconds: DWORD): DWORD;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(ObjectHandle: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';

function WaitForOxidifyExit(ProcessId: DWORD): Boolean;
var
  ProcessHandle: THandle;
begin
  ProcessHandle := OpenProcess(ProcessSynchronizeAccess, False, ProcessId);
  if ProcessHandle = 0 then
  begin
    { The app usually exits while Setup is unpacking its startup files. }
    Result := DLLGetLastError = ProcessNotFound;
    Exit;
  end;
  try
    Result := WaitForSingleObject(ProcessHandle, 30000) = WaitObjectSignaled;
  finally
    CloseHandle(ProcessHandle);
  end;
end;

function CheckAutomaticUpdate(const Pid, FromVersion: String): String;
var
  ProcessId: Int64;
  InstalledDirectory, RegisteredVersion: String;
  ExpectedVersion, InstalledVersion, NewVersion: Int64;
begin
  Result := 'Oxidify setup could not verify the installation to update.';
  ProcessId := StrToInt64Def(Pid, 0);
  if (ProcessId <= 0) or (ProcessId > 4294967295) or
    (FromVersion = '') or not StrToVersion(FromVersion, ExpectedVersion) then
    Exit;
  if not WaitForOxidifyExit(DWORD(ProcessId)) then
  begin
    Result := 'Oxidify did not exit in time for the update.';
    Exit;
  end;
  if not RegQueryStringValue(HKCU, UninstallKey, 'Inno Setup: App Path', InstalledDirectory) or
    (CompareText(InstalledDirectory, WizardDirValue) <> 0) or
    not RegQueryStringValue(HKCU, UninstallKey, 'DisplayVersion', RegisteredVersion) or
    (RegisteredVersion <> FromVersion) or
    not GetPackedVersion(AddBackslash(WizardDirValue) + '{#AppExeName}', InstalledVersion) or
    (InstalledVersion <> ExpectedVersion) or
    not StrToVersion('{#Version}', NewVersion) or
    (ComparePackedVersion(NewVersion, InstalledVersion) <= 0) then
    Exit;
  Result := '';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
  UpdatePid, FromVersion: String;
begin
  UpdatePid := ExpandConstant('{param:OXIDIFYUPDATEPID|}');
  FromVersion := ExpandConstant('{param:OXIDIFYFROMVERSION|}');
  if (UpdatePid <> '') or (FromVersion <> '') then
  begin
    { The old process chose to quit. Do not close a newly opened copy. }
    Result := CheckAutomaticUpdate(UpdatePid, FromVersion);
    Exit;
  end;
  { New releases acknowledge `quit` and finish their own audio teardown.
    Older releases reject it; CloseApplications=force below is the fallback. }
  if FileExists(ExpandConstant('{app}\{#AppExeName}')) then
    Exec(ExpandConstant('{app}\{#AppExeName}'), 'quit', '', SW_HIDE,
      ewWaitUntilTerminated, ResultCode);
  Result := '';
end;

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent
