; Glimpse Windows Installer (Inno Setup 6)
; Per-user installer (no UAC required), automatic running-process shutdown for seamless overwrite
; installs, full Chinese / English / Japanese UI, and selectable core official native plugins.

#ifndef AppVersion
  #define AppVersion "1.0.0-alpha.2"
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
english.TypeFull=Full installation (Core + all 11 core official plugins)
english.TypeCompact=Minimal core installation (Core + Text, Highlighter, Formatter & Image)
english.TypeCustom=Custom installation (choose official plugins)
english.CompCore=Glimpse Core (Tray Service, Islands UI Overlay, Plugin Manager, Hex Fallback)
english.CompPlugins=Core Official Native Plugins (optional extensions install via Plugin Marketplace)
english.CompFolder=Folder Viewer (IDE lazy-loading directory tree + split preview)
english.CompText=Text & Code Viewer (2D virtual scrolling, word wrap, minimap)
english.CompHighlight=Syntax Highlighter (200+ languages via shared capability)
english.CompFormatter=Code Formatter (JSON/XML/HTML/CSS/JS/TS/SQL/TOML/Rust)
english.CompImage=Image Viewer (EXIF orientation, cursor zoom, pan, rotate, PSD/SVG/WebP)
english.CompArchive=Archive Viewer (ZIP, 7Z, TAR, GZ, BZ2, XZ, ZST, RAR tree + inner preview)
english.CompMarkdown=Markdown Viewer (code highlighting, inline images, lightbox, TOC, source)
english.CompHtml=HTML & Shortcut Viewer (Fast preview / WebView2 / Source, .url, .lnk)
english.CompFont=Font Viewer (TTF/OTF/TTC live native glyph waterfall + sample input)
english.CompPdf=PDF Viewer (continuous scroll + thumbnails & bookmarks sidebar)
english.CompAudio=Audio Viewer (WAV/FLAC/MP3 metadata, album cover, waveform)
english.TaskAutostart=Start Glimpse automatically with Windows (recommended)
english.TaskGroupStartup=Startup:
english.TaskDesktop=Create a Desktop shortcut
english.TaskGroupShortcuts=Shortcuts:
english.IconComment=Instant file previewer — press Space in File Explorer
english.UninstallShortcut=Uninstall Glimpse
english.RunLaunch=Launch Glimpse now (starts in system tray — select any file and press Space)

; ── 简体中文 ───────────────────────────────────────────────────────────────────────────────────
chinesesimplified.TypeFull=完整安装（主程序 + 全部 11 个官方核心插件）
chinesesimplified.TypeCompact=精简安装（主程序 + 文本、语法高亮、代码格式化与图片）
chinesesimplified.TypeCustom=自定义安装（自由勾选官方插件）
chinesesimplified.CompCore=Glimpse 主程序（托盘服务、浮岛预览窗口、插件管理与市场、十六进制兜底）
chinesesimplified.CompPlugins=官方核心原生插件（表格、思维导图等扩展可在「插件市场」一键安装）
chinesesimplified.CompFolder=文件夹预览（IDE 懒加载目录树 + 分栏文件预览）
chinesesimplified.CompText=文本与代码预览（二维虚拟滚动、自动换行、代码小地图）
chinesesimplified.CompHighlight=语法高亮引擎（支持 200+ 编程语言共享高亮能力）
chinesesimplified.CompFormatter=代码格式化器（JSON/XML/HTML/CSS/JS/TS/SQL/TOML/Rust）
chinesesimplified.CompImage=图片预览（EXIF 方向校正、光标缩放、拖拽旋转、PSD/SVG/WebP）
chinesesimplified.CompArchive=压缩包预览（ZIP/7Z/TAR/GZ/BZ2/XZ/ZST/RAR 目录树与内部文件预览）
chinesesimplified.CompMarkdown=Markdown 预览（代码高亮、内联图片灯箱、目录大纲与源码切换）
chinesesimplified.CompHtml=HTML 与快捷方式预览（极速预览 / WebView2 / 源码、.url/.lnk）
chinesesimplified.CompFont=字体预览（TTF/OTF/TTC 原生字形瀑布流 + 自定义示例文本）
chinesesimplified.CompPdf=PDF 预览（连续滚动 + 缩略图与书签侧边栏）
chinesesimplified.CompAudio=音频预览（WAV/FLAC/MP3 元数据、专辑封面与波形图）
chinesesimplified.TaskAutostart=开机自动启动 Glimpse（推荐）
chinesesimplified.TaskGroupStartup=启动项：
chinesesimplified.TaskDesktop=创建桌面快捷方式
chinesesimplified.TaskGroupShortcuts=快捷方式：
chinesesimplified.IconComment=极速文件预览器 — 在资源管理器选中文件按空格键预览
chinesesimplified.UninstallShortcut=卸载 Glimpse
chinesesimplified.RunLaunch=立即启动 Glimpse（驻留系统托盘 — 选中任意文件按空格键即可预览）

; ── 繁體中文 ───────────────────────────────────────────────────────────────────────────────────
chinesetraditional.TypeFull=完整安裝（主程式 + 全部 11 個官方核心外掛）
chinesetraditional.TypeCompact=精簡安裝（主程式 + 文字、語法高亮、程式碼格式化與圖片）
chinesetraditional.TypeCustom=自訂安裝（自由勾選官方外掛）
chinesetraditional.CompCore=Glimpse 主程式（系統托盤服務、浮島預覽視窗、外掛管理與市集）
chinesetraditional.CompPlugins=官方核心原生外掛（更多擴充可於「外掛市集」一鍵安裝）
chinesetraditional.CompFolder=資料夾預覽（IDE 樹狀目錄 + 分欄預覽）
chinesetraditional.CompText=文字與程式碼預覽（虛擬捲動、自動換行、小地圖）
chinesetraditional.CompHighlight=語法高亮引擎（支援 200+ 程式語言）
chinesetraditional.CompFormatter=程式碼格式化器（JSON/XML/HTML/CSS/JS/TS/SQL/TOML/Rust）
chinesetraditional.CompImage=圖片預覽（EXIF 校正、游標縮放、PSD/SVG/WebP）
chinesetraditional.CompArchive=壓縮檔預覽（ZIP/7Z/TAR/GZ/BZ2/XZ/ZST/RAR）
chinesetraditional.CompMarkdown=Markdown 預覽（程式碼高亮、圖片燈箱、目錄大綱）
chinesetraditional.CompHtml=HTML 與捷徑預覽（極速預覽 / WebView2 / 原始碼）
chinesetraditional.CompFont=字型預覽（TTF/OTF/TTC 字形瀑布流）
chinesetraditional.CompPdf=PDF 預覽（連續捲動 + 縮圖與書籤）
chinesetraditional.CompAudio=音訊預覽（WAV/FLAC/MP3 中繼資料與波形）
chinesetraditional.TaskAutostart=開機自動啟動 Glimpse（建議）
chinesetraditional.TaskGroupStartup=啟動項目：
chinesetraditional.TaskDesktop=建立桌面捷徑
chinesetraditional.TaskGroupShortcuts=捷徑：
chinesetraditional.IconComment=極速檔案預覽器 — 在檔案總管選取檔案按空白鍵預覽
chinesetraditional.UninstallShortcut=解除安裝 Glimpse
chinesetraditional.RunLaunch=立即啟動 Glimpse（常駐系統托盤 — 選取任意檔案按空白鍵即可預覽）

; ── 日本語 ─────────────────────────────────────────────────────────────────────────────────────
japanese.TypeFull=フルインストール（本体 + 公式コアプラグイン 11 種）
japanese.TypeCompact=最小インストール（本体 + テキスト・ハイライト・整形・画像）
japanese.TypeCustom=カスタムインストール（プラグインを選択）
japanese.CompCore=Glimpse 本体（トレイ常駐・Islands UI プレビュー・プラグイン管理）
japanese.CompPlugins=公式コアネイティブプラグイン（拡張プラグインはマーケットから導入可能）
japanese.CompFolder=フォルダビューアー（ツリー表示 + 分割プレビュー）
japanese.CompText=テキスト・コードビューアー（仮想スクロール・ミニマップ）
japanese.CompHighlight=シンタックスハイライト（200 以上の言語に対応）
japanese.CompFormatter=コードフォーマッター（JSON/XML/HTML/CSS/JS/TS/SQL/TOML/Rust）
japanese.CompImage=画像ビューアー（EXIF 補正・ズーム・回転・PSD/SVG/WebP）
japanese.CompArchive=アーカイブビューアー（ZIP/7Z/TAR/GZ/BZ2/XZ/ZST/RAR）
japanese.CompMarkdown=Markdown ビューアー（目次・コード強調・画像ライトボックス）
japanese.CompHtml=HTML・ショートカットビューアー（高速表示 / WebView2 / ソース）
japanese.CompFont=フォントビューアー（TTF/OTF/TTC グリフ表示）
japanese.CompPdf=PDF ビューアー（連続スクロール・サムネイル・しおり）
japanese.CompAudio=オーディオビューアー（WAV/FLAC/MP3 メタデータ・波形）
japanese.TaskAutostart=Windows 起動時に Glimpse を自動起動する（推奨）
japanese.TaskGroupStartup=スタートアップ:
japanese.TaskDesktop=デスクトップにショートカットを作成
japanese.TaskGroupShortcuts=ショートカット:
japanese.IconComment=高速ファイルプレビュー — エクスプローラーでスペースキーを押して表示
japanese.UninstallShortcut=Glimpse をアンインストール
japanese.RunLaunch=今すぐ Glimpse を起動（トレイ常駐 — ファイル選択後にスペースキーで表示）

[Types]
Name: "full"; Description: "{cm:TypeFull}"
Name: "compact"; Description: "{cm:TypeCompact}"
Name: "custom"; Description: "{cm:TypeCustom}"; Flags: iscustom

[Components]
Name: "core"; Description: "{cm:CompCore}"; Types: full compact custom; Flags: fixed
Name: "plugins"; Description: "{cm:CompPlugins}"; Types: full
Name: "plugins\folder"; Description: "{cm:CompFolder}"; Types: full
Name: "plugins\text"; Description: "{cm:CompText}"; Types: full compact
Name: "plugins\highlight"; Description: "{cm:CompHighlight}"; Types: full compact
Name: "plugins\formatter"; Description: "{cm:CompFormatter}"; Types: full compact
Name: "plugins\image"; Description: "{cm:CompImage}"; Types: full compact
Name: "plugins\archive"; Description: "{cm:CompArchive}"; Types: full
Name: "plugins\markdown"; Description: "{cm:CompMarkdown}"; Types: full
Name: "plugins\html"; Description: "{cm:CompHtml}"; Types: full
Name: "plugins\font"; Description: "{cm:CompFont}"; Types: full
Name: "plugins\pdf"; Description: "{cm:CompPdf}"; Types: full
Name: "plugins\audio"; Description: "{cm:CompAudio}"; Types: full

[Tasks]
Name: "autostart"; Description: "{cm:TaskAutostart}"; GroupDescription: "{cm:TaskGroupStartup}"; Flags: checkedonce
Name: "desktopicon"; Description: "{cm:TaskDesktop}"; GroupDescription: "{cm:TaskGroupShortcuts}"; Flags: unchecked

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
    end;
  end;

  // 2. Hard fallback sweep to guarantee zero lingering handles on Glimpse binaries or plugin DLLs.
  Exec(
    ExpandConstant('{sys}\taskkill.exe'),
    '/F /T /IM Glimpse.exe /IM glimpse-viewer.exe /IM glimpse-worker.exe',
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
