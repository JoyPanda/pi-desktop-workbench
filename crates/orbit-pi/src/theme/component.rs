//! The gpui-component theme bridge (plan D8).
//!
//! gpui-component paints from its own `Theme` global, read through its
//! `ActiveTheme` trait; this app paints from [`super::Theme`]. Both must serve
//! the same values, or a component adopted in Phase 2 would drift from the
//! bespoke surfaces around it. So this writes the app's palette into
//! gpui-component's `Theme` field for field — it never adopts one of the
//! bundled looks, and the app's `Theme` stays the single source of truth.
//!
//! Alongside the colors it carries the parts of the theme that are geometry and
//! type: the radius scale, the UI/mono families, and the rem base. Nothing here
//! is read by the app's own paint sites yet; the point is that when a component
//! *is* adopted it already sees our design tokens.

use gpui::{App, px};
use gpui_component::highlighter::{HighlightTheme, HighlightThemeStyle, SyntaxColors, ThemeStyle};
use gpui_component::theme::{Theme as ComponentTheme, ThemeColor, ThemeMode as ComponentMode};
use std::sync::Arc;

use super::tokens::{Radius, BASE_REM_PX};
use super::{code_font_family, get, ui_font_family, Theme, ThemeMode};

/// Bring gpui-component up and point its theme at the app's palette.
///
/// Registers the globals, actions and key bindings its `Root` needs, writes the
/// active palette into its `Theme`, and keeps that copy in step whenever the app
/// theme changes (palette switch, system appearance, font size).
pub fn install(cx: &mut App) {
    // gpui-ai's components are the transcript's card chrome (plan §8). Its
    // `init` is gpui-component's `init` plus its own style globals (motion,
    // sizing, scrolling, popup, table), so the library comes up in one call and
    // every one of those installs is idempotent — a second `init` from a test
    // is a no-op. It must run before the palette below, because
    // `gpui_component::init` writes its bundled `Theme` and `apply` is what
    // replaces it with ours.
    gpui_ai::init(cx);
    // Debug builds bind gpui's element inspector to a global shortcut. The app
    // never had one, and a stray ⌥⌘I opening a dev overlay is exactly the kind
    // of behavior change this branch must not ship, so the shortcut is unbound
    // again — a `NoAction` binding added later outranks the one `init` added.
    #[cfg(debug_assertions)]
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        gpui::KeyBinding::new("cmd-alt-i", gpui::NoAction, None),
        #[cfg(not(target_os = "macos"))]
        gpui::KeyBinding::new("ctrl-shift-i", gpui::NoAction, None),
    ]);
    // Its `i18n!` macro builds a *crate-local* backend (`t!` expands to
    // `crate::_rust_i18n_try_translate`), so `locales/ui.yml` keys live in
    // gpui-component's own key space: the app's locale files cannot collide
    // with them, and the only shared state is rust-i18n's active locale, where
    // the library's locales are a subset of the app's (plus zh-HK/zh-TW) and
    // anything else falls back to its own `en`.
    apply(cx);
    cx.observe_global::<Theme>(apply).detach();
}

/// Write the app's active theme into gpui-component's `Theme` global.
fn apply(cx: &mut App) {
    let theme = *get(cx);
    // Start from the installed theme so the registry handles, the highlight
    // theme and the per-component settings `init` parked there survive.
    let mut component = ComponentTheme::global(cx).clone();
    component.mode = match theme.mode {
        ThemeMode::Dark => ComponentMode::Dark,
        ThemeMode::Light => ComponentMode::Light,
    };
    component.colors = colors(&theme);
    // The syntax ramp rides the same source (Phase 2 debt from Phase 1: this
    // used to stay on the bundled theme). Any surface that renders text
    // through gpui-component — a `TextView`-based card, an input's code
    // highlight — must read our token colors, not the library's defaults.
    component.highlight_theme = highlight_theme(&theme);
    component.font_family = ui_font_family();
    // gpui's window rem base. `Root` pushes this into the window
    // (`set_rem_size`), and the app authors every size in px against its own
    // type scale, so keeping gpui's own 16px base is what leaves rem-sized
    // text — anything without an explicit size — where it is today.
    component.font_size = px(BASE_REM_PX);
    component.mono_font_family = code_font_family();
    component.mono_font_size = px(theme.ui.editor_font_size);
    // Zed's radius scale: `Medium` is the general control radius (inputs,
    // list rows), `Large` the elevated-surface one (dialogs, notifications).
    component.radius = Radius::Medium.px(&theme);
    component.radius_lg = Radius::Large.px(&theme);
    cx.set_global(component);
    // Project onto gpui-base's copy of the tokens (it paints its scrollbars,
    // resize handles and text runs without going through gpui-component).
    ComponentTheme::sync_base(cx);
}

/// The app's syntax ramp as gpui-component's `HighlightTheme`.
///
/// gpui-component resolves tree-sitter captures through this map, and every
/// code surface it paints (a code block, a diff, an input's highlight) reads
/// the editor background and ink from it, so it is the syntax twin of
/// [`colors`]. The captures map onto the app's [`TokenClass`] roles; a capture
/// the app's lexer has no role for stays unstyled rather than borrowing a
/// foreign color, which leaves that text in the surface's own ink.
///
/// [`TokenClass`]: crate::highlight::TokenClass
fn highlight_theme(theme: &Theme) -> Arc<HighlightTheme> {
    let ink = |color| {
        Some(ThemeStyle {
            color: Some(color),
            font_style: None,
            font_weight: None,
        })
    };
    Arc::new(HighlightTheme {
        name: format!("{} {}", theme.theme_id.label(), match theme.mode {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
        }),
        appearance: match theme.mode {
            ThemeMode::Dark => ComponentMode::Dark,
            ThemeMode::Light => ComponentMode::Light,
        },
        style: HighlightThemeStyle {
            // The code plane the transcript already paints (a code block, a
            // tool card's detail surface) is this theme's editor.
            editor_background: Some(theme.output_code_bg),
            editor_foreground: Some(theme.output_code_fg),
            // No app surface draws a line-number column, an active-line wash,
            // or invisible-character markers, so those stay unset instead of
            // inventing a color a surface might pick up later.
            syntax: SyntaxColors {
                comment: ink(theme.syn_comment),
                // Doc comments are comments: the app's lexer has one comment
                // role and must not split its own look across two captures.
                comment_doc: ink(theme.syn_comment),
                keyword: ink(theme.syn_keyword),
                string: ink(theme.syn_string),
                string_escape: ink(theme.syn_string),
                string_regex: ink(theme.syn_string),
                string_special: ink(theme.syn_string),
                string_special_symbol: ink(theme.syn_string),
                number: ink(theme.syn_number),
                function: ink(theme.syn_function),
                constructor: ink(theme.syn_function),
                type_: ink(theme.syn_type),
                enum_: ink(theme.syn_type),
                constant: ink(theme.syn_literal),
                boolean: ink(theme.syn_literal),
                attribute: ink(theme.syn_meta),
                preproc: ink(theme.syn_meta),
                operator: ink(theme.syn_operator),
                ..SyntaxColors::default()
            },
            ..HighlightThemeStyle::default()
        },
    })
}

/// The app palette as gpui-component's color roles.
///
/// Each field is the closest role the app already names; where the palette has
/// no separate step for a role (the status hovers, for one) the field repeats
/// its base color rather than falling back to a bundled default.
///
/// Roles the palette has no counterpart for (the raw chart and badge ramps,
/// the tile grid) keep gpui-component's mode-appropriate set, so a component
/// adopted before its role is mapped renders in a neutral palette instead of
/// an invisible one.
fn colors(theme: &Theme) -> ThemeColor {
    let base = match theme.mode {
        ThemeMode::Dark => *ThemeColor::dark(),
        ThemeMode::Light => *ThemeColor::light(),
    };
    ThemeColor {
        // ── Canvas, ink, hairlines ───────────────────────────────────────────
        background: theme.background,
        foreground: theme.text_primary,
        border: theme.border,
        window_border: theme.border_strong,
        overlay: theme.overlay,
        // ── Surfaces and their text ──────────────────────────────────────────
        popover: theme.surface_elevated,
        popover_foreground: theme.text_primary,
        secondary: theme.surface_secondary,
        secondary_foreground: theme.text_secondary,
        muted: theme.surface_secondary,
        muted_foreground: theme.text_muted,
        accent: theme.surface_hover,
        accent_foreground: theme.text_primary,
        // ── Identity and actions ─────────────────────────────────────────────
        primary: theme.action,
        primary_hover: theme.action_hover,
        primary_active: theme.action_pressed,
        primary_foreground: theme.action_fg,
        // ── Status ───────────────────────────────────────────────────────────
        // One on-fill ink: the palette documents `accent_fg` as the foreground on
        // an accent or error fill, and status fills are the same solid-chip case.
        danger: theme.error,
        danger_hover: theme.error_hover,
        danger_active: theme.error_hover,
        danger_foreground: theme.error_fg,
        success: theme.success,
        success_hover: theme.success,
        success_active: theme.success,
        success_foreground: theme.accent_fg,
        warning: theme.warning,
        warning_hover: theme.warning,
        warning_active: theme.warning,
        warning_foreground: theme.accent_fg,
        info: theme.info,
        info_hover: theme.info,
        info_active: theme.info,
        info_foreground: theme.accent_fg,
        // ── Focus, selection, links ──────────────────────────────────────────
        ring: theme.focus_ring,
        drag_border: theme.focus_ring,
        selection: theme.selection,
        caret: theme.text_primary,
        link: theme.output_link,
        link_hover: theme.accent_text,
        link_active: theme.accent_pressed,
        // ── Buttons ──────────────────────────────────────────────────────────
        button: theme.surface_elevated,
        button_hover: theme.surface_hover,
        button_active: theme.surface_active,
        button_foreground: theme.text_primary,
        button_primary: theme.action,
        button_primary_hover: theme.action_hover,
        button_primary_active: theme.action_pressed,
        button_primary_foreground: theme.action_fg,
        button_secondary: theme.surface_secondary,
        button_secondary_hover: theme.surface_hover,
        button_secondary_active: theme.surface_active,
        button_secondary_foreground: theme.text_secondary,
        button_danger: theme.error,
        button_danger_hover: theme.error_hover,
        button_danger_active: theme.error_hover,
        button_danger_foreground: theme.error_fg,
        button_success: theme.success,
        button_success_hover: theme.success,
        button_success_active: theme.success,
        button_success_foreground: theme.accent_fg,
        button_warning: theme.warning,
        button_warning_hover: theme.warning,
        button_warning_active: theme.warning,
        button_warning_foreground: theme.accent_fg,
        button_info: theme.info,
        button_info_hover: theme.info,
        button_info_active: theme.info,
        button_info_foreground: theme.accent_fg,
        // ── Window chrome ────────────────────────────────────────────────────
        title_bar: theme.surface,
        title_bar_border: theme.border_subtle,
        status_bar: theme.surface,
        status_bar_border: theme.border_subtle,
        sidebar: theme.surface,
        sidebar_foreground: theme.text_secondary,
        sidebar_border: theme.border_subtle,
        sidebar_accent: theme.surface_selected,
        sidebar_accent_foreground: theme.selection_fg,
        sidebar_primary: theme.action,
        sidebar_primary_foreground: theme.action_fg,
        tab_bar: theme.surface,
        tab_bar_segmented: theme.surface_secondary,
        tab: theme.surface,
        tab_active: theme.surface_elevated,
        tab_foreground: theme.text_muted,
        tab_active_foreground: theme.text_primary,
        // ── Lists and tables ─────────────────────────────────────────────────
        list: theme.surface,
        list_even: theme.surface_secondary,
        list_hover: theme.surface_hover,
        list_active: theme.surface_selected,
        list_active_border: theme.border,
        list_head: theme.surface_secondary,
        table: theme.surface,
        table_even: theme.surface_secondary,
        table_hover: theme.surface_hover,
        table_active: theme.surface_selected,
        table_active_border: theme.border,
        table_row_border: theme.border_subtle,
        table_head: theme.surface_secondary,
        table_head_foreground: theme.text_secondary,
        table_foot: theme.surface_secondary,
        table_foot_foreground: theme.text_muted,
        group_box: theme.surface,
        group_box_foreground: theme.text_primary,
        accordion: theme.surface,
        description_list_label: theme.surface_secondary,
        description_list_label_foreground: theme.text_secondary,
        // ── Controls ─────────────────────────────────────────────────────────
        input: theme.surface_secondary,
        switch: theme.border,
        switch_thumb: theme.toggle_knob,
        slider_bar: theme.border,
        slider_thumb: theme.accent,
        progress_bar: theme.accent,
        skeleton: theme.surface_hover,
        // The app paints no scrollbar track (only the transcript draws a thumb),
        // so the track stays the canvas color and the thumb is its muted ink.
        scrollbar: theme.background,
        scrollbar_thumb: theme.text_muted,
        scrollbar_thumb_hover: theme.text_secondary,
        ..base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKey;
    use gpui::TestAppContext;

    /// Install the bridge over a fresh app the way `main` does: the app theme
    /// first, then gpui-component and the bridge.
    fn install_for(cx: &mut App, key: ThemeKey) -> gpui_component::Theme {
        cx.set_global(Theme::for_id(key));
        install(cx);
        gpui_component::Theme::global(cx).clone()
    }

    /// Phase 2 debt carried out of Phase 1: `Theme::highlight_theme` used to
    /// stay on gpui-component's bundled syntax theme. Any `TextView`-based
    /// surface (a code block, a diff, an input's highlight) resolves its code
    /// colors through this map, so it must serve the app's `syn_*` ramp.
    #[gpui::test]
    fn bridged_highlight_theme_serves_the_app_syntax_ramp(cx: &mut TestAppContext) {
        /// The color a mapped capture resolved to.
        fn color(style: &Option<ThemeStyle>) -> gpui::Hsla {
            style
                .as_ref()
                .expect("a capture the app maps must be styled")
                .color
                .expect("a mapped capture must carry the app's color")
        }

        cx.update(|cx| {
            let component = install_for(cx, ThemeKey::ORBIT);
            let app = *get(cx);
            let highlight = &component.highlight_theme;
            let style = &highlight.style;
            let syntax = &style.syntax;

            assert_eq!(highlight.appearance, ComponentMode::Dark);
            assert_eq!(
                highlight.name,
                format!("{} dark", app.theme_id.label()),
                "the highlight theme is named after the palette it mirrors"
            );
            // The code plane is the editor surface.
            assert_eq!(style.editor_background, Some(app.output_code_bg));
            assert_eq!(style.editor_foreground, Some(app.output_code_fg));
            // Every capture the app's lexer has a role for serves that role.
            for (capture, expected) in [
                (&syntax.comment, app.syn_comment),
                (&syntax.comment_doc, app.syn_comment),
                (&syntax.keyword, app.syn_keyword),
                (&syntax.string, app.syn_string),
                (&syntax.string_escape, app.syn_string),
                (&syntax.number, app.syn_number),
                (&syntax.function, app.syn_function),
                (&syntax.constructor, app.syn_function),
                (&syntax.type_, app.syn_type),
                (&syntax.enum_, app.syn_type),
                (&syntax.constant, app.syn_literal),
                (&syntax.boolean, app.syn_literal),
                (&syntax.attribute, app.syn_meta),
                (&syntax.preproc, app.syn_meta),
                (&syntax.operator, app.syn_operator),
            ] {
                assert_eq!(color(capture), expected);
            }
            // A capture with no app role stays unset: the surface's own ink
            // for that text, never a color borrowed from the bundled theme.
            assert!(syntax.variable.is_none());
            assert!(syntax.punctuation.is_none());
            assert!(syntax.title.is_none());
            // And the whole map is ours, not the bundled look it replaced.
            assert_ne!(highlight.name, HighlightTheme::default_dark().name);
            assert_ne!(
                style.editor_background,
                HighlightTheme::default_dark().style.editor_background
            );
        });
        // A light palette gets its own ramp and appearance.
        cx.update(|cx| {
            let component = install_for(cx, ThemeKey::ORBIT_LIGHT);
            let app = *get(cx);
            assert_eq!(app.mode, ThemeMode::Light);
            assert_eq!(component.highlight_theme.appearance, ComponentMode::Light);
            assert_eq!(
                component
                    .highlight_theme
                    .style
                    .syntax
                    .keyword
                    .as_ref()
                    .and_then(|style| style.color),
                Some(app.syn_keyword)
            );
            assert_eq!(
                component.highlight_theme.style.editor_background,
                Some(app.output_code_bg)
            );
        });
    }

    /// D8: `ActiveTheme` must serve the app's own token values, not one of
    /// gpui-component's bundled looks.
    #[gpui::test]
    fn bridged_theme_serves_the_app_palette(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let component = install_for(cx, ThemeKey::ORBIT);
            let app = *get(cx);
            assert_eq!(component.mode, ComponentMode::Dark);
            let c = component.colors;
            // Canvas and ink.
            assert_eq!(c.background, app.background);
            assert_eq!(c.foreground, app.text_primary);
            assert_eq!(c.border, app.border);
            assert_eq!(c.window_border, app.border_strong);
            assert_eq!(c.overlay, app.overlay);
            // Surfaces.
            assert_eq!(c.popover, app.surface_elevated);
            assert_eq!(c.popover_foreground, app.text_primary);
            assert_eq!(c.secondary, app.surface_secondary);
            assert_eq!(c.secondary_foreground, app.text_secondary);
            assert_eq!(c.muted, app.surface_secondary);
            assert_eq!(c.muted_foreground, app.text_muted);
            assert_eq!(c.accent, app.surface_hover);
            assert_eq!(c.accent_foreground, app.text_primary);
            // Identity, actions, status.
            assert_eq!(c.primary, app.action);
            assert_eq!(c.primary_hover, app.action_hover);
            assert_eq!(c.primary_active, app.action_pressed);
            assert_eq!(c.primary_foreground, app.action_fg);
            assert_eq!(c.danger, app.error);
            assert_eq!(c.danger_foreground, app.error_fg);
            assert_eq!(c.success, app.success);
            assert_eq!(c.warning, app.warning);
            assert_eq!(c.info, app.info);
            // Focus, selection, links.
            assert_eq!(c.ring, app.focus_ring);
            assert_eq!(c.selection, app.selection);
            assert_eq!(c.caret, app.text_primary);
            assert_eq!(c.link, app.output_link);
            // Icons from the app's palette must not be overridden by anything
            // gpui-component carries of its own.
            assert_ne!(c.background, gpui_component::Theme::default().colors.background);
            // Geometry and type ride the same source.
            assert_eq!(component.font_family, crate::theme::ui_font_family());
            assert_eq!(component.mono_font_family, crate::theme::code_font_family());
            assert_eq!(component.font_size, px(BASE_REM_PX));
            assert_eq!(component.mono_font_size, px(app.ui.editor_font_size));
            assert_eq!(component.radius, Radius::Medium.px(&app));
            assert_eq!(component.radius_lg, Radius::Large.px(&app));
        });
    }

    /// A palette switch after startup must reach gpui-component too, or an
    /// adopted component would keep painting the previous theme.
    ///
    /// Global observers are activated and notified through the effect queue, so
    /// each step is its own `update` — that is also how the running app sees it:
    /// the palette change and the bridge land in the same event-loop turn.
    #[gpui::test]
    fn bridged_theme_follows_the_app_theme(cx: &mut TestAppContext) {
        cx.update(|cx| {
            install_for(cx, ThemeKey::ORBIT);
        });
        let switched = cx.update(|cx| {
            cx.set_global(Theme::for_id(ThemeKey::ORBIT_LIGHT));
            let app = *get(cx);
            (app.background, app.mode, app.selection)
        });
        assert_eq!(switched.1, ThemeMode::Light);
        cx.update(|cx| {
            let component = gpui_component::Theme::global(cx);
            assert_eq!(component.mode, ComponentMode::Light);
            assert_eq!(component.colors.background, switched.0);
            assert_eq!(component.colors.selection, switched.2);
        });
    }
}
