//! Row footers and the run's end matter: timestamp/copy/fork footer, usage
//! metrics and their breakdown, the turn fold and working indicator, the
//! tokens/sec readout, and the changed-files card.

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
    SharedString,
    deferred,
    div,
    prelude::*,
    px,
};
use crate::app::{BUTTON_GROUP, TipExt, button_frame, file_badge, file_glyph, icon_button_frame};
use crate::context_meter::{format_tokens, hit_percent_label};
use crate::message_scroller::MessageScrollerState;
use crate::shimmer::ShimmerText;
use crate::theme::{Theme, ThemeMode};
use crate::theme::tokens::{
    BORDER_WIDTH,
    ButtonSize,
    DynamicSpacing,
    IconSize,
    Radius,
    RaisedExt,
    StyledExt,
    conversation::{self, Role, StatusTone},
    popover,
};
use crate::theme::weight;
use crate::transcript::{ChatMessage, Step, ToolCall};

use super::helpers::{glyph, snippet, toggle_index};
use super::state::{COPY_FEEDBACK, CopiedPaths, ForkOpener, ReviewOpener};
use super::tool_card::activity_action_label;

/// Message-footer action button size; the footer row, its timestamp, and
/// its usage metric share the button's height.
pub(crate) const FOOTER_BUTTON: ButtonSize = ButtonSize::Medium;

pub(crate) const CHANGED_FILES_PREVIEW_LIMIT: usize = 3;

/// The quiet timestamp chip in a message/run footer.
pub(crate) fn footer_time_stamp(text: String, theme: Theme) -> AnyElement {
    Role::Aside
        .of(&theme)
        .apply(
            div()
                .flex_none()
                .h(FOOTER_BUTTON.height(&theme))
                .px(DynamicSpacing::Base04.px(&theme))
                .flex()
                .items_center()
                .text_color(theme.text_muted),
        )
        .child(
            div()
                // The app addresses the stamp's text by this selector (tests and
                // nothing else).
                .debug_selector(|| "footer-time-stamp".to_string())
                .child(text),
        )
        .into_any_element()
}

/// Message footer: persistent quiet copy button, and on an assistant turn a
/// fork button, plus a timestamp stamp and, when pi reports usage, a compact
/// `↑in ↓out · $cost` metric. Hovering the metric opens the full
/// token/cache/cost breakdown. `fork` is ignored for a right-aligned user
/// bubble — forking branches from an assistant reply.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_message_footer(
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
            StatusTone::Success.color(&theme)
        } else {
            theme.text_muted
        },
    ))
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
        copied_at.borrow_mut().insert(ix, Instant::now());
        cx.refresh_windows();
    });
    // The footer is footnote metadata, so it carries the aside step as its
    // inherited style: every text in it lands on one type step instead of on
    // gpui's window default (which is not on this app's scale at all — the
    // usage metric used to inherit `rems(1.)` while the timestamp beside it
    // was 12/18). A child that is a status rather than metadata — "Stopped",
    // "Working for…" — sets [`Role::BodyStrong`] and wins over this.
    let mut footer = div()
        .h(FOOTER_BUTTON.height(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base01.px(&theme))
        .when(align_right, |row| row.justify_end());
    footer = Role::Aside.of(&theme).apply(footer);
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
pub(crate) fn fork_session_button(ix: usize, theme: Theme, fork: ForkOpener) -> impl IntoElement {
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
pub(crate) fn usage_metric(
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
        .text_color(theme.text_muted)
        .child(
            div()
                // The app addresses the metric's text by this selector (tests and
                // nothing else).
                .debug_selector(|| "usage-metric-label".to_string())
                .child(label),
        )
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
pub(crate) fn usage_breakdown_card(
    usage: &MessageUsage,
    generation: Option<Duration>,
    theme: Theme,
) -> AnyElement {
    let cost = usage
        .cost
        .map(format_message_cost)
        .unwrap_or_else(|| "—".into());
    div()
        .w(conversation::usage_popover_width())
        .elevation_2(&theme)
        .px(DynamicSpacing::Base12.px(&theme))
        .py(DynamicSpacing::Base08.px(&theme))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base06.px(&theme))
        .child(
            Role::Label
                .of(&theme)
                .apply(div().text_color(theme.text_muted))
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
        .child(
            div()
                .w_full()
                .h(BORDER_WIDTH)
                .bg(conversation::hairline(&theme)),
        )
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

pub(crate) fn usage_metric_row(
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
            Role::Aside
                .of(&theme)
                .apply(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_color(theme.text_muted)
                        .whitespace_nowrap(),
                )
                .child(label),
        )
        .child(
            Role::Aside
                .of(&theme)
                .apply(div().text_color(theme.text_primary).whitespace_nowrap())
                .child(value),
        )
}

/// `40.0K · 89% hit` for the cache-read row: the token count plus the
/// provider cache hit rate over prompt tokens (`None` when the prompt was
/// empty, so no meaningless `0%`).
pub(crate) fn cache_read_label(usage: &MessageUsage) -> String {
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
pub(crate) fn format_message_cost(cost: f64) -> String {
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
pub(crate) fn format_time(millis: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%H:%M").to_string())
}

/// The fold line's label. A turn that ran tools "worked"; one that only
/// reasoned "thought".
pub(crate) fn fold_label(elapsed: Option<Duration>, worked: bool) -> String {
    let duration = elapsed.map(format_duration);
    match (worked, duration) {
        (true, Some(duration)) => tr!(
            "transcript_view.worked_for",
            duration = duration
        ),
        (true, None) => tr!("transcript.worked"),
        (false, Some(duration)) => format!(
            "{} {}",
            tr!("transcript.thought"),
            tr!("transcript.for_duration", duration = duration)
        ),
        (false, None) => tr!("transcript.thought"),
    }
}

/// Spoken duration units: `5 minutes 41 seconds`.
pub(crate) fn format_duration(duration: Duration) -> String {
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
pub(crate) fn spoken_unit(count: u64, kind: &str) -> String {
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

/// The Worked-for row: one flat line above the turn's content, the same shape
/// as a collapsed Thought row — muted label, chevron only on hover, no rules
/// or fill, and the same 12px inset so the two fold lines line up. The row
/// spans the column so a click anywhere on the line opens the work it hides.
/// `worked` picks the label: a turn that ran tools worked, one that only
/// reasoned thought.
pub(crate) fn render_turn_fold(
    ix: usize,
    expanded: bool,
    elapsed: Option<Duration>,
    worked: bool,
    theme: Theme,
    expanded_turns: Rc<RefCell<HashSet<usize>>>,
    scroller: MessageScrollerState,
) -> impl IntoElement {
    let label = fold_label(elapsed, worked);
    div()
        .debug_selector(move || format!("turn-fold-{ix}"))
        .id(ElementId::NamedInteger("turn-fold".into(), ix as u64))
        .group(BUTTON_GROUP)
        .w_full()
        .min_w_0()
        .px(DynamicSpacing::Base12.px(&theme))
        .py(DynamicSpacing::Base04.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .cursor_pointer()
        .text_color(theme.text_muted)
        .hover(|style| style.text_color(theme.text_primary))
        .child(
            Role::Body
                .of(&theme)
                // The selector carries the verb, so a paint test can pin which
                // label a row chose (the text itself is not selectable).
                .apply(div().flex_none().debug_selector(move || {
                    format!(
                        "turn-fold-label-{ix}-{}",
                        if worked { "worked" } else { "thought" }
                    )
                }))
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .opacity(0.)
                .group_hover(BUTTON_GROUP, |style| style.opacity(1.))
                .child(glyph(
                    if expanded {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    },
                    IconSize::XSmall.px(&theme),
                    theme.text_muted,
                )),
        )
        // A flex row puts the click target on the children; the spacer makes
        // the empty part of the line part of the row.
        .child(div().flex_1().min_w_0())
        .on_click(move |_, _, cx| {
            toggle_index(&expanded_turns, ix);
            scroller.remeasure_toggle(ix);
            cx.refresh_windows();
        })
}

pub(crate) fn working_wave_dots(theme: Theme, elapsed_ms: u128) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base03.px(&theme))
        .children((0..3).map(move |i| {
            let phase = ((elapsed_ms / 180) + i as u128 * 2) % 6;
            let on = phase < 3;
            div()
                .size(DynamicSpacing::Base04.px(&theme))
                .rounded_full()
                .bg(if on { theme.accent } else { theme.border })
        }))
}

/// What the agent is doing right now, for the live indicator: "Running
/// cargo test", "Reading src/auth.rs", "Thinking…". Derived from the live
/// step's latest tool so the status names real work, never a bare spinner.
pub(crate) fn working_activity_label(step: &Step) -> Option<String> {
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
pub(crate) fn render_stopped_marker(theme: Theme) -> impl IntoElement {
    Role::BodyStrong
        .of(&theme)
        .apply(
            div()
                .debug_selector(|| "stopped-marker".to_string())
                .h(ButtonSize::Default.height(&theme))
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base08.px(&theme)),
        )
        .child(glyph(
            "icons/stop.svg",
            IconSize::XSmall.px(&theme),
            theme.text_muted,
        ))
        .child(
            div()
                .text_color(theme.text_muted)
                .child(tr!("transcript_view.stopped")),
        )
}

pub(crate) fn render_working_indicator(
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
    let label_role = Role::BodyStrong.of(&theme);
    // The live label carries the sidebar's running-session shimmer — the same
    // accent band sweeping across the ink. Reduce-motion keeps the accent
    // signal without the perpetual sweep.
    let label_el: AnyElement = if theme.ui.reduce_motion {
        label_role
            .apply(div().min_w_0().truncate().text_color(theme.accent_text))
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
        .h(ButtonSize::Default.height(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .child(working_wave_dots(theme, elapsed.as_millis()))
        .child(label_role.apply(div().flex_1().min_w_0()).child(label_el))
}

/// Compact working-elapsed form: `12s` / `5m 41s` / `1h 2m`.
pub(crate) fn format_working_elapsed(duration: Duration) -> String {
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
pub(crate) fn streamed_output_tokens(message: &ChatMessage) -> u64 {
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
pub(crate) fn live_generation_clock(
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
pub(crate) fn streaming_tps(message: &ChatMessage, elapsed: Option<Duration>) -> Option<f64> {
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
pub(crate) fn generation_tps(usage: &MessageUsage, generation: Option<Duration>) -> Option<f64> {
    let secs = generation?.as_secs_f64();
    if secs < 1.0 || usage.output == 0 {
        return None;
    }
    Some(usage.output as f64 / secs)
}

/// Compact rate label: whole numbers at 10+ (`42`), one decimal below
/// (`7.4`).
pub(crate) fn format_tps(tps: f64) -> String {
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
pub(crate) fn tool_url(tool: &ToolCall) -> Option<String> {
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
pub(crate) fn tool_search_query(tool: &ToolCall) -> Option<String> {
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
pub(crate) fn display_url(url: &str) -> &str {
    let url = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    url.strip_prefix("www.").unwrap_or(url)
}

/// File-content tools whose header preview is one file path — the tools
/// that get the file's devicon.
pub(crate) fn file_preview_path(tool: &ToolCall) -> Option<&str> {
    match tool.name.as_str() {
        "read" | "view" | "edit" | "write" => tool.path.as_deref(),
        _ => None,
    }
}

pub(crate) fn activity_preview(tool: &ToolCall) -> String {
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
pub(crate) fn tool_command(tool: &ToolCall) -> Option<String> {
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

pub(crate) fn render_line_delta(added: u64, removed: u64, theme: Theme) -> impl IntoElement {
    Role::Aside
        .of(&theme)
        .apply(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(DynamicSpacing::Base06.px(&theme)),
        )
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
// GPUI paints inline-code chips on the whole line box, so 14/22 lets a
// wrapped line's chip paint through the line above (see `paragraph_text`).
// Headings follow the agent-transcript ems at a 1.42 line height:
// h1/h2/h3/h4 at 20/28, 18/26, 17/24, 14/20 — authored ladder for a document
// the reader opened. Agent output (the transcript's rows and the subagent
// dock) caps every heading at the body step, so a response never outgrows the
// text size the reader set. Lists nest one 20px marker column per level with the
// marker hanging at the measure's left edge (no list block indent),
// `border-l-2` blockquotes, mono inline-code chips, rounded pre blocks, and
// clickable underlined links.

/// Footer stamp for the changed-files summary: `Today 1:15 PM`,
/// `Yesterday 6:07 PM`, then a short date (`Sep 6`) once past yesterday.
pub(crate) fn summary_time_label(millis: i64) -> String {
    summary_time_label_at(millis, chrono::Local::now())
}

pub(crate) fn summary_time_label_at(millis: i64, now: chrono::DateTime<chrono::Local>) -> String {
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

pub(crate) fn changed_files_title(count: usize) -> String {
    if count == 1 {
        tr!("transcript_view.changed_file_one", count = count)
    } else {
        tr!("transcript_view.changed_file_other", count = count)
    }
}

/// How many rows the changed-files card paints: the collapsed preview, or
/// every file once expanded. Expanding has no ceiling of its own.
pub(crate) fn changed_files_visible(count: usize, expanded: bool) -> usize {
    if expanded {
        count
    } else {
        count.min(CHANGED_FILES_PREVIEW_LIMIT)
    }
}

/// Show a changed-file path relative to the session workspace when possible.
pub(crate) fn workspace_relative_path(path: &str, workspace: Option<&Path>) -> String {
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
/// rows; expanding shows every file, with no count ceiling — the card is a
/// list of paths, so Review's diff-line cap
/// (`review::MAX_RENDERED_DIFF_LINES`) is what actually bounds a turn. Each
/// row opens its own file in Review.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_changed_files(
    files: &[(String, u64, u64)],
    theme: Theme,
    nerd: Option<&SharedString>,
    message_ix: usize,
    workspace: Option<&Path>,
    expanded: bool,
    expanded_files: Rc<RefCell<HashSet<usize>>>,
    copied_paths: CopiedPaths,
    scroller: MessageScrollerState,
    review_changes: Option<ReviewOpener>,
) -> impl IntoElement {
    let additions: u64 = files.iter().map(|(_, added, _)| *added).sum();
    let deletions: u64 = files.iter().map(|(_, _, removed)| *removed).sum();
    let title = changed_files_title(files.len());
    let can_expand = files.len() > CHANGED_FILES_PREVIEW_LIMIT;
    let visible = changed_files_visible(files.len(), expanded);
    // One lookup for every row's tooltip: an expanded card can carry hundreds.
    let copy_tip = tr!("transcript.copy_path");

    let mut rows = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(conversation::hairline(&theme));
    for (file_ix, (path, added, removed)) in files.iter().take(visible).enumerate() {
        let label = workspace_relative_path(path, workspace);
        // Trailing row actions: the copy control is the only way to get the
        // path out (the rows are not selectable text — a press here is a
        // navigation), so it reveals on hover next to a static chevron.
        let row_key = (message_ix as u64) << 32 | file_ix as u64;
        let copied = copied_paths
            .borrow()
            .get(&(message_ix, file_ix))
            .is_some_and(|at| at.elapsed() < COPY_FEEDBACK);
        let copy_target = label.clone();
        let copy_state = copied_paths.clone();
        let copy = icon_button_frame(
            div().id(ElementId::NamedInteger("copy-changed-file".into(), row_key)),
            &theme,
            ButtonSize::Compact,
        )
        .debug_selector(move || format!("copy-changed-file-{message_ix}-{file_ix}"))
        .tip(copy_tip.clone())
        .cursor_pointer()
        .hover(|style| style.bg(theme.overlay_strong))
        .child(glyph(
            if copied {
                "icons/check.svg"
            } else {
                "icons/copy.svg"
            },
            ButtonSize::Compact.icon_size().px(&theme),
            if copied {
                StatusTone::Success.color(&theme)
            } else {
                theme.text_muted
            },
        ))
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_target.clone()));
            copy_state
                .borrow_mut()
                .insert((message_ix, file_ix), Instant::now());
            // The row's own handler navigates; a copy is not a navigation.
            cx.stop_propagation();
            cx.refresh_windows();
        });
        let open = review_changes.clone().map(|review| (review, path.clone()));
        let mut row = Role::Aside
            .of(&theme)
            .apply(
                div()
                    .id(ElementId::NamedInteger("changed-file-row".into(), row_key))
                    // The app addresses the row by this selector (tests and
                    // nothing else).
                    .debug_selector(move || format!("changed-file-row-{message_ix}-{file_ix}"))
                    .group("changed-file-row")
                    .h(DynamicSpacing::Base32.px(&theme))
                    .px(DynamicSpacing::Base12.px(&theme))
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .when(open.is_some(), |row| {
                        row.cursor_pointer()
                            .hover(|style| style.bg(theme.surface_hover))
                    }),
            )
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
                    .text_color(theme.text_secondary)
                    .child(label),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(StatusTone::Success.color(&theme))
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(StatusTone::Danger.color(&theme))
                    .child(format!("-{removed}")),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base04.px(&theme))
                    // The row's actions reveal on hover, the same idiom as
                    // Review's own file rows: the copy control then sits next
                    // to a chevron that always marks the row as a control.
                    .child(
                        div()
                            .opacity(0.)
                            .group_hover("changed-file-row", |style| style.opacity(1.))
                            .child(copy),
                    )
                    .child(glyph(
                        "icons/chevron-right.svg",
                        IconSize::XSmall.px(&theme),
                        theme.text_muted,
                    )),
            );
        if let Some((review, path)) = open {
            row = row.on_click(move |_, window, cx| review(Some(path.clone()), window, cx));
        }
        rows = rows.child(row);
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
        .debug_selector(move || format!("review-changes-{message_ix}"))
        .border_1()
        .border_color(theme.border)
        .raised(theme.surface_elevated, &theme)
        .cursor_pointer()
        .font_weight(weight::strong())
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
        .on_click(move |_, window, cx| review(None, window, cx))
    });

    let mut header = div()
        .min_h(conversation::changed_files_header_height(&theme))
        .px(DynamicSpacing::Base12.px(&theme))
        .py(DynamicSpacing::Base12.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base12.px(&theme))
        .child(
            div()
                .size(conversation::file_badge_size(&theme))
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
                    Role::BodyStrong
                        .of(&theme)
                        .apply(div().truncate().text_color(theme.text_primary))
                        .child(title),
                )
                .child(
                    Role::Aside
                        .of(&theme)
                        .apply(
                            div()
                                .mt(DynamicSpacing::Base02.px(&theme))
                                .flex()
                                .gap(DynamicSpacing::Base06.px(&theme)),
                        )
                        .child(
                            div()
                                .text_color(StatusTone::Success.color(&theme))
                                .child(format!("+{additions}")),
                        )
                        .child(
                            div()
                                .text_color(StatusTone::Danger.color(&theme))
                                .child(format!("-{deletions}")),
                        ),
                ),
        );
    if let Some(review) = review {
        header = header.child(review);
    }

    let mut card = div()
        .w_full()
        .min_w_0()
        .rounded(conversation::card_radius(&theme))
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
        let toggle = Role::Label
            .of(&theme)
            .apply(
                div()
                    .id(ElementId::NamedInteger(
                        "changed-files-toggle".into(),
                        message_ix as u64,
                    ))
                    .h(DynamicSpacing::Base32.px(&theme))
                    .px(DynamicSpacing::Base12.px(&theme))
                    .border_t_1()
                    .border_color(conversation::hairline(&theme))
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base06.px(&theme))
                    .cursor_pointer()
                    .text_color(theme.text_secondary)
                    .hover(|style| style.bg(theme.surface_hover).text_color(theme.text_primary)),
            )
            .child(label);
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
