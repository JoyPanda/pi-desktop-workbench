//! Transcript paint — transcript layout, honest Orbit data.
//!
//! Rows are plain GPUI flex trees (no component library): a user turn's text
//! fills the same reading column as assistant prose, assistant turns are
//! Start-aligned prose. A
//! ghost copy/timestamp footer reveals on row hover. The latest assistant
//! row keeps thinking headers and tool groups in step order and never draws
//! **Worked for**. An earlier row — one a later user message has closed, and
//! that is not still inside the open turn — folds the work before its first
//! prose behind **Worked for**, thoughts included. The first prose, the
//! thought on that step, and everything after stay outside the fold.
//!
//! Timestamps render on the footer when pi provides one (snapshot
//! `timestamp` fields, or a wall-clock stamp taken at `message_end`).
//! A settled assistant footer also forks the conversation through that
//! reply. Not painted (pi does not provide them): git Review and per-tool
//! checkpoint diffs — an edit/write tool instead shows an inline diff
//! built from its own `oldText`/`newText` arguments.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};
use serde_json::Value;
use orbit_rpc::MessageUsage;
use gpui::{
    Animation,
    AnimationExt,
    AnyElement,
    ClipboardItem,
    ElementId,
    FontWeight,
    Hsla,
    Pixels,
    ScrollHandle,
    SharedString,
    deferred,
    div,
    linear_color_stop,
    linear_gradient,
    point,
    prelude::*,
    px,
};
use crate::app::{BUTTON_GROUP, TipExt, button_frame, file_badge, file_glyph, icon_button_frame};
use crate::context_meter::{format_tokens, hit_percent_label};
use crate::message_scroller::MessageScrollerState;
use crate::shimmer::ShimmerText;
use crate::theme::{Theme, ThemeMode};
use crate::theme::tokens::{
    BufferLineHeight,
    ButtonSize,
    DynamicSpacing,
    IconSize,
    Radius,
    RaisedExt,
    StyledExt,
    TextSize,
    panel,
    popover,
};
use crate::transcript::{ChatMessage, Step, ToolCall};

mod state;
mod selection;
mod helpers;
mod thinking;
mod prose;
mod code;
mod tool_card;
mod rows;

// Flat re-exports: every item a cluster moved out of this module keeps
// its pre-split `transcript_view::X` path. The renderers reach their
// siblings by module path, so a glob the binary never names through
// here is allowed to go unused (`/tmp/fix_shell.py` recomputes which).
pub(crate) use state::*;
pub(crate) use selection::*;
pub(crate) use helpers::*;
pub(crate) use thinking::*;
pub(crate) use prose::*;
#[allow(unused_imports)]
pub(crate) use code::*;
pub(crate) use tool_card::*;
pub(crate) use rows::*;

#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use gpui::{MouseButton, Window};
#[cfg(test)]
use gpui_ai::stream::ProgressState;
#[cfg(test)]
use crate::highlight;
#[cfg(test)]
use crate::markdown::{Block, InlineSpan, RichText, parse_blocks, unclosed_block_start};
#[cfg(test)]
use crate::theme;
#[cfg(test)]
use crate::transcript::{SummaryRow, ToolFacts};

/// Message-footer action button size; the footer row, its timestamp, and
/// its usage metric share the button's height.
const FOOTER_BUTTON: ButtonSize = ButtonSize::Medium;
const NAVIGATION_RAIL_LEFT: f32 = 16.0;
const NAVIGATION_RAIL_WIDTH: f32 = 44.0;
const NAVIGATION_RAIL_TICK_WIDTH: f32 = 32.0;
const NAVIGATION_RAIL_TICK_HEIGHT: f32 = 2.0;
const NAVIGATION_RAIL_TURN_HEIGHT: f32 = 12.0;
const NAVIGATION_RAIL_INACTIVE_OPACITY: f32 = 0.45;
/// Tick width by emphasis distance from the hovered turn.
const NAVIGATION_RAIL_EMPHASIS_SCALE: [f32; 4] = [1.0, 0.68, 0.44, 0.25];
/// The rail caps at 80% of the viewport and hides below an 872px transcript
/// container.
const NAVIGATION_RAIL_MAX_HEIGHT: f32 = 0.8;
const NAVIGATION_RAIL_MIN_MAIN_WIDTH: f32 = 1040.0;
const CHANGED_FILES_PREVIEW_LIMIT: usize = 3;
const NAVIGATION_RAIL_CONTENT_GAP: f32 = 12.0;
const NAVIGATION_RAIL_PREVIEW_WIDTH: f32 = 320.0;
const NAVIGATION_RAIL_PREVIEW_MAX_HEIGHT: f32 = 126.0;



















































/// The conversation rail: ticks per user turn, vertically centered,
/// capped at 80% of the viewport, wheel-scrollable with edge fades. Tick
/// widths fan out around the *hovered* turn only; the active turn is the
/// full-opacity tick while idle.
#[allow(clippy::too_many_arguments)]
fn render_navigation_rail(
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
fn render_rail_fade(top: bool, theme: Theme) -> impl IntoElement {
    let base = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(20.))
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
fn render_rail_preview(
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
        .px(px(15.))
        .py(DynamicSpacing::Base12.px(&theme))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(
            div()
                .text_size(TextSize::XSmall.px(&theme))
                .line_height(theme.ui_px(14.))
                .text_color(theme.text_muted)
                .child(tr!(
                    "transcript_view.turn_of_total_hint",
                    current = turn_number,
                    total = turn_total
                )),
        )
        .child(
            div()
                .w_full()
                .truncate()
                .text_size(TextSize::Default.px(&theme))
                .line_height(theme.ui_px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child(crate::app::helpers::one_line(prompt)),
        )
        .when(!response.is_empty(), |card| {
            card.child(
                div()
                    .w_full()
                    .max_h(px(60.))
                    .overflow_hidden()
                    .whitespace_normal()
                    .text_size(TextSize::Default.px(&theme))
                    .line_height(theme.ui_px(20.))
                    .text_color(theme.text_muted)
                    .child(response.to_string()),
            )
        })
}

/// One-time affordance hint beside the rail: teaches what the ticks are,
/// that they jump, and the keyboard mirror — then never shows again on
/// this install (dismissed by use, click, or TTL).
fn render_rail_hint(
    theme: Theme,
    rail_hint_dismissed: Rc<Cell<bool>>,
    rail_hint_shown_at: Rc<Cell<Option<Instant>>>,
) -> impl IntoElement {
    div()
        .id(ElementId::Name("rail-hint".into()))
        .absolute()
        .left(px(NAVIGATION_RAIL_WIDTH + NAVIGATION_RAIL_CONTENT_GAP))
        .top_0()
        .w(px(216.))
        .elevation_2(&theme)
        .px(px(13.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base03.px(&theme))
        .cursor_pointer()
        .child(
            div()
                .text_size(TextSize::Small.px(&theme))
                .line_height(theme.ui_px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child(tr!("transcript_view.jump_between_turns")),
        )
        .child(
            div()
                .text_size(TextSize::Small.px(&theme))
                .line_height(theme.ui_px(16.))
                .text_color(theme.text_muted)
                .child(tr!(
                    "transcript_view.click_a_line_or_press_to_revisit_any_prompt"
                )),
        )
        .on_click(move |_, _, cx| {
            crate::transcript::dismiss_rail_hint_state(&rail_hint_dismissed, &rail_hint_shown_at);
            cx.refresh_windows();
        })
}








































































/// The quiet timestamp chip in a message/run footer.
fn footer_time_stamp(text: String, theme: Theme) -> AnyElement {
    div()
        .flex_none()
        .h(FOOTER_BUTTON.height(&theme))
        .px(DynamicSpacing::Base04.px(&theme))
        .flex()
        .items_center()
        .text_size(TextSize::Small.px(&theme))
        .line_height(BufferLineHeight::Standard.relative())
        .text_color(theme.text_muted)
        .child(text)
        .into_any_element()
}

/// Message footer: persistent quiet copy button, and on an assistant turn a
/// fork button, plus a timestamp stamp and, when pi reports usage, a compact
/// `↑in ↓out · $cost` metric. Hovering the metric opens the full
/// token/cache/cost breakdown. `fork` is ignored for a right-aligned user
/// bubble — forking branches from an assistant reply.
#[allow(clippy::too_many_arguments)]
fn render_message_footer(
    copy_text: String,
    ix: usize,
    stamp: Option<AnyElement>,
    usage: Option<MessageUsage>,
    generation: Option<Duration>,
    copied: bool,
    align_right: bool,
    theme: Theme,
    copied_at: Rc<RefCell<HashMap<usize, Instant>>>,
    hovered_usage: Rc<Cell<Option<usize>>>,
    fork: Option<ForkOpener>,
) -> impl IntoElement {
    let button = icon_button_frame(
        div().id(ElementId::NamedInteger("copy-response".into(), ix as u64)),
        &theme,
        FOOTER_BUTTON,
    )
    .tip(tr!("transcript.copy_message"))
    .cursor_pointer()
    .hover(|style| style.bg(theme.overlay_strong))
    .child(glyph(
        if copied {
            "icons/check.svg"
        } else {
            "icons/copy.svg"
        },
        FOOTER_BUTTON.icon_size().px(&theme),
        if copied {
            theme.success
        } else {
            theme.text_muted
        },
    ))
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
        copied_at.borrow_mut().insert(ix, Instant::now());
        cx.refresh_windows();
    });
    let mut footer = div()
        .h(FOOTER_BUTTON.height(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base01.px(&theme))
        .when(align_right, |row| row.justify_end());
    if align_right {
        // Right-aligned footer: timestamp first, then actions.
        if let Some(stamp) = stamp {
            footer = footer.child(stamp);
        }
        footer = footer.child(button);
    } else {
        footer = footer.child(button);
        if let Some(fork) = fork {
            footer = footer.child(fork_session_button(ix, theme, fork));
        }
        if let Some(stamp) = stamp {
            footer = footer.child(stamp);
        }
    }
    if let Some(metric) = usage_metric(usage, generation, ix, theme, hovered_usage) {
        footer = footer.child(metric);
    }
    footer
}

/// Fork the conversation through this assistant reply. Sits beside Copy on
/// a settled assistant footer (and the tail summary that owns that footer).
fn fork_session_button(ix: usize, theme: Theme, fork: ForkOpener) -> impl IntoElement {
    icon_button_frame(
        div().id(ElementId::NamedInteger("fork-session".into(), ix as u64)),
        &theme,
        FOOTER_BUTTON,
    )
    .tip(tr!("transcript.fork_session"))
    .cursor_pointer()
    .hover(|style| style.bg(theme.overlay_strong))
    .child(glyph(
        "icons/git-fork.svg",
        FOOTER_BUTTON.icon_size().px(&theme),
        theme.text_muted,
    ))
    .on_click(move |_, window, cx| {
        fork(ix, window, cx);
    })
}

/// Compact `↑in ↓out · $cost` footer metric with a hover breakdown card.
/// `None` when the turn has no reported usage, so the footer stays clean.
fn usage_metric(
    usage: Option<MessageUsage>,
    generation: Option<Duration>,
    ix: usize,
    theme: Theme,
    hovered_usage: Rc<Cell<Option<usize>>>,
) -> Option<AnyElement> {
    let usage = usage?;
    let hovered = hovered_usage.get() == Some(ix);
    let label = {
        let mut label = format!(
            "↑{} ↓{}",
            format_tokens(usage.input),
            format_tokens(usage.output)
        );
        if usage.cache_read > 0 {
            if let Some(percent) = usage.cache_read_percent() {
                label.push_str(&tr!(
                    "transcript_view.cached_share",
                    percent = hit_percent_label(percent)
                ));
            }
        }
        if let Some(cost) = usage.cost.filter(|cost| *cost > 0.0) {
            label.push_str(" · ");
            label.push_str(&format_message_cost(cost));
        }
        if let Some(tps) = generation_tps(&usage, generation) {
            label.push_str(" · ");
            label.push_str(&tr!("transcript_view.tps_value", rate = format_tps(tps)));
        }
        label
    };
    let mut metric = div()
        .id(ElementId::NamedInteger("usage-metric".into(), ix as u64))
        .relative()
        .ml(DynamicSpacing::Base06.px(&theme))
        .h(FOOTER_BUTTON.height(&theme))
        .flex()
        .items_center()
        .text_size(TextSize::Small.px(&theme))
        .line_height(BufferLineHeight::Standard.relative())
        .text_color(theme.text_muted)
        .child(label)
        .on_hover(move |is_hovered, _, cx| {
            let next = if *is_hovered { Some(ix) } else { None };
            if hovered_usage.get() != next {
                hovered_usage.set(next);
                cx.refresh_windows();
            }
        });
    if hovered {
        metric = metric.child(
            div()
                .absolute()
                .bottom_full()
                .left_0()
                .mb(popover::MENU_OFFSET)
                .child(deferred(usage_breakdown_card(&usage, generation, theme))),
        );
    }
    Some(metric.into_any_element())
}

/// Hover card: the full per-turn token/cache/cost breakdown behind the
/// compact footer metric.
fn usage_breakdown_card(
    usage: &MessageUsage,
    generation: Option<Duration>,
    theme: Theme,
) -> AnyElement {
    let cost = usage
        .cost
        .map(format_message_cost)
        .unwrap_or_else(|| "—".into());
    div()
        .w(px(224.))
        .elevation_2(&theme)
        .px(DynamicSpacing::Base12.px(&theme))
        .py(DynamicSpacing::Base08.px(&theme))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base06.px(&theme))
        .child(
            div()
                .text_size(TextSize::Small.px(&theme))
                .text_color(theme.text_muted)
                .child(tr!("transcript_view.message_usage")),
        )
        .child(usage_metric_row(
            "icons/usage-input.svg",
            tr!("transcript.input"),
            format_tokens(usage.input),
            theme,
        ))
        .child(usage_metric_row(
            "icons/usage-output.svg",
            tr!("transcript.output"),
            format_tokens(usage.output),
            theme,
        ))
        .child(usage_metric_row(
            "icons/cache-read.svg",
            tr!("transcript.cache_read"),
            cache_read_label(usage),
            theme,
        ))
        .child(usage_metric_row(
            "icons/cache-write.svg",
            tr!("transcript.cache_write"),
            format_tokens(usage.cache_write),
            theme,
        ))
        .child(div().w_full().h(px(1.)).bg(theme.border))
        .child(usage_metric_row(
            "icons/usage-total.svg",
            tr!("transcript.total"),
            format_tokens(usage.total),
            theme,
        ))
        .children(generation_tps(usage, generation).map(|tps| {
            usage_metric_row(
                "icons/usage-output.svg",
                tr!("transcript_view.rate"),
                tr!("transcript_view.tps_value", rate = format_tps(tps)),
                theme,
            )
        }))
        .child(usage_metric_row(
            "icons/usage-cost.svg",
            "Cost",
            cost,
            theme,
        ))
        .into_any_element()
}

fn usage_metric_row(
    icon_path: &'static str,
    label: impl Into<SharedString>,
    value: String,
    theme: Theme,
) -> impl IntoElement {
    let label = label.into();
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base06.px(&theme))
        .child(glyph(
            icon_path,
            IconSize::Small.px(&theme),
            theme.text_muted,
        ))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(TextSize::Small.px(&theme))
                .text_color(theme.text_muted)
                .whitespace_nowrap()
                .child(label),
        )
        .child(
            div()
                .text_size(TextSize::Small.px(&theme))
                .text_color(theme.text_primary)
                .whitespace_nowrap()
                .child(value),
        )
}

/// `40.0K · 89% hit` for the cache-read row: the token count plus the
/// provider cache hit rate over prompt tokens (`None` when the prompt was
/// empty, so no meaningless `0%`).
fn cache_read_label(usage: &MessageUsage) -> String {
    let tokens = format_tokens(usage.cache_read);
    match usage.cache_read_percent() {
        Some(percent) => tr!(
            "transcript_view.hit_share",
            tokens = tokens,
            percent = hit_percent_label(percent)
        ),
        None => tokens,
    }
}

/// Per-message costs are usually fractions of a cent, so show four decimals
/// below one cent rather than collapsing every row to `<$0.01`.
fn format_message_cost(cost: f64) -> String {
    if !cost.is_finite() || cost <= 0.0 {
        "$0.00".into()
    } else if cost < 0.01 {
        format!("${cost:.4}")
    } else if cost < 100.0 {
        format!("${cost:.2}")
    } else {
        format!("${cost:.0}")
    }
}

/// Local `HH:MM` for an epoch-millis stamp; `None` when it cannot be resolved.
fn format_time(millis: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%H:%M").to_string())
}


fn fold_label(elapsed: Option<Duration>) -> String {
    match elapsed {
        Some(duration) => tr!(
            "transcript_view.worked_for",
            duration = format_duration(duration)
        ),
        None => tr!("transcript.worked"),
    }
}

/// Spoken duration units: `5 minutes 41 seconds`.
fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs().max(1);
    if secs < 60 {
        return spoken_unit(secs, "s");
    }
    if secs < 3_600 {
        let minutes = secs / 60;
        let remaining = secs % 60;
        let first = spoken_unit(minutes, "m");
        return if remaining > 0 {
            format!("{} {}", first, spoken_unit(remaining, "s"))
        } else {
            first
        };
    }
    let hours = secs / 3_600;
    let minutes = (secs % 3_600) / 60;
    let first = spoken_unit(hours, "h");
    if minutes > 0 {
        format!("{} {}", first, spoken_unit(minutes, "m"))
    } else {
        first
    }
}

/// One spoken duration unit in the active locale: "1 second" / "7 minutes".
fn spoken_unit(count: u64, kind: &str) -> String {
    let word = if count == 1 {
        match kind {
            "s" => tr!("transcript_view.second"),
            "m" => tr!("transcript_view.minute"),
            _ => tr!("transcript_view.hour"),
        }
    } else {
        match kind {
            "s" => tr!("transcript_view.seconds"),
            "m" => tr!("transcript_view.minutes"),
            _ => tr!("transcript_view.hours"),
        }
    };
    format!("{} {}", count, word)
}

fn render_turn_fold(
    ix: usize,
    expanded: bool,
    elapsed: Option<Duration>,
    theme: Theme,
    expanded_turns: Rc<RefCell<HashSet<usize>>>,
    scroller: MessageScrollerState,
) -> impl IntoElement {
    let label = fold_label(elapsed);
    div()
        .debug_selector(move || format!("turn-fold-{ix}"))
        .w_full()
        .h(px(24.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().h(px(1.)).flex_1().bg(theme.border))
        .child(
            button_frame(
                div().id(ElementId::NamedInteger("turn-fold".into(), ix as u64)),
                &theme,
                ButtonSize::Default,
            )
            .group(BUTTON_GROUP)
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_muted)
            .hover(|style| style.text_color(theme.text_secondary))
            .child(label)
            .child(glyph(
                if expanded {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                },
                IconSize::XSmall.px(&theme),
                theme.text_muted,
            ))
            .on_click(move |_, _, cx| {
                toggle_index(&expanded_turns, ix);
                scroller.remeasure_toggle(ix);
                cx.refresh_windows();
            }),
        )
        .child(div().h(px(1.)).flex_1().bg(theme.border))
}

fn working_wave_dots(theme: Theme, elapsed_ms: u128) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base03.px(&theme))
        .children((0..3).map(move |i| {
            let phase = ((elapsed_ms / 180) + i as u128 * 2) % 6;
            let on = phase < 3;
            div()
                .size(px(4.))
                .rounded_full()
                .bg(if on { theme.accent } else { theme.border })
        }))
}

/// What the agent is doing right now, for the live indicator: "Running
/// cargo test", "Reading src/auth.rs", "Thinking…". Derived from the live
/// step's latest tool so the status names real work, never a bare spinner.
fn working_activity_label(step: &Step) -> Option<String> {
    if let Some(tool) = step.tools.last() {
        let detail = activity_preview(tool);
        let verb = match tool.name.as_str() {
            "bash" | "shell" | "terminal" | "exec" | "run" => {
                tr!("transcript_view.verb_running")
            }
            "read" | "view" => tr!("transcript_view.verb_reading"),
            "grep" | "find" | "glob" | "search" => tr!("transcript_view.verb_searching"),
            "edit" | "write" => tr!("transcript_view.verb_editing"),
            other => {
                let action = activity_action_label(other);
                return Some(if detail.is_empty() {
                    tr!("transcript_view.using_tool", action = action)
                } else {
                    format!("{action} {detail}")
                });
            }
        };
        return Some(if detail.is_empty() {
            verb
        } else {
            format!("{verb} {detail}")
        });
    }
    // Reasoning is only the current activity while the step has no answer
    // text yet; once the model is writing, the thinking phase is over.
    if !step.thinking.is_empty() && step.text.trim().is_empty() {
        return Some(tr!("transcript_view.thinking_ellipsis"));
    }
    None
}

/// Quiet end-of-turn marker for a cancelled generation: a stop glyph and
/// "Stopped" in the meta color. Sits where the working indicator was.
fn render_stopped_marker(theme: Theme) -> impl IntoElement {
    div()
        .debug_selector(|| "stopped-marker".to_string())
        .h(px(22.))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .child(glyph(
            "icons/stop.svg",
            IconSize::XSmall.px(&theme),
            theme.text_muted,
        ))
        .child(
            div()
                .text_size(TextSize::Default.px(&theme))
                .line_height(theme.ui_px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_muted)
                .child(tr!("transcript_view.stopped")),
        )
}

fn render_working_indicator(
    elapsed: Duration,
    activity: Option<String>,
    tps: Option<f64>,
    theme: Theme,
) -> impl IntoElement {
    // Name the current activity when we know it; the elapsed time stays so
    // a long-running command still reads as progress, not a hang. When the
    // row is producing output, the rate rides alongside as `· 42 tok/s`.
    let timing = match tps {
        Some(tps) => tr!(
            "transcript_view.working_for_with_rate",
            duration = format_working_elapsed(elapsed),
            rate = format_tps(tps)
        ),
        None => tr!(
            "transcript_view.working_for",
            duration = format_working_elapsed(elapsed)
        ),
    };
    let label = match activity {
        Some(activity) => format!("{activity} · {timing}"),
        None => timing,
    };
    let label_size = TextSize::Default.px(&theme);
    let label_line = TextSize::Default.line_height(&theme);
    // The live label carries the sidebar's running-session shimmer — the same
    // accent band sweeping across the ink. Reduce-motion keeps the accent
    // signal without the perpetual sweep.
    let label_el: AnyElement = if theme.ui.reduce_motion {
        div()
            .min_w_0()
            .truncate()
            .text_size(label_size)
            .line_height(label_line)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.accent_text)
            .child(label)
            .into_any_element()
    } else {
        ShimmerText::new(label, theme.text_muted, theme.accent)
            .with_animation(
                ElementId::NamedInteger("working-shimmer".into(), 0),
                Animation::new(Duration::from_millis(2000)).repeat(),
                |mut text, delta| {
                    text.phase = delta;
                    text
                },
            )
            .into_any_element()
    };
    div()
        // The row needs a definite width: the shimmer paints at `width: 100%`
        // of its wrapper, so an indefinite (shrink-to-fit) row would collapse
        // the label — timer and all — to nothing.
        .debug_selector(|| "working-indicator".to_string())
        .w_full()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .child(working_wave_dots(theme, elapsed.as_millis()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(label_size)
                .line_height(label_line)
                .font_weight(FontWeight::SEMIBOLD)
                .child(label_el),
        )
}

/// Compact working-elapsed form: `12s` / `5m 41s` / `1h 2m`.
fn format_working_elapsed(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3_600 {
        let minutes = secs / 60;
        let remaining = secs % 60;
        return if remaining > 0 {
            format!("{minutes}m {remaining}s")
        } else {
            format!("{minutes}m")
        };
    }
    let hours = secs / 3_600;
    let minutes = (secs % 3_600) / 60;
    if minutes > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{hours}h")
    }
}

/// Output tokens a streaming row has produced so far: the provider's latest
/// cumulative `usage.output` when it reports one, else a `chars/4` estimate
/// over the live text (reasoning included — reasoning is a subset of the
/// provider's output).
fn streamed_output_tokens(message: &ChatMessage) -> u64 {
    if let Some(usage) = message.usage() {
        if usage.output > 0 {
            return usage.output;
        }
    }
    let chars: usize = message
        .steps
        .iter()
        .map(|step| step.text.chars().count() + step.thinking.chars().count())
        .sum();
    (chars / 4) as u64
}

/// The denominator for a streaming turn's rate. Settled steps contribute
/// pi's `durationMs` (or their client fallback); the step still streaming
/// contributes the time since its own request began. The numerator
/// ([`streamed_output_tokens`]) is turn-cumulative, so the clock must be too
/// — otherwise a step after a tool call would divide the whole run's tokens
/// by only its own elapsed time.
fn live_generation_clock(
    message: &ChatMessage,
    streaming_elapsed: Option<Duration>,
) -> Option<Duration> {
    let last = message.steps.len().checked_sub(1)?;
    let mut total = Duration::ZERO;
    let mut any = false;
    for (ix, step) in message.steps.iter().enumerate() {
        let clock = if ix == last {
            streaming_elapsed.or(step.generation_time)
        } else {
            step.duration.or(step.generation_time)
        };
        if let Some(clock) = clock {
            total += clock;
            any = true;
        }
    }
    any.then_some(total)
}

/// Tokens per second for a streaming row, or `None` before a rate is
/// meaningful (under a second of the turn elapsed, or no output yet). The
/// caller passes the turn's request clock (`turn_start`) — the same basis as
/// pi's settled `durationMs` — so the two figures agree.
fn streaming_tps(message: &ChatMessage, elapsed: Option<Duration>) -> Option<f64> {
    let elapsed = elapsed?;
    let secs = elapsed.as_secs_f64();
    if secs < 1.0 {
        return None;
    }
    let tokens = streamed_output_tokens(message);
    (tokens > 0).then(|| tokens as f64 / secs)
}

/// Settled output rate: output tokens over pi's measured call duration
/// (its `durationMs`, or the client-measured fallback) — prefill plus
/// decode. `None` when there is no measurable rate.
fn generation_tps(usage: &MessageUsage, generation: Option<Duration>) -> Option<f64> {
    let secs = generation?.as_secs_f64();
    if secs < 1.0 || usage.output == 0 {
        return None;
    }
    Some(usage.output as f64 / secs)
}

/// Compact rate label: whole numbers at 10+ (`42`), one decimal below
/// (`7.4`).
fn format_tps(tps: f64) -> String {
    if !tps.is_finite() || tps <= 0.0 {
        return "0".into();
    }
    if tps >= 10.0 {
        format!("{tps:.0}")
    } else {
        format!("{tps:.1}")
    }
}

/// The URL a fetch-style tool was invoked with. `None` for other tools.
fn tool_url(tool: &ToolCall) -> Option<String> {
    if !matches!(
        tool.name.as_str(),
        "web_fetch" | "webfetch" | "fetch" | "open_url" | "browse"
    ) {
        return None;
    }
    tool.args
        .as_ref()?
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The query a web-search tool was invoked with. `None` for other tools.
fn tool_search_query(tool: &ToolCall) -> Option<String> {
    if !matches!(
        tool.name.as_str(),
        "web_search" | "websearch" | "search_web" | "browse"
    ) {
        return None;
    }
    tool.args
        .as_ref()?
        .get("query")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// A URL as it reads in a card header: scheme and a leading `www.` dropped.
fn display_url(url: &str) -> &str {
    let url = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    url.strip_prefix("www.").unwrap_or(url)
}

/// File-content tools whose header preview is one file path — the tools
/// that get the file's devicon.
fn file_preview_path(tool: &ToolCall) -> Option<&str> {
    match tool.name.as_str() {
        "read" | "view" | "edit" | "write" => tool.path.as_deref(),
        _ => None,
    }
}

fn activity_preview(tool: &ToolCall) -> String {
    if let Some(path) = &tool.path {
        return path.clone();
    }
    // A fetch tool's arguments JSON would show `{"url":"…"}` and a search
    // tool's `{"query":"…"}`; the URL/query itself is the fact to show.
    if let Some(url) = tool_url(tool) {
        return display_url(&url).to_string();
    }
    if let Some(query) = tool_search_query(tool) {
        return query;
    }
    // The codemode tool takes a JavaScript source string; show its first
    // non-empty line like a command preview instead of the raw JSON args.
    if tool.name == "codemode" {
        if let Some(code) = tool
            .args
            .as_ref()
            .and_then(|args| args.get("code"))
            .and_then(Value::as_str)
        {
            let first = code
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("");
            return snippet(first.trim(), 72);
        }
    }
    // A command tool's pi summary is the raw JSON arguments; show the shell
    // command itself in the header instead of `{"command":"…"}`.
    let summary = tool_command(tool).unwrap_or_else(|| tool.summary.clone());
    // Headers are single-line. A literal newline in a heredoc would make
    // the fixed-height preview paint several clipped lines; full arguments
    // and copy still use the original command.
    snippet(&summary, 72)
}

/// The shell command a command-running tool was invoked with, when the tool
/// carries one in its arguments. `None` for edit/read/other tools.
fn tool_command(tool: &ToolCall) -> Option<String> {
    if !matches!(
        tool.name.as_str(),
        "bash" | "shell" | "terminal" | "exec" | "run"
    ) {
        return None;
    }
    tool.args
        .as_ref()?
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn render_line_delta(added: u64, removed: u64, theme: Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(DynamicSpacing::Base06.px(&theme))
        .text_size(TextSize::Small.px(&theme))
        .line_height(TextSize::Small.line_height(&theme))
        .child(
            div()
                .flex_none()
                .text_color(theme.success)
                .child(format!("+{added}")),
        )
        .child(
            div()
                .flex_none()
                .text_color(theme.error)
                .child(format!("-{removed}")),
        )
}

// ── Markdown ────────────────────────────────────────────────────────────────
// Markdown styling: 14px/24px body. Cursor's conversation line is 22, but
// GPUI paints inline-code backgrounds on the whole line box, so 14/22 lets a
// wrapped line's wash paint through the line above (see `paragraph_text`).
// Headings follow the agent-transcript ems at a 1.42 line height:
// h1/h2/h3/h4 at 20/28, 18/26, 17/24, 14/20. `ml-5` lists with hanging indents,
// `border-l-2` blockquotes, mono inline-code chips, rounded pre blocks,
// and clickable underlined links.




















































/// Footer stamp for the changed-files summary: `Today 1:15 PM`,
/// `Yesterday 6:07 PM`, then a short date (`Sep 6`) once past yesterday.
fn summary_time_label(millis: i64) -> String {
    summary_time_label_at(millis, chrono::Local::now())
}

fn summary_time_label_at(millis: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::{DateTime, Local, TimeZone};
    let Some(utc) = DateTime::from_timestamp_millis(millis) else {
        return String::new();
    };
    let dt: DateTime<Local> = Local.from_utc_datetime(&utc.naive_local());
    let days = (now.date_naive() - dt.date_naive()).num_days();
    let clock = dt.format("%-I:%M %p");
    match days {
        0 => tr!("transcript_view.today_clock", clock = clock.to_string()),
        1 => tr!("transcript_view.yesterday_clock", clock = clock.to_string()),
        _ => dt.format("%b %-d").to_string(),
    }
}

fn changed_files_title(count: usize) -> String {
    if count == 1 {
        tr!("transcript_view.changed_file_one", count = count)
    } else {
        tr!("transcript_view.changed_file_other", count = count)
    }
}

/// Show a changed-file path relative to the session workspace when possible.
fn workspace_relative_path(path: &str, workspace: Option<&Path>) -> String {
    let path = Path::new(path);
    if let Some(root) = workspace {
        if path.is_absolute() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel = rel.to_string_lossy();
                let rel = rel.trim_start_matches(['/', '\\']);
                if !rel.is_empty() {
                    return rel.replace('\\', "/");
                }
            }
        }
    }
    path.to_string_lossy().replace('\\', "/")
}

/// End-of-task changed-files summary: a hairlined group on the transcript
/// canvas (canvas fill — not a raised/shadowed slab), "Changed N files"
/// with a ±delta underneath, a Review chip, and roomy file rows. Shows 3
/// rows; expanded shows up to 12 with a clip note.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_changed_files(
    files: &[(String, u64, u64)],
    theme: Theme,
    nerd: Option<&SharedString>,
    message_ix: usize,
    workspace: Option<&Path>,
    expanded: bool,
    expanded_files: Rc<RefCell<HashSet<usize>>>,
    scroller: MessageScrollerState,
    review_changes: Option<ReviewOpener>,
) -> impl IntoElement {
    const EXPANDED_PREVIEW_LIMIT: usize = 12;
    let additions: u64 = files.iter().map(|(_, added, _)| *added).sum();
    let deletions: u64 = files.iter().map(|(_, _, removed)| *removed).sum();
    let title = changed_files_title(files.len());
    let can_expand = files.len() > CHANGED_FILES_PREVIEW_LIMIT;
    let visible = if expanded {
        files.len().min(EXPANDED_PREVIEW_LIMIT)
    } else {
        files.len().min(CHANGED_FILES_PREVIEW_LIMIT)
    };

    let mut rows = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(theme.border_subtle);
    for (path, added, removed) in files.iter().take(visible) {
        let label = workspace_relative_path(path, workspace);
        rows = rows.child(
            div()
                .h(px(32.))
                .px(px(14.))
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base08.px(&theme))
                .child(file_glyph(
                    path,
                    theme.mode == ThemeMode::Dark,
                    nerd,
                    IconSize::Small.px(&theme),
                    file_badge(path, theme),
                ))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(TextSize::Small.px(&theme))
                        .line_height(theme.ui_px(16.))
                        .text_color(theme.text_secondary)
                        .child(label),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(TextSize::XSmall.px(&theme))
                        .text_color(theme.success)
                        .child(format!("+{added}")),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(TextSize::XSmall.px(&theme))
                        .text_color(theme.error)
                        .child(format!("-{removed}")),
                ),
        );
    }

    // Review affordance: opens the changed-files diff in the right side
    // pane's Review tab (no external editor hop).
    let review = review_changes.map(|review| {
        button_frame(
            div().id(ElementId::NamedInteger(
                "review-changes".into(),
                message_ix as u64,
            )),
            &theme,
            ButtonSize::Medium,
        )
        .border_1()
        .border_color(theme.border)
        .raised(theme.surface_elevated, &theme)
        .cursor_pointer()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text_secondary)
        .hover(|style| {
            style
                .raised(theme.surface_hover, &theme)
                .text_color(theme.text_primary)
        })
        .child(glyph(
            "icons/file-diff.svg",
            ButtonSize::Medium.icon_size().px(&theme),
            theme.text_muted,
        ))
        .child(tr!("transcript_view.review"))
        .on_click(move |_, window, cx| review(window, cx))
    });

    let mut header = div()
        .min_h(px(56.))
        .px(px(14.))
        .py(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .size(px(28.))
                .flex_none()
                .rounded(Radius::Large.px(&theme))
                .bg(theme.surface_elevated)
                .border_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_center()
                .child(glyph(
                    "icons/file-diff.svg",
                    IconSize::Small.px(&theme),
                    theme.text_secondary,
                )),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(TextSize::Default.px(&theme))
                        .line_height(theme.ui_px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .mt(px(2.))
                        .flex()
                        .gap(DynamicSpacing::Base06.px(&theme))
                        .text_size(TextSize::Small.px(&theme))
                        .line_height(theme.ui_px(14.))
                        .child(
                            div()
                                .text_color(theme.success)
                                .child(format!("+{additions}")),
                        )
                        .child(div().text_color(theme.error).child(format!("-{deletions}"))),
                ),
        );
    if let Some(review) = review {
        header = header.child(review);
    }

    let mut card = div()
        .w_full()
        .min_w_0()
        .rounded(panel::RADIUS.px(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .overflow_hidden()
        .child(header)
        .child(rows);

    if can_expand {
        let remaining = files.len() - CHANGED_FILES_PREVIEW_LIMIT;
        let label = if expanded {
            tr!("transcript_view.show_fewer_files")
        } else if remaining == 1 {
            tr!("transcript_view.show_one_more_file")
        } else {
            tr!("transcript_view.show_more_files", count = remaining)
        };
        let clipped = expanded && files.len() > EXPANDED_PREVIEW_LIMIT;
        let mut toggle = div()
            .id(ElementId::NamedInteger(
                "changed-files-toggle".into(),
                message_ix as u64,
            ))
            .h(px(34.))
            .px(px(14.))
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base06.px(&theme))
            .cursor_pointer()
            .text_size(TextSize::Small.px(&theme))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_secondary)
            .hover(|style| style.bg(theme.surface_hover).text_color(theme.text_primary))
            .child(label);
        if clipped {
            toggle = toggle.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::NORMAL)
                    .text_size(TextSize::Small.px(&theme))
                    .text_color(theme.text_muted)
                    .child(tr!(
                        "transcript_view.showing_first_of",
                        limit = EXPANDED_PREVIEW_LIMIT,
                        total = files.len()
                    )),
            );
        }
        card = card.child(
            toggle
                .child(div().flex_1())
                .child(glyph(
                    if expanded {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    },
                    IconSize::XSmall.px(&theme),
                    theme.text_muted,
                ))
                .on_click(move |_, _, cx| {
                    toggle_index(&expanded_files, message_ix);
                    scroller.remeasure_toggle(message_ix);
                    cx.refresh_windows();
                }),
        );
    }

    card
}








#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::inline_spans;

    #[test]
    fn conversation_measure_keeps_aside_on_the_ui_scale() {
        let theme = Theme::dark().with_ui(crate::theme::UiPrefs {
            ui_font_size: 14.,
            editor_font_size: 16.,
            ..crate::theme::UiPrefs::default()
        });
        // Body, headings, and aside ride UI size. Code fences ride Editor Size.
        assert_eq!(theme.body_px(), gpui::px(14.));
        assert_eq!(theme.body_line_px(), gpui::px(24.));
        assert_eq!(theme.aside_px(), gpui::px(12.));
        assert_eq!(theme.aside_line_px(), gpui::px(18.));
        assert_eq!(theme.code_block_px(), gpui::px(16.));
        let code_line = f32::from(theme.code_block_line_px());
        assert!((code_line - 20. * 16. / 13.).abs() < 0.05, "{code_line}");
        let (h1, h1_line) = theme.heading_px(1);
        assert_eq!(h1, gpui::px(20.));
        assert_eq!(h1_line, gpui::px(28.));
    }

    #[test]
    fn fold_label_falls_back_without_elapsed() {
        assert_eq!(fold_label(None), "Worked");
        assert_eq!(
            fold_label(Some(Duration::from_secs(341))),
            "Worked for 5 minutes 41 seconds"
        );
    }

    #[test]
    fn step_thinking_duration_prefers_live_and_estimates_on_reload() {
        let step = |thinking: &str, timestamp: Option<i64>, duration: Option<Duration>| Step {
            thinking: thinking.into(),
            timestamp,
            thinking_duration: duration,
            ..Step::default()
        };
        // A measured duration always wins over the timestamp estimate.
        let live = vec![
            step("a", Some(1_000), Some(Duration::from_millis(2_500))),
            step("b", Some(9_999), None),
        ];
        assert_eq!(
            step_thinking_duration(&live, 0),
            Some(Duration::from_millis(2_500))
        );
        // Reload: estimated from the gap to the next step's timestamp.
        let reload = vec![step("a", Some(1_000), None), step("b", Some(4_500), None)];
        assert_eq!(
            step_thinking_duration(&reload, 0),
            Some(Duration::from_millis(3_500))
        );
        // The last step has no following timestamp to measure against.
        assert_eq!(step_thinking_duration(&reload, 1), None);
        // A step without reasoning has no duration at all.
        let no_think = vec![step("", Some(1_000), None), step("b", Some(2_000), None)];
        assert_eq!(step_thinking_duration(&no_think, 0), None);
    }

    #[test]
    fn split_thinking_scroll_keeps_the_event_until_the_card_is_already_at_the_edge() {
        // Mid-card: the full delta stays on the card.
        assert_eq!(
            split_thinking_scroll(px(-40.), px(100.), px(-10.)),
            (px(-50.), px(0.))
        );
        // Five pixels short of the bottom: this event lands on the edge and
        // does not hand the leftover to the transcript.
        assert_eq!(
            split_thinking_scroll(px(-95.), px(100.), px(-10.)),
            (px(-100.), px(0.))
        );
        // Already at the bottom: the whole delta goes to the transcript.
        assert_eq!(
            split_thinking_scroll(px(-100.), px(100.), px(-10.)),
            (px(-100.), px(-10.))
        );
        // Five pixels short of the top, scrolling up: stop on the edge.
        assert_eq!(
            split_thinking_scroll(px(-5.), px(100.), px(10.)),
            (px(0.), px(0.))
        );
        // Already at the top: the whole delta goes to the transcript.
        assert_eq!(
            split_thinking_scroll(px(0.), px(100.), px(10.)),
            (px(0.), px(10.))
        );
        // A card that cannot scroll forwards everything.
        assert_eq!(
            split_thinking_scroll(px(0.), px(0.), px(-10.)),
            (px(0.), px(-10.))
        );
        // A fractional max that the card is already sitting on. Reconstructing
        // the pre-event offset must not look like room to travel.
        assert_eq!(
            split_thinking_scroll(px(-137.42), px(137.42), px(-3.7)),
            (px(-137.42), px(-3.7))
        );
    }

    #[test]
    fn a_snapshot_at_either_edge_hands_the_whole_event_to_the_parent() {
        // The built-in scroller has already added one notch. 18px is the
        // card's line height; three lines is a Windows wheel notch.
        let notch = px(54.);
        assert_eq!(
            split_wheel_since_snapshot(px(0.), notch, px(200.)),
            Some((px(0.), notch))
        );
        assert_eq!(
            split_wheel_since_snapshot(px(-200.), px(-200.) - notch, px(200.)),
            Some((px(-200.), -notch))
        );
        // Five pixels short of the top, or of the bottom: this notch stops
        // on the edge and the parent is left alone.
        assert_eq!(
            split_wheel_since_snapshot(px(-5.), px(-5.) + notch, px(200.)),
            Some((px(0.), px(0.)))
        );
        assert_eq!(
            split_wheel_since_snapshot(px(-195.), px(-195.) - notch, px(200.)),
            Some((px(-200.), px(0.)))
        );
        assert_eq!(
            split_wheel_since_snapshot(px(-40.), px(-40.), px(200.)),
            None
        );
    }

    #[test]
    fn guessing_the_line_height_hides_an_edge_the_snapshot_still_sees() {
        // Painted line height is 18px, so the card actually moved 54px.
        // `window.line_height()` at event time is about 26px, and subtracting
        // 3 * 26 from the post-event offset invents room that is not there.
        let applied = px(54.);
        let guessed = px(78.);
        let after = applied;
        let wrong_previous = after - guessed;
        assert_eq!(
            split_thinking_scroll(wrong_previous, px(200.), guessed),
            (px(0.), px(0.))
        );
        assert_eq!(
            split_wheel_since_snapshot(px(0.), after, px(200.)),
            Some((px(0.), applied))
        );
    }

    #[test]
    fn a_scroll_that_starts_inside_the_card_keeps_later_events() {
        let notch = px(54.);
        let mut gesture = WheelGesture::default();

        // Five pixels short of the top. This detent stops on the edge.
        // `false` is a line-mode wheel, the classic mouse notch.
        let (clamped, residual) = split_thinking_scroll(px(-5.), px(200.), notch);
        assert_eq!((clamped, residual), (px(0.), px(0.)));
        assert_eq!(
            residual_after_gesture(residual, notch, false, &mut gesture, 0),
            px(0.)
        );

        // The next detent is already at the top, a tenth of a second later.
        // That gap is a new scroll, so the parent receives it.
        let (_clamped, residual) = split_thinking_scroll(px(0.), px(200.), notch);
        assert_eq!(residual, notch);
        assert_eq!(
            residual_after_gesture(residual, notch, false, &mut gesture, 100),
            notch
        );

        // Two notches closer than the tail gap are still one burst. A
        // Windows precision touchpad is reported as line deltas at frame rate.
        let mut burst = WheelGesture::default();
        assert_eq!(
            residual_after_gesture(px(0.), notch, false, &mut burst, 0),
            px(0.)
        );
        assert_eq!(
            residual_after_gesture(notch, notch, false, &mut burst, 40),
            px(0.)
        );

        // The same rule, heading for the bottom.
        let mut down = WheelGesture::default();
        let (clamped, residual) = split_thinking_scroll(px(-195.), px(200.), -notch);
        assert_eq!((clamped, residual), (px(-200.), px(0.)));
        assert_eq!(
            residual_after_gesture(residual, -notch, false, &mut down, 0),
            px(0.)
        );
        let (_clamped, residual) = split_thinking_scroll(px(-200.), px(200.), -notch);
        assert_eq!(residual, -notch);
        assert_eq!(
            residual_after_gesture(residual, -notch, false, &mut down, 100),
            -notch
        );

        // A fresh scroll that is already at the bottom hands its leftover over.
        let mut fresh = WheelGesture::default();
        assert_eq!(
            residual_after_gesture(-notch, -notch, false, &mut fresh, 0),
            -notch
        );

        // A card that cannot scroll never starts a gesture. A precise event
        // a frame later must not latch either, or a trackpad would stick.
        let mut short = WheelGesture::default();
        assert_eq!(
            residual_after_gesture(notch, notch, false, &mut short, 0),
            notch
        );
        assert_eq!(
            residual_after_gesture(notch, notch, true, &mut short, 16),
            notch
        );
    }

    #[test]
    fn a_precise_flick_keeps_momentum_until_the_tail_stops() {
        let mut gesture = WheelGesture::default();
        // The card could still move. Pixel deltas are a trackpad or Magic Mouse.
        assert_eq!(
            residual_after_gesture(px(0.), px(12.), true, &mut gesture, 0),
            px(0.)
        );
        // 80ms is a new mouse notch, and still one coalesced macOS momentum event.
        assert_eq!(
            residual_after_gesture(px(8.), px(8.), true, &mut gesture, 80),
            px(0.)
        );
        // Refresh the fresh hold so it is still open once the card has been
        // sitting on the edge for more than 400ms.
        assert_eq!(
            residual_after_gesture(px(6.), px(6.), true, &mut gesture, 360),
            px(0.)
        );
        // Same small delta: this is the tail, so the parent does not see it,
        // and the hold shrinks to 50ms.
        assert_eq!(
            residual_after_gesture(px(4.), px(4.), true, &mut gesture, 420),
            px(0.)
        );
        // The tail hold is 50ms. Once events stop arriving, the flick is over.
        assert_eq!(
            residual_after_gesture(px(4.), px(4.), true, &mut gesture, 480),
            px(4.)
        );
    }

    #[test]
    fn a_growing_delta_after_the_tail_starts_a_new_scroll() {
        let mut gesture = WheelGesture::default();
        // A precise flick. The card could still move, so this scroll belongs to it.
        assert_eq!(
            residual_after_gesture(px(0.), px(10.), true, &mut gesture, 0),
            px(0.)
        );
        // Still the same flick once the card is at the edge.
        assert_eq!(
            residual_after_gesture(px(10.), px(10.), true, &mut gesture, 250),
            px(0.)
        );
        // The tail is still arriving and the delta did not grow, so the
        // parent still does not see it.
        assert_eq!(
            residual_after_gesture(px(10.), px(10.), true, &mut gesture, 500),
            px(0.)
        );
        // A larger delta this long after the card last moved is a new flick
        // that started on the edge. The parent receives it.
        assert_eq!(
            residual_after_gesture(px(20.), px(20.), true, &mut gesture, 520),
            px(20.)
        );
        // A reversal is not that comparison: the sign changed, so a still-open
        // tail does not treat it as a stronger flick.
        let mut reversed = WheelGesture::default();
        assert_eq!(
            residual_after_gesture(px(0.), px(10.), true, &mut reversed, 0),
            px(0.)
        );
        assert_eq!(
            residual_after_gesture(px(10.), px(10.), true, &mut reversed, 250),
            px(0.)
        );
        assert_eq!(
            residual_after_gesture(px(-30.), px(-30.), true, &mut reversed, 500),
            px(0.)
        );
    }

    #[test]
    fn a_line_burst_stays_one_scroll_when_a_later_notch_is_larger() {
        let mut gesture = WheelGesture::default();
        assert_eq!(
            residual_after_gesture(px(0.), px(10.), false, &mut gesture, 0),
            px(0.)
        );
        // A frame-rate line stream, the way GPUI reports a Windows precision
        // touchpad. Past 400ms the delta jumps; that must not split the scroll.
        let mut now = 16;
        while now <= 416 {
            assert_eq!(
                residual_after_gesture(px(10.), px(10.), false, &mut gesture, now),
                px(0.),
                "{now}"
            );
            now += 16;
        }
        assert_eq!(
            residual_after_gesture(px(30.), px(30.), false, &mut gesture, now),
            px(0.)
        );
    }

    #[test]
    fn thinking_follow_only_detaches_on_an_upward_wheel() {
        // At the card's bottom (or too short to scroll): follow the stream.
        assert_eq!(
            thinking_follow_after(px(-100.), px(100.), px(-10.)),
            Some(true)
        );
        assert_eq!(thinking_follow_after(px(0.), px(0.), px(-10.)), Some(true));
        assert_eq!(thinking_follow_after(px(0.), px(0.), px(10.)), Some(true));
        // Mid-card, a wheel up detaches; a wheel down leaves the choice be.
        assert_eq!(
            thinking_follow_after(px(-50.), px(100.), px(10.)),
            Some(false)
        );
        assert_eq!(thinking_follow_after(px(-50.), px(100.), px(-10.)), None);
        // A wheel up from the bottom moves off it and detaches.
        assert_eq!(
            thinking_follow_after(px(-90.), px(100.), px(10.)),
            Some(false)
        );
    }

    #[test]
    fn thought_body_opens_only_while_streaming_unless_the_reader_chose() {
        let key = (0, 1);
        let none = HashMap::new();
        assert!(thought_body_open(key, true, true, &none));
        assert!(!thought_body_open(key, true, false, &none));
        assert!(!thought_body_open(key, false, true, &none));
        let mut explicit = HashMap::new();
        explicit.insert(key, true);
        assert!(thought_body_open(key, false, false, &explicit));
        explicit.insert(key, false);
        assert!(!thought_body_open(key, true, true, &explicit));
    }

    #[test]
    fn tool_groups_split_on_thoughts_and_answer_text() {
        let tool = || ToolCall {
            name: "bash".into(),
            summary: String::new(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: None,
            output: None,
            failed: false,
            facts: Default::default(),
        };
        let steps = vec![
            Step {
                thinking: "one".into(),
                tools: vec![tool()],
                ..Step::default()
            },
            Step {
                tools: vec![tool()],
                ..Step::default()
            },
            Step {
                thinking: "two".into(),
                tools: vec![tool()],
                ..Step::default()
            },
            Step {
                text: "answer".into(),
                tools: vec![tool()],
                ..Step::default()
            },
        ];
        assert_eq!(tool_group_end(&steps, 0), 2);
        assert_eq!(tool_group_end(&steps, 2), 3);
        assert_eq!(tool_group_end(&steps, 3), 4);
        assert!(group_is_before_answer(&steps, 2));
        assert!(group_is_before_answer(&steps, 3));
        assert!(!group_is_before_answer(&steps, 4));
        assert!(has_pre_answer_tools(&steps));
        let thinking_only = vec![Step {
            thinking: "only".into(),
            ..Step::default()
        }];
        assert!(!has_pre_answer_tools(&thinking_only));
    }

    #[test]
    fn thinking_card_is_at_bottom_within_a_pixel() {
        assert!(thinking_is_at_bottom(px(0.), px(0.)));
        assert!(thinking_is_at_bottom(px(-100.), px(100.)));
        assert!(thinking_is_at_bottom(px(-99.2), px(100.)));
        assert!(!thinking_is_at_bottom(px(-90.), px(100.)));
    }

    #[test]
    fn a_collapsed_thinking_card_does_not_follow() {
        assert_eq!(
            thinking_scroll_action(true, true, false, false),
            ThinkingScroll::Idle
        );
        assert_eq!(
            thinking_scroll_action(true, true, true, true),
            ThinkingScroll::Idle
        );
        assert_eq!(
            thinking_scroll_action(false, false, false, true),
            ThinkingScroll::Idle
        );
        assert_eq!(
            thinking_scroll_action(false, true, false, false),
            ThinkingScroll::Follow
        );
        assert_eq!(
            thinking_scroll_action(false, true, true, false),
            ThinkingScroll::Detached
        );
        assert_eq!(
            thinking_scroll_action(false, true, true, true),
            ThinkingScroll::Rejoin
        );
    }

    #[test]
    fn streaming_open_from_the_switch_is_not_stored_until_the_reader_clicks() {
        let key = (0, 0);
        let mut explicit = HashMap::new();
        assert!(thought_body_open(key, true, true, &explicit));
        assert!(
            explicit.is_empty(),
            "an open card caused by the switch is not written"
        );
        toggle_thought(key, true, true, &mut explicit);
        assert_eq!(explicit.get(&key), Some(&false));
        explicit.insert(key, true);
        assert!(thought_body_open(key, false, false, &explicit));
    }

    #[test]
    fn activity_title_aggregates_every_step() {
        let tool = |name: &str| ToolCall {
            name: name.to_string(),
            summary: String::new(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: None,
            output: None,
            failed: false,
            facts: Default::default(),
        };
        // Two steps' worth of work lands on one summary line — counts span
        // every step instead of one "Ran …" row per step.
        let steps = vec![
            Step {
                thinking: "first".into(),
                tools: vec![tool("edit")],
                ..Step::default()
            },
            Step {
                thinking: "second".into(),
                tools: vec![tool("bash"), tool("read")],
                ..Step::default()
            },
        ];
        assert_eq!(
            activity_title(&steps, false),
            "Ran 1 command · Ran 1 file read · Ran 1 file edit"
        );
        assert_eq!(
            activity_title(&steps, true),
            "Ran 1 command · Ran 1 file read · Ran 1 file edit"
        );
        assert_eq!(activity_title(&[], false), "Worked");
    }

    #[test]
    fn duration_format_matches_spoken_forms() {
        assert_eq!(format_duration(Duration::from_secs(1)), "1 second");
        assert_eq!(format_duration(Duration::from_secs(12)), "12 seconds");
        assert_eq!(format_duration(Duration::from_secs(60)), "1 minute");
        assert_eq!(
            format_duration(Duration::from_secs(100)),
            "1 minute 40 seconds"
        );
        assert_eq!(
            format_duration(Duration::from_secs(341)),
            "5 minutes 41 seconds"
        );
        assert_eq!(format_duration(Duration::from_secs(3_600)), "1 hour");
        assert_eq!(
            format_duration(Duration::from_secs(3_721)),
            "1 hour 2 minutes"
        );
    }

    #[test]
    fn working_elapsed_uses_short_form() {
        assert_eq!(format_working_elapsed(Duration::from_secs(0)), "0s");
        assert_eq!(format_working_elapsed(Duration::from_secs(12)), "12s");
        assert_eq!(format_working_elapsed(Duration::from_secs(60)), "1m");
        assert_eq!(format_working_elapsed(Duration::from_secs(341)), "5m 41s");
        assert_eq!(format_working_elapsed(Duration::from_secs(3_600)), "1h");
        assert_eq!(format_working_elapsed(Duration::from_secs(3_721)), "1h 2m");
    }

    #[test]
    fn streaming_tps_prefers_reported_output_and_guards_early() {
        let message = |output: u64, text: &str| ChatMessage {
            user: false,
            summary: None,
            steps: vec![Step {
                text: text.into(),
                usage: (output > 0).then_some(MessageUsage {
                    input: 0,
                    output,
                    cache_read: 0,
                    cache_write: 0,
                    total: output,
                    cost: None,
                }),
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        };

        // Provider-reported output wins over the char estimate.
        let reported = message(80, "short");
        assert_eq!(streamed_output_tokens(&reported), 80);
        assert_eq!(
            streaming_tps(&reported, Some(Duration::from_secs(2))),
            Some(40.0)
        );
        // Under a second, and with no clock, there is no rate yet.
        assert_eq!(
            streaming_tps(&reported, Some(Duration::from_millis(800))),
            None
        );
        assert_eq!(streaming_tps(&reported, None), None);

        // Without provider usage the estimate is chars/4: 40 chars -> 10
        // tokens over 2s -> 5.0.
        let estimated = message(0, &"a".repeat(40));
        assert_eq!(streamed_output_tokens(&estimated), 10);
        assert_eq!(
            streaming_tps(&estimated, Some(Duration::from_secs(2))),
            Some(5.0)
        );

        // No text and no usage: no rate.
        let empty = message(0, "");
        assert_eq!(streaming_tps(&empty, Some(Duration::from_secs(2))), None);
    }

    /// A streaming turn's clock sums the settled steps' durations plus the
    /// live step's elapsed time, so a step that follows a tool call is not
    /// measured against the whole run's token count.
    #[test]
    fn live_generation_clock_spans_settled_and_streaming_steps() {
        let step = |duration: Option<Duration>, generation_time: Option<Duration>| Step {
            duration,
            generation_time,
            ..Step::default()
        };
        let message = |steps: Vec<Step>| ChatMessage {
            user: false,
            summary: None,
            steps,
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        };

        // A single streaming step uses just its own request clock.
        let one = message(vec![step(None, None)]);
        assert_eq!(
            live_generation_clock(&one, Some(Duration::from_secs(5))),
            Some(Duration::from_secs(5))
        );

        // A settled step's pi duration plus the live step's elapsed time.
        let two = message(vec![
            step(Some(Duration::from_secs(3)), None),
            step(None, None),
        ]);
        assert_eq!(
            live_generation_clock(&two, Some(Duration::from_secs(2))),
            Some(Duration::from_secs(5))
        );

        // Without a live clock, the step's client measurement is the fallback.
        let fallback = message(vec![step(None, Some(Duration::from_secs(4)))]);
        assert_eq!(
            live_generation_clock(&fallback, None),
            Some(Duration::from_secs(4))
        );

        // No steps: no clock at all.
        assert_eq!(
            live_generation_clock(&message(Vec::new()), Some(Duration::from_secs(1))),
            None
        );
    }

    #[test]
    fn format_tps_reads_compactly() {
        assert_eq!(format_tps(42.4), "42");
        assert_eq!(format_tps(7.44), "7.4");
        assert_eq!(format_tps(0.0), "0");
        assert_eq!(format_tps(f64::NAN), "0");
    }

    #[test]
    fn generation_tps_uses_output_over_active_decode_time() {
        let usage = MessageUsage {
            input: 100,
            output: 90,
            cache_read: 0,
            cache_write: 0,
            total: 190,
            cost: None,
        };
        assert_eq!(
            generation_tps(&usage, Some(Duration::from_secs(3))),
            Some(30.0)
        );
        // No clock, under a second, or no output: not a rate yet.
        assert_eq!(generation_tps(&usage, None), None);
        assert_eq!(
            generation_tps(&usage, Some(Duration::from_millis(900))),
            None
        );
        let no_output = MessageUsage {
            output: 0,
            ..usage.clone()
        };
        assert_eq!(
            generation_tps(&no_output, Some(Duration::from_secs(3))),
            None
        );
    }

    #[test]
    fn changed_files_title_uses_screenshot_copy() {
        assert_eq!(changed_files_title(1), "Changed 1 file");
        assert_eq!(changed_files_title(2), "Changed 2 files");
    }

    /// The run footer (copy + time + usage) lives once, on the tail summary;
    /// the last message's own footer steps aside so the details don't repeat.
    #[test]
    fn tail_summary_owns_the_single_footer() {
        // No summary: every message keeps its footer.
        assert!(!suppress_message_footer(false, 0, 3));
        assert!(!suppress_message_footer(false, 2, 3));
        // Summary present: only the last message's footer is suppressed.
        assert!(!suppress_message_footer(true, 0, 3));
        assert!(!suppress_message_footer(true, 1, 3));
        assert!(suppress_message_footer(true, 2, 3));
    }

    #[test]
    fn workspace_relative_path_strips_workspace_prefix() {
        // `Path::is_absolute` needs a drive prefix on Windows, so the root is
        // built from a path that is absolute on whatever host runs the test.
        let root = crate::platform::home_dir().join("orbit-ws");
        let file = root.join("src").join("main.rs");
        assert_eq!(
            workspace_relative_path(&file.to_string_lossy(), Some(&root)),
            "src/main.rs"
        );
        assert_eq!(
            workspace_relative_path("src/main.rs", Some(&root)),
            "src/main.rs"
        );
    }

    #[test]
    fn message_cost_keeps_sub_cent_precision() {
        assert_eq!(format_message_cost(0.0), "$0.00");
        assert_eq!(format_message_cost(0.0012), "$0.0012");
        assert_eq!(format_message_cost(0.45), "$0.45");
        assert_eq!(format_message_cost(12.345), "$12.35");
        assert_eq!(format_message_cost(250.0), "$250");
        assert_eq!(format_message_cost(f64::NAN), "$0.00");
    }

    #[test]
    fn summary_time_label_matches_screenshot_copy() {
        use chrono::{Duration, TimeZone, Timelike, Utc};
        let at = |y: i32, m: u32, d: u32, h: u32, min: u32| {
            Utc.with_ymd_and_hms(y, m, d, h, min, 0)
                .single()
                .unwrap()
                .with_timezone(&chrono::Local)
        };
        // Bucket boundaries are relative to `now`, so the test is
        // timezone-independent.
        let now = at(2026, 9, 8, 16, 0);
        let millis = |dt: chrono::DateTime<chrono::Local>| dt.timestamp_millis();
        // 18:07 local yesterday — the screenshot's "Yesterday 6:07 PM".
        let yesterday = (now - Duration::days(1))
            .with_hour(18)
            .unwrap()
            .with_minute(7)
            .unwrap();
        assert_eq!(
            summary_time_label_at(millis(yesterday), now),
            "Yesterday 6:07 PM"
        );
        // Same day → Today + 12-hour clock, no leading zero on the hour.
        let today = now.with_hour(13).unwrap().with_minute(5).unwrap();
        assert_eq!(summary_time_label_at(millis(today), now), "Today 1:05 PM");
        // Older than yesterday falls back to a short date.
        let older = now - Duration::days(3);
        assert_eq!(
            summary_time_label_at(millis(older), now),
            older.format("%b %-d").to_string()
        );
    }

    #[test]
    fn activity_icon_maps_pi_tools() {
        assert_eq!(activity_icon("edit"), "icons/tools/edit.svg");
        assert_eq!(activity_icon("write"), "icons/tools/write.svg");
        assert_eq!(activity_icon("read"), "icons/tools/read.svg");
        assert_eq!(activity_icon("bash"), "icons/tools/bash.svg");
        assert_eq!(activity_icon("grep"), "icons/tools/search.svg");
        assert_eq!(activity_icon("glob"), "icons/tools/find.svg");
        assert_eq!(activity_icon("mcp"), "icons/tools/mcp.svg");
        assert_eq!(activity_icon("mcp__filesystem"), "icons/tools/mcp.svg");
        assert_eq!(activity_icon("codemode"), "icons/tools/code.svg");
        assert_eq!(activity_icon("tool_search"), "icons/tools/search.svg");
        assert_eq!(activity_icon("read_mcp_resource"), "icons/tools/mcp.svg");
        assert_eq!(activity_icon("list_mcp_resources"), "icons/tools/mcp.svg");
        // An unknown tool keeps a real mark instead of a blank slot.
        assert_eq!(activity_icon("frobnicate"), "icons/tools/tool.svg");
    }

    #[test]
    fn activity_action_label_reads_as_a_verb() {
        assert_eq!(activity_action_label("bash"), "Run");
        assert_eq!(activity_action_label("read"), "Read");
        assert_eq!(activity_action_label("glob"), "Find files");
        assert_eq!(activity_action_label("mcp__github"), "MCP");
        assert_eq!(activity_action_label("codemode"), "Run code");
        assert_eq!(activity_action_label("tool_search"), "Find tools");
        assert_eq!(activity_action_label("read_mcp_resource"), "Read resource");
        // Unknown tools still get a readable, never-blank label.
        assert_eq!(activity_action_label("frobnicate"), "Frobnicate");
        assert_eq!(activity_action_label(""), "Tool");
    }

    #[test]
    fn mcp_tool_names_split_into_server_and_tool() {
        assert_eq!(
            mcp_tool_parts("mcp__github__search_repositories"),
            Some(("github", "search_repositories"))
        );
        assert_eq!(
            mcp_tool_parts("mcp__my_server__get_issue"),
            Some(("my_server", "get_issue"))
        );
        // Non-MCP names and malformed shapes never produce a fake split.
        assert_eq!(mcp_tool_parts("bash"), None);
        assert_eq!(mcp_tool_parts("mcp__github"), None);
        assert_eq!(mcp_tool_parts("mcp____tool"), None);
        assert_eq!(mcp_tool_parts("mcp__server__"), None);
    }

    #[test]
    fn truncation_label_reports_the_line_budget() {
        // A capped read: the agent saw 1,172 of 1,303 lines.
        assert_eq!(
            truncation_label(&ToolFacts {
                truncated: true,
                output_lines: Some(1172),
                total_lines: Some(1303),
            })
            .as_deref(),
            Some("truncated · 1172/1303")
        );
        // A cap with no reported budget still reads as truncated.
        assert_eq!(
            truncation_label(&ToolFacts {
                truncated: true,
                ..ToolFacts::default()
            })
            .as_deref(),
            Some("truncated")
        );
        // A complete result never shows the chip.
        assert_eq!(truncation_label(&ToolFacts::default()), None);
    }

    #[test]
    fn command_tools_surface_the_shell_command_not_json() {
        let bash = ToolCall {
            name: "bash".into(),
            summary: r#"{"command":"ls -la"}"#.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "command": "ls -la" })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        assert_eq!(tool_command(&bash).as_deref(), Some("ls -la"));
        // The header preview shows the command, not the raw JSON summary.
        assert_eq!(activity_preview(&bash), "ls -la");
        // Non-command tools do not fabricate a command.
        let edit = ToolCall {
            name: "edit".into(),
            ..bash.clone()
        };
        assert_eq!(tool_command(&edit), None);
    }

    #[test]
    fn codemode_previews_the_first_script_line() {
        let codemode = ToolCall {
            name: "codemode".into(),
            summary: r#"{"code":"..."}"#.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({
                "code": "\n\nconst repos = await tools.search_repositories({ q: \"rust gpui\" });\nreturn repos;"
            })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        assert_eq!(
            activity_preview(&codemode),
            "const repos = await tools.search_repositories({ q: \"rust gpui\" });"
        );
    }

    #[test]
    fn fetch_tools_preview_the_url_not_json() {
        let fetch = ToolCall {
            name: "web_fetch".into(),
            summary: r#"{"url":"https://example.com/docs/start"}"#.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "url": "https://example.com/docs/start" })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        assert_eq!(
            tool_url(&fetch).as_deref(),
            Some("https://example.com/docs/start")
        );
        // The header drops the scheme so the host leads the line.
        assert_eq!(activity_preview(&fetch), "example.com/docs/start");
        assert_eq!(display_url("http://www.example.com/x"), "example.com/x");
        assert_eq!(display_url("https://example.com"), "example.com");
        assert_eq!(display_url("example.com"), "example.com");

        let search = ToolCall {
            name: "web_search".into(),
            summary: r#"{"query":"rust async book"}"#.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "query": "rust async book" })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        assert_eq!(
            tool_search_query(&search).as_deref(),
            Some("rust async book")
        );
        assert_eq!(activity_preview(&search), "rust async book");
        // Other tools never fabricate a link or a query.
        assert_eq!(tool_url(&search), None);
        assert_eq!(tool_search_query(&fetch), None);
    }

    #[test]
    fn only_file_tools_get_the_file_glyph() {
        let read = ToolCall {
            name: "read".into(),
            summary: String::new(),
            path: Some("src/main.rs".into()),
            added: 0,
            removed: 0,
            id: None,
            args: None,
            output: None,
            failed: false,
            facts: Default::default(),
        };
        assert_eq!(file_preview_path(&read), Some("src/main.rs"));
        // The preview still shows the path (unchanged behavior).
        assert_eq!(activity_preview(&read), "src/main.rs");
        // A search tool's `path` is a scope, not the thing it read; it keeps
        // its generic icon instead of a file glyph.
        let grep = ToolCall {
            name: "grep".into(),
            ..read.clone()
        };
        assert_eq!(file_preview_path(&grep), None);
    }

    #[test]
    fn multiline_command_preview_is_single_line_without_changing_the_command() {
        let command = "python3 - <<'PY'\n  print('hello')\nPY";
        let tool = ToolCall {
            name: "bash".into(),
            summary: command.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "command": command })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        assert_eq!(
            activity_preview(&tool),
            "python3 - <<'PY' print('hello') PY"
        );
        assert_eq!(tool_command(&tool).as_deref(), Some(command));
    }

    #[test]
    fn line_diff_keeps_context_around_an_insertion() {
        let old =
            "let columns = self.tool_columns();\nlet mut elements = Vec::new();\nfor row in rows {";
        let new = "let columns = self.tool_columns();\nlet total_calls = snapshot.tools.calls.max(1);\nlet mut elements = Vec::new();\nfor row in rows {";
        let rows = line_diff(old, new, Some(highlight::Lang::Rust));
        let kinds: Vec<DiffRowKind> = rows.iter().map(|row| row.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DiffRowKind::Context,
                DiffRowKind::Addition,
                DiffRowKind::Context,
                DiffRowKind::Context,
            ]
        );
        assert_eq!(
            rows[1].text,
            "let total_calls = snapshot.tools.calls.max(1);"
        );
        // The line is lexed, so the keyword carries a token.
        assert!(rows[1].tokens.as_ref().is_some_and(|t| !t.is_empty()));
    }

    #[test]
    fn build_edit_diff_walks_pi_edit_arguments() {
        let tool = ToolCall {
            name: "edit".into(),
            summary: String::new(),
            path: Some("src/view.rs".into()),
            added: 1,
            removed: 1,
            id: None,
            args: Some(serde_json::json!({
                "path": "src/view.rs",
                "edits": [{ "oldText": "let a = 1;", "newText": "let a = 2;" }]
            })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        let rows = build_edit_diff(&tool).expect("diff");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, DiffRowKind::Deletion);
        assert_eq!(rows[1].kind, DiffRowKind::Addition);
        assert_eq!(edit_patch_text(&rows), "-let a = 1;\n+let a = 2;\n");
        // A read tool has no edit text to show.
        let read = ToolCall {
            name: "read".into(),
            ..tool
        };
        assert!(build_edit_diff(&read).is_none());
    }

    #[test]
    fn write_diff_marks_every_line_added() {
        let tool = ToolCall {
            name: "write".into(),
            summary: String::new(),
            path: Some("src/new.rs".into()),
            added: 2,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "path": "src/new.rs", "content": "a\nb\n" })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        let rows = build_edit_diff(&tool).expect("diff");
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.kind == DiffRowKind::Addition));
        assert_eq!(rows[1].text, "b");
    }

    #[test]
    fn section_lang_only_highlights_structured_values() {
        assert_eq!(section_lang(None), None);
        assert_eq!(
            section_lang(Some(&Value::String("raw output".into()))),
            None
        );
        assert_eq!(
            section_lang(Some(&serde_json::json!({ "a": 1 }))),
            Some(highlight::Lang::Json)
        );
    }

    #[test]
    fn first_error_line_picks_first_nonempty_string() {
        assert_eq!(
            first_error_line(&Value::String(
                "error: file not found\n  at main.rs:1".into()
            )),
            Some("error: file not found".to_string())
        );
        // Structured results dig out the first text-bearing value.
        assert_eq!(
            first_error_line(&serde_json::json!({"message": {"text": "boom"}})),
            Some("boom".to_string())
        );
        assert_eq!(first_error_line(&serde_json::json!(null)), None);
    }

    #[test]
    fn active_user_index_tracks_streaming_turn() {
        let messages = vec![
            ChatMessage {
                user: true,
                summary: None,
                steps: vec![Step {
                    text: "a".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: false,
                summary: None,
                steps: vec![Step {
                    text: "b".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: true,
                summary: None,
                steps: vec![Step {
                    text: "c".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: false,
                summary: None,
                steps: vec![Step {
                    text: "d".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
        ];
        assert_eq!(active_user_index(&messages, Some(1), None), Some(0));
        assert_eq!(active_user_index(&messages, Some(3), None), Some(2));
        assert_eq!(active_user_index(&messages, None, None), Some(2));
    }

    #[test]
    fn active_user_index_follows_viewport_when_scrolled() {
        let messages = vec![
            ChatMessage {
                user: true,
                summary: None,
                steps: vec![Step {
                    text: "a".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: false,
                summary: None,
                steps: vec![Step {
                    text: "b".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: true,
                summary: None,
                steps: vec![Step {
                    text: "c".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: false,
                summary: None,
                steps: vec![Step {
                    text: "d".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
        ];
        // Reader scrolled back to the first turn: the tick for turn 0 is
        // active even though the newest turn is turn 2.
        assert_eq!(active_user_index(&messages, None, Some(0)), Some(0));
        // Still reading within the first turn's run (row 1).
        assert_eq!(active_user_index(&messages, None, Some(1)), Some(0));
        // Reached the second user turn: its tick takes over.
        assert_eq!(active_user_index(&messages, None, Some(2)), Some(2));
        assert_eq!(active_user_index(&messages, None, Some(3)), Some(2));
        // Out-of-range hint clamps to the last row.
        assert_eq!(active_user_index(&messages, None, Some(99)), Some(2));
        // The viewport wins while a run streams too: clicking a rail tick to
        // read an earlier turn must leave the streaming turn's tick behind.
        assert_eq!(active_user_index(&messages, Some(3), Some(0)), Some(0));
        assert_eq!(active_user_index(&messages, Some(3), Some(1)), Some(0));
        assert_eq!(active_user_index(&messages, Some(3), Some(2)), Some(2));
    }

    #[test]
    fn mermaid_fences_stay_copyable_code_blocks() {
        // D2 revised: a mermaid fence is still parsed as a code block — the
        // renderer upgrades it to a diagram only when it can lay one out, and
        // the source stays one click away. The fallback label is honest about
        // the case where it cannot.
        let blocks = parse_blocks("```mermaid\ngraph TD; A-->B;\n```");
        assert!(matches!(&blocks[0].kind, Block::Code(Some(lang), lines)
                if lang == "mermaid" && lines == &["graph TD; A-->B;".to_string()]));
        assert_eq!(
            code_block_label(Some("Mermaid")),
            "Mermaid · source (preview unavailable)"
        );
    }

    #[gpui::test]
    fn a_mermaid_fence_paints_a_diagram(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));

        struct DiagramDocView;
        impl gpui::Render for DiagramDocView {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().w(px(360.)).child(render_markdown_document(
                    "```mermaid\ngraph TD\n  A[Ask] --> B{Ready?}\n  B -->|yes| C[Ship]\n  B -->|no| A\n```",
                    theme::Theme::for_id(theme::ThemeKey::ORBIT),
                ))
            }
        }

        let view = cx.update(|_, cx| cx.new(|_| DiagramDocView));
        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(420.), px(420.)),
            move |_, _| view.clone().into_any_element(),
        );
        cx.run_until_parked();

        // The drawing gets real bounds: a fallback source block would paint
        // no diagram at all, and a zero-height element would mean layout
        // never reached the canvas.
        let bounds = cx
            .debug_bounds("mermaid-diagram")
            .expect("the diagram is painted");
        assert!(
            bounds.size.width > px(100.),
            "width {:?}",
            bounds.size.width
        );
        assert!(
            bounds.size.height > px(100.),
            "height {:?}",
            bounds.size.height
        );
    }

    #[gpui::test]
    fn a_streaming_fence_keeps_its_source_block(cx: &mut gpui::TestAppContext) {
        // "Once generation is complete": a half-streamed fence is not a graph
        // yet, and laying one out per heartbeat would trade a frame for a
        // flicker. The same fence upgrades as soon as the row settles.
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let settled = Rc::new(Cell::new(false));

        struct StreamingView(Rc<Cell<bool>>);
        impl gpui::Render for StreamingView {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
                div().w(px(360.)).child(render_code_block(
                    Some("mermaid"),
                    &["graph TD".to_string(), "  A --> B".to_string()],
                    0,
                    0,
                    0,
                    theme,
                    Rc::new(RefCell::new(HashMap::new())),
                    Rc::new(RefCell::new(HashSet::new())),
                    false,
                    self.0.get(),
                    MessageScrollerState::new(1),
                ))
            }
        }

        let view = cx.update(|_, cx| cx.new(|_| StreamingView(settled.clone())));
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(420.), px(420.)),
                move |_, _| view.clone().into_any_element(),
            );
            cx.run_until_parked();
        };
        paint(cx);
        assert!(
            cx.debug_bounds("mermaid-diagram").is_none(),
            "a live row keeps the source block until it settles"
        );

        settled.set(true);
        paint(cx);
        assert!(
            cx.debug_bounds("mermaid-diagram").is_some(),
            "the settled row draws the diagram"
        );
    }

    #[test]
    fn mermaid_fences_upgrade_only_when_a_diagram_lays_out() {
        // The fence tag picks the renderer, not the body: a mermaid fence
        // Orbit cannot draw keeps its source block, and no other fence ever
        // becomes a diagram.
        assert!(mermaid_diagram(Some("mermaid"), "graph TD\n A --> B").is_some());
        assert!(mermaid_diagram(Some("Mermaid"), "flowchart LR\n A --> B").is_some());
        assert!(mermaid_diagram(Some("mermaid"), "pie title Pets").is_none());
        assert!(mermaid_diagram(Some("rust"), "graph TD\n A --> B").is_none());
        assert!(mermaid_diagram(None, "graph TD\n A --> B").is_none());
    }

    #[test]
    fn code_block_label_prefers_friendly_names() {
        assert_eq!(code_block_label(Some("ts")), "TypeScript");
        assert_eq!(code_block_label(Some("rs")), "Rust");
        // Unknown fence: keep the raw tag rather than dropping context.
        assert_eq!(code_block_label(Some("brainfuck")), "brainfuck");
        // Bare fence: a generic label keeps the header consistent.
        assert_eq!(code_block_label(None), "Plain text");
    }

    #[test]
    fn block_rhythm_separates_headings_more_than_paragraphs() {
        let para = || Block::Paragraph(RichText::from_plain("x"));
        let heading = || Block::Heading(2, RichText::from_plain("h"));
        let list = || Block::List(Vec::new());
        assert!(block_gap(&para(), &heading()) > block_gap(&para(), &para()));
        assert!(block_gap(&heading(), &para()) < block_gap(&para(), &heading()));
        assert!(block_gap(&para(), &list()) < block_gap(&list(), &para()));
    }

    #[test]
    fn table_columns_follow_shaped_text_and_share_the_pane() {
        // Keep the estimate path even if another test installed the shaper.
        crate::text_measure::uninstall();
        let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
        let word = "abcdefghijklmnopqrst";
        let marked = parse_table(&format!("| **{word}** |\n| --- |\n| {word} |"));
        let plain = parse_table(&format!("| {word} |\n| --- |\n| {word} |"));
        let marked_line = cell_line_width(&marked.0[0], FontWeight::NORMAL, theme);
        let plain_line = cell_line_width(&plain.0[0], FontWeight::NORMAL, theme);
        let source_line = cell_line_width(
            &RichText::from_plain(format!("**{word}**")),
            FontWeight::NORMAL,
            theme,
        );
        // The markers are not glyphs. Bold may be a hair wider than the
        // plain word; it is not the width of the source `**...**`.
        assert!(marked_line < source_line);
        assert!((marked_line - plain_line).abs() < plain_line * 0.5);

        let latin = cell_line_width(&RichText::from_plain("abcd"), FontWeight::NORMAL, theme);
        let cjk = cell_line_width(&RichText::from_plain("汉字汉字"), FontWeight::NORMAL, theme);
        assert!(cjk > latin);

        let broken = cell_line_width(&RichText::from_plain("x\nyyy"), FontWeight::NORMAL, theme);
        let longest = cell_line_width(&RichText::from_plain("yyy"), FontWeight::NORMAL, theme);
        assert_eq!(broken, longest);
        // A bold run that contains the newline has to be sliced per line.
        let crossed = RichText {
            spans: vec![
                InlineSpan {
                    text: "a\nb".into(),
                    bold: true,
                    ..InlineSpan::default()
                },
                InlineSpan {
                    text: "c".into(),
                    ..InlineSpan::default()
                },
            ],
        };
        let first_line = RichText {
            spans: vec![InlineSpan {
                text: "a".into(),
                bold: true,
                ..InlineSpan::default()
            }],
        };
        let second_line = RichText {
            spans: vec![
                InlineSpan {
                    text: "b".into(),
                    bold: true,
                    ..InlineSpan::default()
                },
                InlineSpan {
                    text: "c".into(),
                    ..InlineSpan::default()
                },
            ],
        };
        assert_eq!(
            cell_line_width(&crossed, FontWeight::NORMAL, theme),
            cell_line_width(&first_line, FontWeight::NORMAL, theme).max(cell_line_width(
                &second_line,
                FontWeight::NORMAL,
                theme
            ))
        );

        let code = cell_line_width(&first_paragraph("`word`"), FontWeight::NORMAL, theme);
        let prose = cell_line_width(&RichText::from_plain("word"), FontWeight::NORMAL, theme);
        assert!(code > prose);

        let linked = cell_line_width(&first_paragraph("https://x.dev"), FontWeight::NORMAL, theme);
        let bare = cell_line_width(
            &RichText::from_plain("https://x.dev"),
            FontWeight::NORMAL,
            theme,
        );
        assert!(linked > bare);

        let pad = f32::from(DynamicSpacing::Base12.px(&theme));
        let floor = (2.0 * pad + 4.0 * f32::from(theme.ui_px(theme.type_scale.body))).ceil();
        let short = plan_table(
            &[RichText::from_plain("A"), RichText::from_plain("B")],
            &[vec![RichText::from_plain("C"), RichText::from_plain("D")]],
            Some(800.0),
            theme,
        );
        assert!(short.cols.iter().all(|col| (*col - floor).abs() < 0.5));
        assert!(short.outer < 800.0);
        assert!((short.outer - (short.cols.iter().sum::<f32>() + 2.0)).abs() < 0.5);

        let long = "A detailed explanation that should remain readable. ".repeat(8);
        let wide = plan_table(
            &[RichText::from_plain("One"), RichText::from_plain("Two")],
            &[vec![
                RichText::from_plain(&long),
                RichText::from_plain(&long),
            ]],
            Some(500.0),
            theme,
        );
        let budget = 498.0;
        assert!((wide.cols.iter().sum::<f32>() - budget).abs() < 0.5);
        assert!(wide.cols.iter().all(|col| *col + 0.5 >= floor));

        let cramped = plan_table(
            &(0..6)
                .map(|ix| RichText::from_plain(format!("Col {ix}")))
                .collect::<Vec<_>>(),
            &[vec![RichText::from_plain("Value")]],
            Some(300.0),
            theme,
        );
        assert!(cramped.cols.iter().sum::<f32>() > 298.0);
        assert!((cramped.outer - 300.0).abs() < 0.5);
    }

    #[test]
    fn fit_columns_keeps_an_exact_budget() {
        assert_eq!(fit_columns(&[], 10, Some(100)), Vec::<i32>::new());
        assert_eq!(fit_columns(&[50, 50], 10, Some(200)), vec![50, 50]);
        assert_eq!(fit_columns(&[100, 80], 40, Some(120)), vec![64, 56]);
        assert_eq!(fit_columns(&[10], 10, Some(5)), vec![10]);
        let shared = fit_columns(&[80, 81, 90], 10, Some(100));
        assert_eq!(shared.iter().sum::<i32>(), 100);
        assert!(shared.iter().all(|width| *width >= 10));
        let content = [80, 81, 90];
        assert!(shared.iter().zip(content).all(|(width, cap)| *width <= cap));
        // A column already at the floor keeps it; the others share the rest.
        let mixed = fit_columns(&[40, 200, 200], 40, Some(200));
        assert_eq!(mixed.iter().sum::<i32>(), 200);
        assert_eq!(mixed[0], 40);
        assert!(mixed[1] >= 40 && mixed[1] <= 200);
        assert!(mixed[2] >= 40 && mixed[2] <= 200);
    }

    #[test]
    fn inline_runs_pairs_link_ranges_with_urls() {
        let theme = Theme::dark();
        let spans = inline_spans("see [docs](https://pi.dev) now");
        let (body, runs, links, marks) =
            inline_runs(&spans, FontWeight::NORMAL, theme.text_primary, theme);
        assert_eq!(body.as_ref(), "see docs now");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].1, "https://pi.dev");
        assert_eq!(&body[links[0].0.clone()], "docs");
        assert!(marks.is_empty());
        // Underline style rides on the link run.
        assert!(runs.iter().any(|run| run.underline.is_some()));
    }

    #[test]
    fn bare_urls_autolink_and_trim_trailing_punctuation() {
        let spans = inline_spans("see https://pi.dev/docs. and http://a.b/(x) now");
        let links: Vec<&str> = spans.iter().filter_map(|s| s.link.as_deref()).collect();
        assert_eq!(links, vec!["https://pi.dev/docs", "http://a.b/(x)"]);
        let autolinks: Vec<&str> = spans
            .iter()
            .filter(|s| s.autolink)
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(autolinks, vec!["https://pi.dev/docs", "http://a.b/(x)"]);
        // A closing bracket with no opener inside the URL is prose.
        let spans = inline_spans("(see https://x.dev/a)");
        assert_eq!(
            spans
                .iter()
                .filter_map(|s| s.link.as_deref())
                .collect::<Vec<_>>(),
            vec!["https://x.dev/a"]
        );
        // Angle brackets stay prose; the URL itself is the link.
        let spans = inline_spans("<https://x.dev>");
        assert_eq!(
            spans
                .iter()
                .filter_map(|s| s.link.as_deref())
                .collect::<Vec<_>>(),
            vec!["https://x.dev"]
        );
        // Markdown links are not autolinks, and code spans stay literal.
        let spans = inline_spans("[docs](https://pi.dev)");
        assert!(spans.iter().all(|s| !s.autolink));
        let spans = inline_spans("`https://pi.dev`");
        assert!(spans.iter().all(|s| s.link.is_none()));
    }

    #[test]
    fn autolink_range_covers_the_rendered_url() {
        let theme = Theme::dark();
        let spans = inline_spans("go https://pi.dev/x now");
        let (body, runs, links, marks) =
            inline_runs(&spans, FontWeight::NORMAL, theme.text_primary, theme);
        assert_eq!(body.as_ref(), "go https://pi.dev/x \u{2197} now");
        assert_eq!(links.len(), 1);
        // The range covers the URL and its external-link mark.
        assert_eq!(&body[links[0].0.clone()], "https://pi.dev/x \u{2197}");
        // The mark is its own run, so the transcript can blank the font
        // glyph and paint the hugeicon arrow over the space.
        assert_eq!(marks.len(), 1);
        assert_eq!(&body[marks[0].clone()], "\u{2197}");
        let hidden = hide_autolink_marks(runs, &marks);
        assert!(hidden.iter().any(|run| run.color.a == 0.0));
    }

    struct AutolinkParagraphView {
        selection: TextSelectionState,
    }

    impl gpui::Render for AutolinkParagraphView {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.selection.borrow_mut().begin_frame();
            let _scope = TextScopeGuard::enter(TextScope {
                state: self.selection.clone(),
                message_ix: 0,
            });
            let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
            let rich = match &parse_blocks("PR created: https://github.com/imrj05/orbit/pull/36")[0]
                .kind
            {
                Block::Paragraph(rich) => rich.clone(),
                _ => RichText::from_plain(""),
            };
            div().w_full().child(paragraph_text(
                &rich,
                14.,
                26.,
                FontWeight::NORMAL,
                theme.assistant_text,
                ElementId::Name("autolink-paragraph".into()),
                theme,
            ))
        }
    }

    #[gpui::test]
    fn autolink_mark_paints_the_hugeicon_over_its_glyph(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let selection = Rc::new(RefCell::new(TextSelection::new()));
        let view = cx.update(|_, cx| {
            cx.new(|_| AutolinkParagraphView {
                selection: selection.clone(),
            })
        });
        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(600.), px(200.)),
            |_, _| view.clone().into_any_element(),
        );
        let state = selection.borrow();
        assert_eq!(state.blocks.len(), 1);
        let block = &state.blocks[0];
        // The mark stays in the copied text and inside the link target...
        let arrow = block.text.find('\u{2197}').expect("mark in the copy text");
        assert!(block.links[0].0.contains(&arrow));
        // ...and keeps a box on the line, which is where the hugeicon draws.
        let start = block.layout.position_for_index(arrow).expect("mark box");
        let end = block
            .layout
            .position_for_index(arrow + '\u{2197}'.len_utf8())
            .expect("mark box end");
        assert!(end.x > start.x, "the mark reserves room for the icon");
    }

    #[test]
    fn followup_gap_is_user_after_assistant() {
        let messages = vec![
            ChatMessage {
                user: true,
                summary: None,
                steps: vec![Step {
                    text: "a".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: false,
                summary: None,
                steps: vec![Step {
                    text: "b".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: true,
                summary: None,
                steps: vec![Step {
                    text: "c".into(),
                    ..Step::default()
                }],
                elapsed: None,
                images: Vec::new(),
                finished_at: None,
                error: None,
                aborted: false,
            },
        ];
        assert!(!starts_followup_turn(&messages, 0));
        assert!(!starts_followup_turn(&messages, 1));
        assert!(starts_followup_turn(&messages, 2));
    }

    #[test]
    fn working_indicator_names_the_live_tool() {
        let bash = ToolCall {
            name: "bash".into(),
            summary: r#"{"command":"cargo test"}"#.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "command": "cargo test" })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        let step = Step {
            tools: vec![bash],
            ..Step::default()
        };
        assert_eq!(
            working_activity_label(&step).as_deref(),
            Some("Running cargo test")
        );

        let read = ToolCall {
            name: "read".into(),
            summary: "src/auth.rs".into(),
            path: Some("src/auth.rs".into()),
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "path": "src/auth.rs" })),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        let step = Step {
            tools: vec![read],
            ..Step::default()
        };
        assert_eq!(
            working_activity_label(&step).as_deref(),
            Some("Reading src/auth.rs")
        );

        // Thinking-only work reads as thinking; an empty step yields no
        // label so the caller falls back to the generic working form.
        let thinking = Step {
            thinking: "reasoning".into(),
            ..Step::default()
        };
        assert_eq!(
            working_activity_label(&thinking).as_deref(),
            Some("Thinking…")
        );
        // Once the step carries answer text, reasoning is done and the label
        // falls back to the generic working form instead of "Thinking…".
        let answered = Step {
            thinking: "reasoning".into(),
            text: "the answer".into(),
            ..Step::default()
        };
        assert_eq!(working_activity_label(&answered).as_deref(), None);
        assert_eq!(working_activity_label(&Step::default()), None);
    }

    #[test]
    fn thinking_card_settles_when_the_step_moves_on() {
        let thinking = Step {
            thinking: "reasoning".into(),
            ..Step::default()
        };
        // The last step of a live row is the one still reasoning.
        assert!(thinking_is_live(true, true, &thinking));
        // An earlier step is settled even while the row streams.
        assert!(!thinking_is_live(true, false, &thinking));
        // Answer text ends the reasoning phase without waiting for the turn.
        let answered = Step {
            thinking: "reasoning".into(),
            text: "the answer".into(),
            ..Step::default()
        };
        assert!(!thinking_is_live(true, true, &answered));
        // A settled row is never live.
        assert!(!thinking_is_live(false, true, &thinking));
    }

    fn user_row(text: &str) -> ChatMessage {
        ChatMessage {
            user: true,
            summary: None,
            steps: vec![Step {
                text: text.into(),
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        }
    }

    fn assistant_row() -> ChatMessage {
        ChatMessage {
            user: false,
            summary: None,
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        }
    }

    #[test]
    fn assistant_row_is_earlier_only_after_a_later_user_outside_the_open_turn() {
        let notice = || ChatMessage {
            user: false,
            summary: Some(SummaryRow {
                branch: false,
                summary: "note".into(),
                tokens_before: None,
                notice: Some("plan".into()),
            }),
            steps: Vec::new(),
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        };
        let messages = vec![assistant_row(), notice(), user_row("next")];
        // A notice is not a user message, so it does not close the row.
        assert!(!assistant_row_is_earlier(
            0,
            false,
            &[assistant_row(), notice()],
            None
        ));
        assert!(assistant_row_is_earlier(0, false, &messages, None));
        // A compaction summary is not a user message either.
        let compaction = ChatMessage {
            user: false,
            summary: Some(SummaryRow {
                branch: false,
                summary: "compacted".into(),
                tokens_before: Some(1_000),
                notice: None,
            }),
            steps: Vec::new(),
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        };
        assert!(!assistant_row_is_earlier(
            0,
            false,
            &[assistant_row(), compaction],
            None
        ));
        // The streaming row stays open even when a later user message exists.
        assert!(!assistant_row_is_earlier(0, true, &messages, None));
        // No later message: the latest row.
        assert!(!assistant_row_is_earlier(0, false, &[assistant_row()], None));
        // A steer inside the open turn (start 0) does not fold the assistant
        // row that the steer split off.
        let steered = vec![
            user_row("prompt"),
            assistant_row(),
            user_row("steer"),
            assistant_row(),
        ];
        assert!(!assistant_row_is_earlier(1, false, &steered, Some(0)));
        // Once that turn is closed, the user row is a fold boundary.
        assert!(assistant_row_is_earlier(1, false, &steered, None));
        // The assistant after the steer is the latest row.
        assert!(!assistant_row_is_earlier(3, false, &steered, None));
    }

    #[test]
    fn activity_group_live_follows_the_newest_step() {
        let work = |thinking: &str| Step {
            thinking: thinking.into(),
            ..Step::default()
        };
        let answered = Step {
            text: "the answer".into(),
            ..Step::default()
        };
        // A group running to the newest work-only step is live.
        assert!(activity_group_is_live(true, 1, &[work("reasoning")]));
        // Once the newest step holds answer text, the work group settles.
        assert!(!activity_group_is_live(true, 2, &[work("a"), answered]));
        // An earlier group is never live, even while the row streams.
        assert!(!activity_group_is_live(
            true,
            1,
            &[work("first"), work("second")]
        ));
        // A settled row is never live.
        assert!(!activity_group_is_live(false, 1, &[work("reasoning")]));
    }

    #[test]
    fn parse_cache_returns_the_same_blocks_for_the_same_text() {
        let text = "# Title\n\nSome **bold** prose.\n\n- one\n- two\n";
        let first = parse_blocks_cached(text, 1);
        let second = parse_blocks_cached(text, 1);
        // Same content, shared allocation — the streaming hot path must not
        // re-parse an unchanged message every frame.
        assert!(Rc::ptr_eq(&first, &second));
        assert!(matches!(first[0].kind, Block::Heading(1, _)));
        let third = parse_blocks_cached("# Title\n\nchanged\n", 1);
        assert!(!Rc::ptr_eq(&first, &third));
        // Same length, different text, must not share the parsed blocks.
        let left = parse_blocks_cached("aaaaa", 1);
        let right = parse_blocks_cached("bbbbb", 1);
        assert!(!Rc::ptr_eq(&left, &right));
        // A new load generation misses, even when the text matches.
        let reloaded = parse_blocks_cached(text, 2);
        assert!(!Rc::ptr_eq(&first, &reloaded));
    }

    #[test]
    fn veil_splits_at_the_last_unclosed_block() {
        let text = "done\n\nstill going";
        let (prefix, tail) = veil_split(text, 7).expect("two blocks");
        assert!(prefix.contains("done"));
        assert!(tail.contains("still"));
        assert!(!prefix.contains("still"));
        let quoted = "> closed\n>\n> open";
        let blocks = parse_blocks(quoted);
        let start = unclosed_block_start(&blocks).expect("quote");
        assert!(start > 0, "the open child is not the quote's first byte");
        assert!(quoted[start..].contains("open"));
        // A single growing block starts at 0, so the row is not split.
        assert!(veil_split("still going", 7).is_none());
        let code = parse_blocks("```rust\nlet x = 1\n");
        assert!(
            matches!(code.last().map(|block| &block.kind), Some(Block::Code(_, _))),
            "a live code block stays a code block"
        );
        let (prefix, tail) = veil_split(text, 7).expect("two blocks");
        let salt = 4096u64;
        let prefix_key = md_id(0, salt, 0, 0);
        let tail_key = md_id(0, salt.wrapping_add(VEIL_SALT), 0, 0);
        assert_ne!(prefix_key, tail_key);
        // Step salts are 4096 apart. The tail must not alias the step 8 later.
        let later_step = md_id(0, 9 * 4096, 0, 0);
        assert_ne!(tail_key, later_step);
        // The copy and scroll keys pack the step and the veil bit. Adding the
        // salts would make the tail alias the prefix's second block.
        let prefix_block = block_key(salt, 1);
        let tail_block = block_key(salt.wrapping_add(VEIL_SALT), 0);
        assert_ne!(prefix_block, tail_block);
        assert_ne!(tail_block, block_key(17 * 4096, 0));
        assert!(prefix_block <= u32::MAX as usize && tail_block <= u32::MAX as usize);
        assert_eq!(veil_boundary_gap(text, 7), 14.0);
        assert!(!prefix.is_empty() && !tail.is_empty());
    }

    /// A selection over `texts` with keys `block-0..block-N` — the shape the
    /// panel builds on mouse-down.
    fn selection_over(
        texts: &[&str],
        anchor: (usize, usize),
        focus: (usize, usize),
    ) -> TextSelection {
        let blocks = texts
            .iter()
            .enumerate()
            .map(|(ix, text)| SelectedBlock {
                key: ElementId::Name(format!("block-{ix}").into()),
                text: (*text).to_string().into(),
            })
            .collect();
        let mut state = TextSelection::new();
        state.selection = Some(Selection {
            blocks,
            anchor: SelectPoint {
                block: anchor.0,
                offset: anchor.1,
            },
            focus: SelectPoint {
                block: focus.0,
                offset: focus.1,
            },
            granularity: SelectGranularity::Character,
            initial: None,
        });
        state
    }

    fn test_key(ix: usize) -> ElementId {
        ElementId::Name(format!("block-{ix}").into())
    }

    #[test]
    fn selection_spans_blocks_with_partial_ends() {
        // Cross-paragraph: first block from the anchor offset to its end,
        // middle blocks whole, last block up to the focus offset.
        let state = selection_over(
            &["hello world", "second paragraph", "third"],
            (0, 6),
            (2, 5),
        );
        assert_eq!(
            state.selected_text().as_deref(),
            Some("world\nsecond paragraph\nthird")
        );
        // A backwards drag normalizes to the same text.
        let state = selection_over(
            &["hello world", "second paragraph", "third"],
            (2, 5),
            (0, 6),
        );
        assert_eq!(
            state.selected_text().as_deref(),
            Some("world\nsecond paragraph\nthird")
        );
        // A collapsed selection is nothing to copy.
        let state = selection_over(&["only"], (0, 2), (0, 2));
        assert_eq!(state.selected_text(), None);
    }

    #[test]
    fn selection_ranges_are_per_block() {
        let state = selection_over(
            &["first block", "middle block", "last block"],
            (0, 6),
            (2, 4),
        );
        assert_eq!(state.range_for(&test_key(0), "first block"), Some(6..11));
        assert_eq!(state.range_for(&test_key(1), "middle block"), Some(0..12));
        assert_eq!(state.range_for(&test_key(2), "last block"), Some(0..4));
        // A block outside the selection washes nothing.
        let state = selection_over(&["one", "two"], (1, 1), (1, 2));
        assert_eq!(state.range_for(&test_key(0), "one"), None);
    }

    #[test]
    fn selection_offsets_snap_to_char_boundaries_and_shrinking_text() {
        // Offset 2 sits inside the multi-byte 'é' (bytes 1..3): the start
        // snaps back so the highlighted range is a whole char.
        let state = selection_over(&["héllo"], (0, 2), (0, 3));
        assert_eq!(state.selected_text().as_deref(), Some("é"));
        // Offsets past the current text end (stale mid-stream selection)
        // clamp instead of panicking.
        let state = selection_over(&["short"], (0, 2), (0, 50));
        assert_eq!(state.selected_text().as_deref(), Some("ort"));
    }

    #[test]
    fn double_click_word_follows_pi_joiners() {
        let text = "行数。unity-codegraph pi";
        let start = text.find("unity-codegraph").unwrap();
        let end = start + "unity-codegraph".len();
        // Any offset inside the token, including the hyphen, selects all of it.
        for offset in start..end {
            assert_eq!(word_range_at(text, offset), start..end, "{offset}");
        }
        // The ideographic stop and the following space stay their own segments.
        let stop = text.find('。').unwrap();
        assert_eq!(word_range_at(text, stop), stop..stop + '。'.len_utf8());
        let space = text.find(' ').unwrap();
        assert_eq!(word_range_at(text, space), space..space + 1);

        for token in [
            "foo/bar",
            "a.b.c",
            "file_name.rs",
            "a--b",
            "a+b",
            "-x",
            "x-",
        ] {
            assert_eq!(word_range_at(token, 0), 0..token.len(), "{token}");
            let last = token.char_indices().next_back().unwrap().0;
            assert_eq!(word_range_at(token, last), 0..token.len(), "{token}");
        }

        assert_eq!(word_range_at("read,", 0), 0..4);
        assert_eq!(word_range_at("read,", 4), 4..5);

        let url = "https://x.com/a-b?q=1";
        let domain = url.find("/x").unwrap() + 1;
        assert_eq!(&url[word_range_at(url, domain)], "//x.com/a-b");

        // A caret past the last glyph still belongs to that word.
        assert_eq!(word_range_at("unity-codegraph", 15), 0..15);
        assert_eq!(word_range_at("", 0), 0..0);
    }

    #[test]
    fn margin_past_a_row_stays_on_that_row() {
        // Past the glyphs, layout reports the next row's first byte: the
        // newline, or the first character of the wrapped row. Word and line
        // hits step back onto the row under the pointer.
        let text = "unity-codegraph\npi";
        let newline = text.find('\n').unwrap();
        let probe = unit_probe(text, newline, true);
        assert_eq!(&text[word_range_at(text, probe)], "unity-codegraph");
        assert_eq!(logical_line_range(text, probe), 0..newline);

        let wrapped = "alpha beta";
        let beta = wrapped.find('b').unwrap();
        assert_eq!(unit_probe(wrapped, beta, false), beta);
        let probe = unit_probe(wrapped, beta, true);
        assert!(probe < beta);
        assert_eq!(logical_line_range(wrapped, probe), 0..wrapped.len());

        let han = "行数";
        assert_eq!(unit_probe(han, han.len(), true), han.find('数').unwrap());
        assert_eq!(unit_probe(han, 0, true), 0);
    }

    #[test]
    fn double_click_word_is_one_han_character() {
        // UAX #29, not ICU's dictionary: each Han character is its own word.
        let text = "互转不改变行数";
        assert_eq!(word_range_at(text, 0), 0..'互'.len_utf8());
        let change = text.find('改').unwrap();
        assert_eq!(
            word_range_at(text, change),
            change..change + '改'.len_utf8()
        );
    }

    #[test]
    fn click_count_cycles_word_then_line_then_character() {
        let block = ElementId::Name("block".into());
        let line = 0..20;
        let word = 0..15;
        let start = Instant::now();
        let mut previous = None;
        let mut counts = Vec::new();
        for step in 0..4 {
            let now = start + Duration::from_millis(100 * step);
            let count = next_click_count(previous.as_ref(), now, &block, &line, &word);
            counts.push(count);
            previous = Some(LastClick {
                at: now,
                count,
                block: block.clone(),
                line_start: line.start,
                line_end: line.end,
                word_start: word.start,
                word_end: word.end,
            });
        }
        assert_eq!(counts, vec![1, 2, 3, 1]);

        let previous = previous.unwrap();
        let soon = previous.at + Duration::from_millis(10);
        assert_eq!(
            next_click_count(Some(&previous), soon, &block, &line, &(16..18)),
            1,
            "a different word starts over"
        );
        assert_eq!(
            next_click_count(Some(&previous), soon, &block, &(20..40), &word),
            1,
            "a different visual line starts over"
        );
        assert_eq!(
            next_click_count(
                Some(&previous),
                soon,
                &ElementId::Name("other".into()),
                &line,
                &word
            ),
            1,
            "a different block starts over"
        );
        let later = previous.at + DOUBLE_CLICK_INTERVAL + Duration::from_millis(1);
        assert_eq!(
            next_click_count(Some(&previous), later, &block, &line, &word),
            1,
            "past 500ms starts over"
        );
    }

    #[test]
    fn word_drag_keeps_the_original_word_and_extends_by_words() {
        let text = "unity-codegraph pi read";
        let first = word_range_at(text, 0);
        let pi = word_range_at(text, text.find("pi").unwrap());
        let mut state = selection_over(&[text], (0, first.start), (0, first.end));
        {
            let selection = state.selection.as_mut().unwrap();
            selection.granularity = SelectGranularity::Word;
            selection.initial = Some(SelectionOrigin {
                block: 0,
                start: first.start,
                end: first.end,
            });
        }
        // A twitch inside the word does not shrink it to the caret.
        state.retarget_unit(0, word_range_at(text, 4));
        assert_eq!(state.selected_text().as_deref(), Some("unity-codegraph"));
        state.retarget_unit(0, pi.clone());
        assert_eq!(state.selected_text().as_deref(), Some("unity-codegraph pi"));

        // Dragging back from `pi` takes the start of the earlier word.
        let mut state = selection_over(&[text], (0, pi.start), (0, pi.end));
        {
            let selection = state.selection.as_mut().unwrap();
            selection.granularity = SelectGranularity::Word;
            selection.initial = Some(SelectionOrigin {
                block: 0,
                start: pi.start,
                end: pi.end,
            });
        }
        state.retarget_unit(0, first);
        assert_eq!(state.selected_text().as_deref(), Some("unity-codegraph pi"));

        // Across blocks the middle block is copied whole.
        let mut state = selection_over(
            &["alpha-beta", "mid", "gamma"],
            (0, 0),
            (0, "alpha-beta".len()),
        );
        {
            let selection = state.selection.as_mut().unwrap();
            selection.granularity = SelectGranularity::Word;
            selection.initial = Some(SelectionOrigin {
                block: 0,
                start: 0,
                end: "alpha-beta".len(),
            });
        }
        state.retarget_unit(2, 0.."gamma".len());
        assert_eq!(
            state.selected_text().as_deref(),
            Some("alpha-beta\nmid\ngamma")
        );
    }

    #[test]
    fn highlight_runs_splits_only_the_selected_slice() {
        let font = ui_font();
        let color = Hsla::default();
        let runs = vec![
            code_run(4, Hsla::default(), &font),
            code_run(4, Hsla::default(), &font),
        ];
        let out = highlight_runs(runs, Some(3..6), color);
        let lens: Vec<usize> = out.iter().map(|run| run.len).collect();
        assert_eq!(lens, vec![3, 1, 2, 2]);
        assert_eq!(out[1].background_color, Some(color));
        assert_eq!(out[2].background_color, Some(color));
        assert_eq!(out[3].background_color, None);
        // Without a selection the runs are untouched.
        let out = highlight_runs(vec![code_run(4, Hsla::default(), &font)], None, color);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].background_color, None);
    }

    /// A minimal transcript view: one assistant paragraph and one user
    /// prompt, with fresh shared state for every collaborator.
    fn test_messages() -> Rc<RefCell<Vec<ChatMessage>>> {
        Rc::new(RefCell::new(vec![
            ChatMessage {
                user: false,
                summary: None,
                steps: vec![Step {
                    text: "Alpha bravo charlie delta echo foxtrot golf hotel india juliet \
                           kilo lima mike november oscar papa quebec romeo sierra tango \
                           uniform victor whiskey x-ray yankee zulu."
                        .into(),
                    ..Step::default()
                }],
                images: Vec::new(),
                elapsed: None,
                finished_at: None,
                error: None,
                aborted: false,
            },
            ChatMessage {
                user: true,
                summary: None,
                steps: vec![Step {
                    text: "Second paragraph in a follow-up turn.".into(),
                    ..Step::default()
                }],
                images: Vec::new(),
                elapsed: None,
                finished_at: None,
                error: None,
                aborted: false,
            },
        ]))
    }

    fn test_view(
        state: TextSelectionState,
        messages: Rc<RefCell<Vec<ChatMessage>>>,
        scroller: MessageScrollerState,
    ) -> TranscriptView {
        let user_turns = Rc::new(
            messages
                .borrow()
                .iter()
                .enumerate()
                .filter(|(_, message)| message.user)
                .map(|(ix, _)| ix)
                .collect::<Vec<usize>>(),
        );
        TranscriptView {
            scroller,
            messages,
            user_turns,
            text_selection: state,
            streaming: Rc::new(Cell::new(None)),
            stream_started: Rc::new(Cell::new(None)),
            awaiting_reply: Rc::new(Cell::new(false)),
            turn_started: Rc::new(Cell::new(None)),
            expanded_turns: Rc::new(RefCell::new(HashSet::new())),
            expanded_files: Rc::new(RefCell::new(HashSet::new())),
            agent_calls: crate::agent_call_display::AgentCallDisplay::FollowRun,
            expand_thinking: true,
            expanded_activities: Rc::new(RefCell::new(HashMap::new())),
            expanded_tools: Rc::new(RefCell::new(HashSet::new())),
            copied: Rc::new(RefCell::new(HashMap::new())),
            copied_sections: Rc::new(RefCell::new(HashMap::new())),
            expanded_sections: Rc::new(RefCell::new(HashSet::new())),
            expanded_blocks: Rc::new(RefCell::new(HashSet::new())),
            thinking_scrolls: Rc::new(RefCell::new(HashMap::new())),
            collapsed_thoughts: Rc::new(RefCell::new(HashMap::new())),
            thinking_detached: Rc::new(RefCell::new(HashSet::new())),
            hovered_turn: Rc::new(Cell::new(None)),
            hovered_usage: Rc::new(Cell::new(None)),
            rail_hint_dismissed: Rc::new(Cell::new(true)),
            rail_hint_shown_at: Rc::new(Cell::new(None)),
            workspace: None,
            viewport_height: px(600.),
            main_width: px(900.),
            rail_scroll: ScrollHandle::new(),
            rail_autoscroll: Rc::new(Cell::new(None)),
            summary_files: None,
            summary_finished_at: None,
            summary_usage: None,
            review_changes: None,
            image_opener: None,
            fork_session: None,
            search_hits: None,
            search_active: None,
            open_turn_start: None,
            parse_generation: 0,
        }
    }

    fn first_paragraph(text: &str) -> RichText {
        parse_blocks(text)
            .into_iter()
            .find_map(|block| match block.kind {
                Block::Paragraph(rich) => Some(rich),
                _ => None,
            })
            .unwrap_or_else(|| RichText::from_plain(text))
    }

    fn parse_table(text: &str) -> (Vec<RichText>, Vec<Vec<RichText>>) {
        let Block::Table { header, rows, .. } = &parse_blocks(text)[0].kind else {
            panic!("expected table");
        };
        (header.clone(), rows.clone())
    }

    fn rich_cell(text: impl Into<String>) -> RichText {
        let text = text.into();
        parse_blocks(&text)
            .into_iter()
            .find_map(|block| match block.kind {
                Block::Paragraph(rich) => Some(rich),
                _ => None,
            })
            .unwrap_or_else(|| RichText::from_plain(text))
    }

    struct TableTestView {
        header: Vec<RichText>,
        rows: Vec<Vec<RichText>>,
        available: f32,
        selection: TextSelectionState,
    }

    impl gpui::Render for TableTestView {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.selection.borrow_mut().begin_frame();
            let _scope = TextScopeGuard::enter(TextScope {
                state: self.selection.clone(),
                message_ix: 0,
            });
            div().w_full().child({
                let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
                let plan = plan_table(&self.header, &self.rows, Some(self.available), theme);
                render_table(
                    &self.header,
                    &self.rows,
                    &[],
                    0,
                    0,
                    0,
                    theme.output_prose,
                    theme,
                    &plan,
                )
            })
        }
    }

    #[gpui::test]
    fn table_cells_wrap_more_when_the_pane_narrows(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let selection = Rc::new(RefCell::new(TextSelection::new()));
        let prose =
            "Long prose with **bold** and `inline code` should wrap inside its cell. ".repeat(6);
        let token = "long_unbroken_identifier_".repeat(16);
        let header = vec![rich_cell("Description"), rich_cell("Identifier")];
        let rows = vec![
            vec![rich_cell(prose), rich_cell(token.clone())],
            vec![rich_cell("Next row"), rich_cell("Short value")],
        ];
        let view = cx.update(|_, cx| {
            cx.new(|_| TableTestView {
                header: header.clone(),
                rows: rows.clone(),
                available: 600.,
                selection: selection.clone(),
            })
        });
        let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
        let pad = f32::from(DynamicSpacing::Base12.px(&theme));
        let mut narrow_height = None;
        for width in [300., 600.] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.available = width;
                    cx.notify();
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(width), px(1600.)),
                |_, _| view.clone().into_any_element(),
            );
            let plan = plan_table(&header, &rows, Some(width), theme);
            let state = selection.borrow();
            assert_eq!(state.blocks.len(), 6);
            let prose = &state.blocks[2];
            let identifier = &state.blocks[3];
            for (index, cell) in [prose, identifier].into_iter().enumerate() {
                assert!(cell.bounds.left() >= px(0.));
                assert_eq!(cell.bounds.size.width, px(plan.cols[index] - 2.0 * pad));
                assert!(cell.layout.wrapped_text().lines().count() > 1);
                assert!(cell.bounds.size.height > px(22.));
                assert!(state.blocks[4].bounds.top() >= cell.bounds.bottom());
            }
            assert_eq!(
                identifier.text.as_ref(),
                token.as_str(),
                "wrapping preserves copy text"
            );
            if let Some(height) = narrow_height {
                assert!(
                    prose.bounds.size.height < height,
                    "a wider pane gives the prose cell fewer wrapped lines"
                );
            } else {
                narrow_height = Some(prose.bounds.size.height);
            }
        }
    }

    #[gpui::test]
    fn five_prose_columns_share_the_pane_when_they_can_fit(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let selection = Rc::new(RefCell::new(TextSelection::new()));
        let header: Vec<_> = (0..5).map(|ix| rich_cell(format!("Column {ix}"))).collect();
        let rows = vec![vec![
            rich_cell(
                "A detailed explanation that should remain readable even in a table with many columns. "
                    .repeat(3),
            );
            5
        ]];
        let view = cx.update(|_, cx| {
            cx.new(|_| TableTestView {
                header: header.clone(),
                rows: rows.clone(),
                available: 600.,
                selection: selection.clone(),
            })
        });
        let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
        for width in [600., 960.] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.available = width;
                    cx.notify();
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(width), px(800.)),
                |_, _| view.clone().into_any_element(),
            );
            let plan = plan_table(&header, &rows, Some(width), theme);
            let state = selection.borrow();
            assert_eq!(state.blocks.len(), 10);
            let pad = f32::from(DynamicSpacing::Base12.px(&theme));
            for (index, cell) in state.blocks[5..].iter().enumerate() {
                assert_eq!(cell.bounds.size.width, px(plan.cols[index] - 2.0 * pad));
            }
            assert!(state.blocks[9].bounds.right() <= px(width + 1.));
            assert!((plan.cols.iter().sum::<f32>() - (width - 2.0)).abs() < 1.0);
        }
    }

    #[gpui::test]
    fn wide_table_can_scroll_to_its_last_column(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let selection = Rc::new(RefCell::new(TextSelection::new()));
        let view = cx.update(|_, cx| {
            cx.new(|_| TableTestView {
                header: (0..6).map(|ix| rich_cell(format!("Col {ix}"))).collect(),
                // Missing cells must not stretch earlier cells out of alignment.
                rows: vec![vec![rich_cell("Value")]],
                available: 300.,
                selection: selection.clone(),
            })
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(300.), px(300.)),
                |_, _| view.clone().into_any_element(),
            );
        };
        draw(cx);
        let last_before = selection.borrow().blocks[5].bounds;
        assert!(last_before.right() > px(300.));
        assert_eq!(
            selection.borrow().blocks[0].bounds.left(),
            selection.borrow().blocks[6].bounds.left()
        );

        cx.simulate_event(gpui::ScrollWheelEvent {
            position: point(px(150.), px(20.)),
            delta: gpui::ScrollDelta::Pixels(point(px(-1000.), px(0.))),
            ..Default::default()
        });
        draw(cx);
        let state = selection.borrow();
        let last_after = state.blocks[5].bounds;
        assert!(last_after.left() < last_before.left());
        assert!(
            last_after.right() <= px(300.),
            "the last column must be reachable"
        );
    }

    /// A prompt sent with attached files ends with the mention block the
    /// composer folded in. It renders as file chips — the same 20px tile the
    /// composer tray uses — instead of leaving a raw `@/path` line inside the
    /// bubble, and because the block is read back out of the message text a
    /// reloaded session shows the same chips.
    #[gpui::test]
    fn attached_files_render_as_chips_in_the_sent_message(cx: &mut gpui::TestAppContext) {
        struct BubbleView {
            messages: Rc<RefCell<Vec<ChatMessage>>>,
            state: TextSelectionState,
            scroller: MessageScrollerState,
        }

        impl gpui::Render for BubbleView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let view = test_view(
                    self.state.clone(),
                    self.messages.clone(),
                    self.scroller.clone(),
                );
                render_transcript(view, cx)
            }
        }

        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![ChatMessage {
            user: true,
            summary: None,
            steps: vec![Step {
                text: "check the install process\n\n@/Users/someone/Downloads/APP-Install.md"
                    .into(),
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        }]));
        let scroller = MessageScrollerState::new(1);
        let view = cx.update(|_, cx| {
            cx.new(|_| BubbleView {
                messages,
                state,
                scroller,
            })
        });
        let _ = cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(900.), px(600.)),
            |_, _| view.clone().into_any_element(),
        );

        let chip = cx
            .debug_bounds("user-file-0-0")
            .expect("the folded mention block renders as a file chip");
        let tile = cx.debug_bounds("user-file-tile-0-0").expect("file tile");
        let text = cx.debug_bounds("user-file-text-0-0").expect("path text");

        // The icon and the path share one centreline: a taller inherited line
        // height used to centre the text's box while its glyphs sat low, making
        // the tile read as sitting too high.
        assert_eq!(
            (tile.origin.y + tile.size.height / 2.).round(),
            (text.origin.y + text.size.height / 2.).round(),
            "the file tile and the path are vertically centred on each other"
        );
        assert_eq!(
            (chip.origin.y + chip.size.height / 2.).round(),
            (tile.origin.y + tile.size.height / 2.).round(),
            "the tile is centred in the chip"
        );
        assert_eq!(tile.size, gpui::size(px(20.), px(20.)), "one tile size");
        // Equal insets: the icon and the end of the path sit the same distance
        // from the chip's left and right borders.
        let left_inset = tile.origin.x - chip.origin.x;
        let right_inset = (chip.origin.x + chip.size.width) - (text.origin.x + text.size.width);
        assert!(
            (left_inset - right_inset).abs() <= px(0.5),
            "icon inset {left_inset:?} must match the path's {right_inset:?}"
        );
        // One 16px line box — the same `line_height(1.)` every button and chip
        // uses — not the taller default whose extra leading leaves the glyphs
        // sitting low in the box while the tile stays centred.
        assert!(
            text.size.height <= px(16.),
            "the path renders in one button-height line box, got {:?}",
            text.size.height
        );
    }

    /// The entity wrapper `list()` requires (it reads `window.current_view`).
    struct SelectTestView {
        messages: Rc<RefCell<Vec<ChatMessage>>>,
        state: TextSelectionState,
        scroller: MessageScrollerState,
        main_width: Pixels,
        open_work: bool,
        live: bool,
    }

    impl gpui::Render for SelectTestView {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let mut view = test_view(
                self.state.clone(),
                self.messages.clone(),
                self.scroller.clone(),
            );
            view.main_width = self.main_width;
            if self.open_work {
                view.expanded_turns.borrow_mut().insert(0);
                for tool_ix in 0..self.messages.borrow()[0].tools().count() {
                    view.expanded_tools.borrow_mut().insert((0, tool_ix));
                }
                for step_ix in 0..self.messages.borrow()[0].steps.len() {
                    view.expanded_activities
                        .borrow_mut()
                        .insert((0, step_ix), true);
                }
            }
            if self.live {
                view.streaming.set(Some(0));
            }
            render_transcript(view, cx)
        }
    }

    /// A prompt whose first token has not arrived yet paints the live row at
    /// the tail of the transcript. The regression this guards is the send being
    /// acknowledged by nothing at all until pi produced its first event.
    #[gpui::test]
    fn the_pending_reply_row_paints_before_any_token(cx: &mut gpui::TestAppContext) {
        struct PendingReplyView {
            messages: Rc<RefCell<Vec<ChatMessage>>>,
            state: TextSelectionState,
            scroller: MessageScrollerState,
        }

        impl gpui::Render for PendingReplyView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let view = test_view(
                    self.state.clone(),
                    self.messages.clone(),
                    self.scroller.clone(),
                );
                // The state `submit_as` arms: the prompt is out, the clock runs.
                view.awaiting_reply.set(true);
                view.stream_started.set(Some(Instant::now()));
                render_transcript(view, cx)
            }
        }

        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![ChatMessage {
            user: true,
            summary: None,
            steps: vec![Step {
                text: "run the tests".into(),
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        }]));
        // One message row + the pending tail slot, which is what
        // `Transcript::expect_reply` makes the scroller hold.
        let scroller = MessageScrollerState::new(2);
        let view = cx.update(|_, cx| {
            cx.new(|_| PendingReplyView {
                messages,
                state,
                scroller,
            })
        });
        let _ = cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(900.), px(600.)),
            |_, _| view.clone().into_any_element(),
        );

        let bounds = cx
            .debug_bounds("working-indicator")
            .expect("the live row is painted while the reply is pending");
        assert!(bounds.size.width > px(0.), "the indicator carries a label");
    }

    /// A provider/agent failure already surfaces on the composer banner.
    /// Painting the same text as a red card in the transcript body duplicated
    /// that prompt (timeouts, aborted RPC, unsupported models).
    #[gpui::test]
    fn a_failed_turn_does_not_paint_an_inline_agent_error(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let error = "Request timed out.: This operation was aborted (20)";
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![ChatMessage {
            user: false,
            summary: None,
            steps: vec![Step {
                text: "I'll read the file.".into(),
                tools: vec![ToolCall {
                    name: "read".into(),
                    summary: "src/main.rs".into(),
                    path: Some("src/main.rs".into()),
                    added: 0,
                    removed: 0,
                    id: None,
                    args: None,
                    output: None,
                    failed: false,
                    facts: Default::default(),
                }],
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: Some(error.into()),
            aborted: false,
        }]));
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages,
                state: state.clone(),
                scroller,
                main_width: px(900.),
                open_work: true,
                live: false,
            })
        });
        let _ = cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(900.), px(800.)),
            |_, _| view.clone().into_any_element(),
        );

        assert!(
            cx.debug_bounds("activity-group-0-0").is_some(),
            "the turn's tool work still paints"
        );
        assert!(
            cx.debug_bounds("assistant-step-0-0").is_some(),
            "the turn's answer still paints"
        );
        let texts: Vec<String> = state
            .borrow()
            .blocks
            .iter()
            .map(|block| block.text.to_string())
            .collect();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("I'll read the file.")),
            "the answer must register as selectable text so the error check is not vacuous, got {texts:?}"
        );
        assert!(
            texts.iter().all(|text| !text.contains(error)),
            "the error body must not be selectable transcript text, got {texts:?}"
        );
    }

    /// The compaction / branch-summary boundary cards must paint — collapsed
    /// and expanded — with pi's summary content, never a blank row.
    #[gpui::test]
    fn summary_cards_render_collapsed_and_expanded(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let boundary = |branch: bool, summary: &str, tokens: Option<u64>| ChatMessage {
            user: false,
            summary: Some(SummaryRow {
                branch,
                summary: summary.to_string(),
                tokens_before: tokens,
                notice: None,
            }),
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        };
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![
            boundary(false, "## Goal\n\nShip the fix.", Some(150_700)),
            boundary(true, "Explored approach A.", None),
        ]));
        // Collapsed paints the header alone; `open_work` expands row 0 (the
        // disclosure state summaries share with the turn fold).
        for open in [false, true] {
            let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
            let scroller = MessageScrollerState::new(messages.borrow().len());
            let view = cx.update(|_, cx| {
                cx.new(|_| SelectTestView {
                    messages: messages.clone(),
                    state,
                    scroller,
                    main_width: px(900.),
                    open_work: open,
                    live: false,
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(800.)),
                |_, _| view.clone().into_any_element(),
            );
        }
    }

    /// Extension notices paint short (full text) and long (collapsed, then
    /// expanded) without panicking or leaving a blank row.
    #[gpui::test]
    fn notice_cards_render_short_and_long(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let long = (0..8)
            .map(|n| format!("- plan {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let notice = |label: &str, text: &str| ChatMessage {
            user: false,
            summary: Some(SummaryRow {
                branch: false,
                summary: text.to_string(),
                tokens_before: None,
                notice: Some(label.to_string()),
            }),
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        };
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![
            notice("pet-inject", "[pet] 3 plans"),
            notice("", &long),
        ]));
        for open in [false, true] {
            let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
            let scroller = MessageScrollerState::new(messages.borrow().len());
            let view = cx.update(|_, cx| {
                cx.new(|_| SelectTestView {
                    messages: messages.clone(),
                    state,
                    scroller,
                    main_width: px(900.),
                    open_work: open,
                    live: false,
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(800.)),
                |_, _| view.clone().into_any_element(),
            );
        }
    }

    /// A short prompt still fills the reading column: its bubble's outer
    /// edges (text bounds plus the bubble padding) match the prose column.
    #[gpui::test]
    fn user_prompt_outer_edge_matches_the_prose_column(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages = test_messages();
        let prose = messages.borrow()[0].steps[0].text.clone();
        let prompt = messages.borrow()[1].steps[0].text.clone();
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages: messages.clone(),
                state: state.clone(),
                scroller,
                main_width: px(1400.),
                open_work: false,
                live: false,
            })
        });
        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1400.), px(900.)),
            |_, _| view.clone().into_any_element(),
        );
        let selection = state.borrow();
        let prose_bounds = selection
            .blocks
            .iter()
            .find(|block| block.text.as_ref() == prose)
            .unwrap()
            .bounds;
        let prompt_bounds = selection
            .blocks
            .iter()
            .find(|block| block.text.as_ref() == prompt)
            .unwrap()
            .bounds;
        let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
        let pad = px(f32::from(DynamicSpacing::Base12.px(&theme)));
        assert_eq!(prompt_bounds.left(), prose_bounds.left() + pad);
        assert_eq!(prompt_bounds.right(), prose_bounds.right() - pad);
        assert_eq!(
            prose_bounds.size.width,
            px(CONTENT_MAX_WIDTH.min(1400. - 40.))
        );
    }

    #[gpui::test]
    fn tables_fit_their_content_without_filling_the_strip_or_pane(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages = test_messages();
        let prose = "Normal prose keeps its centered reading width. "
            .repeat(10)
            .trim()
            .to_owned();
        let long_cell =
            "A detailed explanation needs a readable column rather than being squeezed. ".repeat(3);
        messages.borrow_mut()[0].steps[0].text = format!(
            "{prose}\n\n\
             | Repeated group | New component |\n| --- | --- |\n\
             | Gradient, material card, border, window margins | `MiriWindowSurface` |\n\
             | Scroll view and page insets | `MiriPageScrollContainer` |\n\n\
             | One | Two | Three | Four |\n| --- | --- | --- | --- |\n\
             | A | B | C | D |\n\n\
             | Skill | Strengths | Reservations |\n| --- | --- | --- |\n\
             | {long_cell} | {long_cell} | {long_cell} |"
        );
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages: messages.clone(),
                state: state.clone(),
                scroller,
                main_width: px(1400.),
                open_work: false,
                live: false,
            })
        });
        for width in [1400., 900., 1800.] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.main_width = px(width);
                    cx.notify();
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(width), px(1600.)),
                |_, _| view.clone().into_any_element(),
            );
            let selection = state.borrow();
            let bounds = |text: &str| {
                selection
                    .blocks
                    .iter()
                    .find(|block| block.text.as_ref() == text)
                    .unwrap()
                    .bounds
            };
            let paragraph = bounds(&prose);
            assert_eq!(paragraph.size.width, px(CONTENT_MAX_WIDTH.min(width - 40.)));
            // Short tables stay with the prose. Width follows the shaped
            // text, not the number of columns.
            for (first, last) in [("Repeated group", "New component"), ("One", "Four")] {
                assert_eq!(bounds(first).left(), paragraph.left() + px(13.));
                assert!(
                    bounds(last).right() < paragraph.right() - px(100.),
                    "small tables must not stretch"
                );
            }
            let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
            let pad = f32::from(DynamicSpacing::Base12.px(&theme));
            let available = f32::from(table_breakout_for(px(width)).column_width);
            let short = plan_table(
                &[
                    RichText::from_plain("One"),
                    RichText::from_plain("Two"),
                    RichText::from_plain("Three"),
                    RichText::from_plain("Four"),
                ],
                &[vec![
                    RichText::from_plain("A"),
                    RichText::from_plain("B"),
                    RichText::from_plain("C"),
                    RichText::from_plain("D"),
                ]],
                Some(available),
                theme,
            );
            assert_eq!(
                bounds("Four").right() - bounds("One").left(),
                px(short.cols.iter().sum::<f32>() - 2.0 * pad)
            );
            let wide = plan_table(
                &[
                    RichText::from_plain("Skill"),
                    RichText::from_plain("Strengths"),
                    RichText::from_plain("Reservations"),
                ],
                &[vec![
                    RichText::from_plain(&long_cell),
                    RichText::from_plain(&long_cell),
                    RichText::from_plain(&long_cell),
                ]],
                Some(available),
                theme,
            );
            assert_eq!(
                bounds("Reservations").right() - bounds("Skill").left(),
                px(wide.cols.iter().sum::<f32>() - 2.0 * pad)
            );
            // A wide table fills the prose column and stays inside it.
            let inset = px(pad + 1.);
            let table_left = bounds("Skill").left() - inset;
            let table_right = bounds("Reservations").right() + inset;
            assert_eq!(table_right - table_left, px(wide.outer));
            assert!(table_left >= paragraph.left());
            assert!(table_right <= paragraph.right());
        }
    }

    /// A wide table stays inside the prose column on both wide and narrow panes.
    #[gpui::test]
    fn table_stays_inside_the_prose_column(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages = test_messages();
        let before = "Before the table, prose keeps its reading width. "
            .repeat(8)
            .trim()
            .to_owned();
        let after = "After the table, prose returns to the same reading width. "
            .repeat(8)
            .trim()
            .to_owned();
        let cell =
            "A detailed explanation stays readable instead of being squeezed into a thin column. "
                .repeat(3);
        messages.borrow_mut()[0].steps[0].text = format!(
            "{before}\n\n| Skill | Strengths | Reservations |\n| --- | --- | --- |\n| {cell} | {cell} | {cell} |\n\n{after}"
        );
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages: messages.clone(),
                state: state.clone(),
                scroller,
                main_width: px(1400.),
                open_work: false,
                live: false,
            })
        });

        for width in [1400., 800., 1400.] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.main_width = px(width);
                    cx.notify();
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(width), px(1600.)),
                |_, _| view.clone().into_any_element(),
            );
            let selection = state.borrow();
            let before = selection
                .blocks
                .iter()
                .find(|block| block.text.as_ref() == before)
                .unwrap()
                .bounds;
            let after = selection
                .blocks
                .iter()
                .find(|block| block.text.as_ref() == after)
                .unwrap()
                .bounds;
            let first = selection
                .blocks
                .iter()
                .find(|block| block.text.as_ref() == "Skill")
                .unwrap()
                .bounds;
            let last = selection
                .blocks
                .iter()
                .find(|block| block.text.as_ref() == "Reservations")
                .unwrap()
                .bounds;
            assert_eq!(before.size.width, px(CONTENT_MAX_WIDTH.min(width - 40.)));
            assert_eq!(before.left(), after.left());
            assert_eq!(before.size.width, after.size.width);
            assert!(after.top() > last.bottom());
            assert!(
                first.left() > before.left(),
                "table stays inside the prose column"
            );
            assert!(
                last.right() < before.right(),
                "table stays inside the prose column"
            );
        }
    }

    /// When every column is already at its floor and the floors still exceed
    /// the prose column, the frame stays inside the column and the extra
    /// columns are clipped by the table's own scrollport.
    #[gpui::test]
    fn wide_table_scrolls_inside_the_prose_column(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages = test_messages();
        let before = "Before the wide table, prose keeps its reading width. "
            .repeat(6)
            .trim()
            .to_owned();
        let after = "After the wide table, prose returns to the same reading width. "
            .repeat(6)
            .trim()
            .to_owned();
        let headers: Vec<String> = (0..14).map(|col| format!("H{col:02}")).collect();
        let header_row = headers.join(" | ");
        let rule = " --- |".repeat(14);
        let cells = " x |".repeat(14);
        messages.borrow_mut()[0].steps[0].text =
            format!("{before}\n\n| {header_row} |\n|{rule}\n|{cells}\n\n{after}");
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages: messages.clone(),
                state: state.clone(),
                scroller,
                main_width: px(1400.),
                open_work: false,
                live: false,
            })
        });
        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1400.), px(1600.)),
            |_, _| view.clone().into_any_element(),
        );
        let selection = state.borrow();
        let bounds = |text: &str| {
            selection
                .blocks
                .iter()
                .find(|block| block.text.as_ref() == text)
                .unwrap()
                .bounds
        };
        let before = bounds(&before);
        let after = bounds(&after);
        let frame = cx
            .debug_bounds("md-table-frame")
            .expect("table frame is visible");
        assert_eq!(before.size.width, px(CONTENT_MAX_WIDTH.min(1400. - 40.)));
        assert_eq!(before.left(), after.left());
        assert_eq!(before.size.width, after.size.width);
        assert!(frame.left() >= before.left());
        assert!(frame.right() <= before.right());
        assert!(
            bounds("H13").right() > frame.right(),
            "the last column is clipped inside the table, not by growing the frame"
        );
    }

    #[gpui::test]
    fn expanded_activity_stays_inside_the_original_message_column(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages = test_messages();
        let prose = "A wrapping paragraph before the next activity group. "
            .repeat(10)
            .trim()
            .to_owned();
        let second = "A second paragraph after the first activity group. "
            .repeat(10)
            .trim()
            .to_owned();
        let tool = ToolCall {
            name: "batch_web_fetch".into(),
            summary: "https://example.com/a-long-path/".repeat(12),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({"url": "https://example.com"})),
            output: None,
            failed: false,
            facts: Default::default(),
        };
        messages.borrow_mut()[0].steps = vec![
            Step { text: prose.clone(), thinking: "First thought\nChecking references".into(), tools: vec![tool.clone()], ..Step::default() },
            Step { text: second.clone(), thinking: "Second thought\nChecking more references".into(), tools: vec![tool], ..Step::default() },
            Step { text: "| A | B | C | D |\n| --- | --- | --- | --- |\n| A wide table | preserves | the normal | activity layout |".into(), ..Step::default() },
        ];
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages: messages.clone(),
                state: state.clone(),
                scroller,
                main_width: px(1800.),
                open_work: true,
                live: false,
            })
        });
        for (width, live) in [(1800., false), (1100., false), (800., false), (1800., true)] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.main_width = px(width);
                    view.live = live;
                    cx.notify();
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(width), px(1600.)),
                |_, _| view.clone().into_any_element(),
            );
            let column_width = px(CONTENT_MAX_WIDTH.min(width - 40.));
            let column_left = (px(width) - column_width) / 2.;
            for selector in ["activity-group-0-0", "activity-group-0-1"] {
                let bounds = cx
                    .debug_bounds(selector)
                    .expect("expanded activity is visible");
                assert_eq!(
                    bounds.size.width, column_width,
                    "{selector} width at {width}"
                );
                assert_eq!(
                    bounds.left(),
                    column_left,
                    "{selector} alignment at {width}"
                );
            }
            for selector in [
                "thought-card-0-0",
                "thought-card-0-1",
                "tool-card-0-0",
                "tool-card-0-1",
            ] {
                let bounds = cx.debug_bounds(selector).expect("card is visible");
                assert!(bounds.left() >= column_left);
                assert!(
                    bounds.right() <= column_left + column_width + px(6.),
                    "{selector} overflows the message column at {width}: {bounds:?}"
                );
            }
            let selection = state.borrow();
            let first = selection
                .blocks
                .iter()
                .find(|block| block.text.as_ref() == prose)
                .unwrap();
            let next = selection
                .blocks
                .iter()
                .find(|block| block.text.as_ref() == second)
                .unwrap();
            assert_eq!(first.bounds.size.width, column_width);
            assert_eq!(next.bounds.left(), first.bounds.left());
            assert!(
                next.bounds.top() >= first.bounds.bottom() + px(8.),
                "paragraphs must not overlap"
            );
        }
    }

    #[gpui::test]
    fn thoughts_stay_beside_split_tool_groups_and_out_of_the_fold(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let tool = |name: &str| ToolCall {
            name: name.into(),
            summary: name.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: None,
            output: None,
            failed: false,
            facts: Default::default(),
        };
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![ChatMessage {
            user: false,
            summary: None,
            steps: vec![
                Step {
                    thinking: "first thought".into(),
                    tools: vec![tool("bash")],
                    ..Step::default()
                },
                Step {
                    thinking: "second thought".into(),
                    tools: vec![tool("read")],
                    ..Step::default()
                },
                Step {
                    text: "the answer".into(),
                    ..Step::default()
                },
            ],
            images: Vec::new(),
            elapsed: Some(Duration::from_secs(3)),
            finished_at: None,
            error: None,
            aborted: false,
        }]));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let paint = |cx: &mut gpui::VisualTestContext, open: bool, live: bool| {
            let scroller = MessageScrollerState::new(1);
            let view = cx.update(|_, cx| {
                cx.new(|_| SelectTestView {
                    messages: messages.clone(),
                    state: state.clone(),
                    scroller,
                    main_width: px(900.),
                    open_work: open,
                    live,
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(1200.)),
                |_, _| view.clone().into_any_element(),
            );
        };

        // GPUI keeps debug bounds from the frame before last, so the
        // thinking-only draw has to happen before any fold is painted.
        messages.borrow_mut()[0].steps = vec![Step {
            thinking: "only thought".into(),
            ..Step::default()
        }];
        paint(cx, false, false);
        assert!(cx.debug_bounds("thought-card-0-0").is_some());
        assert!(
            cx.debug_bounds("turn-fold-0").is_none(),
            "thinking alone does not draw Worked for"
        );

        messages.borrow_mut()[0].steps = vec![
            Step {
                thinking: "first thought".into(),
                tools: vec![tool("bash")],
                ..Step::default()
            },
            Step {
                thinking: "second thought".into(),
                tools: vec![tool("read")],
                ..Step::default()
            },
            Step {
                thinking: "closing thought".into(),
                text: "the answer".into(),
                ..Step::default()
            },
        ];
        // The settled row is still the latest one: no later user message, so
        // the tools stay in the timeline and Worked for is not drawn.
        paint(cx, true, false);
        assert!(
            cx.debug_bounds("turn-fold-0").is_none(),
            "the latest assistant row does not draw Worked for"
        );
        assert!(cx.debug_bounds("thought-card-0-0").is_some());
        assert!(cx.debug_bounds("activity-group-0-0").is_some());
        let copies = state
            .borrow()
            .blocks
            .iter()
            .filter(|block| block.text.contains("first thought"))
            .count();
        assert_eq!(
            copies, 0,
            "a settled thought is one card, not a second copy"
        );

        messages.borrow_mut().push(ChatMessage {
            user: true,
            summary: None,
            steps: vec![Step {
                text: "a later request".into(),
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        });
        paint(cx, true, false);
        let fold = cx.debug_bounds("turn-fold-0").expect("worked-for fold");
        let thought0 = cx.debug_bounds("thought-card-0-0").expect("first thought");
        let group0 = cx.debug_bounds("activity-group-0-0").expect("first tools");
        let thought1 = cx.debug_bounds("thought-card-0-1").expect("second thought");
        let group1 = cx.debug_bounds("activity-group-0-1").expect("second tools");
        let thought2 = cx
            .debug_bounds("thought-card-0-2")
            .expect("thought on the first prose step");
        let answer = cx.debug_bounds("assistant-step-0-2").expect("answer text");
        assert!(fold.top() < thought0.top());
        assert!(thought0.top() < group0.top());
        assert!(group0.top() < thought1.top());
        assert!(thought1.top() < group1.top());
        assert!(group1.top() < thought2.top());
        assert!(thought2.top() < answer.top());

        paint(cx, false, false);
        assert!(cx.debug_bounds("turn-fold-0").is_some());
        assert!(
            cx.debug_bounds("thought-card-0-0").is_none(),
            "a pre-prose thought hides with the tools"
        );
        assert!(cx.debug_bounds("thought-card-0-1").is_none());
        assert!(cx.debug_bounds("activity-group-0-0").is_none());
        assert!(cx.debug_bounds("tool-card-0-0").is_none());
        assert!(cx.debug_bounds("thought-card-0-2").is_some());
        assert!(cx.debug_bounds("assistant-step-0-2").is_some());
        messages.borrow_mut().pop();

        messages.borrow_mut()[0].steps = vec![
            Step {
                thinking: "first thought".into(),
                tools: vec![tool("bash")],
                ..Step::default()
            },
            Step {
                thinking: "streaming thought unique".into(),
                ..Step::default()
            },
        ];
        paint(cx, true, true);
        let streaming_copies = state
            .borrow()
            .blocks
            .iter()
            .filter(|block| block.text.contains("streaming thought unique"))
            .count();
        assert_eq!(streaming_copies, 1, "an open thought is not painted twice");
    }

    #[gpui::test]
    fn earlier_rows_fold_pre_prose_work_and_keep_the_rest(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let tool = |name: &str| ToolCall {
            name: name.into(),
            summary: name.into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: None,
            output: None,
            failed: false,
            facts: Default::default(),
        };
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(Vec::new()));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let paint = |cx: &mut gpui::VisualTestContext, open: bool| {
            let scroller = MessageScrollerState::new(messages.borrow().len().max(1));
            let view = cx.update(|_, cx| {
                cx.new(|_| SelectTestView {
                    messages: messages.clone(),
                    state: state.clone(),
                    scroller,
                    main_width: px(900.),
                    open_work: open,
                    live: false,
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(1200.)),
                |_, _| view.clone().into_any_element(),
            );
        };

        messages.borrow_mut().push(ChatMessage {
            user: false,
            summary: None,
            steps: vec![
                Step {
                    thinking: "unspoken".into(),
                    tools: vec![tool("bash")],
                    ..Step::default()
                },
            ],
            images: Vec::new(),
            elapsed: Some(Duration::from_secs(2)),
            finished_at: None,
            error: None,
            aborted: true,
        });
        messages.borrow_mut().push(user_row("later"));
        paint(cx, false);
        assert!(cx.debug_bounds("turn-fold-0").is_some());
        assert!(cx.debug_bounds("thought-card-0-0").is_none());
        assert!(cx.debug_bounds("activity-group-0-0").is_none());
        assert!(
            cx.debug_bounds("stopped-marker").is_some(),
            "Stopped stays outside the fold"
        );
        paint(cx, true);
        assert!(cx.debug_bounds("thought-card-0-0").is_some());
        assert!(cx.debug_bounds("activity-group-0-0").is_some());
        assert!(cx.debug_bounds("stopped-marker").is_some());

        messages.borrow_mut().clear();
        messages.borrow_mut().push(ChatMessage {
            user: false,
            summary: None,
            steps: vec![
                Step {
                    tools: vec![tool("bash")],
                    ..Step::default()
                },
                Step {
                    text: "Found it, checking the next file.".into(),
                    ..Step::default()
                },
                Step {
                    tools: vec![tool("read")],
                    ..Step::default()
                },
                Step {
                    text: "the answer".into(),
                    ..Step::default()
                },
            ],
            images: Vec::new(),
            elapsed: Some(Duration::from_secs(4)),
            finished_at: None,
            error: None,
            aborted: false,
        });
        messages.borrow_mut().push(user_row("later"));
        paint(cx, false);
        assert!(cx.debug_bounds("activity-group-0-0").is_none());
        assert!(
            cx.debug_bounds("activity-group-0-2").is_some(),
            "work after the first prose stays outside the fold"
        );
        assert!(cx.debug_bounds("assistant-step-0-1").is_some());
    }

    #[gpui::test]
    fn an_explicitly_opened_thought_stays_open_under_the_fold(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![
            ChatMessage {
                user: false,
                summary: None,
                steps: vec![
                    Step {
                        thinking: "kept open".into(),
                        tools: vec![ToolCall {
                            name: "bash".into(),
                            summary: "bash".into(),
                            path: None,
                            added: 0,
                            removed: 0,
                            id: None,
                            args: None,
                            output: None,
                            failed: false,
                            facts: Default::default(),
                        }],
                        ..Step::default()
                    },
                    Step {
                        text: "the answer".into(),
                        ..Step::default()
                    },
                ],
                images: Vec::new(),
                elapsed: Some(Duration::from_secs(1)),
                finished_at: None,
                error: None,
                aborted: false,
            },
            user_row("later"),
        ]));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let thoughts: CollapsedThoughts = Rc::new(RefCell::new(HashMap::from([((0, 0), true)])));
        let expanded_turns = Rc::new(RefCell::new(HashSet::new()));

        struct OpenThoughtView {
            messages: Rc<RefCell<Vec<ChatMessage>>>,
            state: TextSelectionState,
            thoughts: CollapsedThoughts,
            expanded_turns: Rc<RefCell<HashSet<usize>>>,
            open: bool,
        }
        impl gpui::Render for OpenThoughtView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let mut view = test_view(
                    self.state.clone(),
                    self.messages.clone(),
                    MessageScrollerState::new(2),
                );
                view.collapsed_thoughts = self.thoughts.clone();
                view.expanded_turns = self.expanded_turns.clone();
                if self.open {
                    view.expanded_turns.borrow_mut().insert(0);
                }
                render_transcript(view, cx)
            }
        }
        let paint = |cx: &mut gpui::VisualTestContext, open: bool| {
            let view = cx.update(|_, cx| {
                cx.new(|_| OpenThoughtView {
                    messages: messages.clone(),
                    state: state.clone(),
                    thoughts: thoughts.clone(),
                    expanded_turns: expanded_turns.clone(),
                    open,
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(1200.)),
                |_, _| view.clone().into_any_element(),
            );
        };
        paint(cx, false);
        assert!(
            cx.debug_bounds("thought-card-0-0").is_none(),
            "the closed fold hides a thought the reader had opened"
        );
        paint(cx, true);
        assert!(cx.debug_bounds("thought-card-0-0").is_some());
        let copies = state
            .borrow()
            .blocks
            .iter()
            .filter(|block| block.text.contains("kept open"))
            .count();
        assert_eq!(copies, 1, "opening the fold shows the thought body again");
    }

    #[gpui::test]
    fn a_new_prompt_shrinks_the_previous_assistant_row(cx: &mut gpui::TestAppContext) {
        use crate::transcript::Transcript;

        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let mut transcript = Transcript::new();
        transcript.load_from(&serde_json::json!({
            "messages": [
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "first thought"},
                    {"type": "toolCall", "name": "bash", "arguments": {"command": "echo one"}}
                ]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "second thought"},
                    {"type": "toolCall", "name": "read", "arguments": {"path": "src/a.rs"}}
                ]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "closing thought"},
                    {"type": "text", "text": "the answer is ready"}
                ]}
            ]
        }));
        struct HeightView {
            transcript: Transcript,
        }
        impl gpui::Render for HeightView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                self.transcript.render(
                    None,
                    px(800.),
                    px(900.),
                    crate::agent_call_display::AgentCallDisplay::Expanded,
                    true,
                    None,
                    None,
                    None,
                    None,
                    None,
                    cx,
                )
            }
        }
        let view = cx.update(|_, cx| cx.new(|_| HeightView { transcript }));
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(1400.)),
                |_, _| view.clone().into_any_element(),
            );
        };
        paint(cx);
        paint(cx);
        let before = cx
            .debug_bounds("transcript-row-1")
            .expect("latest assistant row")
            .size
            .height;
        assert!(cx.debug_bounds("turn-fold-1").is_none());
        assert!(cx.debug_bounds("activity-group-1-0").is_some());
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                assert!(view.transcript.append_user_message("next", Vec::new()));
            });
        });
        paint(cx);
        paint(cx);
        let after = cx
            .debug_bounds("transcript-row-1")
            .expect("folded assistant row")
            .size
            .height;
        assert!(
            after < before,
            "the previous row shrinks once the next prompt lands, {after:?} vs {before:?}"
        );
        let fold = cx.debug_bounds("turn-fold-1").expect("worked for");
        let previous = cx.debug_bounds("transcript-row-0").expect("first prompt");
        assert!(
            fold.top() - previous.bottom() < px(80.),
            "the fold sits with the row, not below a stale gap"
        );
        let next = cx.debug_bounds("transcript-row-2").expect("new prompt");
        let folded = cx.debug_bounds("transcript-row-1").expect("folded row");
        assert!(
            next.top() - folded.bottom() <= px(1.),
            "the next prompt follows the folded row"
        );
    }

    #[gpui::test]
    fn a_steer_keeps_the_open_turn_unfolded_until_the_turn_finishes(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::transcript::Transcript;

        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let mut transcript = Transcript::new();
        transcript.load_from(&serde_json::json!({
            "messages": [
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "first thought"},
                    {"type": "toolCall", "name": "bash", "arguments": {"command": "echo one"}}
                ]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "closing thought"},
                    {"type": "text", "text": "the answer is ready"}
                ]}
            ]
        }));
        // The prompt at index 0 opened this turn. The steer below must not
        // fold the assistant row while the turn is still open.
        transcript.set_open_turn_start(Some(0));
        struct HeightView {
            transcript: Transcript,
        }
        impl gpui::Render for HeightView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                self.transcript.render(
                    None,
                    px(800.),
                    px(900.),
                    crate::agent_call_display::AgentCallDisplay::Expanded,
                    true,
                    None,
                    None,
                    None,
                    None,
                    None,
                    cx,
                )
            }
        }
        let view = cx.update(|_, cx| cx.new(|_| HeightView { transcript }));
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(1400.)),
                |_, _| view.clone().into_any_element(),
            );
        };
        paint(cx);
        paint(cx);
        let open_height = cx
            .debug_bounds("transcript-row-1")
            .expect("assistant row inside the open turn")
            .size
            .height;
        assert!(cx.debug_bounds("turn-fold-1").is_none());
        assert!(cx.debug_bounds("activity-group-1-0").is_some());
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                assert!(view.transcript.append_user_message("steer", Vec::new()));
            });
        });
        paint(cx);
        paint(cx);
        let steered_height = cx
            .debug_bounds("transcript-row-1")
            .expect("assistant row after the steer")
            .size
            .height;
        // The assistant row stops being last, so it loses the last-row
        // padding. The tools stay; that is the whole height change.
        let theme = theme::Theme::for_id(theme::ThemeKey::ORBIT);
        let last_row_pad = DynamicSpacing::Base24.px(&theme) - DynamicSpacing::Base08.px(&theme);
        assert_eq!(
            open_height - steered_height,
            last_row_pad,
            "a steer only drops the last-row padding"
        );
        assert!(
            cx.debug_bounds("turn-fold-1").is_none(),
            "a steer does not fold the work being watched"
        );
        assert!(cx.debug_bounds("activity-group-1-0").is_some());
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.transcript.set_open_turn_start(None);
            });
        });
        paint(cx);
        paint(cx);
        let finished_height = cx
            .debug_bounds("transcript-row-1")
            .expect("assistant row after the turn finishes")
            .size
            .height;
        assert!(
            finished_height < steered_height,
            "finishing the turn remeasures the row the steer had kept open, {finished_height:?} vs {steered_height:?}"
        );
        assert!(
            cx.debug_bounds("turn-fold-1").is_some(),
            "the pre-steer row folds once the turn is closed"
        );
        assert!(cx.debug_bounds("activity-group-1-0").is_none());
        assert!(cx.debug_bounds("assistant-step-1-1").is_some());
        let steer = cx.debug_bounds("transcript-row-2").expect("steer");
        let folded = cx.debug_bounds("transcript-row-1").expect("folded row");
        assert!(
            steer.top() - folded.bottom() <= px(1.),
            "the steer follows the folded row, with no stale gap"
        );
    }

    #[gpui::test]
    fn repeated_tools_with_short_thoughts_do_not_accumulate_bottom_space(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages = test_messages();
        messages.borrow_mut().truncate(1);
        messages.borrow_mut()[0].steps = vec![Step {
            text: "I will investigate the system appearance behavior.".into(),
            ..Step::default()
        }];
        let scroller = MessageScrollerState::new(1);
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages: messages.clone(),
                state: state.clone(),
                scroller: scroller.clone(),
                main_width: px(1400.),
                open_work: false,
                live: true,
            })
        });
        let height = px(1100.);
        for count in 1..=12 {
            if count == 6 {
                // Exercise the same growth with a wide table mixed into the
                // prose. Fixing the gap must not reintroduce zero-width prose
                // during table layout on a narrow pane.
                let cell = "A detailed explanation keeps a readable column. ".repeat(4);
                messages.borrow_mut()[0].steps[0].text.push_str(&format!(
                    "\n\n| Skill | Strengths | Reservations |\n| --- | --- | --- |\n\
                     | {cell} | {cell} | {cell} |\n\nContinuing the investigation."
                ));
            }
            messages.borrow_mut()[0].steps.push(Step {
                thinking: "Adding explicit backdrop imports".into(),
                tools: vec![ToolCall {
                    name: "read".into(),
                    summary: "crates/orbit-pi/src/app/backdrop_layout_tests.rs".into(),
                    path: None,
                    added: 0,
                    removed: 0,
                    id: Some(format!("call-{count}")),
                    args: None,
                    output: None,
                    failed: false,
                    facts: Default::default(),
                }],
                ..Step::default()
            });
            // Match successive tool updates: invalidate the existing row,
            // without manually jumping to the bottom to hide scroll errors.
            scroller.remeasure_items(0..1);
            scroller.note_activity();
            for width in [1400., 800., 1800.] {
                cx.update(|_, cx| {
                    view.update(cx, |view, cx| {
                        view.main_width = px(width);
                        cx.notify();
                    });
                });
                cx.draw(
                    point(px(0.), px(0.)),
                    gpui::size(px(width), height),
                    |_, _| view.clone().into_any_element(),
                );
                let indicator = cx.debug_bounds("working-indicator").unwrap();
                // The row's `pb` is `DynamicSpacing::Base24`; only that final
                // padding belongs below the indicator, never per-row
                // accumulation.
                let row_bottom_pad =
                    DynamicSpacing::Base24.px(&theme::Theme::for_id(theme::ThemeKey::ORBIT));
                assert_eq!(
                    height - indicator.bottom(),
                    row_bottom_pad,
                    "only the final row padding belongs below the indicator: {count} tools at {width}px"
                );
                if count >= 6 {
                    let selection = state.borrow();
                    let paragraph = selection
                        .blocks
                        .iter()
                        .find(|block| block.text.as_ref() == "Continuing the investigation.")
                        .unwrap();
                    assert_eq!(
                        paragraph.bounds.size.width,
                        px(CONTENT_MAX_WIDTH.min(width - 40.))
                    );
                }
                assert_eq!(scroller.item_count(), 1);
                assert!(scroller.is_following_tail());
            }
        }

        // Settling changes the footer and default activity expansion. Keep
        // the work expanded and ensure its measured height still fits it.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.live = false;
                view.open_work = true;
                cx.notify();
            });
        });
        scroller.remeasure_items(0..1);
        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1800.), height),
            |_, _| view.clone().into_any_element(),
        );
        let last_tool = cx.debug_bounds("tool-card-0-11").unwrap();
        assert!(
            (px(0.)..px(100.)).contains(&(height - last_tool.bottom())),
            "only the footer and row padding should follow the settled work"
        );
    }

    /// Phase 2 step 4: a tool run folds through gpui-ai's `ToolGroup`. The
    /// group's header is the component's (chevron, title, call count) and the
    /// cards it reveals are the app's own, because the group's children are
    /// arbitrary elements — which is what keeps an adopted group from
    /// costing the cards their app-owned selection and copy.
    #[gpui::test]
    fn adopted_tool_group_folds_the_apps_cards(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![ChatMessage {
            user: false,
            summary: None,
            steps: vec![Step {
                tools: vec![
                    bash_call(Some("all green"), false),
                    bash_call(Some("still green"), false),
                ],
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        }]));
        let paint = |cx: &mut gpui::VisualTestContext, open_work: bool| {
            let scroller = MessageScrollerState::new(messages.borrow().len());
            let view = cx.update(|_, cx| {
                cx.new(|_| SelectTestView {
                    messages: messages.clone(),
                    state: state.clone(),
                    scroller,
                    main_width: px(900.),
                    open_work,
                    live: false,
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(900.)),
                |_, _| view.clone().into_any_element(),
            );
        };

        // Closed: the component's header stands alone and the cards it would
        // reveal are not in the tree.
        paint(cx, false);
        let group = cx
            .debug_bounds("activity-group-0-0")
            .expect("the app still owns the row slot");
        let header = cx
            .debug_bounds("tool-group-toggle-activity-0-0")
            .expect("the group's header is gpui-ai's ToolGroup");
        assert!(header.left() >= group.left(), "{header:?} in {group:?}");
        assert!(header.right() <= group.right(), "{header:?} in {group:?}");
        assert!(
            header.size.width < group.size.width,
            "the summary hugs its label instead of banding the column: {header:?}"
        );
        assert!(
            cx.debug_bounds("tool-card-0-0").is_none(),
            "a closed group paints no cards"
        );

        // Open: the same header, with the app's cards as the component's
        // children. Their output is still selectable (the card test above).
        paint(cx, true);
        assert!(cx.debug_bounds("tool-group-calls-activity-0-0").is_some());
        assert!(cx.debug_bounds("tool-card-0-0").is_some());
        assert!(cx.debug_bounds("tool-card-0-1").is_some());
    }

    /// One call with a captured result, for the card tests below.
    fn bash_call(output: Option<&str>, failed: bool) -> ToolCall {
        ToolCall {
            name: "bash".into(),
            summary: "cargo test".into(),
            path: None,
            added: 0,
            removed: 0,
            id: None,
            args: Some(serde_json::json!({ "command": "cargo test" })),
            output: output.map(|text| Value::String(text.into())),
            failed,
            facts: Default::default(),
        }
    }

    /// Phase 2: a failure outranks a running pulse (a failed call is not still
    /// working), and settled work is complete. The card's status glyph and
    /// badge read this state, so the mapping is the component's whole input.
    #[test]
    fn tool_card_state_reports_failure_running_then_settled() {
        let failed = bash_call(Some("error: no such file"), true);
        assert_eq!(
            tool_card_state(&failed, true),
            ProgressState::Failed("error: no such file".into())
        );
        // No captured output still names the failure instead of rendering an
        // empty reason.
        let silent = bash_call(None, true);
        assert_eq!(
            tool_card_state(&silent, false),
            ProgressState::Failed(tr!("transcript.run_failed").into())
        );
        let running = bash_call(None, false);
        assert_eq!(tool_card_state(&running, true), ProgressState::Running);
        assert_eq!(tool_card_state(&running, false), ProgressState::Complete);
    }

    /// Phase 2 step 3: the tool card's identity slot is gpui-ai's `ToolCall`
    /// while its body stays app-rendered. The card keeps its own selector, the
    /// component paints its slot inside it, and the output below is still one
    /// of the app's selectable blocks.
    ///
    /// The regression this guards is the component's own body: it renders
    /// through gpui-component's `TextView`, whose text is selectable only
    /// through the native selection layer the shell suppresses
    /// (`main_window::suppress_native_text_selection`) in favour of the app's
    /// stack — so a drag over an adopted body would copy nothing.
    #[gpui::test]
    fn adopted_tool_card_identity_keeps_the_body_app_selectable(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages: Rc<RefCell<Vec<ChatMessage>>> = Rc::new(RefCell::new(vec![ChatMessage {
            user: false,
            summary: None,
            steps: vec![Step {
                tools: vec![bash_call(Some("running 42 tests\nall green"), false)],
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
        }]));
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let view = cx.update(|_, cx| {
            cx.new(|_| SelectTestView {
                messages: messages.clone(),
                state: state.clone(),
                scroller,
                main_width: px(900.),
                open_work: true,
                live: false,
            })
        });
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(900.)),
                move |_, _| view.clone().into_any_element(),
            );
        };
        paint(cx);

        assert!(
            cx.debug_bounds("tool-card-0-0").is_some(),
            "the app still owns the card shell"
        );
        let card = cx.debug_bounds("tool-card-0-0").unwrap();
        let identity = cx
            .debug_bounds("tool-call-card-tool-0-0")
            .expect("the identity slot is gpui-ai's ToolCall");
        // It sizes to its own content: the row's preview and controls follow
        // it, so a full-width slot would push them out of the card.
        assert!(identity.size.width > px(0.), "{identity:?}");
        assert!(identity.size.width < card.size.width * 0.8, "{identity:?}");
        assert!(identity.left() >= card.left(), "{identity:?} in {card:?}");
        assert!(identity.right() <= card.right(), "{identity:?} in {card:?}");

        let line = state
            .borrow()
            .blocks
            .iter()
            .find(|block| block.text.as_ref() == "running 42 tests")
            .map(|block| block.bounds)
            .expect("the tool output registers with the app's selection stack");
        let start = point(line.left() + px(2.), line.top() + px(6.));
        let end = point(line.left() + px(600.), line.top() + px(6.));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        paint(cx);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
        paint(cx);
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(
            state.borrow().selected_text().as_deref(),
            Some("running 42 tests"),
            "a drag over the output copies it"
        );
    }

    /// The panel's selection plumbing end-to-end: a simulated drag from the
    /// assistant paragraph into the user prompt must produce a cross-block
    /// selection (this caught a panel hitbox that never filled its bounds).
    #[gpui::test]
    fn transcript_drag_selects_across_paragraphs(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let messages = test_messages();
        let scroller = MessageScrollerState::new(messages.borrow().len());
        let state_in = state.clone();
        let messages_in = messages.clone();
        let scroller_in = scroller.clone();
        let view = cx.update(|_, cx| {
            cx.new(move |_| SelectTestView {
                messages: messages_in,
                state: state_in,
                scroller: scroller_in,
                main_width: px(900.),
                open_work: false,
                live: false,
            })
        });
        // The standalone test window only re-registers the panel's mouse
        // listeners when the entity is painted, so redraw between input
        // events (a real window paints a frame after every event anyway).
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(600.)),
                move |_, _| view.clone().into_any_element(),
            );
        };
        paint(cx);

        let blocks = state.borrow();
        assert!(
            blocks.blocks.len() >= 2,
            "expected the rendered paragraphs to register as selectable blocks, got {}",
            blocks.blocks.len()
        );
        let first = blocks.blocks[0].bounds;
        let last = blocks.blocks[blocks.blocks.len() - 1].bounds;
        drop(blocks);

        let start = point(first.left() + px(2.), first.top() + px(8.));
        let end = point(last.left() + px(60.), last.top() + px(8.));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        paint(cx);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
        paint(cx);
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());

        let selected = state.borrow().selected_text();
        assert!(
            selected.is_some(),
            "drag across paragraphs produced no selection"
        );
        let selected = selected.unwrap();
        assert!(
            selected.contains("zulu") && selected.contains("Second"),
            "unexpected selection text: {selected:?}"
        );
    }

    /// Serves a fixed 200×100 PNG for any image request so the markdown
    /// image pipeline (parse → fetch → decode → layout) can run headless,
    /// recording every URI the renderer asked for.
    #[derive(Default)]
    struct PngHttpClient {
        requested: Arc<std::sync::Mutex<Vec<String>>>,
    }

    /// A 200×100 gray PNG, encoded per request so no fixture file is needed.
    fn fixture_png() -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(200, 100, image::Rgba([120, 120, 120, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode the fixture png");
        bytes.into_inner()
    }

    impl gpui::http_client::HttpClient for PngHttpClient {
        fn user_agent(&self) -> Option<&gpui::http_client::http::HeaderValue> {
            None
        }

        fn proxy(&self) -> Option<&gpui::http_client::Url> {
            None
        }

        fn send(
            &self,
            request: gpui::http_client::Request<gpui::http_client::AsyncBody>,
        ) -> futures::future::BoxFuture<
            'static,
            anyhow::Result<gpui::http_client::Response<gpui::http_client::AsyncBody>>,
        > {
            self.requested
                .lock()
                .expect("request log is not poisoned")
                .push(request.uri().to_string());
            let png = fixture_png();
            Box::pin(async move {
                Ok(gpui::http_client::Response::builder()
                    .status(200)
                    .header("content-type", "image/png")
                    .body(gpui::http_client::AsyncBody::from(png))
                    .expect("build the fixture response"))
            })
        }
    }

    /// A standalone markdown image (the `<img>` tag GitHub stores for a
    /// pasted issue screenshot) must lay out at the reading column's width
    /// with its aspect ratio kept. The element used to force a definite
    /// `height: 0`, from which gpui derives a 0px width — the image decoded
    /// and then painted 0×0, so issue bodies appeared to have no screenshot
    /// at all.
    #[gpui::test]
    fn markdown_image_lays_out_in_the_reading_column(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let requested = Arc::new(std::sync::Mutex::new(Vec::new()));
        cx.update(|_, cx| {
            theme::install_test_theme(cx, theme::ThemeKey::ORBIT);
            cx.set_http_client(Arc::new(PngHttpClient {
                requested: requested.clone(),
            }));
        });

        struct ImageDocView;
        impl gpui::Render for ImageDocView {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .id("image-doc")
                    .w(px(100.))
                    .debug_selector(|| "image-doc".to_string())
                    .child(render_markdown_document(
                        "<img width=\"1450\" height=\"932\" alt=\"Image\" src=\"https://example.com/shot.png\" />",
                        theme::Theme::for_id(theme::ThemeKey::ORBIT),
                    ))
            }
        }

        let view = cx.update(|_, cx| cx.new(|_| ImageDocView));
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(300.), px(300.)),
                move |_, _| view.clone().into_any_element(),
            );
        };
        paint(cx);
        cx.run_until_parked();
        paint(cx);
        cx.run_until_parked();
        paint(cx);

        assert!(
            requested
                .lock()
                .expect("request log is not poisoned")
                .iter()
                .any(|uri| uri == "https://example.com/shot.png"),
            "the document's image must be fetched"
        );
        let host = cx
            .debug_bounds("image-doc")
            .expect("the document is visible");
        // The 200×100 fixture scales to the 100px column as 100×50; a
        // definite zero height instead collapses the box to 0×0.
        assert_eq!(
            host.size.height,
            px(50.),
            "the image must keep its ratio at column width"
        );
    }

    /// A reply that quotes a pasted screenshot stores a signed
    /// `private-user-images` URL whose JWT expires within minutes, so fetching
    /// it 404s and the reply shows only the alt-text fallback. The renderer
    /// must fetch the durable `user-attachments` URL for the same asset.
    #[gpui::test]
    fn quoted_reply_image_uses_the_durable_asset_url(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let requested = Arc::new(std::sync::Mutex::new(Vec::new()));
        cx.update(|_, cx| {
            theme::install_test_theme(cx, theme::ThemeKey::ORBIT);
            cx.set_http_client(Arc::new(PngHttpClient {
                requested: requested.clone(),
            }));
        });

        struct ReplyDocView;
        impl gpui::Render for ReplyDocView {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().id("reply-doc").w(px(240.)).child(render_markdown_document(
                    "> ### What happened?\n> <img alt=\"Image\" width=\"1450\" height=\"932\" src=\"https://private-user-images.githubusercontent.com/74659438/656345150-69f721c8-e025-44cd-8242-4e87eef54f7e.png?jwt=eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.expired\">\n> ### Steps to reproduce\n> 1. Open OrbitPI on windows\n",
                    theme::Theme::for_id(theme::ThemeKey::ORBIT),
                ))
            }
        }

        let view = cx.update(|_, cx| cx.new(|_| ReplyDocView));
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(300.), px(300.)),
                move |_, _| view.clone().into_any_element(),
            );
        };
        paint(cx);
        cx.run_until_parked();
        paint(cx);
        cx.run_until_parked();
        paint(cx);

        let requested = requested.lock().expect("request log is not poisoned");
        assert!(
            requested.iter().any(|uri| {
                uri
                == "https://github.com/user-attachments/assets/69f721c8-e025-44cd-8242-4e87eef54f7e"
            }),
            "the reply must fetch the durable asset URL, got {requested:?}"
        );
        assert!(
            !requested
                .iter()
                .any(|uri| uri.starts_with("https://private-user-images")),
            "the expired signed URL must never be fetched: {requested:?}"
        );
    }

    /// Issue #80: an agent call the reader never touched must obey Settings →
    /// Agent instead of snapping shut when the run settles. `follow_run` is the
    /// old behavior (open while live, closed once settled); the fixed modes
    /// ignore the run state, and an explicit toggle still wins over both.
    #[gpui::test]
    fn agent_call_display_sets_the_untouched_default(cx: &mut gpui::TestAppContext) {
        use crate::agent_call_display::AgentCallDisplay;

        struct CallsView {
            messages: Rc<RefCell<Vec<ChatMessage>>>,
            state: TextSelectionState,
            scroller: MessageScrollerState,
            mode: AgentCallDisplay,
            live: bool,
            explicit_open: bool,
            fold_open: bool,
        }

        impl gpui::Render for CallsView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let mut view = test_view(
                    self.state.clone(),
                    self.messages.clone(),
                    self.scroller.clone(),
                );
                view.agent_calls = self.mode;
                if self.explicit_open {
                    view.expanded_activities.borrow_mut().insert((0, 0), true);
                }
                if self.fold_open {
                    view.expanded_turns.borrow_mut().insert(0);
                }
                if self.live {
                    view.streaming.set(Some(0));
                }
                render_transcript(view, cx)
            }
        }

        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));

        // One turn that has worked but not yet spoken, so the group has work
        // to fold. No answer text: that is what makes a group "live" — the
        // run is still inside it.
        let fixture = || {
            let messages: Rc<RefCell<Vec<ChatMessage>>> =
                Rc::new(RefCell::new(vec![ChatMessage {
                    user: false,
                    summary: None,
                    steps: vec![Step {
                        text: String::new(),
                        tools: vec![ToolCall {
                            name: "read_file".into(),
                            summary: "src/main.rs".into(),
                            path: Some("src/main.rs".into()),
                            added: 0,
                            removed: 0,
                            id: None,
                            args: Some(serde_json::json!({"path": "src/main.rs"})),
                            output: Some("fn main() {}".into()),
                            failed: false,
                            facts: Default::default(),
                        }],
                        ..Step::default()
                    }],
                    images: Vec::new(),
                    elapsed: None,
                    finished_at: None,
                    error: None,
                    aborted: false,
                },
                ChatMessage {
                    user: true,
                    summary: None,
                    steps: vec![Step {
                        text: "next".into(),
                        ..Step::default()
                    }],
                    images: Vec::new(),
                    elapsed: None,
                    finished_at: None,
                    error: None,
                    aborted: false,
                },
                ]));
            // The list paints the assistant row. The later user message is
            // what makes that row earlier, so `fold_open` gates the tools.
            let scroller = MessageScrollerState::new(1);
            (messages, scroller)
        };

        // `true` means the activity group painted its body — the only way a
        // tool card inside it exists at all. `fold_open` opens Worked for on
        // the earlier row, which is what makes the pre-prose tools visible.
        let group_open = |cx: &mut gpui::VisualTestContext,
                          mode: AgentCallDisplay,
                          live: bool,
                          fold_open: bool,
                          explicit_open: bool| {
            let (messages, scroller) = fixture();
            let state: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
            let view = cx.update(|_, cx| {
                cx.new(|_| CallsView {
                    messages,
                    state,
                    scroller,
                    mode,
                    live,
                    explicit_open,
                    fold_open,
                })
            });
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(1200.)),
                |_, _| view.clone().into_any_element(),
            );
            cx.debug_bounds("tool-card-0-0").is_some()
        };

        // FollowRun keeps the pre-#80 behavior: open while live, shut after.
        assert!(
            group_open(cx, AgentCallDisplay::FollowRun, true, false, false),
            "follow_run opens a live group"
        );
        assert!(
            !group_open(cx, AgentCallDisplay::FollowRun, false, true, false),
            "follow_run closes a settled group inside an open fold"
        );
        // The fixed modes ignore the run state entirely.
        assert!(
            group_open(cx, AgentCallDisplay::Expanded, false, true, false),
            "always expanded keeps a settled group open"
        );
        assert!(
            !group_open(cx, AgentCallDisplay::Expanded, false, false, false),
            "a closed Worked for hides the group even when calls stay expanded"
        );
        assert!(
            !group_open(cx, AgentCallDisplay::Collapsed, true, false, false),
            "always collapsed keeps even a live group closed"
        );
        // An explicit toggle wins over both fixed modes.
        assert!(
            group_open(cx, AgentCallDisplay::Collapsed, false, true, true),
            "an explicitly opened group stays open under always collapsed"
        );
    }
}
