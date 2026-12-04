---
name: Orbit Pi
description: Native GPUI workbench for the pi coding agent — quiet chrome, dense data, GPU-drawn.
colors:
  canvas: "#181818"
  sidebar: "#1F1F1F"
  surface-secondary: "#242424"
  raised: "#292929"
  hover: "#303030"
  active: "#363636"
  selection: "#2F3949"
  ink: "#E5E5E5"
  ink-secondary: "#A3A3A3"
  ink-tertiary: "#909090"
  ink-disabled: "#606060"
  hairline: "#343434"
  hairline-subtle: "#292929"
  accent: "#286CF0"
  accent-hover: "#2D6FEF"
  accent-pressed: "#1F5DD8"
  accent-foreground: "#FFFFFF"
  focus-ring: "#6EA0FF"
  success: "#4CAF86"
  danger: "#E16D70"
  caution: "#E5AD55"
  info: "#65A4E8"
  canvas-light: "#F5F5F5"
  sidebar-light: "#FFFFFF"
  raised-light: "#F0F0F0"
  hover-light: "#EBEBEB"
  active-light: "#E2E2E2"
  selection-light: "#E8EEFA"
  ink-light: "#171717"
  ink-secondary-light: "#525252"
  ink-tertiary-light: "#696969"
  hairline-light: "#E5E5E5"
  accent-light: "#286CF0"
  focus-ring-light: "#286CF0"
typography:
  title:
    fontFamily: ".ZedSans, IBM Plex Sans, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 500
    lineHeight: "20px"
  body:
    fontFamily: ".ZedSans, IBM Plex Sans, system-ui, sans-serif"
    fontSize: "13px"
    lineHeight: "18px"
  label:
    fontFamily: ".ZedSans, IBM Plex Sans, system-ui, sans-serif"
    fontSize: "11px"
    fontWeight: 500
    letterSpacing: "0.02em"
  number:
    fontFamily: ".ZedSans, IBM Plex Sans, system-ui, sans-serif"
    fontSize: "20px"
    fontWeight: 500
    lineHeight: "24px"
  mono:
    fontFamily: ".ZedMono, Lilex, ui-monospace, monospace"
    fontSize: "13px"
    lineHeight: "20px"
rounded:
  sm: "6px"
  md: "8px"
  lg: "12px"
  xl: "16px"
  full: "9999px"
spacing:
  hair: "2px"
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "20px"
  xxl: "28px"
components:
  nav-row:
    backgroundColor: "{colors.canvas}"
    textColor: "{colors.ink-secondary}"
    rounded: "{rounded.sm}"
    height: "28px"
    padding: "0 10px"
  nav-row-hover:
    backgroundColor: "{colors.hover}"
    textColor: "{colors.ink}"
  nav-row-active:
    backgroundColor: "{colors.selection}"
    textColor: "{colors.ink}"
  primary-button:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.ink}"
    rounded: "{rounded.md}"
    height: "34px"
    padding: "0 10px"
  accent-button:
    backgroundColor: "{colors.accent}"
    textColor: "{colors.accent-foreground}"
    rounded: "{rounded.md}"
    height: "34px"
    padding: "0 10px"
  chip:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.ink}"
    rounded: "{rounded.md}"
    height: "28px"
    padding: "0 8px"
  metric-board:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.ink}"
    rounded: "{rounded.lg}"
    padding: "0"
  composer:
    backgroundColor: "{colors.sidebar}"
    textColor: "{colors.ink}"
    rounded: "{rounded.xl}"
    padding: "8px 12px"
---

# Design System: Orbit Pi

## Overview

**Creative North Star: "The Instrument Panel"**

Orbit is a workbench, not a website. Every surface is drawn by the GPU through GPUI,
so the chrome stays flat, honest, and quiet while the data — transcripts, diffs,
graphs, usage — carries the density. There is one accent per design system (blue in
Classic, lime in Operational) and it is rationed: primary actions, selection, focus,
the caret, the active series. Everything else is ink on canvas at four weights of
emphasis.

The system is monochrome-by-default with semantic color reserved for state, so a
screenshot in any of the twelve palettes still reads as Orbit. Depth is delivered by
hairlines and tonal steps rather than shadows; shadows exist only for surfaces that
genuinely float above the page (composer, popovers, modals).

**Key Characteristics:**
- One accent, rationed: blue (Classic) or lime (Operational) marks the active thing
  and nothing else.
- Hairlines over boxes: `border_1` at `theme.border` separates; cards are the exception.
- Four ink weights: `text_primary` (primary), `text_secondary` (secondary),
  `text_muted` (tertiary/labels), and `text_disabled` (inactive controls).
- Density with air: 28–34px controls, 6–10px padding, 44px page headers. The
  Appearance panel exposes this as UI, Terminal/Editor font sizes (px), and
  Spacing Density (a global multiplier through `theme.space`).
- Two design systems, one grammar: **Classic** is the existing blue/ember catalog;
  **Operational** is an opt-in Restrained Operational Minimalism layer with near-black
  neutral surfaces and a lime interaction accent. Every color, radius, caption size,
  and elevation shadow is read from `theme::get(cx)`, never hardcoded.
- Twelve palettes: Appearance lists only the palettes belonging to the chosen design
  system and appearance mode, so the common choice is never made inside a
  catalog-sized list.

## Colors

Classic is a charcoal canvas with a single blue accent; light mode is warm-neutral
off-white, not white. Operational is a near-black neutral canvas with a lime interaction
accent. Alternate palettes keep their own signature hue inside the same grammar.

### Primary
- **Accent** (#286CF0 both modes): primary actions, selection accents, focus, links, the
  active data series, and the caret. `accent` is the fill role;
  `accent_text` (#6EA0FF dark / #1F5DD8 light) is the readable foreground role for
  links, icons, keywords, and mentions. `accent_fg` is white on the fill. Never
  decoration, never a large fill outside a primary control.
- **Selection** (#2F3949 dark / #E8EEFA light): the active navigation/list row. It is a
  restrained blue-tinted wash, not a bright accent fill, and pairs with `selection_fg`.
  The dark wash is one step below the reference #303A4B so `accent_text` labels and
  secondary metadata on a selected row still clear 4.5:1.

### Neutral
- **Canvas** (#181818 / #F5F5F5): the main content plane and window background.
- **Surface** (#1F1F1F / #FFFFFF): sidebars, panels, and the composer plane.
- **Surface Secondary** (#242424 / #F8F8F8): nested containers and quiet wells.
- **Elevated** (#292929 / #F0F0F0): chips, menus, popovers, modals, grouped rows.
- **Hover** (#303030 / #EBEBEB): pointer feedback only.
- **Active** (#363636 / #E2E2E2): pressed/open controls; distinct from `selection`.
- **Hairline** (#343434 / #E5E5E5) and **Hairline Subtle** (#292929 / #EEEEEE):
  1px separators, table rules, section boundaries.
- **Ink** (#E5E5E5 / #171717), **Ink Secondary** (#A3A3A3 / #525252),
  **Ink Muted** (#909090 / #696969), **Ink Disabled** (#606060 / #A3A3A3).

### Named Rules
**The One Accent Rule.** The accent appears on ≤10% of any screen. If two things are
accent-colored, one of them is wrong.

**The Ink Weight Rule.** Emphasis comes from ink weight and size, never from hue.
A number that must shout gets `text` + a larger size, not a color.

**The Machine-Text Rule.** Inline code is marked by the mono face on a neutral
chip — never the accent. It is content, so it sits outside the accent economy: an
accent-hued wash on every backticked identifier spends the palette's identity hue
on prose and breaks the One Accent Rule the moment an agent quotes paths,
commands, and hashes. The chip is a 9% ink wash in dark, 6% in light — near
#2A2A2A / #E8E8E8 on the default canvases — and never the `elevated` surface. A
theme file may pin its own `output.inlineCodeBg`, but the derived default is a
wash so that it composites on every plane prose lands on: the user bubble and the
quote body share the ink it is derived from, and a fill goes invisible there.
This is the reference behaviour, not an invention: Cursor and VS Code paint
inline code with `textCodeBlock.background` (#2A2A2A / #EEEEEE), which is the
weight this derives, and Codex paints it with a foreground from the syntax theme
and no fill at all. Do not add a heuristic that decides which tokens deserve the
chip — the renderer marks exactly the spans the source backticked.

**The Surface Ramp Rule.** On dark palettes `raised` clears both the canvas and the
chrome plane, and each state steps up from there — `canvas ≤ raised`, `sidebar ≤
raised`, `raised ≤ hover ≤ active` — so a card, a hovered row and a selected row never
invert into holes. Light palettes mirror the ramp downward. `menu_bg` sits at `raised`;
a popover floats, it never recesses. Every palette is asserted against this
monotonicity, not just Orbit.

**The Accent-Is-Not-Status Rule.** The accent may never equal `success`, `warning`,
`error`, or `info`. If the theme's signature hue is also its success or error color,
the accent moves to the palette's second hue; a green selection over a green checkmark
reads as one state, not two.

### Composer tokens
The composer paints two inline token roles. They are read as content — siblings of the
`syn_*` editor colors — not as chrome accents, so they sit outside the accent economy:
- **`/command`** takes `accent_text` (`mention_command`): commands are actions, the same
  role terminal command words and syntax keywords already carry.
- **`@file`** takes the accent's complement (`mention_file`), so a reference never reads as
  a command.

Both are derived in `Theme`, so all twelve palettes stay legible without per-palette tuning.

## Typography

**Display Font:** IBM Plex Sans (bundled as `.ZedSans`)
**Body Font:** IBM Plex Sans (`.ZedSans`)
**Label/Mono Font:** Lilex (bundled as `.ZedMono`) for code, paths, and raw values.

**Character:** One workhorse face for the whole interface — a developer tool does not
need a display pairing. Mono appears only where content is machine text: code blocks,
diffs, paths, token counts in tables.

**The Catalog.** Appearance exposes a curated Interface and Code catalog
(`theme::UI_FONTS` / `CODE_FONTS`) of bundled OFL faces — Inter, Fixel Text,
Geist Sans, Atkinson Hyperlegible, Source Sans 3, Roboto, Noto Sans, DM Sans,
Manrope, Onest, and JetBrains Mono, Fira Code, Geist Mono, Commit Mono, Source Code
Pro, Cascadia Code, Roboto Mono, Iosevka, DM Mono, IBM Plex Mono, Inconsolata,
Noto Sans Mono, Space Mono, Anonymous Pro, Martian Mono. Every family ships as
statically instanced, subset TTFs at the 400–700 weights it offers, under
`assets/fonts/bundled/` (glyph set
is Latin + punctuation + box-drawing + powerline), so a picked face never
depends on the OS. The bundled IBM Plex Sans and Lilex faces stay in the list
under their own names (their gpui aliases are `.ZedSans` / `.ZedMono`).

**The Palette Catalog.** `ThemeId::ALL` ships twelve palettes: Orbit's own family plus
Flexoki plus the two Operational palettes. The Classic system keeps five dark (Orbit,
Orbit Darker, Orbit Cobalt, Orbit Azure, Flexoki) and five light (Orbit Light, Orbit
Azure Light, Orbit Paper, Orbit Contrast, Flexoki Light) palettes. The blue design is
**Orbit Azure** (dark) and **Orbit Azure Light**; the original ember palette is simply
**Orbit** / **Orbit Light**. Settings → Appearance → **Theme** is a single control, not
one row per appearance mode: it shows and edits the palette currently in effect, listing
only the palettes of that mode and design system. `themes_for_system(mode, system)` is
the single ordering the dropdown paints and a click resolves, so a row index always maps
to the palette it painted. Retired editor themes still load from a saved preference:
dark keys fall back to Orbit, light keys to Orbit Light.

**The Design-System Switch.** Settings → Appearance → **Design system** chooses
**Classic** (default) or **Operational**. The choice is persisted separately from each
system's remembered palette, so switching to Operational and back restores the previous
Classic palette. `AppearancePrefs::resolve` still honors Light/Dark/System; only the
`ThemeId` pair changes. Both systems share every component and semantic role; no
parallel widget tree exists.

### Restrained Operational Minimalism

| Token | Operational dark | Operational light |
|---|---|---|
| `background` | `#080A0B` | `#F4F4F1` |
| `surface` | `#101112` | `#FFFFFF` |
| `surface_secondary` | `#141618` | `#FAFAF8` |
| `surface_elevated` | `#181A1D` | `#F7F7F2` |
| `surface_hover` | `#1B1D20` | `#EEEEEA` |
| `surface_active` | `#232629` | `#E4E5DF` |
| `surface_selected` (rows) | `#1B2115` | `#EEF3DF` |
| `selection` (text) | `#303A4B` | `#E1E9D1` |
| `border` | `#25272A` | `#E1E2DC` |
| `border_subtle` | `#1B1D20` | `#ECEDE7` |
| `text_primary` | `#E6E7E8` | `#171916` |
| `text_secondary` | `#A2A4A7` | `#50544D` |
| `text_muted` | `#8A8C90` | `#6A6E66` |
| `text_disabled` | `#5C5F63` | `#989B93` |
| `accent` | `#C5F34A` | `#5C791C` |
| `accent_hover` | `#D4FA6A` | `#4D6716` |
| `accent_pressed` | `#ACD936` | `#405611` |
| `accent_fg` | `#171A11` | `#FFFFFF` |
| `accent_text` | `#C5F34A` | `#4D6716` |
| `focus_ring` | `#C5F34A` | `#5C791C` |
| `success` | `#36C979` | `#187847` |
| `warning` | `#F5A623` | `#94600D` |
| `error` | `#F0444E` | `#C4313D` |
| `info` | `#65A4E8` | `#2864A8` |

A few values are deliberately corrected from the first draft for contrast: dark
`text_muted` is lightened to clear 4.5:1 on elevated panels and selected rows, dark
`text_secondary` is lifted slightly to clear 4.5:1 on the text-selection wash, and light
`text_muted` is darkened to clear 4.5:1 on the canvas and selected rows. Operational light's `surface_elevated` is a hair
off white so the shared light toggle knob stays visible on its off track. The row wash
is its own `surface_selected` role: Classic sets it equal to `selection`, so existing
palettes are pixel-identical, while Operational gets the olive-tinted selected row.

Operational also resolves a tighter fixed radius ramp (6px buttons/inputs, 8px
cards/panels/popovers/dialogs), 11px captions (`TextSize::XSmall`), flat buttons, and one
restrained shadow layer for popovers/modals. Classic keeps the existing rem-based Zed
geometry and shadow stack, so the new system cannot drift the current UI.

**Shape roles.** Corner values are chosen by component role, not by call site:
`button::RADIUS` / `button::radius(size)` for buttons, segmented controls, tabs, and
header chips; `input::RADIUS` for text fields; `panel::RADIUS` for cards, panels,
popovers, menus, and dialogs; `list_item::RADIUS` for navigation/list rows; and
`Radius::Small` for badges, chips, and checkboxes. Large multi-line composers keep
Classic's 16px silhouette through `input::composer_radius`, but use the standard input
radius in Operational. Fully round `Radius::Full` is reserved for genuinely circular or
pill-shaped controls (send/stop actions, toggles, avatars, status dots, meters) and is not
mixed into the rectangular card/field/button family.

**The Primary-Action Role.** `accent` is a palette's *identity* hue — selection washes,
focus, tints, and accent-colored text derive from it. A primary button's fill is
`action` / `action_hover` / `action_pressed` with `action_fg` ink, a separate role so a
palette can key its buttons to its accent (Orbit Azure: blue on blue) or to a neutral step
(Orbit: light primary buttons with dark ink, the original ember-era look) without losing
the identity hue everywhere else. Both roles are covered by the AA floors in the theme
tests.

**Orbit Cobalt.** The graphite-and-blue dark palette shipped as "Orbit Minimal" and is
renamed for what it is: a hue. Minimal is a property of the interface, never of a
palette. The persisted key `orbit-cobalt` still accepts `orbit-minimal`, `codex`, and
`codex-dark`, so a saved preference survives the rename.

### Hierarchy
- **Title** (500, 15px): page titles in a 44px header row.
- **Body** (400, 13px): default UI text, list rows, table cells.
- **Body small** (400, 12–12.5px): secondary row text, chips, buttons.
- **Label** (500, 11px, +0.02em, uppercase): section labels in `text_3`, always paired
  with a count or meta on the right of the same row.
- **Number** (500, 20px): one per metric cell, no accent color.
- **Mono** (400, 12–13px): tokens, hashes, durations, exact figures.

### Named Rules
**The Size-Not-Weight Rule.** Sizes step 11 → 12 → 13 → 15 → 20; weights use only 400,
500, 600. No 700+, no letter-spacing tricks, no tracking below -0.01em.

**The Tabular Figure Rule.** Any column of numbers uses fixed-width rendering and is
right-aligned; compact forms in the main UI (`18.4M`), exact forms in tooltips and
detail tables (`18,421,842`).

## Layout

A three-part shell: a fixed sidebar column (200–320px, default 248px), the content
plane, and an optional right pane. The content plane is full-bleed with a centered
inner column (768px for the conversation, 960px for form pages, 1180px for data
surfaces) and 20px gutters.

Vertical rhythm: 44px header rows with a bottom hairline, 20px between sections, 12px
inside a section's header-to-content gap, and 6–8px between dense rows. Long lists are
virtualized (`uniform_list`) and scroll inside the plane — the page itself never scrolls
as a whole when a table is present.

Responsive behavior is structural, never fluid type: grids drop columns (4 → 2), paired
columns stack into one, and the sidebar hides before the content squashes.

## Elevation & Depth

Flat by default. Depth comes from tonal steps (canvas → raised) and 1px hairlines. Only
three surfaces float, and each has one authored shadow from `Theme`:

### Shadow Vocabulary
- **`composer_shadow`** (1 tight contact layer): the composer box and the usage metric
  board — objects that sit on the page rather than in it.
- **`popover_shadow`** (contact + wide ambient): anchored menus, dropdowns, tooltips.
- **`card_shadow`** (compact contact + ambient): hover cards over dense lists.

### Named Rules
**The Border-Or-Shadow Rule.** A surface declares one: either a 1px `border`
hairline or a shadow. Never both, or it reads as a ghost card. (`border_strong`
is a focus/hover/selection edge, not a resting card edge.)

**The Rectangle-Clip Rule.** gpui 0.2.2 clips `overflow_hidden` to a rectangle,
not the border radius (`Style::overflow_mask` builds a `ContentMask` from
`bounds` alone), so a child background that reaches a rounded container's edge
paints square corners over it. Such a child must carry the matching radius
itself — `rounded_t` on the first, `rounded_b` on the last — or the container
must be a popover whose content is `deferred` (deferred draws bypass ancestor
masks). Applies to the transcript cards, the code-block title strip, and
list-board rows (`settings_group`, the MCP server rows).

## Shapes

Corners are soft but restrained: 6px for navigation and session rows and
compact controls (≤24px icon buttons), 8px for chips, action buttons,
inline inputs, and data-list rows, 12px for grouped surfaces and boards, 16px for
the composer, `full` only for status dots, avatar monograms, the send button,
and the toggle-switch track. Nothing else is a pill.

Borders are 1px at `theme.border`; `border_strong` (ink at ~14% alpha) is reserved for
focus and hover emphasis. Charts and graphs draw with 1.5px strokes; grid lines are 1px
at low-opacity hairline. No drop-shadowed text, no gradients except the one backdrop
fade on the new-task page and the raised-button fill (see Buttons).

### New-task backdrop

The new-task page is the one surface with a background treatment, and it has two forms
under one grammar — ordered dither, the same Bayer pass the photo setting uses:

- **No image configured:** a painted halftone field (`backdrop`) — an 8×8 Bayer screen of
  four dot sizes over a soft density field, densest in a band behind the composer and
  calmer — never empty — toward the window's edges through a floored elliptical
  vignette, so the screen runs edge to edge and its drift is visible to the frame. It is
  drawn in
  `text_3` at 55% (dark) / 62% (light), so it is paper texture, never a second content
  layer, and it works in all twelve palettes without a per-palette asset.
- **The monogram is screened into that field.** Where the app mark sits — between the
  empty-state column and the composer — the same screen takes over its shape: a coverage
  mask sampled from the shipped `app-icon.png` (never redrawn by hand, so the backdrop
  cannot drift from the icon), glyphs holding a quiet density at rest while a soft band
  of light crosses them every twenty seconds, filling each letter with the largest dot in
  turn. The mark paints one step quieter than the grain around it (`MARK_INK`), and a
  layer too small to hold it drops it rather than stretching a wordmark into mush.
- **An image configured:** the dithered photo (`dither`), under the fade below.

Both are the page's floor, not an illustration: nothing on the page depends on them, and
the chat page has neither.

## Components

### Buttons
- **Shape:** 8px radius, 28px tall (chips) or 34px (the sidebar's primary action).
- **Primary:** `bg_raised` + 1px `border`, hover steps to `bg_hover` with a
  `border_strong` edge. One per screen region.
- **Raised:** every filled button (primary, accent, danger, chip) paints its fill
  through `RaisedExt::raised` — a top-lit gradient of the button's own color plus
  the short `button_shadow`. Segmented controls use `raised_flat` (gradient, no
  shadow). Ghost and disabled buttons stay flat; this is the one sanctioned
  exception to the no-gradient / hairline-only rules below.
- **Ghost:** no fill until hover (`bg_hover`); used for every icon action in a header.
- **Disabled:** `overlay` fill with `text_3` content; never opacity-faded color.

### Chips
- **Style:** 28px tall, 8px radius, `bg_raised` + hairline, 12px ink, optional leading
  Small (14px) icon and XSmall (12px) trailing chevron — `ButtonSize::icon_size`
  for the leading glyph, the chip-caret size for the chevron.
- **State:** open/selected = `active` fill + `active_fg` text; hover = `bg_hover`.

### Metric cells
- **Style:** a single bordered board (`bg_raised` + hairline + 12px radius) whose cells
  are divided by 1px hairlines — never a grid of separate floating cards.
- **Content order:** 11px uppercase label → 20px number → 11.5px secondary line
  (comparison or average). Missing data reads "Unavailable", never a fabricated `0`.

### Cards / Containers
- **Corner Style:** 12px.
- **Background:** `bg_composer`/`bg_raised`; nested cards are forbidden.
- **Border:** 1px `border`.
- **Internal Padding:** 12–14px; lists use full-bleed rows with 8px inner padding and a
  hover fill instead.

### Inputs / Fields
- **Style:** composer-style box — `bg_composer`, 1px hairline, 16px radius on the main
  composer, 8px on inline fields.
- **Focus:** the border steps to `border_strong`; the accent is not used for focus fills.
- **Placeholder:** `text_3` — always a real prompt ("Search sessions…"), never a label.
- **Tokens:** a leading `/command` and any `@file` mention paint inline in their token
  colors while typing; the caret, selection, and wrapping are unaffected (paint only).
- **Caret & selection:** a 2px accent caret that holds solid while the field is being
  edited and blinks at the platform cadence (~1s) once idle. The selection wash is the
  accent at 25%; double-click selects the character run, triple-click the line, and
  shift-click extends — matching native text fields.

### Navigation
- Sidebar rows share one left-aligned icon column, the project-mark tile: a 16px glyph
  centered in a slot of `IconSize::Medium` plus `Base08`. Section labels sit outside that
  column. Hover fills `bg_hover`; the active destination is marked by `active` fill with
  `active_fg`, never by accent color alone.
- A running session row replaces its leading dot with a small accent arc turning in
  place. The title stays still. This is the only per-row motion in the sidebar; a settled
  row keeps the dot.
- Page headers: 44px, back affordance first, title in 15px/500, actions right-aligned
  as 28px ghost controls.

### Tables
- Header row: 11px uppercase `text_3` labels, hairline underneath, sticky.
- Rows: 26px, hairline separators, hover fills `bg_hover`, selected fills `active`,
  numeric columns right-aligned in tabular figures, first column left-aligned.
- Clipped cell text always ends in `…`: the character budget is computed from the
  column's width rather than left to the renderer, so no cell is ever cut mid-glyph.
- Row-level actions are revealed on row hover, never as a permanent icon rail.
- Sort indicators are small chevrons in `text_3`; the sorted column's label steps to
  `text_2`.
- **Data tables and plots are drawn with GPUI's own elements.** The usage tables
  are built from `div` in `usage::table` and the timeline from `canvas` in
  `usage::chart`, each reading colors only from `theme::get(cx)` — the same
  surface as the rest of the page. There is no component layer and no second
  palette to synchronise.

**The Bridge Rule.** A table or chart reads every color from `theme::get(cx)`. If
it renders in a color this file does not list, the element is wrong — fix the
element, not the palette.

## Interaction System

Orbit is a native workbench. Visual hierarchy and interaction hierarchy must reinforce
the same model: navigation is quiet, the workspace is primary, and contextual tools
appear only when relevant.

### Interaction Hierarchy

Every interactive element belongs to one of five levels:

1. **Primary** — the main action for the current surface.
2. **Secondary** — supporting actions that remain visible when useful.
3. **Tertiary** — low-emphasis actions exposed through ghost controls or menus.
4. **Contextual** — actions revealed by selection, hover, right-click, or focused content.
5. **Destructive** — actions that can remove or irreversibly change user data.

Do not give two competing actions the same visual weight.

### Focus

Focus is a first-class state, not a stronger hover state.

- Pointer hover uses `bg_hover`.
- Keyboard focus uses `border_strong` or an equivalent non-color-only focus signal.
- Selection uses `active`.
- Focused selection must remain distinguishable from an unfocused selection.
- Focus must never depend on accent color alone.
- After dismissing a popover or modal, restore focus to the control that opened it.
- Opening a contextual panel must not unexpectedly steal focus from the active editor or composer.

### Selection

Selection means "the object currently being operated on"; focus means "the object currently
receiving keyboard input." They must remain visually distinct.

Selected rows use `active`. Hover uses `bg_hover`. A focused selected row adds the focus
treatment without changing its semantic color.

### Command System

The command palette is a first-class navigation surface.

- Default shortcut: `Cmd+K` on macOS, `Ctrl+K` elsewhere.
- Search commands, pages, sessions, files, and supported actions from one surface.
- Results are keyboard navigable.
- Commands expose shortcuts when one exists.
- Escape closes the palette and restores the previous focus target.
- Destructive commands require explicit confirmation.
- Commands must operate on the same underlying action handlers as buttons and menus;
  keyboard and pointer interactions must not create separate behavior paths.
- A chordless command is registered with `command(…)`, which puts it in the palette and
  in no keymap. That is the intended shape for a chip's keyboard path, not a gap.
- Every command draws an icon, and GPUI resolves it through the embedded asset source, so
  a path the source cannot find fails when the row is drawn. `every_command_icon_is_embedded`
  holds the whole registry against the assets that ship — add the missing icon rather than
  softening the reference.

### Context Menus

Context menus expose actions that are useful for the currently focused object.

- Prefer contextual actions over permanent icon rails.
- Menu order follows action importance, not implementation order.
- Destructive actions are visually separated.
- Menus use `menu_bg` / raised surface and `popover_shadow`.
- Right-click and keyboard context-menu invocation must expose the same actions.

## Workbench Layout

### Shell

The canonical Orbit shell is:

**Navigation → Workspace → Context**

- **Navigation**: sidebar, project/session navigation, global destinations.
- **Workspace**: the primary editor, transcript, table, diff, or task surface.
- **Context**: optional right or bottom pane for details, review, activity, metadata, or
  secondary controls.

The workspace owns the visual hierarchy. Navigation and context should not compete with it.

### Sidebar

The sidebar is quiet infrastructure.

- Default width: 248px.
- Supported range: 200–320px.
- Collapse/hide the sidebar before forcing the workspace to become cramped.
- Sidebar sections use whitespace and labels rather than excessive containers.
- Project marks sit on small theme-tinted tiles (the default inherits the accent;
  custom tints and logos remain intact), with a quiet tonal session counter.
  Session titles use primary ink and medium weight, stepping to semibold for the
  selected session; previews use secondary ink and metadata stays muted. Real
  execution states get semantic badge washes, never invented activity. Selection
  combines the existing selected fill with a subtle accent outline; keyboard focus
  has its own full-strength outline, including on the selected row. Resting rows
  stay unboxed, and provider marks keep their individual hover targets.
- A project group header carries a session count only when it is non-zero. A project
  with nothing in it already says so by having no rows under it.
- A session row's title line is its anchor and is always there. The sidebar view
  menu's **Show first message** toggle controls the preview below it (on by default,
  remembered across restarts in both grouped and flat lists). When enabled, it carries
  the whole first message: pi titles a session from that message, so the two often start the
  same way, but the title is capped at 80 characters and the row shows far fewer — the
  message line is the only place the ask reads to its end. Line 3 is the metadata strip —
  age, workspace (flat list only: under a project header the name is already one line up),
  and branch with `↑n`/`↓n` against its upstream. Rows are three lines tall and drop to two
  when previews are hidden or nothing has been sent yet. The branch truncates last, and a divergence count
  appears only when it is non-zero.
- Every line of a session row is a truncating text run inside a flex row, with
  `flex_1 min_w_0 truncate` on the text itself. `truncate()` on a bare block collapses to
  its own ellipsis instead of filling the column.
- A session row's actions live on its right-click context menu, the same gesture every
  other row in the app uses. There is no hover-revealed `…` on a session row: the title
  owns the full line width. The project group header keeps its own `…` (and `+`) because
  a header is a section control, not a row.
- Active navigation uses `selection`, not accent color alone.
- Every session row leads with a list marker in the icon column: a muted dot. While the
  row's status lane is Progress (running, retrying, or compacting) that dot becomes the
  accent spinner, and the trailing badge does not paint a second one. The spinner's
  tooltip names Running, Retrying, or Compacting. Other execution glyphs stay on the
  trailing side of the title — a lock for an approval gate, a chat glyph for a question,
  a check when a result has been read, an eye when it has not, a cross for a failure or a
  dead process, a stop for an aborted run — and Idle / Unknown paint no trailing glyph.
  Only the spinner moves. Attention states (blocked, needs review, failed) add words in
  place of the age, so colour is never the only distinction.
- A session whose turn settled while the user was not reading it keeps an **unread
  mark** on its row — a green eye plus "Needs review" until the session is actually
  shown in a foreground window, then a green check for the read result; a failed
  background turn keeps a red cross with a small amber corner dot. The mark is
  separate from the running, pin, and archive glyphs (it never replaces one), and a
  marked row stays visible under a collapsed project group the way a running one
  does. Selecting a row in a background window is not "shown": the mark survives
  until Orbit is frontmost with that session on screen. Shape and label both carry
  the state, so the marks remain distinguishable without colour.
- Session state may use semantic indicators, but decorative animation is forbidden except
  for the currently running session treatment already defined above.
- Sidebar width and collapsed state should persist per workspace/window when practical.

### Status Row

The status row under the composer is a readout, not a toolbar.

- It carries live state only: where the workspace is, which branch it is on, and how much
  context is left. Anything that restates a control sitting a few pixels above it belongs
  to that control, not here.
- **Ahead/behind counts appear only when they are non-zero.** `↑0 ↓0` is a row of arrows
  that says nothing; a clean branch shows its name alone.
- **Send hints appear only while a run is in flight.** Idle they restate the send button —
  a hint the user already acted on is instruction, not information. Running they carry the
  one thing the button cannot say: which chord steers the live turn and which queues a
  follow-up.
- **The MCP chip appears only when a server needs attention.** A fully connected fleet is
  the steady state, and the steady state earns no pixels. Its label names the counts, so
  colour is never the only signal.
- **The "Work in" chip appears only in a linked worktree.** At the repository's main
  checkout the location is "Local" — the default — so the chip stays away. In a worktree it
  names a non-default location and is the way back. See `the_work_in_chip_is_absent_at_the_main_checkout`.
- Workspace and branch chips yield before the row can crowd; the context indicator holds
  the right edge.

### Context Panes

Context panes are contextual, not permanent dashboard columns.

- Open when the current task benefits from additional information.
- Preserve the workspace's primary reading/editing width.
- Allow resizing.
- Remember size during the current workspace lifecycle.
- Close with Escape where appropriate.
- Do not duplicate information already visible in the workspace.

### Resizable Splits

Resizable panels use a small, low-contrast hit target around a 1px divider.

- Divider is visually quiet at rest.
- Hover increases contrast.
- Active drag uses the focus/interaction treatment.
- Do not animate layout during manual resizing.
- Persist useful split positions where doing so does not create surprising layouts.

## Desktop Interaction Model

Orbit should behave like a native desktop application rather than a responsive website.

### Keyboard-first Behavior

Every primary workflow must be possible without a mouse.

Minimum expectations:

- Command palette.
- Session navigation.
- Project/file navigation.
- Search.
- Focus movement between major panes.
- Open/close contextual panels.
- Submit/abort/steer agent runs.
- File operations.
- Diff navigation.
- Menu dismissal with Escape.
- Standard text editing shortcuts.

Every control on the composer row is a `div` with a mouse handler, not a tab stop, so its
only routes are its chord and the command palette. A chip whose command has neither is a
setting a keyboard-only user cannot change at all — `composer_controls_are_reachable_without_a_pointer`
enforces this for the agent controls (model, thinking, workflow mode, access mode).
When a chord is not available, a palette-only command is the whole fix: `command()`
registers no keymap row, so nothing has to be invented to give a chip a keyboard path.

Do not invent custom shortcuts where standard macOS or Windows behavior already exists.

### Pointer Behavior

Pointer interaction should reveal information progressively.

- Hover reveals secondary actions.
- Selected objects retain their state after the pointer leaves.
- Tooltips explain unfamiliar icon-only actions.
- Never require hover to discover a destructive action.
- Avoid permanent action rails when row-level actions can remain contextual.

### Native Text Behavior

Text fields and editors should follow platform expectations:

- Standard selection behavior.
- Standard copy/paste/cut.
- Shift-based range extension.
- Double-click word selection.
- Triple-click line selection where supported.
- Platform-standard modifier keys.
- Correct focus and caret behavior.

## Motion System

Motion communicates state; it does not decorate the interface.

### Timing

- **Instant:** 0–80ms — focus, simple visual feedback.
- **Interaction:** 120–160ms — hover, selection, menu appearance.
- **Layout:** 160–220ms — panel open/close, disclosure, contextual transitions.
- **Streaming:** content updates are driven by incoming state and must not introduce
  unnecessary layout animation.

### Motion Rules

- **One sanctioned loop:** the new-task backdrop's dither field, whose screen drifts so
  dots cross their Bayer thresholds a few at a time (~2% of the cells a second), and whose
  light crosses the monogram on a twenty-second pass. It is the page's texture rather
  than an event, it is drawn behind everything, it never moves a glyph or a box, and
  Reduce Motion freezes it on the frame it was showing. Every other loop in the product
  remains the state it reports — the running-session spinner, a streaming
  transcript.
- No decorative looping animation beyond that one field.
- No parallax.
- No spring-heavy marketing motion.
- Do not animate large areas when a small state transition is sufficient.
- Do not animate text position during streaming.
- Respect reduced-motion preferences.
- Loading animation must communicate actual work.
- A transition should be interruptible by the user's next action.

## Agent Interaction States

Agent activity is a core product state and must be visually legible without relying on color.

### State Model

The UI should distinguish:

- **Idle** — no active run.
- **Thinking** — model is processing.
- **Streaming** — response content is arriving.
- **Tool running** — a tool call is executing.
- **Awaiting approval** — user action is required.
- **Awaiting input** — the agent has asked a question.
- **Completed** — run finished successfully.
- **Interrupted** — user stopped the run.
- **Failed** — run ended with an error.

Each state must have at least one non-color signal such as iconography, text, motion,
layout, or control availability.

### Streaming

Streaming should feel continuous without causing the interface to jump.

- Coalesce frequent updates.
- Preserve scroll position unless the user is already following the bottom.
- Never steal scroll position from a user who has manually scrolled upward.
- Keep the composer stable while output streams.
- Tool activity should update in place rather than repeatedly creating new cards.

### Tool Activity

Tool calls are operational information, not decorative chat bubbles.

- Group related activity when appropriate.
- Show tool name, meaningful status, and relevant output.
- Collapse verbose output by default.
- Make failure states immediately discoverable.
- Allow expansion without leaving the current session.
- Preserve a compact representation in long transcripts.
- An expanded command's input and output share **one recessed code plane**
  (`code_bg`, the same treatment a markdown code block takes), divided by a
  hairline. Sections read top-to-bottom — command, then output — the way a
  shell transcript does; they are not stacked cards, and each carries its
  label and copy control on one shared axis.

### Approval

Approval requests are high-priority contextual states.

- Clearly state what requires approval.
- Provide the available actions explicitly.
- Do not hide the approval action inside a generic menu.
- Keep the underlying session context visible.
- Restore focus to the session after the decision.

## Transcript and Conversation UX

The transcript is one workspace surface, not the definition of the application.

### Message Hierarchy

Separate:

- User intent.
- Agent response.
- Tool activity.
- System/session state.
- Approval/input requests.

Avoid making every item look like a chat card.

### Long Sessions

Long transcripts must remain scanable.

- Virtualize long lists.
- Preserve stable message anchors.
- Use compact metadata.
- Collapse verbose tool output.
- Provide in-transcript find.
- Do not repeatedly repaint unaffected content.
- Keep timestamps and secondary metadata visually subordinate.

### Composer

The composer is a primary work surface.

- Use the existing 16px radius and composer surface.
- Keep the input visually distinct from the transcript without making it look like a
  floating SaaS widget.
- Commands and file mentions remain content tokens.
- Primary submit/stop controls remain discoverable.
- Model, thinking effort, access mode, and workflow mode should be available without
  turning the composer into a control dashboard. Four chips is the ceiling at rest, and
  each one carries a rule for when it is not on the row at all:
  - **Access mode** shows its name only when it is *not* `AccessMode::default()` (Full
    access). At the default the chip keeps the glyph alone and names the mode on hover:
    the label is the warning, and the default is not a warning. The rule reads the mode
    and never the open picker, so opening a picker cannot resize the row.
  - **Thinking effort** is absent unless the active model reports a ladder with a choice
    in it. `can_choose_thinking` (`available_thinking_levels.len() > 1`) is the single
    predicate behind the chip, the ⌘T shortcut, and the palette entry, so the three can
    never disagree about whether the picker has options.
  - **Workflow mode** and **model** stay on the row in every state; both are the live
    state of the run.
  - **Steer** appears only while a run is in flight with something to send.
- Advanced controls belong behind contextual disclosure when they are not needed. A
  control that disappears keeps a keyboard or palette path — add that path before hiding
  the control, not after.
- Attachments sit in one tray above the input, one chip per item (image, file, or
  collapsed paste) with its own always-visible remove button — a chip large enough to
  read a file name is large enough to delete by accident. The tray names its count and
  offers one **Clear** action only once it holds more than one chip; a single chip is its
  own explanation. Every chip leads with the same 20px slot — the image thumbnail, or the
  file type's devicons mark — so the three kinds line up and a file never reads as a bare or
  undersized mark. The mark is drawn bare: no tinted square is painted behind it. The chip
  is already the highlighted surface, and a second rounded square behind a glyph whose art
  is itself a box reads as an avatar monogram rather than a file icon. Glyph artwork also
  sits off-centre inside its font cell, so the mark is nudged by its *ink* (the text
  system's typographic bounds) rather than centred by its line box. When no Nerd Font or no
  glyph is available the slot carries the type's short label (`MD`, `PDF`, `ZIP`, …) on a
  tinted square instead, stepped down for longer labels. Chip text sits in one line box at
  `line_height(1.)`, the same box every button uses, and the chip's insets are symmetric, so
  the mark and the path share one centreline with balanced edges. Chips are buttons by role (button radius, hairline, elevated surface),
  never pills, and a chip's hover describes the item while its remove button names the
  removal.

## Explorer and File UX

### Explorer

The file tree is a navigation instrument.

- Prefer indentation and whitespace over nested cards.
- Selected files use `active`.
- Git status uses semantic indicators plus text/icon where necessary.
- Hidden files remain controlled by an explicit setting.
- Directory expansion should be keyboard accessible.
- Quick-open should complement, not replace, the tree.

### File Editor

The editor is a primary workspace.

- Code uses the mono token family or user-selected code font.
- Tabs remain compact.
- Dirty state is visible without overpowering the filename.
- Save/conflict states are explicit.
- Binary, oversized, and non-UTF-8 states must be honest and actionable.
- Editor chrome should remain quieter than the code itself.

### Diff

Diffs prioritize comprehension.

- Added/removed content is differentiated by semantic treatment and non-color cues.
- File-level metadata remains compact.
- Actions are contextual.
- Line numbers and code remain the strongest visual anchors.
- Do not wrap every hunk in a card.

## Git and Review UX

Git surfaces should feel like workbench tools rather than dashboards.

- Branch, status, changed-file count, and review state use compact metadata.
- Changed files form a navigable list.

## Data Visualization

Charts are information surfaces, not decoration.

- Use one accent ramp for a single series.
- Multiple series use neutral differentiation or semantic colors only when the data
  requires categorical distinction.
- Never introduce arbitrary colors merely to make a chart visually richer.
- Grid lines remain subordinate.
- Tooltips provide exact values.
- Axes and units must be explicit.
- Missing data is represented as missing, never zero-filled without a documented reason.
- Hovering a point may reveal detail but must not permanently alter layout.

## Empty, Loading, and Error States

### Empty

An empty state explains:

1. What is empty.
2. Why it may be empty.
3. What the user can do next.

Avoid decorative illustrations in core workbench surfaces.

### Loading

Loading states represent actual asynchronous work.

- Prefer skeletons only where the final structure is known.
- Prefer progress/status text for agent and process work.
- Do not show indefinite spinners for operations whose state can be described.

### Error

Errors must be actionable.

- State what failed.
- Preserve relevant context.
- Explain the next available action.
- Avoid generic "Something went wrong" as the only message.
- Never fabricate recovery state.
- Distinguish connection/process errors from user-action errors.

## Accessibility

Accessibility is part of the component contract.

- Every interactive element must have an accessible name.
- Focus must remain visible.
- Do not encode meaning with color alone.
- Maintain sufficient contrast for text and controls.
- Hit targets must remain usable at compact density.
- Keyboard navigation must reach all primary functionality.
- Tooltips cannot be the only way to access essential information.
- Respect reduced motion.
- Dynamic agent state changes should be announced appropriately without flooding the
  accessibility tree.

## Component Contracts

Every reusable GPUI component should define:

```text
Component
├── anatomy
├── variants
├── states
├── keyboard behavior
├── pointer behavior
├── focus behavior
├── accessibility semantics
├── motion
└── data contract
```

A component is not considered complete when it only has a visual default.

### State Matrix

At minimum, interactive components should account for:

- default
- hover
- focus
- active/pressed
- selected
- disabled
- loading
- error
- destructive
- keyboard navigation

Only states that make semantic sense for a component should be implemented.

## Card Budget

Cards are reserved for conceptually singular or elevated objects.

Use cards for:

- composer
- metric board
- important grouped information
- floating/contextual surfaces

Prefer hairlines, whitespace, indentation, and hover states for:

- navigation
- transcripts
- tool activity
- file trees
- dense tables
- lists
- settings rows

Never build:

```text
card → card → row → card → button
```

If hierarchy can be communicated through spacing and typography, do not add another container.

## Design Tokens and Theme Architecture

All visual values must flow through the theme system.

- Never hardcode colors in components.
- Never hardcode semantic state colors where a theme role exists.
- Add a semantic role when a new visual meaning is required.
- Keep palette-specific values inside `Palette` / `Theme`.
- Components consume semantic roles rather than palette implementation details.
- User-selected fonts remain part of the supported theme/configuration system.
- New components must work across dark and light palettes before being considered complete.

### Token Naming

Prefer semantic names:

```text
background
surface
surface_secondary
surface_elevated
surface_hover
surface_active
border
border_subtle
text_primary
text_secondary
text_muted
text_disabled
accent
accent_hover
accent_pressed
accent_fg
accent_text
selection
selection_fg
focus_ring
success
warning
error
error_hover
info
```

Specialized roles (`code_bg`, `syn_*`, `overlay`, `border_strong`, `toggle_knob`)
exist alongside the vocabulary; they are read through the same `Theme`.

Avoid component-specific color names such as:

```text
blue_button
dark_card
orange_row
```

Semantic tokens allow the same component grammar to survive palette changes.

## Quality Bar

A new Orbit surface is ready when:

- Its hierarchy is understandable within a few seconds.
- The primary action is obvious without being visually loud.
- Hover, focus, selection, disabled, loading, and error states are defined.
- Keyboard interaction is supported.
- The surface works in both dark and light themes.
- No unnecessary cards, borders, gradients, or shadows were introduced.
- Content remains readable at Orbit's compact density.
- Long-running or streaming states do not cause layout instability.
- Color is not the sole carrier of meaning.
- All colors and dimensions come from the design system.
- The surface feels native to the existing workbench rather than like a separate mini-product.

## Design Non-Goals

Orbit should not become:

- a web dashboard translated into GPUI;
- a ChatGPT clone;
- a glassmorphism interface;
- a neon AI interface;
- a card-heavy SaaS admin panel;
- a permanently animated interface;
- an IDE clone with unnecessary chrome;
- a collection of disconnected page-specific design systems.

The goal is not maximum visual novelty.

The goal is a coherent native workbench whose interaction quality, information density,
performance, and visual restraint make long agent sessions feel natural.

## Do's and Don'ts

### Do:
- **Do** read every color, size, and radius from `theme::get(cx)`; add a role to
  `Palette` when a new semantic need appears so all twelve palettes stay legible.
- **Do** use hairlines and whitespace to separate sections; reserve rounded bordered
  surfaces for objects that are conceptually singular (composer, metric board, popover).
- **Do** keep controls at 28px (compact) / 34px (primary) so a 900px-tall window shows
  15+ table rows.
- **Do** mark unavailable data in words ("Cost unavailable"): zero and unknown are
  different facts.
- **Do** pair color with a non-color signal (↑/↓, icon, label) for any state.

### Don't:
- **Don't** introduce a second accent hue; categorical series use one accent ramp
  (100% → 62% → 40% → 22% wash) plus neutral inks.
- **Don't** wrap every row in a card, nest a card inside a card, or use a card where a
  hairline-separated section reads better.
- **Don't** use display fonts, gradients, glass, glow, or emoji in the chrome.
- **Don't** animate decoration; motion is 120–200ms and only confirms a state change
  (hover, expand, selection, chart re-scale).
- **Don't** show a metric the underlying data cannot support — no invented latency,
  cost, or retry counts.
- **Don't** ship a chip that appears in every state "just in case". Give it a rule for
  when it is absent, and make that rule read the state the chip describes rather than a
  neighbouring control's open state.
- **Don't** give a control a permanent row for its own default. The access chip drops its
  label at Full access, the "Work in" chip is absent at the main checkout, and the MCP
  chip is absent while every server is connected — the default needs no announcement, and
  the row it frees is paid back on every frame.
