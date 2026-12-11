; Instalador de Super Stream para Windows (Inno Setup 6).
;
; Lo genera scripts/package-windows.ps1, que pasa la versión y las carpetas:
;   iscc /DAppVersion=0.2.0 /DAppVersionNumeric=0.2.0.0 /DSourceDir=dist\windows /DOutputDir=dist SuperStream.iss
; Con /DSign y /Ssigntool=… firma también el instalador y el desinstalador.
;
; Se instala por usuario sin pedir permisos de administrador (en
; %LOCALAPPDATA%\Programs\Super Stream); el diálogo del principio deja
; instalarlo para todos en Archivos de programa. La configuración y el
; registro (%APPDATA%\Super Stream) no se tocan al desinstalar.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef AppVersionNumeric
  #define AppVersionNumeric "0.0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\windows"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
; No cambiar nunca: identifica la app entre versiones (actualizar en lugar de duplicar).
AppId={{FE69381E-627C-4FF4-834D-2C1C8C248412}
AppName=Super Stream
AppVersion={#AppVersion}
AppVerName=Super Stream {#AppVersion}
AppPublisher=alejox
AppPublisherURL=https://github.com/alejox/super-stream
AppSupportURL=https://github.com/alejox/super-stream/issues
AppUpdatesURL=https://github.com/alejox/super-stream/releases
AppCopyright=© 2026 alejox · GPL-3.0 · Based on Midulive by midudev
VersionInfoVersion={#AppVersionNumeric}
VersionInfoProductName=Super Stream
VersionInfoDescription=Super Stream Setup
DefaultDirName={autopf}\Super Stream
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
; Windows 10 1903 o posterior, 64 bits (Windows.Graphics.Capture).
MinVersion=10.0.18362
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=SuperStream-{#AppVersion}-windows-x64-setup
SetupIconFile=SuperStream.ico
UninstallDisplayIcon={app}\SuperStream.exe
UninstallDisplayName=Super Stream
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Si Super Stream está abierto, se cierra antes de actualizarlo.
CloseApplications=yes
RestartApplications=no
#ifdef Sign
SignTool=signtool
SignedUninstaller=yes
#endif

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
spanish.WebView2Missing=Falta el runtime de Microsoft Edge WebView2, que usa la fuente de navegador (overlays de StreamElements, Streamlabs y los packs). Lo demás funciona sin él.%n%n¿Abrir la página de descarga de Microsoft?
english.WebView2Missing=The Microsoft Edge WebView2 runtime, used by the browser source (StreamElements and Streamlabs overlays, packs), is missing. Everything else works without it.%n%nOpen Microsoft's download page?

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\SuperStream.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\NOTICE.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\THIRD_PARTY_LICENSES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\WINDOWS.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Super Stream"; Filename: "{app}\SuperStream.exe"
Name: "{autodesktop}\Super Stream"; Filename: "{app}\SuperStream.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\SuperStream.exe"; Description: "{cm:LaunchProgram,Super Stream}"; Flags: nowait postinstall skipifsilent

[Code]
const
  WebView2Client = 'Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

{ El runtime evergreen de WebView2 se registra para todo el equipo (en la vista
  de 32 bits del registro) o sólo para el usuario. Windows 11 lo trae siempre. }
function HasWebView2: Boolean;
var
  Version: String;
begin
  Result :=
    (RegQueryStringValue(HKLM32, 'SOFTWARE\' + WebView2Client, 'pv', Version) and (Version <> '') and (Version <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, 'Software\' + WebView2Client, 'pv', Version) and (Version <> '') and (Version <> '0.0.0.0'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ErrorCode: Integer;
begin
  if (CurStep = ssPostInstall) and not WizardSilent and not HasWebView2 then
    if SuppressibleMsgBox(CustomMessage('WebView2Missing'), mbConfirmation, MB_YESNO, IDNO) = IDYES then
      ShellExec('open', 'https://developer.microsoft.com/microsoft-edge/webview2/', '', '', SW_SHOWNORMAL, ewNoWait, ErrorCode);
end;
