//! Zed's design tokens, ported onto Orbit's [`Theme`].
//!
//! A one-to-one port of the sizing vocabulary in Zed's `ui` crate: the
//! `styles/{units,spacing,typography,elevation,animation}.rs` modules plus
//! the metrics its `Icon`, `Button`, `ListItem`, `List`, `Popover`,
//! `ContextMenu`, `Modal`, `Tooltip`, `InputField`, and `Scrollbar`
//! components are built from (zed-industries/zed `main`, read 2026-09-25).
//! Names and numbers follow Zed's source so any value can be checked against
//! it line for line. Colors stay Orbit's semantic palette: Zed's token set is
//! sizes, spacing, elevation, and motion only.
//!
//! # Scaling
//!
//! Zed authors sizes in rems, where one rem is the user's UI font size
//! (16px by default). Orbit authors its chrome against a 14px UI font
//! ([`DEFAULT_UI_FONT_SIZE`](super::DEFAULT_UI_FONT_SIZE)), so a token
//! resolves as `zed_px × ui_font_size / DEFAULT_UI_FONT_SIZE`, the same rule
//! as [`Theme::ui_px`]. At Orbit's default settings every token is exactly
//! Zed's default pixel value, and it grows and shrinks with the UI font size
//! the way a Zed rem does. `theme.ui_px(v)` is Zed's `rems_from_px(v)`;
//! [`Theme::rems`] is Zed's `rems(v)`. Values Zed pins in `px(…)` (hairlines,
//! the context menu's 200px minimum width, scrollbar metrics) stay fixed.
//!
//! # Density
//!
//! Zed has three UI densities. Orbit's Spacing Density setting is a
//! percentage, so the three are anchored at 80 % (Compact), 100 % (Default),
//! and 120 % (Comfortable): at those settings [`DynamicSpacing`] returns
//! Zed's values exactly, and between anchors it interpolates linearly.
//!
//! Resolve a token through the theme — `DynamicSpacing::Base08.px(&theme)`,
//! `TextSize::Small.px(&theme)`, `div().elevation_2(&theme)`.

// This is the whole Zed vocabulary; surfaces adopt it one at a time, so a
// token no surface reads yet is expected rather than dead.
#![allow(dead_code)]

use std::time::Duration;

use gpui::{
    div, hsla, linear_color_stop, linear_gradient, point, px, relative, Background, BoxShadow,
    DefiniteLength, Div, FontWeight, Hsla, Pixels, Styled,
};

use super::{Chrome, Theme, ThemeMode};

// ── Units (`ui/src/styles/units.rs`) ────────────────────────────────────

/// Zed's rem, in px, at the default UI font size.
pub const BASE_REM_PX: f32 = 16.;

impl Theme {
    /// Zed's `rems(value)`: `value` rems of [`BASE_REM_PX`], tracking the UI
    /// font size setting like every other token.
    pub fn rems(&self, value: f32) -> Pixels {
        self.ui_px(value * BASE_REM_PX)
    }
}

// ── Corner radius + borders (`gpui_macros/src/styles.rs`) ───────────────

/// GPUI's `rounded_*` scale. Every step but `None` and `Full` is in rems.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Radius {
    /// 0px.
    None,
    /// 2px (0.125rem).
    XSmall,
    /// 4px (0.25rem) — buttons, list items, menu entries.
    Small,
    /// 6px (0.375rem) — input fields.
    Medium,
    /// 8px (0.5rem) — every elevated surface.
    Large,
    /// 12px (0.75rem).
    XLarge,
    /// 16px (1rem).
    XXLarge,
    /// 24px (1.5rem).
    XXXLarge,
    /// 9999px — pills and discs.
    Full,
}

impl Radius {
    pub fn px(self, theme: &Theme) -> Pixels {
        // Restrained Operational Minimalism uses a tighter, fixed radius ramp:
        // 6px buttons/inputs, 8px panels, 10px dialogs. Classic keeps the
        // existing rem-based Zed scale.
        if theme.chrome == Chrome::Flat {
            return match self {
                Self::None => px(0.),
                Self::XSmall => px(2.),
                Self::Small => px(4.),
                Self::Medium => px(5.),
                Self::Large => px(6.),
                Self::XLarge => px(8.),
                Self::XXLarge => px(10.),
                Self::XXXLarge => px(12.),
                Self::Full => px(9999.),
            };
        }
        match self {
            Self::None => px(0.),
            Self::XSmall => theme.rems(0.125),
            Self::Small => theme.rems(0.25),
            Self::Medium => theme.rems(0.375),
            Self::Large => theme.rems(0.5),
            Self::XLarge => theme.rems(0.75),
            Self::XXLarge => theme.rems(1.),
            Self::XXXLarge => theme.rems(1.5),
            Self::Full => px(9999.),
        }
    }
}

/// GPUI's `border_1()`: a 1px hairline that never scales.
pub const BORDER_WIDTH: Pixels = px(1.);

// ── Density + dynamic spacing (`ui/src/styles/spacing.rs`) ──────────────

/// Zed's UI density.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiDensity {
    Compact,
    #[default]
    Default,
    Comfortable,
}

impl UiDensity {
    /// The Spacing Density percentage this density is anchored to.
    pub const fn percent(self) -> u32 {
        match self {
            Self::Compact => 80,
            Self::Default => 100,
            Self::Comfortable => 120,
        }
    }

    /// The density nearest a Spacing Density percentage.
    pub fn nearest(percent: u32) -> Self {
        if percent < 90 {
            Self::Compact
        } else if percent > 110 {
            Self::Comfortable
        } else {
            Self::Default
        }
    }

    /// The active density — Zed's `ui_density(cx)`. For UI that has to branch
    /// on density; never compute a spacing from it, use [`DynamicSpacing`].
    pub fn of(theme: &Theme) -> Self {
        Self::nearest(theme.ui.spacing_density)
    }
}

/// Zed's dynamic spacing scale. The number after `Base` is the pixel value
/// at the default UI font size and density.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DynamicSpacing {
    Base00,
    Base01,
    Base02,
    Base03,
    Base04,
    Base06,
    Base08,
    Base12,
    Base16,
    Base20,
    Base24,
    Base32,
    Base40,
    Base48,
}

impl DynamicSpacing {
    pub const ALL: [Self; 14] = [
        Self::Base00,
        Self::Base01,
        Self::Base02,
        Self::Base03,
        Self::Base04,
        Self::Base06,
        Self::Base08,
        Self::Base12,
        Self::Base16,
        Self::Base20,
        Self::Base24,
        Self::Base32,
        Self::Base40,
        Self::Base48,
    ];

    /// `(compact, default, comfortable)` px @16px/rem — the table Zed feeds
    /// `derive_dynamic_spacing!`. Base24 and up use its `(n - 4, n, n + 4)`
    /// formula.
    pub const fn values(self) -> (f32, f32, f32) {
        match self {
            Self::Base00 => (0., 0., 0.),
            Self::Base01 => (1., 1., 2.),
            Self::Base02 => (1., 2., 4.),
            Self::Base03 => (2., 3., 4.),
            Self::Base04 => (2., 4., 6.),
            Self::Base06 => (3., 6., 8.),
            Self::Base08 => (4., 8., 10.),
            Self::Base12 => (10., 12., 14.),
            Self::Base16 => (14., 16., 18.),
            Self::Base20 => (18., 20., 22.),
            Self::Base24 => (20., 24., 28.),
            Self::Base32 => (28., 32., 36.),
            Self::Base40 => (36., 40., 44.),
            Self::Base48 => (44., 48., 52.),
        }
    }

    /// Unscaled px at one of Zed's densities.
    pub const fn at(self, density: UiDensity) -> f32 {
        let (compact, default, comfortable) = self.values();
        match density {
            UiDensity::Compact => compact,
            UiDensity::Default => default,
            UiDensity::Comfortable => comfortable,
        }
    }

    /// Unscaled px at a Spacing Density percentage: Zed's value at each
    /// anchor, linear between anchors, and held past the outer two.
    pub fn at_percent(self, percent: u32) -> f32 {
        let (compact, default, comfortable) = self.values();
        let t = ((percent as f32 - 100.) / 20.).clamp(-1., 1.);
        if t < 0. {
            default + (default - compact) * t
        } else {
            default + (comfortable - default) * t
        }
    }

    /// The resolved spacing: density first, then the UI font scale — Zed's
    /// `DynamicSpacing::px(cx)`.
    pub fn px(self, theme: &Theme) -> Pixels {
        theme.ui_px(self.at_percent(theme.ui.spacing_density))
    }
}

// ── Typography (`ui/src/styles/typography.rs`, `theme/src/buffer_line_height.rs`)

/// Semantic UI text sizes. The four reading steps are Cursor's
/// `--cursor-font-size-*` tokens, authored at the 14px UI font setting.
/// `Title` sits above that ramp for page and dialog headlines.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum TextSize {
    /// 13px / 18px — `--cursor-font-size-base`, regular UI text.
    #[default]
    Default,
    /// 14px / 22px — `--cursor-font-size-lg`.
    Large,
    /// 16px / 22px — page and dialog titles.
    Title,
    /// 12px / 16px — `--cursor-font-size-sm`.
    Small,
    /// 11px / 14px — `--cursor-font-size-xs`.
    XSmall,
    /// The UI font size setting itself (Orbit's default is 14px).
    Ui,
    /// The Editor font size setting.
    Editor,
}

impl TextSize {
    pub fn px(self, theme: &Theme) -> Pixels {
        match self {
            Self::Title => theme.ui_px(16.),
            Self::Large => theme.ui_px(14.),
            Self::Default => theme.ui_px(13.),
            Self::Small => theme.ui_px(12.),
            Self::XSmall => theme.ui_px(11.),
            Self::Ui => px(theme.ui.ui_font_size),
            Self::Editor => px(theme.ui.editor_font_size),
        }
    }

    /// The line height that belongs to this step.
    pub fn line_height(self, theme: &Theme) -> Pixels {
        match self {
            Self::Title | Self::Large => theme.ui_px(22.),
            Self::Default => theme.ui_px(18.),
            Self::Small => theme.ui_px(16.),
            Self::XSmall => theme.ui_px(14.),
            // lg line (22) against the 14px UI setting, and the code line
            // (20) against the 13px editor setting.
            Self::Ui => px(theme.ui.ui_font_size * (22. / 14.)),
            Self::Editor => px(theme.ui.editor_font_size * (20. / 13.)),
        }
    }
}

/// Headline sizes on a Major Second scale — Zed's `HeadlineSize`.
/// Dialog titles paint [`TextSize::Title`] through [`modal::HEADLINE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeadlineSize {
    /// ~14px.
    XSmall,
    /// 16px.
    Small,
    /// ~18px.
    #[default]
    Medium,
    /// ~20px.
    Large,
    /// ~23px.
    XLarge,
}

impl HeadlineSize {
    pub const fn rems(self) -> f32 {
        match self {
            Self::XSmall => 0.88,
            Self::Small => 1.0,
            Self::Medium => 1.125,
            Self::Large => 1.27,
            Self::XLarge => 1.43,
        }
    }

    pub fn px(self, theme: &Theme) -> Pixels {
        theme.rems(self.rems())
    }

    /// Zed gives every headline `rems(1.6)` — an absolute 25.6px at the
    /// default size, not a 1.6× multiplier.
    pub fn line_height(self, theme: &Theme) -> Pixels {
        theme.rems(1.6)
    }
}

/// Line-height multipliers — Zed's `BufferLineHeight`. Context menus force
/// `Comfortable` whatever the surrounding text style says.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum BufferLineHeight {
    /// 1.618× — the golden ratio, GPUI's own default.
    #[default]
    Comfortable,
    /// 1.3×.
    Standard,
    Custom(f32),
}

impl BufferLineHeight {
    pub const fn value(self) -> f32 {
        match self {
            Self::Comfortable => 1.618,
            Self::Standard => 1.3,
            Self::Custom(value) => value,
        }
    }

    /// The multiplier as a relative length, for `.line_height(…)`.
    pub fn relative(self) -> DefiniteLength {
        relative(self.value())
    }

    /// The laid-out line height at `font_size`. GPUI rounds line heights to
    /// whole pixels, so this is the height a line of text actually occupies.
    pub fn resolve(self, font_size: Pixels) -> Pixels {
        (font_size * self.value()).round()
    }
}

// ── Icons (`ui/src/components/icon.rs`) ─────────────────────────────────

/// Zed's `IconSize`. There is no `Large`: the scale jumps from Medium (16px)
/// to XLarge (48px).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum IconSize {
    /// 10px.
    Indicator,
    /// 12px.
    XSmall,
    /// 14px — context menu entries.
    Small,
    /// 16px.
    #[default]
    Medium,
    /// 48px.
    XLarge,
    /// A size in rems. Zed pads a custom size by the size itself (a TODO in
    /// its source); here a custom size has no padding.
    Custom(f32),
}

impl IconSize {
    pub fn px(self, theme: &Theme) -> Pixels {
        match self {
            Self::Indicator => theme.ui_px(10.),
            Self::XSmall => theme.ui_px(12.),
            Self::Small => theme.ui_px(14.),
            Self::Medium => theme.ui_px(16.),
            Self::XLarge => theme.ui_px(48.),
            Self::Custom(rems) => theme.rems(rems),
        }
    }

    /// Padding on each side of the icon inside its square hit target.
    pub fn padding(self, theme: &Theme) -> Pixels {
        match self {
            Self::Indicator | Self::Custom(_) => DynamicSpacing::Base00.px(theme),
            _ => DynamicSpacing::Base02.px(theme),
        }
    }

    /// The side of the square hit target (icon + padding) — an `IconButton`'s
    /// size when its shape is square.
    pub fn square(self, theme: &Theme) -> Pixels {
        self.px(theme) + self.padding(theme) * 2.
    }
}

// ── Buttons (`ui/src/components/button/button_like.rs`) ────────────────

/// Button heights — Zed's `ButtonSize`. Also sizes non-button rows that must
/// line up with buttons (`Default` matches a dense list row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonSize {
    /// 32px.
    Large,
    /// 28px.
    Medium,
    /// 22px.
    #[default]
    Default,
    /// 18px.
    Compact,
    /// 16px.
    None,
}

impl ButtonSize {
    pub fn height(self, theme: &Theme) -> Pixels {
        match self {
            Self::Large => theme.ui_px(32.),
            Self::Medium => theme.ui_px(28.),
            Self::Default => theme.ui_px(22.),
            Self::Compact => theme.ui_px(18.),
            Self::None => theme.ui_px(16.),
        }
    }

    pub fn padding_x(self, theme: &Theme) -> Pixels {
        match self {
            Self::Large | Self::Medium => DynamicSpacing::Base12.px(theme),
            Self::Default | Self::Compact => DynamicSpacing::Base08.px(theme),
            // Zed's `px_px()`: one unscaled pixel.
            Self::None => px(1.),
        }
    }

    /// The [`IconSize`] an icon inside a button frame draws at — the one
    /// mapping every icon in a `button_frame` / `icon_button_frame` resolves
    /// through, so icon buttons, labeled buttons, and chips share one scale
    /// instead of each surface picking its own glyph size.
    ///
    /// The icon grows with the frame: `None` 16px → Indicator 10px, `Compact`
    /// 18px → XSmall 12px, `Default` 22px and `Medium` 28px → Small 14px, and
    /// `Large` 32px → Medium 16px. A chevron or other disclosure glyph inside
    /// a button is not its icon: those take `IconSize::XSmall` (see the fold
    /// rows), and dense tree rows keep `IconSize::Indicator`.
    pub fn icon_size(self) -> IconSize {
        match self {
            Self::None => IconSize::Indicator,
            Self::Compact => IconSize::XSmall,
            Self::Default | Self::Medium => IconSize::Small,
            Self::Large => IconSize::Medium,
        }
    }
}

/// Metrics every [`ButtonSize`] shares.
pub mod button {
    use super::*;

    /// Between a button's icon and its label.
    pub fn gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base12.px(theme)
    }

    /// Between a button's label and its keybinding.
    pub fn keybinding_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base06.px(theme)
    }

    /// Per corner for a full-size button. Compact frames take
    /// [`Radius::Medium`] instead — see [`radius`].
    pub const RADIUS: Radius = Radius::Large;

    /// Per corner by frame size: compact controls read tighter than the
    /// normal button scale, whose corners match every other control's.
    pub fn radius(size: ButtonSize) -> Radius {
        match size {
            ButtonSize::Compact | ButtonSize::None => Radius::Medium,
            _ => Radius::Large,
        }
    }

    /// A button label's size. Zed's `Button` defaults to a Default label and
    /// its compact buttons pass `LabelSize::Small`; Orbit encodes that
    /// convention by size so a label always fits its button.
    pub fn label_size(size: ButtonSize) -> TextSize {
        match size {
            ButtonSize::Large | ButtonSize::Medium => TextSize::Default,
            ButtonSize::Default | ButtonSize::Compact | ButtonSize::None => TextSize::Small,
        }
    }
}

// ── Composer chips ─────────────────────────────────────────────────────

/// Composer chips (access / workflow / model / thinking / MCP): Cursor's
/// footer pills. The frame stays dense — the breathing room is horizontal
/// (8px padding, 12px gaps), not vertical: 22px tall, Large corners, 12px label.
pub mod chip {
    use super::*;

    pub fn height(theme: &Theme) -> Pixels {
        theme.ui_px(22.)
    }

    pub fn padding_x(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    pub fn gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base12.px(theme)
    }

    pub const RADIUS: Radius = Radius::Large;
    pub const LABEL: TextSize = TextSize::Small;
    pub const ICON: IconSize = IconSize::Small;
    pub const CARET: IconSize = IconSize::XSmall;

    /// The read-only lock beside a mode label.
    pub const LOCK: IconSize = IconSize::XSmall;

    /// Inside the label+lock group, tighter than the chip's own gap.
    pub fn label_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }
}

// ── Lists (`ui/src/components/list/{list,list_item,list_separator}.rs`) ──

/// Vertical padding a list row adds around its content — Zed's
/// `ListItemSpacing`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListItemSpacing {
    /// No extra padding.
    #[default]
    Dense,
    /// −1px each side (Zed's `py_neg_px`, unscaled).
    ExtraDense,
    /// 4px each side (`py_1`).
    Sparse,
}

impl ListItemSpacing {
    pub fn padding_y(self, theme: &Theme) -> Pixels {
        match self {
            Self::Dense => px(0.),
            Self::ExtraDense => px(-1.),
            Self::Sparse => theme.rems(0.25),
        }
    }

    /// A row's height: Zed's list item has no fixed height; it is one line
    /// of its label plus this spacing above and below.
    pub fn row_height(self, line_height: Pixels, theme: &Theme) -> Pixels {
        line_height + self.padding_y(theme) * 2.
    }
}

/// `ListItem` metrics.
pub mod list_item {
    use super::*;

    /// Inner horizontal padding.
    pub fn padding_x(theme: &Theme) -> Pixels {
        DynamicSpacing::Base06.px(theme)
    }

    /// Outer horizontal inset of an `.inset(true)` item (every menu entry).
    pub fn inset(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    /// Indent per nesting level; fixed px in Zed.
    pub const INDENT_STEP: Pixels = px(12.);

    /// Between the disclosure/start slot and the content (`gap_1`).
    pub fn slot_gap(theme: &Theme) -> Pixels {
        theme.rems(0.25)
    }

    /// Inside the content slot.
    pub fn content_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base12.px(theme)
    }

    /// `.rounded()` / `.outlined()` / inset items — the same corner as a
    /// sidebar destination.
    pub const RADIUS: Radius = Radius::Medium;
}

/// Cards, panels, and other meaningful rounded content groups. One radius for
/// every card-like surface keeps nested boards from stepping through unrelated
/// corner values; list rows and badges have their own roles below.
pub mod panel {
    use super::*;

    /// Standard panel/card corner. Operational resolves this to 8px;
    /// Classic keeps the existing 12px card corner.
    pub const RADIUS: Radius = Radius::XLarge;
}

/// `List` and `ListSeparator` metrics.
pub mod list {
    use super::*;

    /// Above the first and below the last row.
    pub fn padding_y(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    /// Above and below a 1px separator.
    pub fn separator_margin_y(theme: &Theme) -> Pixels {
        DynamicSpacing::Base06.px(theme)
    }

    /// A `ListSubHeader`'s label row (`h_5`).
    pub fn sub_header_height(theme: &Theme) -> Pixels {
        theme.rems(1.25)
    }

    /// A `ListSubHeader`'s outer horizontal padding.
    pub fn sub_header_padding_x(theme: &Theme) -> Pixels {
        DynamicSpacing::Base02.px(theme)
    }

    /// An inset `ListSubHeader`'s inner horizontal padding (`px_2`).
    pub fn sub_header_inset_x(theme: &Theme) -> Pixels {
        theme.rems(0.5)
    }

    /// Below a `ListSubHeader`.
    pub fn sub_header_padding_bottom(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    /// A `ListSubHeader`'s label: Small and muted.
    pub const SUB_HEADER_TEXT: TextSize = TextSize::Small;
}

// ── Pickers (`picker/src/{picker,render}.rs`) ───────────────────────────────

/// `Picker` metrics: a search row over a list of inset, `Sparse` list items.
pub mod picker {
    use super::*;

    /// Zed pickers draw the modal elevation even as popovers.
    pub const ELEVATION: ElevationIndex = ElevationIndex::ModalSurface;

    /// `DEFAULT_MODAL_WIDTH`: 34rem.
    pub fn default_width(theme: &Theme) -> Pixels {
        theme.rems(34.)
    }

    /// `DEFAULT_MODAL_MAX_HEIGHT`: 24rem.
    pub fn default_max_height(theme: &Theme) -> Pixels {
        theme.rems(24.)
    }

    /// The search row (`h_9`), with a hairline between it and the list.
    pub fn search_height(theme: &Theme) -> Pixels {
        theme.rems(2.25)
    }

    /// The search row's horizontal padding (`px_2p5`).
    pub fn search_padding_x(theme: &Theme) -> Pixels {
        theme.rems(0.625)
    }

    /// Above the first and below the last row.
    pub fn list_padding_y(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    /// Row spacing: pickers use `Sparse` list items.
    pub const ROW_SPACING: ListItemSpacing = ListItemSpacing::Sparse;

    /// A row's label size.
    pub const TEXT: TextSize = TextSize::Default;

    /// A row's secondary line (description, path, metadata).
    pub const SECONDARY_TEXT: TextSize = TextSize::Small;

    /// A menu row's leading icon column: fixed so labels align regardless of
    /// glyph weight, the entry icon centered inside. Scales with the UI font
    /// like the glyph it holds.
    pub fn icon_slot(theme: &Theme) -> Pixels {
        theme.ui_px(16.)
    }

    /// A menu row's trailing check column: always reserved, so showing or
    /// hiding the check never changes a row's content width.
    pub fn trailing_slot(theme: &Theme) -> Pixels {
        theme.ui_px(16.)
    }

    /// A one-line row: one Comfortable line of Default text plus `Sparse`
    /// padding — 29px at the default size.
    pub fn entry_height(theme: &Theme) -> Pixels {
        ROW_SPACING.row_height(BufferLineHeight::Comfortable.resolve(TEXT.px(theme)), theme)
    }

    /// A two-line row: a Default label over a Small secondary line.
    pub fn two_line_entry_height(theme: &Theme) -> Pixels {
        let line = |size: TextSize| BufferLineHeight::Comfortable.resolve(size.px(theme));
        ROW_SPACING.row_height(line(TEXT) + line(SECONDARY_TEXT), theme)
    }

    /// Just the two Comfortable line boxes (no row padding): the height a
    /// leading mark must match to stand as tall as a two-line label column.
    pub fn two_line_text_height(theme: &Theme) -> Pixels {
        let line = |size: TextSize| BufferLineHeight::Comfortable.resolve(size.px(theme));
        line(TEXT) + line(SECONDARY_TEXT)
    }
}

/// Functional text weight: the interface's three steps over the user's base
/// weight (Settings → Appearance → UI font style).
///
/// The base is what plain text inherits; every step above it is derived from
/// the base rather than pinned, so the four settings never invert the
/// hierarchy — a `Bold` base lifts emphasis too, instead of painting 700 body
/// text under 600 labels. At the default `Regular` base the mapping is
/// `NORMAL / MEDIUM / SEMIBOLD / BOLD` exactly — the weights the app already
/// asked for — so the only painter that moves is bold prose, which now finds
/// the Bold face the bundle gained instead of falling through to SemiBold.
///
/// Semibold, not medium, is the emphasis floor: the bundled UI face ships only
/// 400/600 (plus the Thin/Light/Bold faces added with the setting), so a 500
/// request falls back to Regular and the emphasis would be invisible. The same
/// nearest-face rule is why `heavy` climbs past 800 once the base is already
/// bold (900, which lands on the 700 face): the platform paints the closest
/// face it has and never synthesizes one.
pub mod weight {
    use gpui::FontWeight;

    /// Body text: the interface's base weight.
    pub fn base() -> FontWeight {
        crate::theme::ui_font_weight()
    }

    /// Chips and other "medium" roles: never lighter than medium, never
    /// lighter than the surrounding body text.
    pub fn medium() -> FontWeight {
        medium_for(base())
    }

    /// Buttons, chips, menu rows, tab labels, status items: one step above
    /// body text, floored at semibold.
    pub fn strong() -> FontWeight {
        strong_for(base())
    }

    /// Bold inside prose (markdown `**x**`): two steps above body text,
    /// floored at bold.
    pub fn heavy() -> FontWeight {
        heavy_for(base())
    }

    /// Code ink: pinned, never following the UI font style. The mono faces
    /// ship 400/700 only, so an inherited 700 would paint diff rows and file
    /// viewers bold while the code runs beside them stayed regular.
    pub fn code() -> FontWeight {
        FontWeight::NORMAL
    }

    /// [`medium`] for an explicit base, so the mapping is testable without
    /// installing the global preference.
    pub fn medium_for(base: FontWeight) -> FontWeight {
        if base > FontWeight::MEDIUM {
            base
        } else {
            FontWeight::MEDIUM
        }
    }

    /// [`strong`] for an explicit base.
    pub fn strong_for(base: FontWeight) -> FontWeight {
        let step = FontWeight(base.0 + 100.);
        if step > FontWeight::SEMIBOLD {
            step
        } else {
            FontWeight::SEMIBOLD
        }
    }

    /// [`heavy`] for an explicit base.
    pub fn heavy_for(base: FontWeight) -> FontWeight {
        let step = FontWeight(strong_for(base).0 + 100.);
        if step > FontWeight::BOLD {
            step
        } else {
            FontWeight::BOLD
        }
    }
}

// ── Popovers + menus (`popover.rs`, `popover_menu.rs`, `context_menu.rs`) ─

/// `Popover` and `PopoverMenu` metrics.
pub mod popover {
    use super::*;

    /// `POPOVER_Y_PADDING`: vertical padding added around a popover's
    /// contents, split between top and bottom. Fixed px.
    pub const Y_PADDING: Pixels = px(8.);

    /// Padding on each of the top and bottom edges.
    pub fn padding_y() -> Pixels {
        Y_PADDING * 0.5
    }

    /// Horizontal padding of a popover's aside panel (`px_1`).
    pub fn aside_padding_x(theme: &Theme) -> Pixels {
        theme.rems(0.25)
    }

    /// Between a popover and its aside (`gap_1`).
    pub fn aside_gap(theme: &Theme) -> Pixels {
        theme.rems(0.25)
    }

    pub const ELEVATION: ElevationIndex = ElevationIndex::ElevatedSurface;

    /// `PopoverMenu`'s default distance from its trigger: 4px of padding plus
    /// 1px of border compensation.
    pub const MENU_OFFSET: Pixels = px(5.);

    /// Margin kept from the window edges when a menu snaps into view
    /// (`snap_to_window_with_margin`).
    pub const WINDOW_MARGIN: Pixels = px(8.);
}

/// `ContextMenu` metrics.
pub mod context_menu {
    use super::*;

    /// Minimum width when the menu has no fixed width. Fixed px in Zed.
    pub const MIN_WIDTH: Pixels = px(200.);

    /// Tallest the menu grows, as a fraction of the viewport height.
    pub const MAX_HEIGHT_FRACTION: f32 = 0.75;

    /// Entry label size (Zed's default `Label`).
    pub const TEXT: TextSize = TextSize::Default;

    /// Forced on the whole menu, whatever the text style it is deferred from.
    pub const LINE_HEIGHT: BufferLineHeight = BufferLineHeight::Comfortable;

    /// Default entry icon.
    pub const ICON: IconSize = IconSize::Small;

    /// A link entry's trailing arrow.
    pub const LINK_ICON: IconSize = IconSize::XSmall;

    /// Between an entry's icon and its label (`gap_1p5`).
    pub fn icon_gap(theme: &Theme) -> Pixels {
        theme.rems(0.375)
    }

    /// Before an entry's keybinding (`ml_4`).
    pub fn keybinding_gap(theme: &Theme) -> Pixels {
        theme.rems(1.)
    }

    /// One entry: a Comfortable line of Default text in a dense list item —
    /// 21px at the default size.
    pub fn entry_height(theme: &Theme) -> Pixels {
        ListItemSpacing::Dense.row_height(LINE_HEIGHT.resolve(TEXT.px(theme)), theme)
    }

    /// Width of the documentation aside: `max_w_96` in a wide window,
    /// `max_w_48` otherwise.
    pub fn aside_width(theme: &Theme, wide_window: bool) -> Pixels {
        if wide_window {
            theme.rems(24.)
        } else {
            theme.rems(12.)
        }
    }

    /// Window width from which the aside sits beside the menu, not above it.
    pub fn wide_window_min_width(theme: &Theme) -> Pixels {
        theme.ui_px(800.)
    }
}

// ── Toasts + notifications ─────────────────────────────────────────────

/// Metrics shared by transient notifications and actionable update notices.
pub mod toast {
    use super::*;

    /// One width keeps every toast in a stack aligned to the same edge.
    pub const WIDTH: Pixels = px(360.);
    pub const BADGE_RADIUS: Radius = Radius::Small;
    pub const ENTER: Duration = AnimationDuration::Fast.duration();
    pub const TITLE: TextSize = TextSize::Default;
    pub const BODY: TextSize = TextSize::Small;
    pub const ICON: IconSize = IconSize::Small;
    pub const CLOSE_BUTTON: ButtonSize = ButtonSize::Default;
    pub const ACTION_BUTTON: ButtonSize = ButtonSize::Medium;
    pub const ICON_RADIUS: Radius = Radius::Large;

    pub fn surface<E: Styled>(element: E, theme: &Theme) -> E {
        element.elevation_2(theme)
    }

    pub fn stack_inset(theme: &Theme) -> Pixels {
        DynamicSpacing::Base16.px(theme)
    }

    pub fn stack_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    pub fn padding_x(theme: &Theme) -> Pixels {
        DynamicSpacing::Base12.px(theme)
    }

    pub fn padding_y(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    pub fn content_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    pub fn icon_tile_size(theme: &Theme) -> Pixels {
        ACTION_BUTTON.height(theme)
    }

    pub fn title_body_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base02.px(theme)
    }

    pub fn header_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    pub fn package_row_padding_y(theme: &Theme) -> Pixels {
        DynamicSpacing::Base06.px(theme)
    }

    pub fn package_row_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    pub fn version_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    pub fn version_text_size(theme: &Theme) -> Pixels {
        theme.code_px(11.)
    }

    pub fn badge_height(theme: &Theme) -> Pixels {
        ButtonSize::Default.height(theme)
    }

    pub fn badge_min_width(theme: &Theme) -> Pixels {
        badge_height(theme)
    }

    pub fn badge_padding_x(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    pub fn separator_size() -> Pixels {
        BORDER_WIDTH
    }

    pub fn action_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base06.px(theme)
    }
}

// ── Modals (`ui/src/components/modal.rs`) ───────────────────────────────

/// `Modal`, `ModalHeader`, `Section`, and `ModalFooter` metrics.
pub mod modal {
    use super::*;

    pub fn header_padding_x(theme: &Theme) -> Pixels {
        DynamicSpacing::Base12.px(theme)
    }

    pub fn header_padding_top(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    pub fn header_padding_bottom(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    /// Between the header's back button, headline column, and dismiss button.
    pub fn header_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    /// The header's headline.
    pub const HEADLINE: TextSize = TextSize::Title;

    /// Between sections.
    pub fn body_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    /// A section's horizontal padding: Base12 when contained, otherwise
    /// Base06 + Base06 (the same 12px at Default density).
    pub fn section_padding_x(theme: &Theme, contained: bool) -> Pixels {
        if contained {
            DynamicSpacing::Base12.px(theme)
        } else {
            DynamicSpacing::Base06.px(theme) * 2.
        }
    }

    /// Below a section's content (`pb_2`).
    pub fn section_padding_bottom(theme: &Theme) -> Pixels {
        theme.rems(0.5)
    }

    /// Between a section's rows.
    pub fn section_gap(theme: &Theme) -> Pixels {
        DynamicSpacing::Base04.px(theme)
    }

    /// A `SectionHeader` row (`h_7`).
    pub fn section_header_height(theme: &Theme) -> Pixels {
        theme.rems(1.75)
    }

    pub fn section_header_padding_x(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    /// All four sides of the footer, which carries a 1px top border.
    pub fn footer_padding(theme: &Theme) -> Pixels {
        DynamicSpacing::Base08.px(theme)
    }

    /// Between the footer's start and end slots (`gap_1`).
    pub fn footer_gap(theme: &Theme) -> Pixels {
        theme.rems(0.25)
    }

    pub const ELEVATION: ElevationIndex = ElevationIndex::ModalSurface;
}

// ── Tooltips (`ui/src/components/tooltip.rs`) ───────────────────────────

/// `Tooltip` metrics.
pub mod tooltip {
    use super::*;

    /// Left offset that keeps the tooltip off the cursor (`pl_2`).
    pub fn offset_x(theme: &Theme) -> Pixels {
        theme.rems(0.5)
    }

    /// Top offset that keeps the tooltip off the cursor (`pt_2p5`).
    pub fn offset_y(theme: &Theme) -> Pixels {
        theme.rems(0.625)
    }

    /// `px_2`.
    pub fn padding_x(theme: &Theme) -> Pixels {
        theme.rems(0.5)
    }

    /// `py_1`.
    pub fn padding_y(theme: &Theme) -> Pixels {
        theme.rems(0.25)
    }

    /// The title's wrap width (`max_w_72`).
    pub fn max_width(theme: &Theme) -> Pixels {
        theme.rems(18.)
    }

    /// Between the title and its keybinding (`gap_4`).
    pub fn keybinding_gap(theme: &Theme) -> Pixels {
        theme.rems(1.)
    }

    pub const TEXT: TextSize = TextSize::Default;

    /// The optional muted line under the title.
    pub const META_TEXT: TextSize = TextSize::Small;

    pub const ELEVATION: ElevationIndex = ElevationIndex::ElevatedSurface;
}

// ── Text inputs (`ui_input/src/input_field.rs`) ─────────────────────────

/// `InputField` metrics.
pub mod input {
    use super::*;

    /// Fixed px in Zed.
    pub const MIN_WIDTH: Pixels = px(192.);

    /// `min_h_8`.
    pub fn min_height(theme: &Theme) -> Pixels {
        theme.rems(2.)
    }

    /// `px_2`.
    pub fn padding_x(theme: &Theme) -> Pixels {
        theme.rems(0.5)
    }

    /// `py_1p5`.
    pub fn padding_y(theme: &Theme) -> Pixels {
        theme.rems(0.375)
    }

    /// Between the label and the field, and between a start icon and the
    /// text (`gap_1`).
    pub fn gap(theme: &Theme) -> Pixels {
        theme.rems(0.25)
    }

    pub const RADIUS: Radius = Radius::Large;
    pub const LABEL: TextSize = TextSize::Small;
    pub const ICON: IconSize = IconSize::Small;

    /// A large, multi-line composer is still an input. Classic keeps its
    /// existing 16px composer silhouette; Operational uses the standard input
    /// radius so every field shares one corner value.
    pub fn composer_radius(theme: &Theme) -> Pixels {
        match theme.chrome {
            Chrome::Classic => Radius::XXLarge.px(theme),
            Chrome::Flat => RADIUS.px(theme),
        }
    }
}

// ── Elevation (`ui/src/styles/elevation.rs`, `ui/src/traits/styled_ext.rs`)

/// How close a surface sits to the user — Zed's `ElevationIndex`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationIndex {
    /// The app background, under panels and panes.
    Background,
    /// Panels, panes, title bar, and tab bar.
    Surface,
    /// The editable content area.
    EditorSurface,
    /// Popovers, menus, palettes, notifications, floating panels.
    ElevatedSurface,
    /// Modals and dialogs, above the scrim.
    ModalSurface,
}

impl ElevationIndex {
    /// Zed's shadow stack for this layer. Only the two elevated layers cast
    /// one; the last layer of each is a 1px contact line with no blur.
    pub fn shadow(self, theme: &Theme) -> Vec<BoxShadow> {
        // Operational keeps floating surfaces defined by their hairline: one
        // tight contact layer for popovers, one restrained modal layer. No
        // broad ambient shadows.
        if theme.chrome == Chrome::Flat {
            return match self {
                Self::ElevatedSurface => vec![drop_shadow(1., 2., 0.10)],
                Self::ModalSurface => vec![drop_shadow(2., 6., 0.16)],
                Self::Background | Self::Surface | Self::EditorSurface => Vec::new(),
            };
        }
        let light = theme.mode == ThemeMode::Light;
        match self {
            Self::ElevatedSurface => vec![
                drop_shadow(2., 3., 0.12),
                drop_shadow(1., 0., if light { 0.03 } else { 0.06 }),
            ],
            Self::ModalSurface => vec![
                drop_shadow(2., 3., if light { 0.06 } else { 0.12 }),
                drop_shadow(3., 6., if light { 0.06 } else { 0.08 }),
                drop_shadow(6., 12., 0.04),
                drop_shadow(1., 0., if light { 0.04 } else { 0.12 }),
            ],
            Self::Background | Self::Surface | Self::EditorSurface => Vec::new(),
        }
    }

    /// This layer's fill in Orbit's palette: the window chrome for the base
    /// layers, the content pane for the editor surface, and the floating
    /// fill for both elevated layers (Zed's `elevated_surface_background`).
    pub fn bg(self, theme: &Theme) -> Hsla {
        match self {
            Self::Background | Self::Surface => theme.surface,
            Self::EditorSurface => theme.background,
            Self::ElevatedSurface | Self::ModalSurface => theme.surface_elevated,
        }
    }
}

fn drop_shadow(offset_y: f32, blur: f32, alpha: f32) -> BoxShadow {
    BoxShadow {
        color: hsla(0., 0., 0., alpha),
        offset: point(px(0.), px(offset_y)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }
}

/// Zed's `StyledExt::elevation_*`: the elevated fill, the shared
/// [`panel::RADIUS`] corner, a 1px hairline, and the layer's shadow. The hairline is Orbit's
/// floating-surface stroke (`border_strong`), the role Zed's `border_variant`
/// plays.
pub trait StyledExt: Styled + Sized {
    /// Title bar, panels, tab bar.
    fn elevation_1(self, theme: &Theme) -> Self {
        elevated(self, theme, ElevationIndex::Surface, true)
    }

    fn elevation_1_borderless(self, theme: &Theme) -> Self {
        elevated(self, theme, ElevationIndex::Surface, false)
    }

    /// Popovers, menus, tooltips, palettes, notifications.
    fn elevation_2(self, theme: &Theme) -> Self {
        elevated(self, theme, ElevationIndex::ElevatedSurface, true)
    }

    fn elevation_2_borderless(self, theme: &Theme) -> Self {
        elevated(self, theme, ElevationIndex::ElevatedSurface, false)
    }

    /// Modals and dialogs: anything that must be answered or dismissed before
    /// the rest of the window responds.
    fn elevation_3(self, theme: &Theme) -> Self {
        elevated(self, theme, ElevationIndex::ModalSurface, true)
    }

    fn elevation_3_borderless(self, theme: &Theme) -> Self {
        elevated(self, theme, ElevationIndex::ModalSurface, false)
    }
}

impl<E: Styled> StyledExt for E {}

// ── Raised buttons ──────────────────────────────────────────────────────

/// A button's fill as a soft top-lit gradient of its own color: a touch
/// lighter at the top edge, a touch deeper at the bottom, so the face reads
/// as a raised key rather than a flat sticker. The hue never changes — the
/// ramp only moves lightness (and, for translucent washes, alpha) — so every
/// button keeps the identity of the color it was given.
pub fn raised_fill(color: Hsla) -> Background {
    const LIFT: f32 = 0.02;
    const SINK: f32 = 0.012;
    let translucent = color.a < 0.95;
    let mut top = color;
    let mut bottom = color;
    top.l = (color.l + LIFT).min(1.);
    bottom.l = (color.l - SINK).max(0.);
    if translucent {
        top.a = (color.a * 1.12).min(1.);
        bottom.a = color.a * 0.94;
    }
    linear_gradient(
        180.,
        linear_color_stop(top, 0.),
        linear_color_stop(bottom, 1.),
    )
}

/// The shadow that lifts a button off its surface: a 1px contact line plus a
/// short, soft ambient layer. Tight on purpose — a button sits just above the
/// page, not over it (menus and modals use [`ElevationIndex`]).
pub fn button_shadow(theme: &Theme) -> Vec<BoxShadow> {
    // Operational buttons are flat: the fill and border carry the affordance.
    if theme.chrome == Chrome::Flat {
        return Vec::new();
    }
    let mut contact = theme.shadow_contact;
    contact.a *= 0.45;
    let mut ambient = theme.shadow_contact;
    ambient.a *= 0.25;
    vec![
        BoxShadow {
            color: contact,
            offset: point(px(0.), px(1.)),
            blur_radius: px(1.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: ambient,
            offset: point(px(0.), px(1.)),
            blur_radius: px(3.),
            spread_radius: px(-1.),
            inset: false,
        },
    ]
}

/// Raised-button fills. Works on elements and on hover/active refinements
/// alike (`.hover(|s| s.raised(theme.surface_hover, &theme))`).
pub trait RaisedExt: Styled + Sized {
    /// Gradient face in `color` plus the lift shadow — a standalone button.
    fn raised(self, color: Hsla, theme: &Theme) -> Self {
        self.bg(raised_fill(color)).shadow(button_shadow(theme))
    }

    /// Gradient face only — for segments of a grouped control, where a
    /// per-segment shadow would spill onto the neighbours.
    fn raised_flat(self, color: Hsla) -> Self {
        self.bg(raised_fill(color))
    }
}

impl<E: Styled> RaisedExt for E {}

fn elevated<E: Styled>(el: E, theme: &Theme, index: ElevationIndex, bordered: bool) -> E {
    let el = el
        .bg(ElevationIndex::ElevatedSurface.bg(theme))
        .rounded(panel::RADIUS.px(theme))
        .shadow(index.shadow(theme));
    if bordered {
        el.border_1().border_color(theme.border_strong)
    } else {
        el
    }
}

// ── Motion (`ui/src/styles/animation.rs`) ───────────────────────────────

/// Zed's `AnimationDuration`.
///
/// Only one-shot transitions use this scale. Orbit's looping affordances (the
/// spinner, shimmer, streaming pulses) and its feedback timers (copy / refresh
/// acknowledgment, gesture guards) run their own cadences, which Zed's
/// three-value scale does not cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnimationDuration {
    Instant = 50,
    /// The default for animate-in transitions.
    Fast = 150,
    Slow = 300,
}

impl AnimationDuration {
    pub const fn duration(self) -> Duration {
        Duration::from_millis(self as u64)
    }
}

impl From<AnimationDuration> for Duration {
    fn from(duration: AnimationDuration) -> Self {
        duration.duration()
    }
}

/// Zed's default easing for one-shot transitions. Re-exported vocabulary,
/// like the rest of this module, before any surface animates with it.
#[allow(unused_imports)]
pub use gpui::ease_out_quint;

/// How far an animate-in travels.
pub const SLIDE_IN_DISTANCE: Pixels = px(40.);

/// Where a fading animate-in starts.
pub const FADE_IN_START_OPACITY: f32 = 0.4;

// ── The conversation (`gpui-ai` 0.8.0 `surface`/`chip`/`status`) ────────

/// The transcript's visual grammar.
///
/// Borrowed from gpui-ai 0.8.0's surface vocabulary — `surface.rs` (the card
/// frame, `inset`, `hairline`, and the type roles), `chip.rs`
/// (`chip_frame`), `status.rs` (`StatusTone`), and the card its sections sit
/// in, read against gpui-base 0.6.0's `theme_tokens.rs` — which owns the
/// numbers the library resolves through. The composition is the library's,
/// the colors are Orbit's palette (plan D1), and nothing here animates (D2).
/// Every transcript surface resolves its corners, insets, chips, type and
/// rhythm through one of these, so a value moves once instead of per file.
pub mod conversation {
    use super::*;

    /// A transcript card's corner: 8px, gpui-ai's `radius.lg` — the corner
    /// its card frame, tool-call card, and code block all draw.
    ///
    /// Authored as a pixel value rather than a [`Radius`] step so
    /// Operational's tighter ramp cannot take the transcript card below the
    /// grammar's corner. [`panel::RADIUS`] stays the global card corner that
    /// the explorer and the review pane expect (12px at Classic).
    pub fn card_radius(theme: &Theme) -> Pixels {
        theme.ui_px(8.)
    }

    /// A rule inside a card: [`Theme::border`] at 0.6 alpha — gpui-ai's
    /// `surface::hairline`, so a separator inside a card reads as a divider
    /// instead of a second frame.
    pub fn hairline(theme: &Theme) -> Hsla {
        theme.border.opacity(0.6)
    }

    /// The panel a card's body sits in: gpui-ai's `surface::inset` —
    /// `p(md)` around `rounded(md)`.
    ///
    /// The fill follows gpui-ai's inset exactly: `muted.opacity(0.45)`
    /// (`surface.rs`), on our palette's `muted` surface — the bridge maps
    /// gpui-component `muted` from [`Theme::surface_secondary`]. The owner
    /// chose the library's wash over the authored code plane (2026-11-30,
    /// "都按gpui-ai来"); D1 still holds because the value is our palette's.
    pub fn inset(theme: &Theme) -> Div {
        div()
            .w_full()
            .min_w_0()
            .p(inset_padding(theme))
            .rounded(inset_radius(theme))
            .bg(inset_fill(theme))
    }

    /// `p(md)`: 12px at the default density.
    pub fn inset_padding(theme: &Theme) -> Pixels {
        DynamicSpacing::Base12.px(theme)
    }

    /// The inset's own corner: gpui-ai `radius.md` (6px at Classic).
    pub fn inset_radius(theme: &Theme) -> Pixels {
        Radius::Medium.px(theme)
    }

    /// The recessed body fill an inset paints: gpui-ai `muted@0.45`.
    pub fn inset_fill(theme: &Theme) -> Hsla {
        theme.surface_secondary.opacity(0.45)
    }

    /// A chip: gpui-ai's `chip_frame` anatomy — a full-radius pill, `py(xxs)`,
    /// an extra-small medium label ([`Role::Chip`]).
    ///
    /// `tone` is the tinted strength the library uses for lifecycle and tags
    /// (the tone at 0.12 behind tone ink, `px(sm)`); `None` is its neutral
    /// inset pill (our muted surface behind muted ink, `px(xs)`).
    pub fn chip(theme: &Theme, tone: Option<Hsla>) -> Div {
        let (fill, ink, padding_x) = match tone {
            Some(tone) => (
                tone.opacity(0.12),
                tone,
                DynamicSpacing::Base08.px(theme),
            ),
            None => (
                theme.surface_secondary,
                theme.text_muted,
                DynamicSpacing::Base04.px(theme),
            ),
        };
        Role::Chip.of(theme).apply(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base03.px(theme))
                .px(padding_x)
                .py(DynamicSpacing::Base02.px(theme))
                .rounded(Radius::Full.px(theme))
                .bg(fill)
                .text_color(ink),
        )
    }

    /// One text role: the size, line box, and weight a surface paints
    /// together. gpui-base's `TypographyTokens` bundle all three; [`TextSize`]
    /// bundles only the first two, so the weight a surface means has to be
    /// stated beside it — which is how the same role ends up semibold in one
    /// file and regular in the next.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct TextRole {
        pub size: Pixels,
        pub line_height: Pixels,
        pub weight: FontWeight,
    }

    impl TextRole {
        /// Writes the role onto an element's text style.
        pub fn apply<E: Styled>(self, element: E) -> E {
            element
                .text_size(self.size)
                .line_height(self.line_height)
                .font_weight(self.weight)
        }
    }

    /// The transcript's text roles, resolved in our type scale.
    pub enum Role {
        /// Reading prose: 14/24 regular — gpui-base `sm`'s size on the
        /// transcript's 24px body line. The line stays 24 because an inline
        /// code wash paints at the line box, and a 20px box lets the next
        /// line's wash paint through the previous one.
        Prose,
        /// Card body text: 13/18 regular — our UI default step.
        Body,
        /// A card's own label: 13/18 semibold, the weight gpui-ai's `title`
        /// and `subtitle` carry.
        BodyStrong,
        /// Secondary body: 12/18 regular — thinking, hints. Our aside pair,
        /// which rides the UI font size rather than Editor Size.
        Aside,
        /// Tool output: 14/20 regular — gpui-base `sm` exactly. The owner
        /// aligned output to gpui-ai (2026-11-30); thinking and hints keep
        /// the smaller aside step.
        Output,
        /// A section or eyebrow label: 12/16 semibold — gpui-ai's `eyebrow`
        /// and `subtitle` on the extra-small step (gpui-base `xs`, 12/16).
        Label,
        /// A chip's label: 12/16 medium — gpui-ai `chip_frame` exactly
        /// (gpui-base `xs`, weight MEDIUM).
        Chip,
        /// Code ink: 13/20 regular — gpui-base `mono_md`, scaled by the
        /// Editor font size like every code surface.
        Mono,
    }

    impl Role {
        pub fn of(self, theme: &Theme) -> TextRole {
            let step = |size: TextSize, weight: FontWeight| TextRole {
                size: size.px(theme),
                line_height: size.line_height(theme),
                weight,
            };
            // UI roles ride the user's base weight; code ink does not, because
            // the mono faces ship 400/700 only and thin code is unreadable.
            let base = super::weight::base();
            let strong = super::weight::strong();
            match self {
                Self::Prose => TextRole {
                    size: theme.body_px(),
                    line_height: theme.body_line_px(),
                    weight: base,
                },
                Self::Body => step(TextSize::Default, base),
                Self::BodyStrong => step(TextSize::Default, strong),
                Self::Aside => TextRole {
                    size: theme.aside_px(),
                    line_height: theme.aside_line_px(),
                    weight: base,
                },
                Self::Output => {
                    // gpui-base `sm` is 14/20; the line rides the size so the
                    // ratio holds at every density step.
                    let size = TextSize::Large.px(theme);
                    TextRole {
                        size,
                        line_height: size * (20. / 14.),
                        weight: base,
                    }
                }
                Self::Label => step(TextSize::Small, strong),
                Self::Chip => step(TextSize::Small, super::weight::medium()),
                Self::Mono => TextRole {
                    size: theme.code_block_px(),
                    line_height: theme.code_block_line_px(),
                    weight: FontWeight::NORMAL,
                },
            }
        }
    }

    /// One step of the prose rhythm: the space a markdown block puts above
    /// the next, on gpui-ai's 4/8/12/16 spacing scale. Ordered by size, so a
    /// caller can compare steps without resolving them.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum BlockGap {
        /// A tight join: a heading to its body, a list to its introducer.
        Tight,
        /// Between sibling blocks: paragraphs, code, lists, quotes, tables.
        Section,
        /// Above a heading, the one place a gap opens a new section.
        Break,
    }

    impl BlockGap {
        pub fn px(self, theme: &Theme) -> Pixels {
            let step = match self {
                Self::Tight => DynamicSpacing::Base08,
                Self::Section => DynamicSpacing::Base12,
                Self::Break => DynamicSpacing::Base16,
            };
            step.px(theme)
        }
    }

    /// The meaning a status carries, independent of any one surface —
    /// gpui-ai's `StatusTone`, so a lifecycle is described once.
    ///
    /// The shared tool lifecycle fills four of the five
    /// (`ProgressState::Pending` neutral, `Running` info, `Complete` success,
    /// `Failed` danger); **warning** is the fifth meaning: a result that is
    /// not an error but is not whole either — a capped tool result, say.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum StatusTone {
        Neutral,
        Info,
        Success,
        Warning,
        Danger,
    }

    impl StatusTone {
        /// The tone in Orbit's palette.
        pub fn color(self, theme: &Theme) -> Hsla {
            match self {
                Self::Neutral => theme.text_muted,
                Self::Info => theme.info,
                Self::Success => theme.success,
                Self::Warning => theme.warning,
                Self::Danger => theme.error,
            }
        }
    }

    /// The usage popover's measure: wide enough for one token row (icon,
    /// label, value) without wrapping.
    pub fn usage_popover_width() -> Pixels {
        px(224.)
    }

    /// The changed-files card's header: a title line over its delta line,
    /// plus the card's padding — 56px minimum at the default type scale.
    pub fn changed_files_header_height(theme: &Theme) -> Pixels {
        theme.ui_px(56.)
    }

    /// The leading badge of a changed-files row.
    pub fn file_badge_size(theme: &Theme) -> Pixels {
        theme.ui_px(28.)
    }

    /// A prompt's attached image: a square cover-cropped tile above the text.
    pub fn attachment_tile_size(theme: &Theme) -> Pixels {
        theme.ui_px(112.)
    }

    /// How far a sent prompt's file path may run before it clips (the chip
    /// keeps its height and the full path stays selectable).
    pub fn file_chip_text_width(theme: &Theme) -> Pixels {
        theme.ui_px(360.)
    }

    /// A markdown list's marker column: the marker hangs at the measure's left
    /// edge and each nesting level adds one column.
    pub fn list_marker_width(theme: &Theme) -> Pixels {
        theme.ui_px(20.)
    }

    /// A GFM task item's checkbox: one indicator-sized box on the body line.
    pub fn task_checkbox_size(theme: &Theme) -> Pixels {
        theme.ui_px(14.)
    }

    /// The turn rail's one-time hint card's measure: three short lines of
    /// guidance beside the rail.
    pub fn rail_hint_width(theme: &Theme) -> Pixels {
        theme.ui_px(216.)
    }

    /// The file-type tile inside a sent prompt's chip (the same tile the
    /// composer tray draws).
    pub fn file_chip_tile_size(theme: &Theme) -> Pixels {
        theme.ui_px(20.)
    }

    /// A code block's title strip. Taller than gpui-ai's code header (which
    /// is `px(md) py(xs)` around an extra-small label) because it also seats
    /// the 22px copy control on the same row.
    pub fn code_header_height(theme: &Theme) -> Pixels {
        theme.ui_px(34.)
    }

    /// A code block's fold bar ("Show remaining N lines").
    pub fn code_fold_height(theme: &Theme) -> Pixels {
        theme.ui_px(30.)
    }
}

// ── Scrollbars (`ui/src/components/scrollbar.rs`) ───────────────────────

/// Zed's `ScrollbarStyle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollbarStyle {
    #[default]
    Regular,
    Editor,
}

impl ScrollbarStyle {
    pub const fn width(self) -> Pixels {
        match self {
            Self::Regular => px(6.),
            Self::Editor => px(15.),
        }
    }
}

/// Scrollbar metrics shared by both styles.
pub mod scrollbar {
    use super::*;

    /// Around the thumb.
    pub const PADDING: Pixels = px(4.);
    pub const TRACK_BORDER: Pixels = BORDER_WIDTH;
    pub const MIN_THUMB_LENGTH: Pixels = px(25.);
    /// Idle time before an auto-hiding scrollbar fades.
    pub const AUTOHIDE_DELAY: Duration = Duration::from_millis(1000);
    pub const HIDE_DURATION: Duration = Duration::from_millis(400);
    pub const SHOW_DURATION: Duration = Duration::from_millis(50);

    // App-authored: the overlay thumbs the app paints itself (transcript,
    // subagent dock, composer, terminal) share one set of metrics. Hit strips
    // span `THUMB_WIDTH + THUMB_INSET` so every painted pixel is grabbable.
    /// Painted thumb width.
    pub const THUMB_WIDTH: Pixels = px(8.);
    /// Gap between the thumb and the viewport's right edge.
    pub const THUMB_INSET: Pixels = px(2.);
    /// Thumb color is `theme.text_muted` at this opacity.
    pub const THUMB_OPACITY: f32 = 0.45;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::UiPrefs;

    fn theme_with(ui_font_size: f32, spacing_density: u32) -> Theme {
        let ui = UiPrefs {
            ui_font_size,
            spacing_density,
            ..UiPrefs::default()
        };
        Theme::dark().with_ui(ui)
    }

    fn default_theme() -> Theme {
        Theme::dark()
    }

    fn close(a: Pixels, b: f32) -> bool {
        (f32::from(a) - b).abs() < 0.001
    }

    #[test]
    fn default_settings_resolve_to_zeds_default_pixels() {
        let theme = default_theme();
        let expected = [
            0., 1., 2., 3., 4., 6., 8., 12., 16., 20., 24., 32., 40., 48.,
        ];
        for (spacing, px) in DynamicSpacing::ALL.into_iter().zip(expected) {
            assert!(close(spacing.px(&theme), px), "{spacing:?}");
        }
        assert!(close(TextSize::Title.px(&theme), 16.));
        assert!(close(TextSize::Large.px(&theme), 14.));
        assert!(close(TextSize::Default.px(&theme), 13.));
        assert!(close(TextSize::Small.px(&theme), 12.));
        assert!(close(TextSize::XSmall.px(&theme), 11.));
        assert!(close(TextSize::Default.line_height(&theme), 18.));
        assert!(close(ButtonSize::Default.height(&theme), 22.));
        assert!(close(ButtonSize::Medium.height(&theme), 28.));
        assert!(close(Radius::Small.px(&theme), 4.));
        assert!(close(Radius::Large.px(&theme), 8.));
        assert!(close(tooltip::max_width(&theme), 288.));
        assert!(close(HeadlineSize::Small.px(&theme), 16.));
    }

    #[test]
    fn density_anchors_hit_zeds_three_tables() {
        for spacing in DynamicSpacing::ALL {
            for density in [
                UiDensity::Compact,
                UiDensity::Default,
                UiDensity::Comfortable,
            ] {
                assert_eq!(
                    spacing.at_percent(density.percent()),
                    spacing.at(density),
                    "{spacing:?} at {density:?}"
                );
            }
        }
        // Past the outer anchors the table is held, not extrapolated.
        assert_eq!(DynamicSpacing::Base08.at_percent(60), 4.);
        assert_eq!(DynamicSpacing::Base08.at_percent(140), 10.);
    }

    #[test]
    fn density_interpolates_between_anchors() {
        // Base12 is (10, 12, 14): halfway to Compact is 11, to Comfortable 13.
        assert_eq!(DynamicSpacing::Base12.at_percent(90), 11.);
        assert_eq!(DynamicSpacing::Base12.at_percent(110), 13.);
        let compact = theme_with(14., 80);
        assert!(close(DynamicSpacing::Base06.px(&compact), 3.));
    }

    #[test]
    fn tokens_scale_with_the_ui_font_like_rems() {
        // 16px UI font is 16/14 of Orbit's authored default.
        let theme = theme_with(16., 100);
        let scale = 16. / 14.;
        assert!(close(DynamicSpacing::Base08.px(&theme), 8. * scale));
        assert!(close(TextSize::Default.px(&theme), 13. * scale));
        assert!(close(IconSize::Small.px(&theme), 14. * scale));
        assert!(close(theme.rems(1.), 16. * scale));
        // Fixed-px tokens do not move.
        assert_eq!(context_menu::MIN_WIDTH, px(200.));
        assert_eq!(list_item::INDENT_STEP, px(12.));
        assert!(close(TextSize::Ui.px(&theme), 16.));
    }

    #[test]
    fn icon_squares_add_their_padding() {
        let theme = default_theme();
        assert!(close(IconSize::Indicator.square(&theme), 10.));
        assert!(close(IconSize::XSmall.square(&theme), 16.));
        assert!(close(IconSize::Small.square(&theme), 18.));
        assert!(close(IconSize::Medium.square(&theme), 20.));
        assert!(close(IconSize::XLarge.square(&theme), 52.));
    }

    #[test]
    fn button_padding_follows_size() {
        let theme = default_theme();
        assert!(close(ButtonSize::Large.padding_x(&theme), 12.));
        assert!(close(ButtonSize::Medium.padding_x(&theme), 12.));
        assert!(close(ButtonSize::Default.padding_x(&theme), 8.));
        assert!(close(ButtonSize::Compact.padding_x(&theme), 8.));
        assert_eq!(ButtonSize::None.padding_x(&theme), px(1.));
        // Icon-to-label breathing room is uniform across buttons, chips and
        // menu rows.
        assert!(close(button::gap(&theme), 12.));
        assert!(close(chip::gap(&theme), 12.));
        assert!(close(list_item::content_gap(&theme), 12.));
    }

    #[test]
    fn two_line_tile_matches_the_label_column() {
        let theme = default_theme();
        // The leading mark stands exactly as tall as the two line boxes: the
        // row height minus its Sparse padding above and below.
        assert_eq!(
            picker::two_line_text_height(&theme),
            picker::two_line_entry_height(&theme)
                - picker::ROW_SPACING.padding_y(&theme)
                - picker::ROW_SPACING.padding_y(&theme)
        );
    }

    #[test]
    fn panel_and_composer_radii_are_semantic() {
        let classic = default_theme();
        assert!(close(panel::RADIUS.px(&classic), 12.));
        assert!(close(input::composer_radius(&classic), 16.));

        let operational = Theme::for_id(crate::theme::ThemeKey::OPERATIONAL);
        assert!(close(panel::RADIUS.px(&operational), 8.));
        assert!(close(input::composer_radius(&operational), 6.));
        assert_eq!(
            input::composer_radius(&operational),
            input::RADIUS.px(&operational),
            "Operational composers share the field radius"
        );
    }

    #[test]
    fn operational_geometry_is_tighter_and_flatter() {
        let theme = Theme::for_id(crate::theme::ThemeKey::OPERATIONAL);
        assert!(close(Radius::Small.px(&theme), 4.));
        assert!(close(Radius::Medium.px(&theme), 5.));
        assert!(close(Radius::Large.px(&theme), 6.));
        assert!(close(Radius::XLarge.px(&theme), 8.));
        assert!(close(TextSize::XSmall.px(&theme), 11.));
        assert!(button_shadow(&theme).is_empty(), "flat buttons");
        assert_eq!(
            ElevationIndex::ElevatedSurface.shadow(&theme).len(),
            1,
            "one restrained popover layer"
        );
        assert_eq!(
            ElevationIndex::ModalSurface.shadow(&theme).len(),
            1,
            "one restrained modal layer"
        );
    }

    #[test]
    fn classic_geometry_keeps_the_existing_scale() {
        let theme = default_theme();
        assert!(close(Radius::Large.px(&theme), 8.));
        assert!(close(TextSize::XSmall.px(&theme), 11.));
        assert_eq!(button_shadow(&theme).len(), 2);
    }

    #[test]
    fn raised_buttons_cast_a_short_shadow_in_both_modes() {
        for theme in [default_theme(), Theme::light()] {
            let shadow = button_shadow(&theme);
            assert_eq!(shadow.len(), 2, "contact line + soft ambient");
            for layer in &shadow {
                assert!(layer.color.a > 0., "{:?} shadow is visible", theme.mode);
                assert!(
                    layer.blur_radius <= px(4.),
                    "a button sits just above the page"
                );
            }
        }
    }

    #[test]
    fn button_icons_grow_with_the_frame() {
        let scale = [
            (ButtonSize::None, IconSize::Indicator),
            (ButtonSize::Compact, IconSize::XSmall),
            (ButtonSize::Default, IconSize::Small),
            (ButtonSize::Medium, IconSize::Small),
            (ButtonSize::Large, IconSize::Medium),
        ];
        for (button, icon) in scale {
            assert_eq!(button.icon_size(), icon, "{button:?}");
        }
    }

    #[test]
    fn menu_entries_are_one_comfortable_line_tall() {
        let theme = default_theme();
        // 13px × 1.618 = 21.03, rounded by GPUI to 21.
        assert!(close(context_menu::entry_height(&theme), 21.));
        let line = px(20.);
        assert_eq!(ListItemSpacing::Dense.row_height(line, &theme), px(20.));
        assert_eq!(
            ListItemSpacing::ExtraDense.row_height(line, &theme),
            px(18.)
        );
        assert!(close(ListItemSpacing::Sparse.row_height(line, &theme), 28.));
    }

    #[test]
    fn elevation_shadows_match_zed() {
        let dark = Theme::dark();
        let light = Theme::light();
        for index in [
            ElevationIndex::Background,
            ElevationIndex::Surface,
            ElevationIndex::EditorSurface,
        ] {
            assert!(index.shadow(&dark).is_empty(), "{index:?} casts no shadow");
        }
        let elevated = ElevationIndex::ElevatedSurface.shadow(&dark);
        assert_eq!(elevated.len(), 2);
        assert_eq!(elevated[0].offset, point(px(0.), px(2.)));
        assert_eq!(elevated[0].blur_radius, px(3.));
        assert_eq!(elevated[1].blur_radius, px(0.));
        assert!((elevated[1].color.a - 0.06).abs() < 1e-6);
        let elevated_light = ElevationIndex::ElevatedSurface.shadow(&light);
        assert!((elevated_light[1].color.a - 0.03).abs() < 1e-6);

        let modal = ElevationIndex::ModalSurface.shadow(&dark);
        assert_eq!(modal.len(), 4);
        assert_eq!(modal[2].offset, point(px(0.), px(6.)));
        assert_eq!(modal[2].blur_radius, px(12.));
        for shadow in elevated.iter().chain(&modal) {
            assert_eq!(shadow.spread_radius, px(0.));
            assert_eq!(shadow.offset.x, px(0.));
        }
    }

    #[test]
    fn density_buckets_for_branching_ui() {
        assert_eq!(UiDensity::nearest(80), UiDensity::Compact);
        assert_eq!(UiDensity::nearest(85), UiDensity::Compact);
        assert_eq!(UiDensity::nearest(90), UiDensity::Default);
        assert_eq!(UiDensity::nearest(110), UiDensity::Default);
        assert_eq!(UiDensity::nearest(115), UiDensity::Comfortable);
    }

    #[test]
    fn durations_are_zeds() {
        assert_eq!(
            Duration::from(AnimationDuration::Instant),
            Duration::from_millis(50)
        );
        assert_eq!(
            AnimationDuration::Fast.duration(),
            Duration::from_millis(150)
        );
        assert_eq!(
            AnimationDuration::Slow.duration(),
            Duration::from_millis(300)
        );
    }

    #[test]
    fn transcript_card_corner_is_the_gpui_ai_one_in_both_chromes() {
        // gpui-ai's `radius.lg` (8px), not the global 12px panel corner — and
        // not Operational's tighter ramp, which would take it to 6.
        for key in [crate::theme::ThemeKey::ORBIT, crate::theme::ThemeKey::OPERATIONAL] {
            let theme = Theme::for_id(key);
            assert_eq!(conversation::card_radius(&theme), px(8.), "{key:?}");
        }
        // The global panel corner is untouched: still 12px at Classic.
        assert!(panel::RADIUS.px(&Theme::dark()) > conversation::card_radius(&Theme::dark()));
    }

    #[test]
    fn transcript_inset_is_p12_with_a_medium_corner() {
        let theme = default_theme();
        assert!(close(conversation::inset_padding(&theme), 12.));
        assert_eq!(conversation::inset_radius(&theme), Radius::Medium.px(&theme));
        assert_eq!(
            conversation::inset_fill(&theme),
            theme.surface_secondary.opacity(0.45)
        );
    }

    #[test]
    fn transcript_type_roles_bundle_size_line_and_weight() {
        let theme = default_theme();
        let prose = conversation::Role::Prose.of(&theme);
        assert!(close(prose.size, 14.));
        assert!(close(prose.line_height, 24.));
        // `Regular` is the installed base, so the authored weights are what
        // the roles must resolve to; written as literals, not as `weight::*`,
        // because the helpers are what these assertions are checking.
        assert_eq!(prose.weight, gpui::FontWeight::NORMAL);
        // gpui-base `xs` is 12/16, and it is the chip and label step.
        for role in [conversation::Role::Chip, conversation::Role::Label] {
            let resolved = role.of(&theme);
            assert!(close(resolved.size, 12.));
            assert!(close(resolved.line_height, 16.));
        }
        assert_eq!(
            conversation::Role::Chip.of(&theme).weight,
            gpui::FontWeight::MEDIUM
        );
        // Tool output rides gpui-base `sm` (14/20), the owner's alignment.
        let output = conversation::Role::Output.of(&theme);
        assert!(close(output.size, 14.));
        assert!(close(output.line_height, 20.));
        assert_eq!(output.weight, gpui::FontWeight::NORMAL);
        assert_eq!(
            conversation::Role::Label.of(&theme).weight,
            gpui::FontWeight::SEMIBOLD
        );
        // gpui-base `mono_md`.
        let mono = conversation::Role::Mono.of(&theme);
        assert!(close(mono.size, 13.));
        assert!(close(mono.line_height, 20.));
    }

    #[test]
    fn weight_steps_never_invert_against_the_base() {
        use gpui::FontWeight;

        use super::weight::{heavy_for, medium_for, strong_for};

        // Regular is the authored default, so every step has to land on the
        // weight the app shipped with before the setting existed.
        assert_eq!(strong_for(FontWeight::NORMAL), FontWeight::SEMIBOLD);
        assert_eq!(heavy_for(FontWeight::NORMAL), FontWeight::BOLD);
        assert_eq!(medium_for(FontWeight::NORMAL), FontWeight::MEDIUM);

        // Thinner than regular: the body thins, emphasis holds at its floor,
        // which is what keeps labels readable under a hairline body.
        for base in [FontWeight::THIN, FontWeight::LIGHT] {
            assert_eq!(strong_for(base), FontWeight::SEMIBOLD, "{base}");
            assert_eq!(heavy_for(base), FontWeight::BOLD, "{base}");
        }

        // Bold body text must not out-weigh the labels above it: emphasis
        // climbs with the base instead of being pinned under it.
        for base in [
            FontWeight::THIN,
            FontWeight::LIGHT,
            FontWeight::NORMAL,
            FontWeight::BOLD,
        ] {
            assert!(strong_for(base) > base, "{base}");
            assert!(heavy_for(base) > strong_for(base), "{base}");
            assert!(medium_for(base) >= base, "{base}");
        }
    }

    #[test]
    fn transcript_block_gaps_sit_on_the_4_8_12_16_scale() {
        let theme = default_theme();
        let gaps = [
            (conversation::BlockGap::Tight, 8.),
            (conversation::BlockGap::Section, 12.),
            (conversation::BlockGap::Break, 16.),
        ];
        for (gap, expected) in gaps {
            assert!(close(gap.px(&theme), expected), "{gap:?}");
        }
        // Every step is also a spacing token, so density moves the rhythm
        // with the rest of the UI.
        let compact = theme_with(14., 80);
        assert_eq!(
            conversation::BlockGap::Section.px(&compact),
            DynamicSpacing::Base12.px(&compact)
        );
    }

    #[test]
    fn transcript_status_tones_are_five_and_ours() {
        let theme = default_theme();
        let tones = [
            (conversation::StatusTone::Neutral, theme.text_muted),
            (conversation::StatusTone::Info, theme.info),
            (conversation::StatusTone::Success, theme.success),
            (conversation::StatusTone::Warning, theme.warning),
            (conversation::StatusTone::Danger, theme.error),
        ];
        for (tone, expected) in tones {
            assert_eq!(tone.color(&theme), expected, "{tone:?}");
        }
    }

    #[test]
    fn transcript_hairline_softens_the_card_border() {
        let theme = default_theme();
        let hairline = conversation::hairline(&theme);
        assert_eq!(hairline.h, theme.border.h);
        assert!((hairline.a - theme.border.a * 0.6).abs() < 1e-6);
    }
}
