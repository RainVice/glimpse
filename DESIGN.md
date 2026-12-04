# Glimpse UI Design Contract (JetBrains Islands UI)

> This document is the permanent visual and architectural contract for all Glimpse native GPUI interfaces (preview overlay, split views, sidebars, inspector, error panels, and standalone tool windows such as Plugin Manager).

## 1. Core Aesthetic: JetBrains Islands UI

Every logical region of a Glimpse window MUST be rendered as an **independent floating island card** resting on a softer backdrop canvas — never a flat WinForms/VS Code single box sliced by 1px hairline lines, and never a rounded card nested inside another rounded card.

### Surface Hierarchy
- **Canvas Backdrop** (window root): Soft neutral tint (`Light: #EAECEF` / `Dark: #121417`) with uniform `8px` (`p_2`) outer padding and `8px` (`gap_2`) gaps between rows/columns.
- **Floating Island Card** (`islands::island_card`):
  - Border radius: `12px` (`rounded(px(12.0))`)
  - Surface: Crisp elevated card (`Light: #FFFFFF` / `Dark: #1C1F26`), `1px` subtle hairline border, soft micro-shadow (`shadow_xs`), `overflow_hidden()`.
- **Inter-Island Splitter**: `8px` canvas gap with a centered vertical pill handle (`3px × 26px`, expanding smoothly to `40px` in accent tint on hover/drag).

### Layout Invariants (Strictly Enforced)
1. **Top-Level Island Flattening**: Multi-pane layouts (e.g. Folder/Archive `UiNode::Split` + `EmbeddedPreview` + embedded `left_sidebar` such as Markdown TOC or PDF Thumbnails + right `Inspector`) MUST be flattened into sibling top-level `IslandPane` entries inside a single `render_island_workspace()` call.
   - ❌ Never render flat 1px internal dividers (`render_internal_split_pane` is permanently removed).
   - ❌ Never nest an `island_card` inside another `island_card`.
2. **Unified Panel Header Height (`34px`)**: Every sub-panel header (DataGrid table header, Sidebar title bar like TOC/Thumbnails, Split tree header, Right Inspector header) MUST share a uniform `34px` height, translucent surface blended with the island card, and a delicate `1px` bottom separator (`border.opacity(0.35)`).
3. **Restrained Controls & Typography**:
   - Column/panel headers use muted secondary text (`11.5px`, `Medium`) — never heavy solid grey strips or glaring bright-blue full labels.
   - Sort direction uses crisp `12px` Lucide chevrons (`ChevronUp` / `ChevronDown`) rather than raw Unicode triangles (`▲`/`▼`).
   - Split-mode file/archive trees (Style A) replace cramped multi-column table headers with a clean `34px` IDE project-tree header (folder/archive icon + root name on the left; minimal icon-only sort & collapse actions on the right).
4. **Window Interaction Boundaries**:
   - In custom frameless header islands, ONLY the dedicated non-interactive title/spacer strip carries `WindowControlArea::Drag`.
   - All clickable button groups isolate left mouse-down via `cx.stop_propagation()` so rapid clicks never trigger window drag or double-click fullscreen.

## 2. Window Separation Contract

- **Preview Overlay (`glimpse-viewer --serve`)**: QuickLook-style borderless floating overlay — hidden from taskbar, optional topmost, instant Space/Esc dismiss, zero-CPU standby.
- **Tool Windows (e.g. Plugin Manager & Marketplace via `glimpse-viewer --plugins`)**: Independent normal OS windows (separate process, single-instance guarded) — visible in taskbar, minimizable, non-topmost, unaffected by Explorer Space/Arrow keys, and exits completely on close to return 100% memory to the OS.
