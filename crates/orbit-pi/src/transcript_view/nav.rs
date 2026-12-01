//! The turn navigation rail: ticks, hover preview, and the one-time hint.

use std::{cell::Cell, rc::Rc, time::Instant};
use gpui::{
    AnyElement,
    ElementId,
    Hsla,
    Pixels,
    ScrollHandle,
    div,
    linear_color_stop,
    linear_gradient,
    point,
    prelude::*,
    px,
};
use crate::message_scroller::MessageScrollerState;
use crate::theme::Theme;
use crate::theme::tokens::{
    DynamicSpacing,
    StyledExt,
    conversation::{self, Role},
};

pub(crate) const NAVIGATION_RAIL_LEFT: f32 = 16.0;
pub(crate) const NAVIGATION_RAIL_WIDTH: f32 = 44.0;
pub(crate) const NAVIGATION_RAIL_TICK_WIDTH: f32 = 32.0;
pub(crate) const NAVIGATION_RAIL_TICK_HEIGHT: f32 = 2.0;
pub(crate) const NAVIGATION_RAIL_TURN_HEIGHT: f32 = 12.0;
pub(crate) const NAVIGATION_RAIL_INACTIVE_OPACITY: f32 = 0.45;
/// Tick width by emphasis distance from the hovered turn.
pub(crate) const NAVIGATION_RAIL_EMPHASIS_SCALE: [f32; 4] = [1.0, 0.68, 0.44, 0.25];
/// The rail caps at 80% of the viewport and hides below an 872px transcript
/// container.
pub(crate) const NAVIGATION_RAIL_MAX_HEIGHT: f32 = 0.8;
pub(crate) const NAVIGATION_RAIL_MIN_MAIN_WIDTH: f32 = 1040.0;
pub(crate) const NAVIGATION_RAIL_CONTENT_GAP: f32 = 12.0;
pub(crate) const NAVIGATION_RAIL_PREVIEW_WIDTH: f32 = 320.0;
pub(crate) const NAVIGATION_RAIL_PREVIEW_MAX_HEIGHT: f32 = 126.0;

/// The conversation rail: ticks per user turn, vertically centered,
/// capped at 80% of the viewport, wheel-scrollable with edge fades. Tick
/// widths fan out around the *hovered* turn only; the active turn is the
/// full-opacity tick while idle.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_navigation_rail(
    hover_info: Option<(String, String)>,
    user_turns: &[usize],
    active_turn: Option<usize>,
    hovered: Rc<Cell<Option<usize>>>,
    scroller: MessageScrollerState,
    viewport_height: Pixels,
    rail_scroll: ScrollHandle,
    rail_autoscroll: Rc<Cell<Option<usize>>>,
    theme: Theme,
    rail_hint_active: bool,
    rail_hint_dismissed: Rc<Cell<bool>>,
    rail_hint_shown_at: Rc<Cell<Option<Instant>>>,
) -> AnyElement {
    let pitch = px(NAVIGATION_RAIL_TURN_HEIGHT);
    let content_height = px(user_turns.len() as f32 * NAVIGATION_RAIL_TURN_HEIGHT);
    let rail_height = content_height.min(viewport_height * NAVIGATION_RAIL_MAX_HEIGHT);
    let scrollable = content_height > rail_height + px(1.);
    let scroll_offset = rail_scroll.offset().y;

    // Scroll the active tick into view whenever it changes.
    let active_pos =
        active_turn.and_then(|ix| user_turns.iter().position(|candidate| *candidate == ix));
    if scrollable {
        if let Some(pos) = active_pos {
            let top = px(pos as f32 * NAVIGATION_RAIL_TURN_HEIGHT);
            let visible_bottom = scroll_offset + rail_height;
            if rail_autoscroll.get() != Some(pos)
                && (top < scroll_offset || top + pitch > visible_bottom)
            {
                let target = (top + pitch / 2. - rail_height / 2.)
                    .clamp(px(0.), content_height - rail_height);
                rail_scroll.set_offset(point(px(0.), target));
            }
            rail_autoscroll.set(Some(pos));
        }
    }
    let scroll_offset = rail_scroll.offset().y;
    let at_top = !scrollable || scroll_offset <= px(0.5);
    let at_bottom = !scrollable || scroll_offset >= content_height - rail_height - px(0.5);

    // The emphasized (hovered) turn anchors the width fan-out; with nothing
    // hovered every tick rests at the 0.25 scale.
    let emphasized_turn = hovered.get();
    let emphasized_pos =
        emphasized_turn.and_then(|ix| user_turns.iter().position(|candidate| *candidate == ix));
    // The card's position comes from the hovered tick; its text was snapshotted
    // by the caller for that one turn only.
    let hover_info = match (emphasized_pos, hover_info) {
        (Some(pos), Some((prompt, response))) => Some((pos, prompt, response)),
        _ => None,
    };

    let ticks: Vec<(usize, f32, Hsla)> = user_turns
        .iter()
        .copied()
        .enumerate()
        .map(|(turn_pos, user_ix)| {
            let distance = emphasized_pos.map(|pos| pos.abs_diff(turn_pos));
            let scale = distance
                .and_then(|d| NAVIGATION_RAIL_EMPHASIS_SCALE.get(d))
                .copied()
                .unwrap_or(0.25);
            let prominent = emphasized_turn == Some(user_ix) || active_turn == Some(user_ix);
            let width = NAVIGATION_RAIL_TICK_WIDTH * scale;
            let color = if prominent {
                theme.text_primary
            } else {
                theme.text_muted.opacity(NAVIGATION_RAIL_INACTIVE_OPACITY)
            };
            (user_ix, width, color)
        })
        .collect();

    let shell_hover = hovered.clone();
    // The ticks map consumes one clone of the hint cells; the hint card at
    // the end of this function needs its own.
    let tick_hint_dismissed = rail_hint_dismissed.clone();
    let tick_hint_shown_at = rail_hint_shown_at.clone();
    let mut body = div()
        .relative()
        .w(px(NAVIGATION_RAIL_WIDTH))
        .h(rail_height)
        .child(
            div()
                .id(ElementId::Name("rail-ticks".into()))
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .overflow_y_scroll()
                .track_scroll(&rail_scroll)
                .flex()
                .flex_col()
                .children(ticks.into_iter().map(move |(user_ix, width, color)| {
                    let scroller = scroller.clone();
                    let hover_state = hovered.clone();
                    let tick_hint_dismissed = tick_hint_dismissed.clone();
                    let tick_hint_shown_at = tick_hint_shown_at.clone();
                    div()
                        .id(ElementId::NamedInteger("nav-tick".into(), user_ix as u64))
                        .w(px(NAVIGATION_RAIL_WIDTH))
                        .h(px(NAVIGATION_RAIL_TURN_HEIGHT))
                        .flex_none()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .on_hover({
                            let hover_state = hover_state.clone();
                            move |hovering: &bool, _, cx| {
                                // On leave, clear only when this tick
                                // owns the hover state (moving between
                                // ticks hands it to the next one).
                                let next = if *hovering {
                                    Some(user_ix)
                                } else if hover_state.get() == Some(user_ix) {
                                    None
                                } else {
                                    hover_state.get()
                                };
                                if hover_state.get() != next {
                                    hover_state.set(next);
                                    cx.refresh_windows();
                                }
                            }
                        })
                        .on_click({
                            move |_, _, cx| {
                                // Using the rail is the lesson — dismiss the
                                // one-time hint (persists per install).
                                crate::transcript::dismiss_rail_hint_state(
                                    &tick_hint_dismissed,
                                    &tick_hint_shown_at,
                                );
                                scroller.scroll_to_item(user_ix);
                                cx.refresh_windows();
                            }
                        })
                        .child(
                            div()
                                .id(ElementId::NamedInteger(
                                    "nav-tick-bar".into(),
                                    user_ix as u64,
                                ))
                                .h(px(NAVIGATION_RAIL_TICK_HEIGHT))
                                .w(px(width))
                                .rounded_full()
                                .bg(color)
                                .hover(|style| style.bg(theme.text_primary)),
                        )
                })),
        )
        .when(!at_top, |rail| rail.child(render_rail_fade(true, theme)))
        .when(!at_bottom, |rail| {
            rail.child(render_rail_fade(false, theme))
        });

    // Hover preview, clamped inside the rail body's vertical span so it stays
    // within the rail bounds. While the one-time hint is up it owns this slot,
    // so the two floating cards never stack.
    if let Some((pos, prompt, response)) = hover_info {
        let visible_center =
            px(pos as f32 * NAVIGATION_RAIL_TURN_HEIGHT) + pitch / 2. - scroll_offset;
        let preview_top = (visible_center - px(NAVIGATION_RAIL_PREVIEW_MAX_HEIGHT / 2.))
            .max(px(0.))
            .min((rail_height - px(NAVIGATION_RAIL_PREVIEW_MAX_HEIGHT)).max(px(0.)));
        body = body.child(render_rail_preview(
            &prompt,
            &response,
            theme,
            preview_top,
            pos + 1,
            user_turns.len(),
        ));
    } else if rail_hint_active {
        body = body.child(render_rail_hint(
            theme,
            rail_hint_dismissed,
            rail_hint_shown_at,
        ));
    }

    div()
        .id(ElementId::Name("conversation-navigation-rail".into()))
        .absolute()
        .top_0()
        .left(px(NAVIGATION_RAIL_LEFT))
        .w(px(NAVIGATION_RAIL_WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .justify_center()
        // Belt and braces: leaving the rail entirely clears the preview even
        // if an individual tick's leave event was missed (e.g. scrolling).
        .on_hover({
            let hover_state = shell_hover;
            move |hovering: &bool, _, cx| {
                if !hovering && hover_state.get().is_some() {
                    hover_state.set(None);
                    cx.refresh_windows();
                }
            }
        })
        .child(body)
        .into_any_element()
}

/// Rail edge fade: a 20px gradient from the background so scrolling
/// ticks dissolve instead of clipping.
pub(crate) fn render_rail_fade(top: bool, theme: Theme) -> impl IntoElement {
    let base = div()
        .absolute()
        .left_0()
        .right_0()
        .h(DynamicSpacing::Base20.px(&theme))
        .bg(linear_gradient(
            180.,
            linear_color_stop(theme.background.opacity(0.), 0.),
            linear_color_stop(theme.background, 1.),
        ));
    if top {
        // Solid at the top edge, fading down: flip the stop order.
        base.top_0().bg(linear_gradient(
            180.,
            linear_color_stop(theme.background, 0.),
            linear_color_stop(theme.background.opacity(0.), 1.),
        ))
    } else {
        base.bottom_0()
    }
}

/// Rail hover card: the turn's number, the turn's prompt, and a
/// short response snippet, vertically positioned by the caller (clamped to
/// the rail's span) at a 60px left offset (rail width + gap).
pub(crate) fn render_rail_preview(
    prompt: &str,
    response: &str,
    theme: Theme,
    top: Pixels,
    turn_number: usize,
    turn_total: usize,
) -> impl IntoElement {
    div()
        .absolute()
        .left(px(NAVIGATION_RAIL_WIDTH + NAVIGATION_RAIL_CONTENT_GAP))
        .top(top)
        .w(px(NAVIGATION_RAIL_PREVIEW_WIDTH))
        .max_h(px(NAVIGATION_RAIL_PREVIEW_MAX_HEIGHT))
        .overflow_hidden()
        .elevation_2(&theme)
        // The floating card takes the transcript's corner, not the global
        // panel radius `elevation_2` paints.
        .rounded(conversation::card_radius(&theme))
        .px(DynamicSpacing::Base16.px(&theme))
        .py(DynamicSpacing::Base12.px(&theme))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base08.px(&theme))
        .child(
            Role::Aside
                .of(&theme)
                .apply(div().text_color(theme.text_muted))
                .child(tr!(
                    "transcript_view.turn_of_total_hint",
                    current = turn_number,
                    total = turn_total
                )),
        )
        .child(
            Role::BodyStrong
                .of(&theme)
                .apply(div().w_full().truncate().text_color(theme.text_primary))
                .child(crate::app::helpers::one_line(prompt)),
        )
        .when(!response.is_empty(), |card| {
            card.child(
                Role::Body
                    .of(&theme)
                    .apply(
                        div()
                            .w_full()
                            // Two body lines of snippet: enough to recognise
                            // the turn, never a second preview.
                            .max_h(
                                DynamicSpacing::Base48.px(&theme)
                                    + DynamicSpacing::Base12.px(&theme),
                            )
                            .overflow_hidden()
                            .whitespace_normal()
                            .text_color(theme.text_muted),
                    )
                    .child(response.to_string()),
            )
        })
}

/// One-time affordance hint beside the rail: teaches what the ticks are,
/// that they jump, and the keyboard mirror — then never shows again on
/// this install (dismissed by use, click, or TTL).
pub(crate) fn render_rail_hint(
    theme: Theme,
    rail_hint_dismissed: Rc<Cell<bool>>,
    rail_hint_shown_at: Rc<Cell<Option<Instant>>>,
) -> impl IntoElement {
    div()
        .id(ElementId::Name("rail-hint".into()))
        .absolute()
        .left(px(NAVIGATION_RAIL_WIDTH + NAVIGATION_RAIL_CONTENT_GAP))
        .top_0()
        .w(conversation::rail_hint_width(&theme))
        .elevation_2(&theme)
        .rounded(conversation::card_radius(&theme))
        .px(DynamicSpacing::Base12.px(&theme))
        .py(DynamicSpacing::Base12.px(&theme))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base03.px(&theme))
        .cursor_pointer()
        .child(
            Role::Label
                .of(&theme)
                .apply(div().text_color(theme.text_primary))
                .child(tr!("transcript_view.jump_between_turns")),
        )
        .child(
            Role::Aside
                .of(&theme)
                .apply(div().text_color(theme.text_muted))
                .child(tr!(
                    "transcript_view.click_a_line_or_press_to_revisit_any_prompt"
                )),
        )
        .on_click(move |_, _, cx| {
            crate::transcript::dismiss_rail_hint_state(&rail_hint_dismissed, &rail_hint_shown_at);
            cx.refresh_windows();
        })
}
