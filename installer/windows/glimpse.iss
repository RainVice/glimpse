; Glimpse Windows Installer (Inno Setup 6)
; Per-user installer (no UAC required), clean Glimpse.exe entry point, and 11 selectable core native plugins.
; Optional extension plugins (Spreadsheet/Table, Design/XMind) are distributed separately as `.glimpseplugin` packages.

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

[Types]
Name: "full"; Description: "Full installation (Core + all 11 core official plugins)"
Name: "compact"; Description: "Minimal core installation (Core + Text, Highlighter, Formatter & Image)"
Name: "custom"; Description: "Custom installation (choose official plugins)"; Flags: iscustom

[Components]
Name: "core"; Description: "Glimpse Core (Tray Service, Islands UI Overlay, Plugin Installer, Hex Fallback)"; Types: full compact custom; Flags: fixed
Name: "plugins"; Description: "Core Official Native Plugins (optional extensions like Table/Design install via .glimpseplugin)"; Types: full
Name: "plugins\folder"; Description: "Folder Viewer (IDE lazy-loading directory tree + split preview)"; Types: full
Name: "plugins\text"; Description: "Text & Code Viewer (2D virtual scrolling, word wrap, minimap)"; Types: full compact
Name: "plugins\highlight"; Description: "Syntax Highlighter (200+ languages via two-face shared capability)"; Types: full compact
Name: "plugins\formatter"; Description: "Code Formatter (JSON/XML/HTML/CSS/JS/TS/SQL/TOML/Rust pretty-print)"; Types: full compact
Name: "plugins\image"; Description: "Image Viewer (EXIF orientation, cursor zoom, pan, rotate, PSD/SVG/GIF/WebP)"; Types: full compact
Name: "plugins\archive"; Description: "Archive Viewer (ZIP, 7Z, TAR, GZ, BZ2, XZ, ZST, RAR tree + inner preview)"; Types: full
Name: "plugins\markdown"; Description: "Markdown Viewer (code highlighting, inline images & lightbox, TOC, source)"; Types: full
Name: "plugins\html"; Description: "HTML & Shortcut Viewer (Fast preview / WebView2 / Source, .url, .lnk passthrough)"; Types: full
Name: "plugins\font"; Description: "Font Viewer (TTF/OTF/TTC live native glyph waterfall + custom sample input)"; Types: full
Name: "plugins\pdf"; Description: "PDF Viewer (continuous scroll + thumbnails & PDF bookmarks sidebar)"; Types: full
Name: "plugins\audio"; Description: "Audio Viewer (WAV/FLAC/MP3 metadata, album cover, WAV waveform)"; Types: full

[Tasks]
Name: "autostart"; Description: "Start Glimpse automatically with Windows (recommended)"; GroupDescription: "Startup:"; Flags: checkedonce
Name: "desktopicon"; Description: "Create a Desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
; Core microkernel binaries
Source: "..\..\dist\app\Glimpse.exe"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\..\dist\app\bin\glimpse-viewer.exe"; DestDir: "{app}\bin"; Components: core; Flags: ignoreversion
Source: "..\..\dist\app\bin\glimpse-worker.exe"; DestDir: "{app}\bin"; Components: core; Flags: ignoreversion
Source: "..\..\dist\app\assets\glimpse.ico"; DestDir: "{app}\assets"; Components: core; Flags: ignoreversion
Source: "..\..\dist\app\README.md"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\..\dist\app\LICENSE-MIT"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\..\dist\app\LICENSE-APACHE"; DestDir: "{app}"; Components: core; Flags: ignoreversion

; Selectable Core Official Native Plugins installed directly into the unified user plugins folder
; so users can see, uninstall, or replace any built-in plugin directly via Tray -> Open Plugins Folder.
Source: "..\..\dist\app\plugins\dev.glimpse.folder\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.folder"; Components: plugins\folder; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.text\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.text"; Components: plugins\text; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.highlight\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.highlight"; Components: plugins\highlight; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.formatter\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.formatter"; Components: plugins\formatter; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.image\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.image"; Components: plugins\image; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.archive\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.archive"; Components: plugins\archive; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.markdown\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.markdown"; Components: plugins\markdown; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.html\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.html"; Components: plugins\html; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.font\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.font"; Components: plugins\font; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.pdf\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.pdf"; Components: plugins\pdf; Flags: ignoreversion recursesubdirs
Source: "..\..\dist\app\plugins\dev.glimpse.audio\*"; DestDir: "{localappdata}\Glimpse\plugins\dev.glimpse.audio"; Components: plugins\audio; Flags: ignoreversion recursesubdirs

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
