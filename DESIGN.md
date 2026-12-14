# Glimpse UI Design Contract (Arke Frame + Surface/Paper)

> This document is the permanent visual and architectural contract for all Glimpse native GPUI interfaces (preview overlay, split views, sidebars, inspector, error panels, Plugin Manager, and Settings), built directly on `glimpse-ui` (`gpui-fast` — zero `gpui-kit` / `gpui-component`).

## 1. Core Aesthetic: Native Restraint, Content First

Glimpse replaces heavy floating-island chrome with an **Arke-inspired native desktop grammar**: calm neutral surfaces, hairline `1px` borders derived from ink opacity, warm ember accents (`signal`), and edge-to-edge content presentation.

### Two Layout Archetypes
1. **Quick Look Overlay (`FrameStyle::Unified`)** — Preview Window (`Glimpse --viewer`)
   - Single unified flush `surface` container (`quick_look_shell`), **zero** outer canvas padding and **zero** inter-card gaps.
   - Top bar (`bar_height`, default `42px`), optional docked search/goto strip, edge-to-edge workspace panes, and thin bottom status bar separated strictly by `1px` `line` hairlines.
   - Multi-pane layouts (TOC/Thumbnails sidebar, Split Tree, EmbeddedPreview, Inspector) sit flush inside `render_framed_workspace(FrameStyle::Unified, ...)` separated by `1px` `line` dividers with a `5px` invisible drag-resize hit zone that illuminates in `signal` on hover/drag.
   - Sidebars carry a subtle `wash` ground tint so hierarchy reads immediately without heavy borders.
2. **Frame + Paper Tool Windows (`FrameStyle::FramePaper`)** — Plugin Manager & Settings (`Glimpse --plugins`)
   - Translucent `ground` outer Frame (`frame_root`) letting OS Mica (Windows) / Vibrancy (macOS) breathe behind the top bar and left navigation rail (`WorkspacePane::frame_rail`).
   - Primary workspace rests inside a single rounded elevated `surface` Paper sheet (`paper_surface`, radius `paper_radius`: `6px` / `8px` / `10px`, outer inset `paper_gap`: `2px` / `4px` / `8px` controlled by `UiDensity`).

## 2. Calibrated 3-Tier Theme & Semantic Token System (`crates/glimpse-ui/src/theme.rs`)

All UI surfaces and controls MUST read semantic tokens from `cx.theme()` (no literal hex colors scattered across view code):

| Token | Light | Dark | Gray | Purpose |
| :--- | :--- | :--- | :--- | :--- |
| `ground` | `#F3F3F3` (92%) | `#101012` (92%) | `#1C1C1C` (94%) | Translucent window Frame & sidebar rail |
| `surface` | `#FBFBFB` | `#18191B` | `#272727` | Primary Paper & Quick Look preview stage |
| `overlay` | `#FFFFFF` | `#222326` | `#323234` | Tooltips, modals, popovers |
| `ink` | `#1B1B1B` | `#CDD0D5` | `#F0F0F0` | Primary text ink |
| `muted` / `subtle` / `disabled` | `ink` @ 77% / 58% / 34% | `ink` @ 78% / 62% / 36% | `ink` @ 78% / 62% / 36% | Typographic hierarchy |
| `line` / `line_strong` | `ink` @ 8.5% / 16% | `ink` @ 9% / 20% | `ink` @ 9% / 20% | Hairline dividers & control borders |
| `wash` / `wash_strong` | `ink` @ 4.5% / 8.5% | `ink` @ 5.5% / 10% | `ink` @ 5.5% / 10% | Hover/active fills & subtle headers |
| `signal` / `signal_wash` | `#C2410C` / 12% | `#FB923C` / 16% | `#FB923C` / 16% | Primary accent (user-overridable via `accent_color`) |

## 3. Typography, Controls & Interaction Rules

- **Native Platform Fonts**: Windows `Segoe UI Variable Text` / `Cascadia Mono`; macOS `.AppleSystemUIFont` / `SF Mono`; Linux `Inter` / `JetBrains Mono`. Numeric badges, line numbers, sizes, and tables use OpenType tabular figures (`tnum`).
- **Unified Sub-Panel Header (`panel_header`, `30–34px`)**: DataGrid headers, TOC sidebars, split trees, and the right Inspector share a single restrained `wash` header with `1px` `line` bottom hairline.
- **Native OS Menus**: Right-click context menus and header overflow menus use native OS popup menus (`native_platform().show_popup_menu`) rather than heavy custom GPUI menu stacks.
- **Window Drag Isolation**: Only the dedicated non-interactive header title/spacer strip carries `WindowControlArea::Drag`; interactive control groups stop `MouseDown` propagation so rapid clicks never trigger drags or fullscreen toggles.
- **Window Separation**: The Quick Look overlay (`--viewer`) stays borderless, taskbar-hidden, and zero-CPU on standby; Plugin Manager & Settings (`--plugins`) runs as an independent normal OS window visible in the taskbar and frees 100% RAM on close.
