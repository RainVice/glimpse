; Glimpse Windows Installer (Inno Setup 6)
; Single per-user installer (no UAC required), clean single Glimpse.exe entry point.

#ifndef AppVersion
  #define AppVersion "0.1.0-alpha.1"
#endif

[Setup]
AppId={{8D7E4E5A-9F3C-4B61-A5A0-92E7F4B1C3D8}
AppName=Glimpse
AppVersion={#AppVersion}
AppVerName=Glimpse {#AppVersion}
AppPublisher=Glimpse Contributors
AppPublisherURL=https://github.com/RainVice/glimpse
AppSupportURL=https://github.com/RainVice/glimpse/issues
AppUpdatesURL=https://github.com/RainVice/glimpse/releases
DefaultDirName={localappdata}\Programs\Glimpse
DefaultGroupName=Glimpse
AllowNoIcons=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
OutputDir=..\..\dist
OutputBaseFilename=Glimpse-Setup-x64
SetupIconFile=..\..\assets\glimpse.ico
UninstallDisplayIcon={app}\assets\glimpse.ico
UninstallDisplayName=Glimpse
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
AppMutex=GlimpseSingleInstanceMutex
CloseApplications=yes
RestartApplications=no
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start Glimpse automatically with Windows (recommended)"; GroupDescription: "Startup:"; Flags: checkedonce
Name: "desktopicon"; Description: "Create a Desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "..\..\dist\app\Glimpse.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\app\bin\glimpse-viewer.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\app\assets\glimpse.ico"; DestDir: "{app}\assets"; Flags: ignoreversion
Source: "..\..\dist\app\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\app\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\app\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Glimpse"; Filename: "{app}\Glimpse.exe"; IconFilename: "{app}\assets\glimpse.ico"; Comment: "Instant file previewer — press Space in File Explorer"
Name: "{group}\Uninstall Glimpse"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Glimpse"; Filename: "{app}\Glimpse.exe"; IconFilename: "{app}\assets\glimpse.ico"; Tasks: desktopicon

[Registry]
; Optional Start with Windows (matches Glimpse tray toggle key)
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Glimpse"; ValueData: """{app}\Glimpse.exe"""; Flags: uninsdeletevalue; Tasks: autostart

; Associate .glimpseplugin packages for one-click preview & install
Root: HKCU; Subkey: "Software\Classes\.glimpseplugin"; ValueType: string; ValueName: ""; ValueData: "Glimpse.PluginPackage"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\Glimpse.PluginPackage"; ValueType: string; ValueName: ""; ValueData: "Glimpse Plugin Package"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Glimpse.PluginPackage\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\assets\glimpse.ico,0"
Root: HKCU; Subkey: "Software\Classes\Glimpse.PluginPackage\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Glimpse.exe"" ""%1"""

[Run]
Filename: "{app}\Glimpse.exe"; Description: "Launch Glimpse now (starts in system tray — select any file and press Space)"; Flags: nowait postinstall skipifsilent
