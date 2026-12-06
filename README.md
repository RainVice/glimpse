# Glimpse

<p align="center">
  <strong>极速、超轻量的跨平台本地文件空格预览工具</strong><br />
  面向 <b>Windows</b> 与 <b>macOS</b> · 基于 <b>Rust</b> 与 <b>GPUI</b> 构建 · 纯微内核与全插件化生态
</p>

---

## 核心亮点

### 1. 纯净三进程微内核，极致低占
- **常驻守护进程 (`glimpse-daemon`)**：纯操作系统原生 API（托盘、全局键盘钩子、资源管理器焦点监听、IPC 路由），**0 GUI / 0 插件运行时依赖**，后台静默待机 **0% CPU、约 1.5–3 MB 内存**。
- **GPU 加速浮岛预览窗 (`glimpse-viewer`)**：基于 **GPUI (`gpui-fast`)** 与 JetBrains Islands 浮岛美学打造，默认 **0 浏览器内核（0 WebView）** 启动；隐藏后自动释放 GPU 纹理与工作集内存，常驻待机仅 **~3–4.5 MB**，再次按空格 **毫秒级闪开**。
- **按需工作沙箱 (`glimpse-worker`)**：所有格式解析均在独立子进程中执行，彻底隔离坏文件崩溃风险；空闲 15 秒自动退出，内存归零。

### 2. 一次性封板的通用插件底座（主程序 0 业务代码）
主程序保持 **100% 格式盲、引擎盲**，安装包仅约 **13–15 MB**，向全部官方与第三方插件提供完整且长期稳定的通用能力：
- **通用原生硬件直出画布 (`UiNode::NativeSurface` / `glimpse_surface_v1`)**：主程序提供操作系统级空白子画布（Windows `WS_CHILD` HWND / macOS 子 `NSView`）与通用状态同步协议（`SurfaceBinding`），由插件自行驱动硬件解码器（如 `libmpv` 4K 60fps 硬解）或原生图形引擎；隐藏或切换文件时立即销毁并卸载动态库，确保零后台余音、零文件锁。
- **完整 GPUI 原生积木库**：支持 `VirtualText`（真 2D 横纵虚拟滚动 + GPU 缩略地图）、`VirtualList`、`DataGrid`、`RichText`、`MediaStage`（缩放/拖拽/旋转/水平垂直翻转/1:1 原大）、`PageFlow`（单页与双页并排阅读）、`VectorCanvas`、`Slider`、`Toggle`、`Select`、`DynamicText`、60+ 标准图标与自定义安全 SVG 图标。
- **系统级原生能力**：原生「另存为」对话框（Windows `IFileSaveDialog` / macOS Save Panel）、双向通信的可选 `WebFrame` 迷你浏览器（`window.glimpse.emit`）、C-ABI v2 跨插件能力总线（`HostVTable`）。

### 3. 独立插件生态与零预装瘦身分发
- 全部 **21 个官方格式插件**（音视频硬解播放器、代码高亮、文本与代码、格式化、Markdown + 数学/图表、PDF、Office 文档与表格、电子书/漫画、图片/SVG/RAW、媒体信息、压缩包、HTML、字体、设计稿、数据库、邮件、3D 模型、软件安装包、二进制分析、文件夹、实用工具）独立维护于 [**`RainVice/glimpse-plugin`**](https://github.com/RainVice/glimpse-plugin)。
- 主程序安装包 **零预装插件体积膨胀**；首次启动或在未知文件兜底界面点击「查找插件」时，内置独立 **插件市场** 支持一键在线安装「官方核心预览包」（全程 SHA-256 校验），也支持直接预览 `.glimpseplugin` 离线包一键安装。

---

## 快捷键一览

| 快捷键 | 功能 |
| :--- | :--- |
| `Space` / `Esc` | 呼出或关闭预览窗口（优先依次关闭灯箱 / 搜索栏 / 内嵌分栏预览） |
| `←` / `→` | 切换同目录相邻文件（后台 LRU 预加载器瞬切） |
| `Enter` | 使用系统默认应用打开当前文件 |
| `Ctrl/Cmd + F` | 页内实时搜索（支持区分大小写 `Cc`、全词匹配 `W`、正则 `.*`） |
| `Ctrl/Cmd + G` | 代码 / 文本快速跳转行号 |
| `Ctrl/Cmd + C` / `A` | 复制选中文本、当前图片或全文 / 全选文本 |
| `Ctrl/Cmd + I` | 打开或收起右侧文件属性检查器（Inspector 浮岛） |
| `Ctrl/Cmd + P` | 固定窗口（防止切换焦点时自动隐藏） |
| `Alt + Z` | 切换代码 / 文本自动换行 |
| `Ctrl/Cmd + =` / `-` / `0` 或 `Ctrl + 滚轮` | 缩放图片或 PDF/漫画页面 / 恢复自适应 |

---

## 架构与工作区目录

```text
crates/
├── glimpse-core        # 文件探测 FileProbe、UiNode/SurfaceBinding 协议、配置、多语言与更新模型
├── glimpse-ipc         # 定长帧 Named Pipe / Unix Domain Socket 进程通信
├── glimpse-decoders    # 极简微内核内置解码器（仅 .glimpseplugin 安装包预览与 Hex/信息兜底）
├── glimpse-plugin      # 懒加载清单注册表、.glimpseplugin 安装器与 Native/WASM/RPC 宿主
├── glimpse-plugin-sdk  # 面向官方与社区插件的公开 SDK（C-ABI v2 + glimpse_surface_v1 宏）
├── glimpse-platform    # Windows (windows-rs) 与 macOS 系统桥接（托盘、钩子、浮窗、另存为）
├── glimpse-updater     # 纯 Rust HTTPS (ureq) + SHA-256 校验更新器与插件市场客户端
├── glimpse-worker      # 独立可回收插件执行沙箱进程
├── glimpse-daemon      # 超轻量常驻守护进程（托盘、全局快捷键与静默更新检查）
├── glimpse-cli         # 命令行入口（`glimpse <path...>`）
└── glimpse-viewer      # GPUI 浮岛预览主窗口、通用硬件画布宿主与独立插件管理窗口（`--plugins`）
DESIGN.md               # 永久 JetBrains Islands 视觉与独立工具窗规范
AGENTS.md               # 架构红线、性能预算与双仓发版工程约束
```

---

## 快速构建与验证

环境要求：Rust `1.92+`（Edition 2024）。

```bash
# 运行格式、静态检查与全量单元测试
cargo fmt --all -- --check
cargo check -p glimpse-plugin --no-default-features
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 命令行探测任意文件
cargo run -p glimpse-cli -- --probe README.md

# 直接启动 GPUI 预览窗（Windows / macOS）
cargo run -p glimpse-viewer -- README.md
```

---

## 开源协议

本项目采用 [MIT](LICENSE-MIT) 与 [Apache-2.0](LICENSE-APACHE) 双重开源协议，您可任选其一使用。
