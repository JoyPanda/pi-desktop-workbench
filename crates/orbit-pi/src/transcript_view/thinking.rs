//! The reasoning card: the "Thinking" (live) / "Thought" (settled) body, its
//! scroll follow/detach state, and the nested wheel gesture the transcript and
//! the subagent dock share.

use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc, time::{Duration, Instant}};
use gpui::{
    Animation,
    AnimationExt,
    AnyElement,
    App,
    DispatchPhase,
    ElementId,
    Pixels,
    ScrollDelta,
    ScrollHandle,
    ScrollWheelEvent,
    StyledText,
    canvas,
    div,
    point,
    prelude::*,
    px,
};
use crate::app::BUTTON_GROUP;
use crate::message_scroller::MessageScrollerState;
use crate::shimmer::ShimmerText;
use crate::theme::{self, Theme};
use crate::theme::tokens::{
    DynamicSpacing,
    IconSize,
    conversation::{self, Role},
};
use crate::theme::weight;
use crate::transcript::Step;
use unicode_segmentation::UnicodeSegmentation;

use super::code::{code_run, mono_font};
use super::footer::{format_duration, format_working_elapsed};
use super::helpers::{cap_chars, glyph};
use super::selection::{SelectableText, highlight_runs, selection_color, text_scope};
use super::state::{CollapsedThoughts, ThinkingDetached, ThinkingScrolls};

/// Reasoning is bounded by height, not characters: a "Thought" card taller
/// than this scrolls, so a long chain of thought stays readable without
/// burying the answer below it.
pub(crate) const THINKING_MAX_HEIGHT: f32 = 260.0;
/// Reasoning budget once the card scrolls — far larger than
/// [`DETAIL_TEXT_CAP`], since the max height keeps the virtualized row
/// bounded regardless of how much text is retained.
pub(crate) const THINKING_TEXT_CAP: usize = 40_000;

/// How long a step's reasoning took. Live runs carry the measured value on
/// the step; reloaded sessions have no timing, so estimate it from pi's
/// per-step timestamps — the gap to the next step's message covers this
/// step's LLM call (reasoning + call generation) plus the tools it ran.
pub(crate) fn step_thinking_duration(steps: &[Step], step_ix: usize) -> Option<Duration> {
    let step = steps.get(step_ix)?;
    if let Some(duration) = step.thinking_duration {
        return Some(duration);
    }
    if step.thinking.is_empty() {
        return None;
    }
    let start = step.timestamp?;
    let end = steps.get(step_ix + 1).and_then(|next| next.timestamp)?;
    let millis = end.checked_sub(start)?;
    (millis > 0).then(|| Duration::from_millis(millis as u64))
}

/// Whether a step's reasoning card is still the active phase: the row is
/// live, this is the turn's last step, and it has not moved on to answer
/// text or a tool call yet. pi emits no `thinking_end`, so that transition —
/// not the turn's end — is what settles the card.
pub(crate) fn thinking_is_live(live: bool, is_last_step: bool, step: &Step) -> bool {
    live && is_last_step && step.text.trim().is_empty() && step.tools.is_empty()
}

/// Whether the thinking card shows its body. An explicit reader choice wins.
/// Otherwise the body is open only while this step is still reasoning and
/// the expand-thinking setting is on. Streaming-open because of the setting
/// is not stored, so the card collapses when the step ends.
pub(crate) fn thought_body_open(
    key: (usize, usize),
    streaming: bool,
    expand_while_streaming: bool,
    explicit: &HashMap<(usize, usize), bool>,
) -> bool {
    explicit
        .get(&key)
        .copied()
        .unwrap_or(streaming && expand_while_streaming)
}

/// Record a click on a thinking card. Streaming-open from the setting is not
/// an entry, so the first click stores the opposite of that effective state.
pub(crate) fn toggle_thought(
    key: (usize, usize),
    streaming: bool,
    expand_while_streaming: bool,
    explicit: &mut HashMap<(usize, usize), bool>,
) {
    let open = thought_body_open(key, streaming, expand_while_streaming, explicit);
    explicit.insert(key, !open);
}

/// What a thinking card does with its own scroll on this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThinkingScroll {
    /// Closed, or the step has finished. Leave the scroll flag alone.
    Idle,
    /// Still following the newest line.
    Follow,
    /// The reader scrolled up and has not come back.
    Detached,
    /// Back within about a pixel of the bottom. Clear detach and follow.
    Rejoin,
}

pub(crate) fn thinking_scroll_action(
    collapsed: bool,
    streaming: bool,
    detached: bool,
    at_bottom: bool,
) -> ThinkingScroll {
    if collapsed || !streaming {
        return ThinkingScroll::Idle;
    }
    if !detached {
        return ThinkingScroll::Follow;
    }
    if at_bottom {
        ThinkingScroll::Rejoin
    } else {
        ThinkingScroll::Detached
    }
}

/// The thinking card is at its newest line. Offsets run from `0` (top) to
/// `-max` (bottom). A card that cannot scroll (`max` about 0) counts as
/// bottom, including the first frame before layout.
pub(crate) fn thinking_is_at_bottom(offset_y: Pixels, max: Pixels) -> bool {
    max <= px(1.) || (offset_y + max).abs() < px(1.)
}

/// The live one-line label: `Thinking for 12s · newest line`, dropping either
/// tail when it is missing. Built as one string so one shimmer sweeps it.
pub(crate) fn live_thought_label(
    label: &str,
    timing: Option<&str>,
    preview: Option<&str>,
) -> String {
    let mut text = label.to_string();
    if let Some(timing) = timing {
        text.push(' ');
        text.push_str(timing);
    }
    if let Some(preview) = preview {
        text.push_str(" · ");
        text.push_str(preview);
    }
    text
}

/// Longest preview kept for the one-line live header. The row ellipsizes
/// further to the column width; this only bounds the copy.
const THINKING_PREVIEW_CHARS: usize = 200;

/// The newest line of reasoning for the live one-line header: the last
/// non-empty line with markdown markers (`#`, `**`, backticks, list bullets,
/// stray rule characters) stripped. `None` until the model has written a line
/// with real text — a fence or a marker-only line is not a preview.
/// Scans from the end, so a 40k-character thought costs one line, not all.
pub(crate) fn thinking_preview(thinking: &str) -> Option<String> {
    thinking.lines().rev().find_map(|line| {
        let line = line.trim().trim_start_matches('#').trim_start();
        let line = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line);
        let line = line.replace("**", "").replace('`', "");
        // A rule (`---`, `***`) or a bare bullet survives the prefixes above
        // as stray ink; a fence line leaves the language tag behind.
        let line = line.trim_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '-' | '#'));
        (!line.is_empty())
            .then(|| line.graphemes(true).take(THINKING_PREVIEW_CHARS).collect())
    })
}

/// The reasoning card ("Thinking" live, "Thought" settled). The header
/// collapses and expands the reasoning; tall reasoning scrolls inside a
/// height-capped card so a long chain of thought never pushes the answer
/// off-screen. The card is not a member of the activity group.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_thinking_body(
    thinking: &str,
    live: bool,
    streaming: bool,
    duration: Option<Duration>,
    theme: Theme,
    key: (usize, usize),
    scroller: MessageScrollerState,
    thinking_scrolls: ThinkingScrolls,
    collapsed_thoughts: CollapsedThoughts,
    thinking_detached: ThinkingDetached,
    expand_while_streaming: bool,
) -> impl IntoElement {
    let label = if live {
        tr!("transcript.thinking")
    } else {
        tr!("transcript.thought")
    };
    // The expanded header's label is the bold accent anchor; the timing is
    // secondary — normal weight and muted, like the other metric text in the
    // row. Collapsed and live rows render the label muted instead (see the
    // header below).
    let timing = duration.map(|duration| {
        let elapsed = if live {
            format_working_elapsed(duration)
        } else {
            format_duration(duration)
        };
        tr!("transcript.for_duration", duration = elapsed)
    });
    let collapsed = !thought_body_open(
        key,
        streaming,
        expand_while_streaming,
        &collapsed_thoughts.borrow(),
    );
    let thought = thinking_scrolls
        .borrow_mut()
        .entry(key)
        .or_default()
        .clone();
    let handle = thought.handle;
    let gesture = thought.gesture;
    // While reasoning streams and the card is open, keep the newest line in
    // view. Detach is written only by the wheel handler. Coming back within
    // about a pixel of the bottom clears it and follows again. A collapsed
    // card must not call `scroll_to_bottom` — that flag would apply the next
    // time the reader opens it.
    let detached = thinking_detached.borrow().contains(&key);
    let at_bottom = thinking_is_at_bottom(handle.offset().y, handle.max_offset().y);
    match thinking_scroll_action(collapsed, streaming, detached, at_bottom) {
        ThinkingScroll::Follow => handle.scroll_to_bottom(),
        ThinkingScroll::Rejoin => {
            thinking_detached.borrow_mut().remove(&key);
            handle.scroll_to_bottom();
        }
        ThinkingScroll::Idle | ThinkingScroll::Detached => {}
    }
    let id = (key.0 as u64) << 16 | key.1 as u64;
    // Collapsed is a flat one-line row (Cursor / Codex style): no border or
    // fill, muted ink, and the chevron only appears on hover. Opening it
    // brings back the card around the reasoning body.
    let live_row = collapsed && live;
    let preview = if live_row {
        thinking_preview(thinking)
    } else {
        None
    };
    let mut card = div()
        .debug_selector(move || format!("thought-card-{}-{}", key.0, key.1))
        // The live row spans the column. The shimmer paints at `width: 100%`
        // of its wrapper and measures no content of its own, so a
        // fit-content card would resolve that percentage against nothing and
        // collapse the preview to the chevron's width.
        .when(live_row, |card| card.w_full().min_w_0())
        // Horizontal padding is shared by the open card and the flat row, so
        // the label does not jump when the reader opens one.
        .px(DynamicSpacing::Base12.px(&theme))
        .when(!collapsed, |card| {
            card.rounded(conversation::card_radius(&theme))
                .border_1()
                .border_color(theme.border)
                .bg(theme.overlay)
                .py(DynamicSpacing::Base08.px(&theme))
        })
        .when(collapsed, |card| card.py(DynamicSpacing::Base04.px(&theme)))
        .flex()
        .flex_col()
        .items_start()
        .gap(DynamicSpacing::Base06.px(&theme));
    let chevron = div()
        .flex_none()
        .when(collapsed, |chevron| {
            chevron
                .opacity(0.)
                .group_hover(BUTTON_GROUP, |style| style.opacity(1.))
        })
        .child(glyph(
            if collapsed {
                "icons/chevron-right.svg"
            } else {
                "icons/chevron-down.svg"
            },
            IconSize::XSmall.px(&theme),
            theme.text_muted,
        ));
    let title: AnyElement = if live_row {
        // One string so a single shimmer sweeps the whole row, like the
        // "Working for" indicator. It needs the row's definite width (see the
        // header below).
        let text = live_thought_label(&label, timing.as_deref(), preview.as_deref());
        let role = Role::Body.of(&theme);
        if theme.ui.reduce_motion {
            role.apply(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.accent_text),
            )
            .child(text)
            .into_any_element()
        } else {
            role.apply(div().flex_1().min_w_0())
                .child(
                    ShimmerText::new(text, theme.text_muted, theme.accent).with_animation(
                        ElementId::NamedInteger("thinking-shimmer".into(), id),
                        Animation::new(Duration::from_millis(2000)).repeat(),
                        |mut text, delta| {
                            text.phase = delta;
                            text
                        },
                    ),
                )
                .into_any_element()
        }
    } else {
        let label_el = if collapsed {
            Role::Body
                .of(&theme)
                .apply(div().flex_none().text_color(theme.text_muted))
                .group_hover(BUTTON_GROUP, move |style| {
                    style.text_color(theme.text_primary)
                })
                .child(label)
        } else {
            Role::BodyStrong
                .of(&theme)
                .apply(div().flex_none().text_color(theme.accent_text))
                .child(label)
        };
        div()
            .flex_initial()
            .min_w_0()
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base06.px(&theme))
            .child(label_el)
            .when_some(timing, |row, timing| {
                row.child(
                    Role::Body
                        .of(&theme)
                        .apply(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(weight::base())
                                .text_color(theme.text_muted),
                        )
                        .child(timing),
                )
            })
            .into_any_element()
    };
    card = card.child(
        div()
            .id(ElementId::NamedInteger("thought-toggle".into(), id))
            .group(BUTTON_GROUP)
            // A settled header hugs the label and chevron, so an open body's
            // chevron does not park on the card's trailing edge. The live
            // shimmer row takes the full width instead.
            .when(live_row, |header| header.w_full())
            .when(!live_row, |header| header.max_w_full())
            .min_w_0()
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base08.px(&theme))
            .cursor_pointer()
            .hover(|style| style.text_color(theme.text_primary))
            .child(title)
            .child(chevron)
            .on_click({
                let collapsed_thoughts = collapsed_thoughts.clone();
                let scroller = scroller.clone();
                move |_, _, cx| {
                    toggle_thought(
                        key,
                        streaming,
                        expand_while_streaming,
                        &mut collapsed_thoughts.borrow_mut(),
                    );
                    scroller.remeasure_toggle(key.0);
                    cx.refresh_windows();
                }
            }),
    );
    if !collapsed {
        // Cap only once the body is actually painted. A collapsed card is a
        // title; copying up to [`THINKING_TEXT_CAP`] characters on every
        // frame would keep a long settled turn allocating for nothing.
        let detail = cap_chars(thinking, THINKING_TEXT_CAP);
        // The open body wraps and scrolls at the reading-column width. The
        // header above stays content-sized, so its chevron still follows the
        // label instead of the card's trailing edge.
        // Captured before the card's built-in scroller adds this event's
        // delta. The bubble handler reads it back; see `wheel_before_probe`.
        let wheel_before = Rc::new(Cell::new(px(0.)));
        card = card.w_full().child(
            Role::Aside.of(&theme).apply(
                div()
                    // A stable id lets GPUI remember the scroll offset across
                    // re-renders (element-state keyed scrolling).
                    .id(ElementId::NamedInteger("thinking-scroll".into(), id))
                    .w_full()
                    .min_w_0()
                    .max_h(px(THINKING_MAX_HEIGHT))
                    .overflow_y_scroll()
                    // A tracked handle lets `chain_thinking_scroll` read the
                    // card's offset and limit once it bottoms out.
                    .track_scroll(&handle)
                    // The transcript is a virtualized list whose wheel handler
                    // bubbles and claims the event whenever its hitbox is under
                    // the cursor — so a long thought would scroll the page
                    // instead of the card. `occlude` blocks hitboxes behind it,
                    // which flips the list's `should_handle_scroll` to false and
                    // leaves the wheel to this card.
                    .occlude()
                    // `occlude` keeps the page from scrolling while the pointer
                    // is over the card. A notch that starts already at the top
                    // or bottom hands its leftover to the transcript. The notch
                    // that reaches the edge keeps its own leftover. A precise
                    // stream (a trackpad flick) also keeps the events that follow
                    // while they are still arriving. A card too short to scroll
                    // forwards the whole delta, so the page still moves.
                    .on_scroll_wheel({
                        let handle = handle.clone();
                        let gesture = gesture.clone();
                        let scroller = scroller.clone();
                        let thinking_detached = thinking_detached.clone();
                        let wheel_before = wheel_before.clone();
                        move |event, _window, cx| {
                            chain_thinking_scroll(
                                &handle,
                                &wheel_before,
                                &gesture,
                                event,
                                &scroller,
                                &thinking_detached,
                                key,
                                cx,
                            );
                        }
                    })
                    .font_family(theme::code_font_family())
                    .text_color(theme.text_secondary)
                    .whitespace_normal(),
            )
            .child(wheel_before_probe(&handle, &wheel_before))
                .child({
                    let body_key = ElementId::NamedInteger(
                        "thinking-body".into(),
                        ((key.0 as u64) << 32) | key.1 as u64,
                    );
                    let scope = text_scope();
                    let range = scope
                        .as_ref()
                        .and_then(|scope| scope.state.borrow().range_for(&body_key, &detail));
                    let runs = highlight_runs(
                        vec![code_run(detail.len(), theme.text_secondary, &mono_font())],
                        range,
                        selection_color(theme),
                    );
                    SelectableText::new(
                        body_key,
                        StyledText::new(detail.clone()).with_runs(runs),
                        detail.into(),
                        Vec::new(),
                        scope,
                    )
                }),
        );
    }
    card
}

/// Chain a wheel event from a "Thought" card to the transcript.
///
/// `before` is the card's offset at the start of this event, stored by
/// [`wheel_before_probe`] in the capture phase. The card's built-in scroller
/// then adds its own delta during bubble — using the line height captured
/// while the card was painted, not `window.line_height()` at event time — so
/// the distance it actually moved is `offset - before`. Guessing that
/// distance from the event's line count makes a card that is already at the
/// top or bottom look like it still has room, and the transcript never sees
/// the event.
///
/// One wheel notch is judged on its own: room at the start keeps the whole
/// notch, including whatever would pass the edge. The next detent, once the
/// card is already there, goes to the transcript. A precise device (macOS
/// trackpad and Magic Mouse, Wayland continuous scroll) is a stream, so the
/// events that keep arriving after the edge stay with the card until the
/// stream thins out or a new flick is stronger.
pub(crate) fn chain_thinking_scroll(
    handle: &ScrollHandle,
    before: &Cell<Pixels>,
    gesture: &RefCell<WheelGesture>,
    event: &ScrollWheelEvent,
    scroller: &MessageScrollerState,
    thinking_detached: &ThinkingDetached,
    key: (usize, usize),
    cx: &mut App,
) {
    let offset = handle.offset();
    let max = handle.max_offset().y;
    let previous = before.get();
    let Some((clamped, split_residual)) = split_wheel_since_snapshot(previous, offset.y, max)
    else {
        return;
    };
    let delta_y = offset.y - previous;
    let residual = residual_after_gesture(
        split_residual,
        delta_y,
        wheel_event_is_precise(event),
        &mut gesture.borrow_mut(),
        wheel_clock_ms(),
    );
    // Track whether the reader is following the stream or has scrolled away
    // from the newest line: reaching the bottom re-arms following, an upward
    // wheel detaches, and a downward wheel short of the bottom leaves the
    // current choice alone.
    match thinking_follow_after(clamped, max, delta_y) {
        Some(true) => {
            thinking_detached.borrow_mut().remove(&key);
        }
        Some(false) => {
            thinking_detached.borrow_mut().insert(key);
        }
        None => {}
    }
    if clamped != offset.y {
        handle.set_offset(point(offset.x, clamped));
        cx.refresh_windows();
    }
    if residual != px(0.) {
        // `ListState::scroll_by` is positive towards the live edge; the wheel
        // delta is negative in that direction.
        scroller.scroll_by(-residual);
        cx.refresh_windows();
    }
}

/// A zero-size paint hook. On capture, before the built-in scroller adds this
/// event's delta, it stores `handle`'s offset into `before`.
pub(crate) fn wheel_before_probe(
    handle: &ScrollHandle,
    before: &Rc<Cell<Pixels>>,
) -> impl IntoElement {
    let handle = handle.clone();
    let before = before.clone();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let handle = handle.clone();
            let before = before.clone();
            window.on_mouse_event(move |_: &ScrollWheelEvent, phase, _, _| {
                if phase == DispatchPhase::Capture {
                    before.set(handle.offset().y);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .w(px(0.))
    .h(px(0.))
}

/// Split one wheel from the offset before the built-in scroller moved
/// (`before`) and the offset after it (`after`). `None` when nothing moved.
/// Otherwise the same pair as [`split_thinking_scroll`]: the offset the child
/// should keep, and the delta to hand to the parent.
pub(crate) fn split_wheel_since_snapshot(
    before: Pixels,
    after: Pixels,
    max: Pixels,
) -> Option<(Pixels, Pixels)> {
    let delta = after - before;
    if delta == px(0.) {
        return None;
    }
    Some(split_thinking_scroll(before, max, delta))
}

/// Split a wheel delta between a nested scroller and its parent.
///
/// Returns `(child_offset, residual)`. `previous` is the child's offset
/// before this event (0 at the top, `-max` at the bottom) and may sit a
/// fraction outside that range because the built-in listener adds `delta`
/// before clamping. When the child can still travel in `delta`'s direction,
/// `residual` is 0 and the child consumes the event, stopping at the edge.
/// When it is already there, or `max` is 0, `residual` is the whole `delta`
/// (the leftover). [`residual_after_gesture`] may still keep that leftover
/// when this event continues a scroll that started with room.
pub(crate) fn split_thinking_scroll(
    previous: Pixels,
    max: Pixels,
    delta: Pixels,
) -> (Pixels, Pixels) {
    // GPUI rounds a scroll max to 0.01px. A reconstructed `previous` can be
    // off by about that much, which must not look like room to travel.
    const EDGE_EPS: f32 = 0.05;
    let max = max.max(px(0.));
    let previous = previous.clamp(-max, px(0.));
    let clamped = (previous + delta).clamp(-max, px(0.));
    if delta == px(0.) {
        return (clamped, px(0.));
    }
    let room = if delta < px(0.) {
        previous + max
    } else {
        -previous
    };
    if max <= px(EDGE_EPS) || f32::from(room) <= EDGE_EPS {
        (clamped, delta)
    } else {
        (clamped, px(0.))
    }
}

/// One nested wheel gesture.
///
/// A detent is one event. A precise stream (trackpad momentum included) is
/// many events of one flick. `precise` remembers which of those armed the
/// gesture, so a mouse notch cannot inherit a trackpad hold.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WheelGesture {
    /// Clock of the last event that actually moved the child.
    pub(crate) last_moved_ms: Option<u64>,
    /// Clock of the last event that belonged to this gesture.
    pub(crate) last_event_ms: Option<u64>,
    /// Delta of the previous event that arrived already at the edge.
    pub(crate) previous_delta: Option<f32>,
    /// Events at or before this clock still belong to the gesture.
    pub(crate) hold_until_ms: Option<u64>,
    /// The gesture was armed by [`ScrollDelta::Pixels`].
    pub(crate) precise: bool,
}

/// How long a fresh precise flick keeps later events. macOS coalesces
/// momentum events, so a gap here can be longer than one frame. This is the
/// window VS Code leaves open until the flick is only a tail.
pub(crate) const WHEEL_GESTURE_HOLD_MS: u64 = 300;
/// A mouse notch farther from the previous event than this is a new scroll.
/// A precise tail refreshes it on every event, which is what keeps macOS
/// momentum on the child while the events are still arriving.
pub(crate) const WHEEL_GESTURE_TAIL_MS: u64 = 50;
/// After this long without the child moving, a stronger precise delta is a
/// new flick.
pub(crate) const WHEEL_GESTURE_NEW_AFTER_MS: u64 = 400;
/// Same-direction growth past the previous tail event that starts a new flick.
pub(crate) const WHEEL_GESTURE_DELTA_BUMP: f32 = 8.;

/// Milliseconds since the process started handling wheels. Tests pass their
/// own clock into [`residual_after_gesture`] and do not call this.
pub(crate) fn wheel_clock_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// `ScrollDelta::Pixels`: macOS trackpad and Magic Mouse (`hasPreciseScrollingDeltas`),
/// and Wayland continuous scroll. A classic detent is [`ScrollDelta::Lines`].
/// Windows reports precision touchpads as lines; those stay one gesture only
/// while the notches themselves arrive inside [`WHEEL_GESTURE_TAIL_MS`].
pub(crate) fn wheel_event_is_precise(event: &ScrollWheelEvent) -> bool {
    matches!(event.delta, ScrollDelta::Pixels(_))
}

/// `true` when this event still belongs to the child.
///
/// `can_move` means the child was not already at the edge, so this event's
/// leftover stays here regardless of device. An event that arrives already
/// at the edge belongs to the child only when it is still the same stream:
/// a detent within [`WHEEL_GESTURE_TAIL_MS`] of the previous event, or a
/// precise flick whose VS Code hold is still open (300ms, then 50ms once the
/// child has been sitting on the edge). Finger-up on macOS is not the end of
/// the flick; momentum events keep arriving as precise moves.
pub(crate) fn wheel_gesture_keeps(
    gesture: &mut WheelGesture,
    can_move: bool,
    precise: bool,
    delta: f32,
    now_ms: u64,
) -> bool {
    if gesture.hold_until_ms.is_some_and(|until| now_ms > until) {
        *gesture = WheelGesture::default();
    }
    if can_move {
        arm_wheel_gesture(gesture, precise, now_ms);
        return true;
    }
    if !wheel_stream_continues(gesture, precise, now_ms) {
        *gesture = WheelGesture::default();
        return false;
    }
    let long_after_move = gesture
        .last_moved_ms
        .is_some_and(|moved| now_ms.saturating_sub(moved) > WHEEL_GESTURE_NEW_AFTER_MS);
    // Only a precise flick uses the "stronger than the tail" escape. A line
    // burst (a mouse notch stream, or a Windows precision touchpad) stays one
    // scroll for as long as the notches keep arriving inside the tail gap.
    if precise
        && long_after_move
        && gesture
            .previous_delta
            .is_some_and(|previous| same_direction_surge(previous, delta))
    {
        *gesture = WheelGesture::default();
        return false;
    }
    // A detent never earns the 300ms window. A precise flick does, until it
    // has been on the edge long enough that only the rapid tail remains.
    let extend = if precise && !long_after_move {
        WHEEL_GESTURE_HOLD_MS
    } else {
        WHEEL_GESTURE_TAIL_MS
    };
    gesture.previous_delta = Some(delta);
    gesture.precise = precise;
    gesture.last_event_ms = Some(now_ms);
    gesture.hold_until_ms = Some(now_ms.saturating_add(extend));
    true
}

pub(crate) fn arm_wheel_gesture(gesture: &mut WheelGesture, precise: bool, now_ms: u64) {
    let hold = if precise {
        WHEEL_GESTURE_HOLD_MS
    } else {
        WHEEL_GESTURE_TAIL_MS
    };
    gesture.last_moved_ms = Some(now_ms);
    gesture.last_event_ms = Some(now_ms);
    gesture.previous_delta = None;
    gesture.precise = precise;
    gesture.hold_until_ms = Some(now_ms.saturating_add(hold));
}

/// The hold is still open, and this event is close enough to be the same scroll.
pub(crate) fn wheel_stream_continues(gesture: &WheelGesture, precise: bool, now_ms: u64) -> bool {
    let Some(until) = gesture.hold_until_ms else {
        return false;
    };
    if now_ms > until {
        return false;
    }
    let Some(previous) = gesture.last_event_ms else {
        return false;
    };
    if precise && gesture.precise {
        return true;
    }
    now_ms.saturating_sub(previous) <= WHEEL_GESTURE_TAIL_MS
}

/// A new flick, not the decaying tail: same sign, and larger by more than
/// [`WHEEL_GESTURE_DELTA_BUMP`]. A reversal is a different direction and is
/// not this comparison.
pub(crate) fn same_direction_surge(previous: f32, delta: f32) -> bool {
    if previous == 0. || delta == 0. || previous.signum() != delta.signum() {
        return false;
    }
    delta.abs() > previous.abs() + WHEEL_GESTURE_DELTA_BUMP
}

/// The leftover the parent should scroll.
///
/// `split_residual` is what [`split_thinking_scroll`] would hand over for
/// this event alone. It is `0` when the child had room, and the whole `delta`
/// when the child was already at the edge. [`wheel_gesture_keeps`] turns that
/// leftover into `0` when the event is still the same precise stream or the
/// same detent burst.
pub(crate) fn residual_after_gesture(
    split_residual: Pixels,
    delta: Pixels,
    precise: bool,
    gesture: &mut WheelGesture,
    now_ms: u64,
) -> Pixels {
    let can_move = split_residual == px(0.);
    if wheel_gesture_keeps(gesture, can_move, precise, f32::from(delta), now_ms) {
        px(0.)
    } else {
        split_residual
    }
}

/// The follow state a live "Thought" card should carry after a wheel event:
/// `Some(true)` to follow the newest line (the card reached its bottom, or is
/// too short to scroll), `Some(false)` to detach (the reader wheeled up), and
/// `None` to leave the current state alone (a downward wheel still short of
/// the bottom). `clamped` is the card's offset after the event, `max` its
/// scrollable extent, and `delta_y` the wheel delta (positive scrolls up).
pub(crate) fn thinking_follow_after(clamped: Pixels, max: Pixels, delta_y: Pixels) -> Option<bool> {
    // Offsets run from `0` (top) to `-max` (bottom), so hitting the floor is
    // `clamped <= -max`, not `>=`.
    if max <= px(0.) || clamped <= -max {
        Some(true)
    } else if delta_y > px(0.) {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod preview_tests {
    use super::{live_thought_label, thinking_preview};

    #[test]
    fn the_live_label_composes_the_timing_and_the_preview() {
        assert_eq!(
            live_thought_label("Thinking", Some("for 12s"), Some("checking the fold")),
            "Thinking for 12s · checking the fold"
        );
        // Nothing streamed a line yet: the timing alone.
        assert_eq!(
            live_thought_label("Thinking", Some("for 12s"), None),
            "Thinking for 12s"
        );
        // No measured duration: the preview alone, without a stray separator.
        assert_eq!(
            live_thought_label("Thinking", None, Some("checking the fold")),
            "Thinking · checking the fold"
        );
        assert_eq!(live_thought_label("Thinking", None, None), "Thinking");
    }

    #[test]
    fn preview_is_the_last_non_empty_line() {
        assert_eq!(
            thinking_preview("first line\nsecond line\n\n  \n").as_deref(),
            Some("second line")
        );
    }

    #[test]
    fn preview_strips_markdown_markers() {
        assert_eq!(
            thinking_preview("intro\n**Exploring the repo**").as_deref(),
            Some("Exploring the repo")
        );
        assert_eq!(
            thinking_preview("## Plan `foo`").as_deref(),
            Some("Plan foo")
        );
        assert_eq!(thinking_preview("- check `bar`").as_deref(), Some("check bar"));
    }

    #[test]
    fn preview_skips_marker_only_lines_and_empty_input() {
        assert_eq!(thinking_preview("real\n**\n##").as_deref(), Some("real"));
        assert_eq!(thinking_preview(""), None);
        assert_eq!(thinking_preview("\n  \n"), None);
    }
}
