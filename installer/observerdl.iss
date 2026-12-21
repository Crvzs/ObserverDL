; Inno Setup 6 script for ObserverDL (per-user, zero administrator rights).
;
; Build through scripts/build-release.ps1, which stages binaries, the unpacked
; extension folder, and legal notices, then passes:
;
;   ISCC.exe /DMyAppVersion=0.1.0 /DStageDir=... /DOutputDir=... installer\observerdl.iss
;
; Everything installs under %LOCALAPPDATA%\ObserverDL and every registry write
; targets HKEY_CURRENT_USER. No UAC prompt is shown.
;
; All four shipped binaries statically link the MSVC C/C++ runtime (+crt-static),
; so no Visual C++ Redistributable or other runtime prerequisite is required on
; Windows 10/11 x64.

#define MyAppName "ObserverDL"

#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

#ifndef StageDir
  #define StageDir "..\dist\stage"
#endif

#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

#ifndef MyAppId
  ; Stable across releases so upgrades replace the previous per-user install.
  #define MyAppId "{{6E4C1E9A-2B7D-4F53-9A1E-7C3D8B5F0A21}"
#endif

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppVersion}.0
VersionInfoCompany=Crvzs
VersionInfoDescription=ObserverDL per-user setup
VersionInfoProductName=ObserverDL
VersionInfoProductVersion={#MyAppVersion}

AppPublisher=Crvzs
AppPublisherURL=https://github.com/Crvzs/ObserverDL
AppSupportURL=https://github.com/Crvzs/ObserverDL/issues
AppUpdatesURL=https://github.com/Crvzs/ObserverDL/releases

DefaultDirName={localappdata}\ObserverDL
DefaultGroupName=ObserverDL
DisableProgramGroupPage=yes
DisableWelcomePage=no
LicenseFile=..\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=ObserverDL-{#MyAppVersion}-win64-setup
SetupIconFile=..\crates\app\assets\observerdl.ico
UninstallDisplayIcon={app}\observerdl.exe

Compression=lzma2/max
SolidCompression=yes
LZMAUseSeparateProcess=yes
WizardStyle=modern
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
CloseApplications=yes
RestartApplications=no
SetupLogging=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start ObserverDL minimized in the system tray when Windows starts"; GroupDescription: "Additional options:"; Flags: unchecked

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "ObserverDL"; ValueData: """{app}\observerdl.exe"" --start-minimized"; Tasks: autostart; Flags: uninsdeletevalue

[Files]
Source: "{#StageDir}\observerdl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\observerdl-native-host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\observerdl-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\bundle-signer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#StageDir}\NOTICE"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#StageDir}\THIRD_PARTY.md"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#StageDir}\SOURCE-OFFER.md"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#StageDir}\extension\*"; DestDir: "{app}\extension"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
; Explicit AppUserModelID matches branding::APP_USER_MODEL_ID ("ObserverDL.ObserverDL")
; so Windows toasts display cleanly for this per-user install.
Name: "{group}\ObserverDL"; Filename: "{app}\observerdl.exe"; AppUserModelID: "ObserverDL.ObserverDL"
Name: "{group}\Uninstall ObserverDL"; Filename: "{uninstallexe}"
Name: "{autodesktop}\ObserverDL"; Filename: "{app}\observerdl.exe"; Tasks: desktopicon; AppUserModelID: "ObserverDL.ObserverDL"

[Run]
Filename: "{app}\observerdl.exe"; Description: "{cm:LaunchProgram,ObserverDL}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\extension"
Type: filesandordirs; Name: "{app}\licenses"

[Code]
const
  NativeHostName = 'xyz.crvzs.observerdl';
  ChromiumExtensionId = 'hkmpepnonfpmdgmflficndmognnfpkcp';
  // Chrome Web Store extension ID assigned on the first dashboard upload.
  // Paste the 32-character ID here to authorize the store build alongside the
  // unpacked Developer Mode ID (keep empty until the store item exists).
  ChromiumStoreExtensionId = 'bipjbhkefkioggaocjgijjcccjknjhbn';
  FirefoxExtensionId = 'observerdl@crvzs.xyz';
  ChromeKey = 'Software\Google\Chrome\NativeMessagingHosts\xyz.crvzs.observerdl';
  EdgeKey = 'Software\Microsoft\Edge\NativeMessagingHosts\xyz.crvzs.observerdl';
  BraveKey = 'Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\xyz.crvzs.observerdl';
  FirefoxKey = 'Software\Mozilla\NativeMessagingHosts\xyz.crvzs.observerdl';

function EscapeJson(const S: string): string;
var
  I: Integer;
  C: Char;
begin
  Result := '';
  for I := 1 to Length(S) do
  begin
    C := S[I];
    if C = '\' then
      Result := Result + '\\'
    else if C = '"' then
      Result := Result + '\"'
    else
      Result := Result + C;
  end;
end;

function AllowedOrigins(): string;
begin
  Result := '"chrome-extension://' + ChromiumExtensionId + '/"';
  if ChromiumStoreExtensionId <> '' then
    Result := Result + ', "chrome-extension://' + ChromiumStoreExtensionId + '/"';
end;

function ManifestDir(): string;
begin
  Result := ExpandConstant('{userappdata}\observerdl\ObserverDL\config\native-host');
end;

procedure WriteHostManifests();
var
  ManifestDirPath: string;
  HostExe: string;
  ChromiumPath: string;
  FirefoxPath: string;
  ChromiumJson: string;
  FirefoxJson: string;
begin
  ManifestDirPath := ManifestDir();
  ForceDirectories(ManifestDirPath);
  HostExe := ExpandConstant('{app}\observerdl-native-host.exe');
  ChromiumPath := ManifestDirPath + '\chromium-host.json';
  FirefoxPath := ManifestDirPath + '\firefox-host.json';

  ChromiumJson :=
    '{' + #13#10 +
    '  "name": "' + NativeHostName + '",' + #13#10 +
    '  "description": "ObserverDL browser bridge native messaging host",' + #13#10 +
    '  "path": "' + EscapeJson(HostExe) + '",' + #13#10 +
    '  "type": "stdio",' + #13#10 +
    '  "allowed_origins": [' + AllowedOrigins() + ']' + #13#10 +
    '}';
  SaveStringToFile(ChromiumPath, ChromiumJson, False);

  FirefoxJson :=
    '{' + #13#10 +
    '  "name": "' + NativeHostName + '",' + #13#10 +
    '  "description": "ObserverDL browser bridge native messaging host",' + #13#10 +
    '  "path": "' + EscapeJson(HostExe) + '",' + #13#10 +
    '  "type": "stdio",' + #13#10 +
    '  "allowed_extensions": ["' + FirefoxExtensionId + '"]' + #13#10 +
    '}';
  SaveStringToFile(FirefoxPath, FirefoxJson, False);

  RegWriteStringValue(HKCU, ChromeKey, '', ChromiumPath);
  RegWriteStringValue(HKCU, EdgeKey, '', ChromiumPath);
  RegWriteStringValue(HKCU, BraveKey, '', ChromiumPath);
  RegWriteStringValue(HKCU, FirefoxKey, '', FirefoxPath);
end;

procedure RemoveHostManifests();
var
  ManifestDirPath: string;
begin
  RegDeleteValue(HKCU, ChromeKey, '');
  RegDeleteKeyIfEmpty(HKCU, ChromeKey);
  RegDeleteValue(HKCU, EdgeKey, '');
  RegDeleteKeyIfEmpty(HKCU, EdgeKey);
  RegDeleteValue(HKCU, BraveKey, '');
  RegDeleteKeyIfEmpty(HKCU, BraveKey);
  RegDeleteValue(HKCU, FirefoxKey, '');
  RegDeleteKeyIfEmpty(HKCU, FirefoxKey);

  ManifestDirPath := ManifestDir();
  DeleteFile(ManifestDirPath + '\chromium-host.json');
  DeleteFile(ManifestDirPath + '\firefox-host.json');
  RemoveDir(ManifestDirPath);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    WriteHostManifests();
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RemoveHostManifests();
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'ObserverDL');
  end;
end;
