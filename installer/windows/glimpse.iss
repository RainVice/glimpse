; Glimpse Windows Installer (Inno Setup 6)
; Per-user installer (no UAC required), automatic running-process shutdown for seamless overwrite
; installs, full Chinese / English / Japanese UI. Official plugins are downloaded on demand via
; the built-in Plugin Marketplace on first launch.

#ifndef AppVersion
  #define AppVersion "1.0.0-alpha.15"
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
ShowLanguageDialog=auto
CloseApplications=yes
CloseApplicationsFilter=*.exe,*.dll
RestartApplications=no
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl,languages\ChineseSimplified.isl"
Name: "chinesetraditional"; MessagesFile: "compiler:Default.isl,languages\ChineseTraditional.isl"
Name: "japanese"; MessagesFile: "compiler:Default.isl,languages\Japanese.isl"

[CustomMessages]
; ── English ─────────────────────────────────────────────────────────────────────────────────────
english.TaskAutostart=Start Glimpse automatically with Windows (recommended)
english.TaskGroupStartup=Startup:
english.TaskDesktop=Create a Desktop shortcut
english.TaskGroupShortcuts=Shortcuts:
english.IconComment=Instant file previewer — press Space in File Explorer
english.UninstallShortcut=Uninstall Glimpse
english.RunLaunch=Launch Glimpse now (install official core plugins on first run, then press Space to preview)

; ── 简体中文 ───────────────────────────────────────────────────────────────────────────────────
chinesesimplified.TaskAutostart=开机自动启动 Glimpse（推荐）
chinesesimplified.TaskGroupStartup=启动项：
chinesesimplified.TaskDesktop=创建桌面快捷方式
chinesesimplified.TaskGroupShortcuts=快捷方式：
chinesesimplified.IconComment=极速文件预览器 — 在资源管理器选中文件按空格键预览
chinesesimplified.UninstallShortcut=卸载 Glimpse
chinesesimplified.RunLaunch=立即启动 Glimpse（首次启动将引导一键安装官方基础插件，随后按空格键即可预览）

; ── 繁體中文 ───────────────────────────────────────────────────────────────────────────────────
chinesetraditional.TaskAutostart=開機自動啟動 Glimpse（建議）
chinesetraditional.TaskGroupStartup=啟動項目：
chinesetraditional.TaskDesktop=建立桌面捷徑
chinesetraditional.TaskGroupShortcuts=捷徑：
chinesetraditional.IconComment=極速檔案預覽器 — 在檔案總管選取檔案按空白鍵預覽
chinesetraditional.UninstallShortcut=解除安裝 Glimpse
chinesetraditional.RunLaunch=立即啟動 Glimpse（首次啟動將引導一鍵安裝官方基礎外掛，隨後按空白鍵即可預覽）

; ── 日本語 ─────────────────────────────────────────────────────────────────────────────────────
japanese.TaskAutostart=Windows 起動時に Glimpse を自動起動する（推奨）
japanese.TaskGroupStartup=スタートアップ:
japanese.TaskDesktop=デスクトップにショートカットを作成
japanese.TaskGroupShortcuts=ショートカット:
japanese.IconComment=高速ファイルプレビュー — エクスプローラーでスペースキーを押して表示
japanese.UninstallShortcut=Glimpse をアンインストール
japanese.RunLaunch=今すぐ Glimpse を起動（初回起動時に公式コアプラグインを導入できます）

[Tasks]
Name: "autostart"; Description: "{cm:TaskAutostart}"; GroupDescription: "{cm:TaskGroupStartup}"; Flags: checkedonce
Name: "desktopicon"; Description: "{cm:TaskDesktop}"; GroupDescription: "{cm:TaskGroupShortcuts}"; Flags: unchecked

[Files]
; Core microkernel binaries (official plugins install dynamically via Plugin Marketplace)
Source: "..\..\dist\app\Glimpse.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\app\bin\glimpse-viewer.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\app\bin\glimpse-worker.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\app\assets\glimpse.ico"; DestDir: "{app}\assets"; Flags: ignoreversion
Source: "..\..\dist\app\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\app\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\app\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Glimpse"; Filename: "{app}\Glimpse.exe"; IconFilename: "{app}\assets\glimpse.ico"; Comment: "{cm:IconComment}"
Name: "{group}\{cm:UninstallShortcut}"; Filename: "{uninstallexe}"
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
; Interactive finish option (checked by default)
Filename: "{app}\Glimpse.exe"; Description: "{cm:RunLaunch}"; Flags: nowait postinstall skipifsilent
; Automatic silent relaunch after in-app auto-update (`/SILENT /GLIMPSE_UPDATE=1`)
Filename: "{app}\Glimpse.exe"; Flags: nowait skipifnotsilent; Check: ShouldRelaunchAfterSilentUpdate

[Code]
procedure CloseRunningGlimpseProcesses(const AppDir: String);
var
  ResultCode: Integer;
  InstalledExe: String;
begin
  // 1. Politely ask the running Glimpse daemon via IPC (`--quit`) so the system tray icon
  //    is removed cleanly (no ghost tray icon) and viewer/worker exit gracefully.
  if AppDir <> '' then
  begin
    InstalledExe := AddBackslash(AppDir) + 'Glimpse.exe';
    if FileExists(InstalledExe) then
    begin
      Exec(InstalledExe, '--quit', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
      // Allow daemon/viewer to finish tearing down handles after IPC closes.
      Sleep(250);
    end;
  end;

  // 2. Hard fallback sweep targeting ONLY Glimpse executables (never /T, which would kill the
  //    installer itself if launched from an older Glimpse process).
  Exec(
    ExpandConstant('{sys}\taskkill.exe'),
    '/F /IM Glimpse.exe /IM glimpse-viewer.exe /IM glimpse-worker.exe',
    '',
    SW_HIDE,
    ewWaitUntilTerminated,
    ResultCode
  );

  // Brief settle delay so Windows finishes releasing file/DLL locks before extraction.
  Sleep(300);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  CloseRunningGlimpseProcesses(ExpandConstant('{app}'));
  Result := '';
end;

function InitializeUninstall(): Boolean;
begin
  CloseRunningGlimpseProcesses(ExtractFileDir(ExpandConstant('{uninstallexe}')));
  Result := True;
end;

function ShouldRelaunchAfterSilentUpdate(): Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:GLIMPSE_UPDATE|0}') = '1');
end;
