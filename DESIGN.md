# Biblio Design System (`Obsidian Archive`)

This document is the canonical visual and interaction specification for Biblio's native Rust UI ([crates/biblio-ui](crates/biblio-ui)). All new screens, components, and refinements must follow these tokens, proportions, and guardrails to prevent visual drift across updates.

Biblio pairs a dual-mode palette — **Obsidian Archive** (Dark Mode) and **Obsidian Archive (Day Mode)** (Light Mode) — with clean `1px` hairlines, restrained surface elevation, editorial serif headings, and tabular monospace metadata.

> **Brand & Language**: Keep **Biblio** (`MEDIA VAULT`) as the application brand and **English** for all UI copy and accessible labels unless localized systematically.

---

## 1. Color Tokens & Surface Hierarchy

All colors live in [crates/biblio-ui/resources/theme.json](crates/biblio-ui/resources/theme.json). **Never hardcode hex/RGBA colors in `.rs` views or components**; always resolve colors reactively via `nsh_base::theme()`, `crate::ui::token(name)`, or `crate::ui::schema_color(slug)` ([ui/mod.rs](crates/biblio-ui/src/ui/mod.rs)).

### Core Palette

| Role | Light (`Day Mode`) | Dark (`Obsidian Archive`) | Rust Accessor | Usage |
| --- | --- | --- | --- | --- |
| Canvas / App Background | `#F9F9F9` | `#0D0F12` | `theme().background` | Main window background, modal content backdrop |
| Raised Surface / Card | `#FFFFFF` | `#15181E` | `theme().card` | Media cards, inputs, Settings rail, Reader side panels, Transfer panel |
| Floating Surface / Popover | `#FFFFFF` | `#1C2028` | `theme().popover` | Dropdowns, select menus, autocomplete lists |
| Secondary / Sub-surface | `#F2F2F2` | `#1C2028` | `theme().secondary` | Segmented/tab tracks, secondary buttons, subtle hover fills |
| Hover Tint (Secondary) | `#E8E8E8` | `#232833` | `ui::token("surface-hover")` | Secondary button hover background |
| Hairline Border / Divider | `#DFDFDF` | `#272C37` | `theme().border` / `.input` | `1px` structural borders, dividers, focusless inputs |
| Sidebar Background | `#FFFFFF` | `#15181E` | `theme().sidebar` | Left vault rail background |
| Sidebar Hairline | `#DFDFDF` | `#272C37` | `theme().sidebar_border` | Left rail right border & footer divider |
| Primary Accent | `#1E1E1E` | `#E2A856` | `theme().primary` | Primary CTAs, active toggles, active borders, reader progress bar |
| On Primary | `#F9F9F9` | `#14110B` | `theme().primary_foreground` | Text/icons on `primary` fills |
| Primary Container | `#EBEBEB` | `#2B2316` | `ui::token("primary-container")` | Active Privacy toggle, selected card tint, Settings active nav item |
| On Primary Container | `#1E1E1E` | `#FFDDB4` | `ui::token("on-primary-container")` | Text/icons on `primary-container` |
| Text Primary | `#1E1E1E` | `#F1EFEA` | `theme().foreground` | Primary headings, body copy, titles |
| Text Secondary / Variant | `#4A4A4A` | `#A3AAB7` | `ui::token("on-surface-variant")` | Card authors, Setting hints, Ghost/Outline button labels, TOC text |
| Text Muted / Tertiary | `#5E5E5E` | `#8A92A0` | `theme().muted_foreground` | Captions, mono metadata, placeholders, shortcut badges |
| Focus Ring | `#1E1E1E` | `#E2A856` | `theme().ring` | `2px` `focus_visible` outline, focused input borders |
| Text Selection | `rgba(30, 30, 30, 0.14)` | `rgba(226, 168, 86, 0.28)` | `ui::token("selection")` | Input text selection highlight |

### Category Schema & Semantic Tokens

| Token Group | Keys | Light | Dark | Helper / Notes |
| --- | --- | --- | --- | --- |
| **Schema Accents** | `comic` / `galgame` / `novel` | `#1D5FA7` / `#A12E5B` / `#8C5A14` | `#68A8E8` / `#D97B9D` / `#E2A856` | `ui::schema_color(slug)` (falls back to `on-surface-variant`) |
| **Destructive** | `destructive` / `-foreground` | `#BA1A1A` / `#FFFFFF` | `#FF897D` / `#410002` | Delete actions, error banners, duplicate emphasis |
| **Success** | `success` / `-muted` | `#2E6F40` / `#E6F1E9` | `#6EC48B` / `rgba(110,196,139,0.16)` | Cached indicator, verified states |
| **Warning** | `warning` / `-muted` | `#8C5A14` / `#F7EFE2` | `#E2A856` / `rgba(226,168,86,0.16)` | Partial extraction, upload warnings |
| **Info** | `info` / `-muted` | `#1D5FA7` / `#E5EEF8` | `#68A8E8` / `rgba(104,168,232,0.16)` | Informational notices |
| **Tag Palette** | `notion-{blue,purple,pink,red,orange,yellow,green,gray}` & `*-muted` | Muted pastel tints + deep ink | Saturated pastel inks + `~16–18%` alpha fills | Always pair `notion-<color>` text with `notion-<color>-muted` surface |
| **Novel Cover Jacket** | `novel-cover-top` / `novel-cover-bottom` | `#FDFBF7` / `#F4F0E8` | `#1B1F27` / `#14171D` | Neutral archival paper / dark charcoal vertical jacket gradient & card footer strip ([cards.rs](crates/biblio-ui/src/file_list/cards.rs)) |
| **Novel Cover Accents** | `novel-accent-{ochre,indigo,pine,burgundy,plum,rust,teal,slate}` | Deep archival inks (`#9A6721`, `#2F5D94`, `#316D4B`, `#8F3950`, `#68498B`, `#9A4D31`, `#276B75`, `#5D626B`) | Muted luminous inks (`#C79246`, `#5584BF`, `#519672`, `#B35A72`, `#8B6BB3`, `#BC6D4F`, `#498E99`, `#7A8394`) | Deterministic 8-swatch accent via `tag_seed`, applied only to the novel inner hairline border (`45%`) and tag chip tint (`18%`) ([color_hash.rs](crates/biblio-ui/src/model/color_hash.rs)) |
| **Artwork Overlay Controls** | `cover-overlay-{bg,bg-hover,border,fg,star}` | `rgba(13,15,18,0.56)` / `0.74` / `rgba(255,255,255,0.16)` / `#F1EFEA` / `#E2A856` | `rgba(13,15,18,0.56)` / `0.74` / `rgba(255,255,255,0.16)` / `#F1EFEA` / `#E2A856` | Smoked-glass `22×22px` top-corner overlays over comic/galgame artwork |

---

## 2. Typography & Type Scale

### Font Stacks (`theme.json`)

Keep font stacks configured cleanly in `theme.json` without adding extra `.ttf` binaries to `assets/` unless explicitly approved:

- **UI Sans (`font-sans`)**: `Plus Jakarta Sans, Nunito Sans, Noto Sans SC, system-ui`
- **Editorial Serif (`font-serif` / `ui::serif()`)**: `Newsreader, Cormorant Garamond, Noto Serif SC, serif`
- **Technical Monospace (`font-mono` / `ui::mono_family()`)**: `JetBrains Mono, Menlo, monospace`

### Scale & Usage Rules

| Role | Size / Line Height | Tracking & Weight | Helper | Where Used |
| --- | --- | --- | --- | --- |
| **Page Headline** (`headline-lg`) | `28px` / `36px` | `-0.25px`, `MEDIUM` | `ui::serif_text(...)` | Library stage heading, Filtered heading, `ui::page_header` |
| **Modal / Dialog Title** (`headline-md`) | `20px` / `28px` | default, `MEDIUM` | `ui::modal_title(...)` | Settings rail title & section header, Import & Confirm modals |
| **Compact Serif Title** | `16px` / `18–22px` | `MEDIUM` | `ui::serif_text(...)` | Left rail `Biblio` masthead (`18px` lh), Reader bar title (`22px` lh) |
| **Strong Control / Heading** | `13px` | `SEMIBOLD` | `ui::btn_label` (default/lg) / `text` | Buttons, segmented controls, Settings row headings |
| **Body / List Row** | `14px` (`text_sm`) | `NORMAL` or `MEDIUM` | `text(...)` | Inputs, card titles (`MEDIUM`), sidebar/menu items, TOC chapters (`MEDIUM` for volumes) |
| **Small Control / Author** | `12px` (`text_xs`) | `MEDIUM` / `NORMAL` | `text(...)` | Small buttons (`BtnSize::Sm`), Settings hints, card author lines |
| **Mono Label** (`label-sm`) | `12px` | `+0.2px`, `MEDIUM` | `ui::mono_label(...)` | `page_header` subtitles, volume counter pills, import summaries/counts |
| **Micro Mono / Counters** | `10–13px` | uppercase (`+0.9px` on side panels) | `ui::mono` / `ui::mono_label` | Rail section labels (`11px`), `MEDIA VAULT` (`10px`), `⌘K` (`11px`), `⌘,` keycap (`13px`), card schema pills (`10px`), card progress/tags (`11px`), transfer speeds/percents (`10px` `.tabular_nums()`) |
| **Reader Prose** | User-configured | User-configured; headings `1.22x` `MEDIUM` | `crate::ui::serif` default | `reader/viewport/text.rs` falls back to `ui::serif` when no custom family is set |

---

## 3. Shape, Borders & Elevation

Use `nsh_core`'s exact radius scale consistently across every surface and control:

| Helper | CSS Radius | Permitted Usage |
| --- | --- | --- |
| `rounded_sm()` | `4px` | Checkboxes (`size-4`), micro status ticks |
| `rounded_md()` | `6px` | Badges, search condition chips, volume/shortcut pills, active segment pill inside segmented track, card overlay star/select controls, small header icon buttons |
| `rounded_lg()` | `8px` | Buttons (`ui::btn`), text inputs (`field_style`, search box), `select_field` / `select_chip` triggers, sidebar & Settings nav rows, menu/dropdown rows, TOC rows, segmented & tab tracks, reader toolbar buttons, duplicate comparison frame |
| `rounded_xl()` | `12px` | Content cards (`ui::card`), grid cards & `2:3` covers, popovers/dropdown menus/select popups, notice banners, duplicate warning box, floating transfer queue panel |
| `rounded_2xl()` | `16px` | Top-level modals (`ui::modal`, Settings modal, Import dialog), popover containers (`ui::popover_body`) |
| `rounded_full()` | Pill | Toggle switches & thumbs, progress tracks/bars, synced-cache status dots |

- **Tonal Layering + Hairlines**: Prefer crisp `border_1().border_color(move || theme().border)` over heavy box shadows.
- **Shadows**: Use `shadow_sm()` only for active segment thumbs or floating card corner buttons over artwork; use `shadow_md()` for dropdown/select popups; use `shadow_lg()` strictly for modals and floating transfer panels.

---

## 4. Motion, Focus & Global Keyboard Shortcuts

- **Control Transitions**: Standard color/state transitions on buttons, inputs, select triggers, navigation items, TOC entries, segmented options, cards, and menu rows use:
  `.transition_colors().duration(120.0).ease_out()`
- **Cover Artwork Hover Zoom**: Raster covers inside the `.overflow_hidden()` artwork viewport (`file_list/cards.rs`) zoom smoothly on `.group_hover` without overlapping the `34px` footer:
  `.transition_transform().duration(250.0).ease_bezier(0.2, 0.0, 0.0, 1.0).group_hover(|s| s.scale(1.05))`
- **Focus & Disabled**:
  - Buttons, cards, and segments: `.focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))`
  - Text inputs & search bar: border switches to `theme().ring` when focused.
  - Disabled states: `0.4` opacity on buttons (`0.3` on transfer panel icon buttons, `0.5` on inputs/selects).
- **Global Shortcuts**:
  - `mod+,`: Opens Settings dialog when the Reader is closed ([shell.rs](crates/biblio-ui/src/shell.rs)).
  - `mod+k`: Focuses the Library `token_search_bar` when neither Settings nor Reader is open ([token_search_bar.rs](crates/biblio-ui/src/file_list/token_search_bar.rs)).

---

## 5. Layout & Screen Blueprints

Every top-level surface shares a unified **`52px`** (`ui::TITLE_BAR_HEIGHT`) top chrome band with macOS traffic lights placed at `(16, 18)` (`ui::TRAFFIC_LIGHT_OFFSET`).

### Left Navigation Rail ([shell.rs](crates/biblio-ui/src/shell.rs))

- **Dimensions**: Resizable between `180px` and `320px`, defaulting to `240px`.
- **Top Traffic-Light Clearance**: Dedicated `52px` draggable clearance band (`ui::TITLE_BAR_HEIGHT`, no bottom divider) aligning with the Library top command bar, followed below by the `py_3 px_4` draggable brand row containing a `32px` (`size_8`) `primary-container` book badge (`theme().primary` icon) beside `Biblio` (`16px` serif) and `MEDIA VAULT` (`10px` `mono_label`).
- **Groups**:
  - `COLLECTIONS` (`11px` `mono_label`): The code-defined categories (`biblio_core::category::ALL` order) rendered with schema-colored icons (`ui::schema_color`). Active state highlights only on `Route::Library` using `sidebar_accent`.
  - `CURATE` (`11px` `mono_label`): Management routes (`Tags`, `Authors`, `Cleanup`, `Prompts`). Active state uses `sidebar_accent`.
- **Footer**: Bordered bottom slot (`p_3 border_t_1`) containing the `Settings` button and a right-aligned bordered `rounded_md` `theme().secondary` keycap badge with `13px` `⌘,` (`+0.6px` tracking, `on-surface-variant`).

### Library & Media Grid ([pages/library.rs](crates/biblio-ui/src/pages/library.rs), [file_list/](crates/biblio-ui/src/file_list/))

- **Top Command Bar**: `min_h(52px)`, `py_2`, `pl_8` and reactive `pr` (`10px` when `title_bar().right == 0`, else `8px + title_bar().right`), `theme().background`, bottom hairline, draggable background with `.window_drag(false)` on interactive wrappers:
  - **Left**: `token_search_bar` (`flex_1 max_w(px(520.0)) min_w(px(220.0))`), displaying a `⌘K` mono pill when empty and `rounded_md` mono filter chips when populated.
  - **Right**: `Privacy: On` / `Privacy: Off` quick button (`h_9`), `Lucky` (`Outline`, `h_9`), and `Add` (`Default` primary dropdown, `h_9`).
- **Stage Header**: `py_6` content container with `px_8` on the `Library` heading row (`ui::serif_text("Library")`, `28px/36px -0.25px`, and a `rounded_md` bordered `card` badge containing `ui::mono_label("— {total} volume(s)")`) and `gutter_x = 32.0` on `FileListProps`.
- **Card Grid Metrics**:
  - Fixed-size cards (`CARD_WIDTH = 180.0`, `CARD_HEIGHT = 312.0`, `CARD_PAD = 8.0`) inside a virtualized grid with `GRID_PAD = 4.0`, `ROW_GAP = 16.0`, and minimum horizontal `GRID_GAP = 12.0`. Reactive `column_gap` distributes extra horizontal slack evenly between columns when more than one column fits (`cols > 1`), while `12px` optical edge compensation (`GRID_PAD + CARD_PAD`) on `32px` page gutters (`20px` grid gutter + `4px` grid padding + `8px` card padding) aligns first/last cover edges flush with `Library` and `Select` without clipping focus rings or stacked sheets.
  - Covers across all schemas share a symmetrical `2:3` `rounded_xl` bordered frame (`card` bg) with a `34px` archival footer strip (`novel-cover-bottom`) on file cards holding a flat `20×20px` storage icon (`bottom: 7px, left: 10px`) and printed uppercase `10px` mono schema imprint (`bottom: 7px, right: 10px`, `ui::schema_color(slug).opacity(0.88)`).
  - Procedural `novel_cover` renders a neutral jacket (`novel-cover-top` → `novel-cover-bottom`) and a symmetrical `rounded_sm` inner hairline frame (`10px` top/left/right, `34px` bottom above footer badges or `10px` on collection previews; border colored at `45%` of `novel-accent-*` via `tag_seed`) containing the centered serif title (`22px` top padding above footer-badged covers), neutral `18×1.5px` divider (`muted_foreground` at `35%`), optional italic progress, and up to the first `2` tags anchored bottom-right (`10px` `on-surface-variant` chips over `18%` `novel-accent-*` tint).
  - `artwork_cover` (comic, galgame, any non-novel category) renders full-width artwork (with clipped `group_hover` `scale(1.05)` zoom) above the `34px` `border_t_1` footer strip on file cards (omitted on collection previews).
  - Corner controls are `22×22px` `rounded_sm` without shadows: novel cards place flat ghost controls symmetrically inside the inner hairline frame (`top: 23px, left: 23px` favorite/checkbox with `ui::schema_color("novel")` star, `top: 23px, right: 23px` context menu), while artwork cards place smoked-glass `cover-overlay-*` controls symmetrically inside the artwork viewport (`top: 16px, left: 16px` and `top: 16px, right: 16px`).
  - Card body shows `1` middle-ellipsized title (`text_sm Medium`), authors (`12px` sans in `on-surface-variant`), and progress/tags (`11px` mono in `muted_foreground`).
- **Privacy Mode Behavior**:
  - Synchronized across Settings → General and the Library top command bar.
  - Replaces all file and collection grid items with `file-card-placeholder` / `collection-card-placeholder` skeletons (`EyeOff` icon + neutral bars, zero real metadata or cover art).
  - Exits active selection mode, disables the `Select` button, and masks collection drill-down breadcrumbs (`"Hidden collection"`).

### Text Reader ([reader/](crates/biblio-ui/src/reader/))

- **Layering**: Opens full-window over the hidden Library so scroll/selection state beneath is preserved cleanly.
- **Toolbar & Progress Hairline** ([toolbar.rs](crates/biblio-ui/src/reader/toolbar.rs)):
  - `52px` (`h(px(ui::TITLE_BAR_HEIGHT))`) `nsh_base::title_bar()` toolbar with dynamic window-control insets plus inner horizontal padding (`8px` beside active controls or `16px` when hidden), `Outline` `Library` back button (`accessibility_label("Back to library")`), `1px` vertical divider, `16px` serif title, mono chapter-scan status, and `Outline` icon tools (`Contents`, `Find in book`, `Reading settings`) whose active panel state switches to `theme().primary` fill with `primary_foreground`.
  - Bottom `2px` progress hairline (`theme().border.opacity(0.55)` track, `theme().primary` fill) along the toolbar bottom edge driven live by `Toolbar.progress` (`anchor.paragraph / book.source().len`).
- **Reading Viewport & Side Panels** ([viewport.rs](crates/biblio-ui/src/reader/viewport.rs), [viewport/text.rs](crates/biblio-ui/src/reader/viewport/text.rs), [contents.rs](crates/biblio-ui/src/reader/contents.rs)):
  - `COLUMN_WIDTH = 672.0`, `PAGE_MARGIN = 32.0`.
  - Contents side panel: `288px` wide; Reading Settings side panel: `320px` wide (both use `theme().card` surface, `border_b` hairline, and `11px` uppercase `ui::mono_label` headers with `+0.9px` tracking).
  - TOC rows sit inside `px_2` wrappers as `rounded_lg` pills (`120ms` color transition, `theme().primary` active fill).

### Settings Modal ([settings/](crates/biblio-ui/src/settings/))

- Centered `768px` max width × `85%` window height `rounded_2xl` modal (`ui::modal`).
- Left `196px` `theme().card` rail: `Settings` serif title (`20px`), `rounded_lg` section tabs (`primary-container` active state), bottom `Biblio v{version}` mono footer over a `1px` border.
- Content pane (`px_8 py_6 gap_6`): `ui::segmented` tracks (`theme().secondary`, bordered) with `theme().primary` active pills (`Light`/`Dark`/`System`, `Import Mode`), `44×24` (`h-6 w-11`) `ui::toggle_switch` (`Privacy Mode`), and mono display for storage paths, status counters, and connection metadata.

### Import, Transfers & Secondary Views ([import/](crates/biblio-ui/src/import/), [transfers/](crates/biblio-ui/src/transfers/), [pages/](crates/biblio-ui/src/pages/))

- **Import Dialog**: `768px` `rounded_2xl` modal, `ui::mono_label` counts/summaries, `rounded_lg` segmented tabs (`Review` / `Ready` / `Failed`) with `theme().card` active indicator, `rounded_xl` expandable file cards whose border highlights `theme().primary` when expanded or `theme().destructive.opacity(0.45)` for duplicates, and a `rounded_xl` duplicate warning panel wrapping a `rounded_lg` `theme().background` comparison table with `Existing` / `New` mono headers.
- **Transfer Panel**: `320px` wide `rounded_xl` `theme().card` panel with `header_button` transitions and `10px–12px` tabular mono speeds, percentages, and completion tallies.
- **Management Pages**: Standard `ui::page_header` (`px_8 pb_5 border_b` with `52px` `ui::TITLE_BAR_HEIGHT` top clearance, `28px/36px` serif headline + `mono_label` subtitle). Prompts (`pages/prompts.rs`) highlight active prompts cleanly via `theme().primary` border on `theme().card` rather than background opacity washes.

---

## 6. Anti-Drift Guardrails & PR Checklist

1. **Compose `crates/biblio-ui/src/ui/*`**: Reuse `btn`, `field_style`, `segmented`, `select_field` / `select_field_sm`, `select_chip`, `badge`, `card`, `modal`, `page_header`, `mono_label`, and `serif_text` instead of building one-off button or card styles inside feature modules.
2. **Size Controls by Role**: A control's height comes from its role, never from its neighbours or taste. Controls that share a row share a role. Larger controls mark the page's focus, so keep `36px` for the header and forms and let in-content actions stay at `32px`.

   | Role | Height | Use |
   | --- | --- | --- |
   | Page header actions | `36px` | `BtnSize::Default` and `field_style` beside the `page_header` title and in the Library top command bar (Library: search, Privacy, Lucky, Add; Tags / Authors / Prompts: search, Select, Add) |
   | Form controls | `36px` | `field_style`, `select_field`, picker triggers (Add tags / Add authors) and a button sharing a row with a form field |
   | Dialog footers | `36px` | `BtnSize::Default` in `modal_footer` and in editor panels that end a form (rule editor) |
   | Segmented controls | `36px` | Always `ui::segmented` (`28px` segments in a `3px` padded track); add icons with `Segment::icon`, never a hand-built track |
   | Toolbars | `32px` | `BtnSize::Sm`, `select_chip`, `select_field_sm`, `field_style(...).h_8()` and `size_8` icon buttons: the Library View/Sort/Filter row, Cleanup section controls, the reader toolbar and find bar, popovers (Filter, Sensitivity, pickers) |
   | Standalone actions | `32px` | `BtnSize::Sm` beside a description or in a card (Check for Updates, Select Folder, Manage, Run, Merge, Configure, Sign in with Baidu), empty-state buttons, card footers |
   | List-row actions | `32px` | `size_8` icon buttons and `BtnSize::Sm` inline Save/Cancel in table rows, prompt cards and duplicate rows |

   Smaller sizes are for parts inside a control (stepper buttons, an input's clear button, `22px` card corner controls), not for actions of their own. Draw an absolutely positioned icon over an input *after* the input, with `PointerEvents::None`: earlier children paint beneath the input's card background.
3. **Preserve Window Drag Safety**: `nsh_base::ButtonElement` does not expose `.window_drag(...)`. When placing interactive buttons inside `.window_drag(true)` bars (such as the Reader toolbar or Library command bar), wrap them in `view().window_drag(false)`.
4. **Respect Protected Test & Accessibility Selectors**: Keep these exact accessible labels/test IDs intact unless updating [crates/biblio-ui/tests/](crates/biblio-ui/tests/) together:
   - Library command bar: `accessibility_label("Toggle privacy mode")`, button text `"Privacy: On"` / `"Privacy: Off"` (never `"Privacy Mode"`, which collides with Settings modal waits), literal `"Library"` heading, `"— {N} volume"` / `"— {N} volumes"`, `role:button[Select]`, `role:button[Lucky]`, `label:Add to library`.
   - Grid placeholders: `.test_id("file-card-placeholder")` and `.test_id("collection-card-placeholder")`.
   - Navigation & Modals: `label:Settings`, `label:Close`.
   - Reader: `.test_id("reader-toolbar")`, `accessibility_label("Back to library")`, `"Contents"`, `"Find in book"`, `"Reading settings"`.
5. **Pre-Commit Verification**: Verify new UI changes visually in both **Light (`Day Mode`)** and **Dark (`Obsidian Archive`)** themes, ensure zero compiler warnings in `biblio-ui`, and confirm `cargo test --offline -p biblio-ui --lib` plus relevant integration tests pass.
