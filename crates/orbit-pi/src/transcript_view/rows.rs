//! The virtualized row pass: `render_transcript`'s dispatch, the user and
//! assistant rows, the summary/notice cards, and the step predicates that
//! decide what a row folds.

use std::{rc::Rc, time::{Duration, Instant}};
use gpui::{
    AnyElement,
    ElementId,
    HitboxBehavior,
    Hsla,
    ImageSource,
    ObjectFit,
    StyledText,
    canvas,
    div,
    img,
    list,
    prelude::*,
    px,
};
use crate::app::{OrbitApp, file_icon_tile, nerd_font_family};
use crate::message_scroller;
use crate::theme::{self, Theme, ThemeMode};
use crate::theme::tokens::{
    ButtonSize,
    DynamicSpacing,
    IconSize,
    Radius,
    conversation::{self, Role},
};
use crate::transcript::{ChatMessage, Step, SummaryRow};

use super::code::code_run;
use super::footer::{
    footer_time_stamp,
    format_time,
    live_generation_clock,
    render_changed_files,
    render_message_footer,
    render_stopped_marker,
    render_turn_fold,
    render_working_indicator,
    streaming_tps,
    summary_time_label,
    working_activity_label,
};
use super::helpers::{glyph, snippet, toggle_index};
use super::nav::{NAVIGATION_RAIL_MIN_MAIN_WIDTH, render_navigation_rail};
use super::prose::{Headings, TableBreakout, render_prose, table_breakout_for, ui_font};
use super::selection::{
    MessageText,
    SelectableText,
    TRANSCRIPT_MENU_IDS,
    TextScope,
    TextScopeGuard,
    highlight_runs,
    register_text_selection,
    selection_color,
    text_scope,
    text_selection_menu,
};
use super::state::{CONTENT_MAX_WIDTH, COPY_FEEDBACK, RowPaint, TranscriptView};
use super::thinking::{render_thinking_body, step_thinking_duration, thinking_is_live};
use super::tool_card::render_activity_group;

/// Attachment tiles and file chips stay compact. The typed prompt itself
/// spans the reading column (see `render_user_bubble`).
pub(crate) const USER_BUBBLE_MAX_WIDTH: f32 = 540.0;

/// The last message's own footer is suppressed when the tail summary owns
/// the run footer (copy + time + usage), so those details render exactly once
/// — on the last element, after the changed-files card.
pub(crate) fn suppress_message_footer(has_summary: bool, ix: usize, row_count: usize) -> bool {
    has_summary && ix + 1 == row_count
}

pub(crate) fn render_transcript(view: TranscriptView, cx: &gpui::App) -> impl IntoElement + use<> {
    let theme = *theme::get(cx);
    let messages = view.messages.clone();
    let text_selection = view.text_selection.clone();
    text_selection.borrow_mut().begin_frame();
    // Clones the list closure cannot move: the panel's mouse handlers and
    // right-click menu need them after the list (and its rows) have captured
    // the originals.
    let events_selection = text_selection.clone();
    // The protocol takes a lookup, not the message list: `Copy Message` reads
    // the live turn text through this closure, like the dock reads its own
    // inspect window.
    let events_message_text: MessageText = {
        let messages = messages.clone();
        Rc::new(move |ix| {
            messages
                .borrow()
                .get(ix)
                .map(ChatMessage::text)
                .unwrap_or_default()
        })
    };
    let menu_selection = text_selection.clone();
    let streaming = view.streaming.clone();
    let stream_started = view.stream_started.clone();
    let awaiting_reply = view.awaiting_reply.clone();
    let turn_started = view.turn_started.clone();
    let expanded_turns = view.expanded_turns.clone();
    let expanded_files = view.expanded_files.clone();
    let expanded_activities = view.expanded_activities.clone();
    // Copy: the mode is a three-way enum, so every row carries its own copy
    // instead of sharing a cell.
    let agent_calls = view.agent_calls;
    let expand_thinking = view.expand_thinking;
    let expanded_tools = view.expanded_tools.clone();
    let copied = view.copied.clone();
    let copied_sections = view.copied_sections.clone();
    let copied_paths = view.copied_paths.clone();
    let expanded_sections = view.expanded_sections.clone();
    let expanded_blocks = view.expanded_blocks.clone();
    let thinking_scrolls = view.thinking_scrolls.clone();
    let collapsed_thoughts = view.collapsed_thoughts.clone();
    let thinking_detached = view.thinking_detached.clone();
    let hovered_turn = view.hovered_turn.clone();
    let hovered_usage = view.hovered_usage.clone();
    let rail_hint_dismissed = view.rail_hint_dismissed.clone();
    let rail_hint_shown_at = view.rail_hint_shown_at.clone();
    let workspace = view.workspace.clone();
    let rail_scroll = view.rail_scroll.clone();
    let rail_autoscroll = view.rail_autoscroll.clone();
    let scroller = view.scroller.clone();
    let summary_files = view.summary_files.clone();
    let summary_finished_at = view.summary_finished_at;
    let summary_usage = view.summary_usage.clone();
    let review_changes = view.review_changes.clone();
    let image_opener = view.image_opener.clone();
    let fork_session = view.fork_session.clone();
    let search_hits = view.search_hits.clone();
    let search_active = view.search_active.clone();

    // `user_turns` is cached in `Transcript` (rebuilt only when the message
    // list changes); only `active_turn` depends on the live scroll position
    // and is recomputed per frame.
    let user_turns = view.user_turns.clone();
    let open_turn_start = view.open_turn_start;
    let active_turn = {
        let messages = messages.borrow();
        // While the reader sits at the live edge the indicator tracks the
        // streaming/latest turn; once they scroll away it follows the
        // viewport instead (fixes the tick staying pinned to the newest
        // turn while reading earlier ones).
        let viewport_hint = if scroller.is_following_tail() {
            None
        } else {
            Some(scroller.first_visible_index())
        };
        active_user_index(&messages, streaming.get(), viewport_hint)
    };
    let show_rail = user_turns.len() >= 2
        && view.main_width >= px(NAVIGATION_RAIL_MIN_MAIN_WIDTH)
        && scroller.is_scrollable();
    let table_breakout = table_breakout_for(view.main_width, &theme);
    // The one-time rail hint shows while the rail is up, until the reader
    // uses it (tick click or turn jump) or its TTL lapses. While it shows,
    // it takes the preview card's slot so the two never stack.
    let rail_hint_active = show_rail && !rail_hint_dismissed.get();
    if rail_hint_active && rail_hint_shown_at.get().is_none() {
        rail_hint_shown_at.set(Some(Instant::now()));
    }

    // The rail's hover card is the only consumer of the preview text, and it
    // shows one turn at a time. Snapshot just the turn under the cursor: doing
    // this for every turn materialized the whole conversation on every repaint
    // and made long sessions crawl while a run streamed.
    let hover_info: Option<(String, String)> = if show_rail {
        hovered_turn.get().and_then(|ix| {
            let messages = messages.borrow();
            // The hovered index is persistent panel state and can outlive a
            // transcript swap (session switch), so never index unguarded.
            let prompt = snippet(&messages.get(ix)?.text(), 100);
            let response = messages
                .get(ix + 1..)
                .unwrap_or(&[])
                .iter()
                .take_while(|message| !message.user)
                .find(|message| !message.text().trim().is_empty())
                .map(|message| snippet(&message.text(), 240))
                .unwrap_or_default();
            Some((prompt, response))
        })
    } else {
        None
    };

    // Devicons resolve once per frame: every file row in the list shares the
    // same Nerd Fonts family (or falls back to extension badges).
    let nerd = nerd_font_family(cx);
    // Frame constants for the fold rule. A run writes into one row at a time,
    // so these two scans decide the whole frame rather than one row at a time
    // (a long transcript paid for them on every rendered row).
    let row_count = messages.borrow().len();
    let run_in_flight = awaiting_reply.get()
        || streaming.get().is_some()
        || turn_started.get().is_some();
    let last_user = if run_in_flight && open_turn_start.is_none() {
        messages.borrow().iter().rposition(|message| message.user)
    } else {
        None
    };
    let last_assistant = messages
        .borrow()
        .iter()
        .rposition(|message| message.is_assistant());
    let fold_start = open_turn_start.or(last_user);
    let list_el = list(view.scroller.list_state(), move |ix, _window, cx| {
        let _row = super::perf::Span::row();
        let live = streaming.get() == Some(ix);
        // The card can appear while a turn is still streaming. Its Copy
        // footer belongs to a settled answer, so a live turn keeps the
        // message row's own footer.
        let card_owns_footer =
            summary_files.is_some() && streaming.get().is_none() && !awaiting_reply.get();
        // The rate's clock: prefer the turn's request start (`turn_start`),
        // the same basis as pi's `durationMs`; fall back to the stream start
        // when an older pi build never emitted one.
        let rate_clock = turn_started
            .get()
            .or_else(|| stream_started.get())
            .map(|started| started.elapsed());
        // A steer splits one turn across rows. Only the turn's last assistant
        // row is still being written, so every row before it is finished and
        // folds — keyed to the turn clock, not to `streaming`, which clears
        // between two provider messages and would flash the row back open.
        let settled = assistant_row_is_settled(ix, live, fold_start)
            || (!live && open_turn_start.is_some() && last_assistant != Some(ix));
        // The run keeps writing its last row between two provider messages,
        // where `streaming` is already `None`: `live` lags, the clock does
        // not. Everything that must stay steady across that gap keys off this
        // rather than `live` — the fold, the turn clock the fold line shows,
        // the reasoning card's state and the prose's collapsed/unterminated
        // handling — so the row does not flicker once per provider request.
        let writing = live || (!settled && open_turn_start.is_some());
        // The "Working for…" clock measures the whole turn, so it must not
        // share the rate's clock: `turn_start` re-arms on every provider
        // request inside an agentic turn (once per tool-call step), which
        // restarted the timer mid-run (#59). `stream_started` is armed once
        // per turn and matches the settled `worked_for` duration.
        let live_elapsed = if writing {
            stream_started.get().map(|started| started.elapsed())
        } else {
            None
        };
        // Tokens/sec for the streaming row: the provider's cumulative
        // output (or a chars/4 estimate) over the turn's request clock.
        let live_tps = if live {
            messages.borrow().get(ix).and_then(|message| {
                streaming_tps(message, live_generation_clock(message, rate_clock))
            })
        } else {
            None
        };
        let fold_open = expanded_turns.borrow().contains(&ix);
        let copied_now = copied
            .borrow()
            .get(&ix)
            .is_some_and(|at| at.elapsed() < COPY_FEEDBACK);
        // The list's tail slot (ix == row_count) is the end-of-task
        // changed-files summary — pinned after the last message, in the
        // same centered column as every other row.
        if ix >= row_count {
            let theme = *theme::get(cx);
            // The prompt is out; the answer has not started. Show the same live
            // row the streaming turn will wear, so pressing Enter is answered by
            // the transcript itself and not only by the composer's Stop button.
            if awaiting_reply.get() && streaming.get().is_none() {
                let elapsed = stream_started
                    .get()
                    .map(|started| started.elapsed())
                    .unwrap_or_default();
                return div()
                    .id(ElementId::NamedInteger("transcript-row".into(), ix as u64))
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(DynamicSpacing::Base20.px(&theme))
                    .pb(DynamicSpacing::Base12.px(&theme))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(CONTENT_MAX_WIDTH))
                            .min_w_0()
                            .child(render_working_indicator(elapsed, None, None, theme)),
                    )
                    .into_any_element();
            }
            let Some(files) = summary_files.as_ref() else {
                return div().into_any_element();
            };
            let card = render_changed_files(
                files,
                theme,
                nerd.as_ref(),
                ix,
                workspace.as_deref(),
                expanded_files.borrow().contains(&ix),
                expanded_files.clone(),
                copied_paths.clone(),
                scroller.clone(),
                review_changes.clone(),
            );
            // One run footer, after the changed-files card (turn order:
            // answer → files card → Copy): the copy affordance copies the
            // answer, with the settled time and the run's usage. The last
            // message's own footer is suppressed (see `suppress_footer`) so
            // these details are not shown twice.
            let last_ix = row_count.saturating_sub(1);
            let copy_text = messages
                .borrow()
                .get(last_ix)
                .filter(|message| message.is_assistant())
                .map(|message| message.text())
                .unwrap_or_default();
            let copied_last = copied
                .borrow()
                .get(&last_ix)
                .is_some_and(|at| at.elapsed() < COPY_FEEDBACK);
            let stamp = summary_finished_at
                .map(|millis| footer_time_stamp(summary_time_label(millis), theme));
            let summary_generation = messages
                .borrow()
                .get(last_ix)
                .and_then(|message| message.generation_time());
            let footer = div()
                .mt(DynamicSpacing::Base12.px(&theme))
                .px(DynamicSpacing::Base04.px(&theme))
                .child(render_message_footer(
                    copy_text,
                    last_ix,
                    stamp,
                    summary_usage.clone(),
                    summary_generation,
                    copied_last,
                    false,
                    theme,
                    copied.clone(),
                    hovered_usage.clone(),
                    fork_session.clone(),
                ));
            return div()
                .id(ElementId::NamedInteger("transcript-row".into(), ix as u64))
                .w_full()
                .flex()
                .justify_center()
                .px(DynamicSpacing::Base20.px(&theme))
                .pb(DynamicSpacing::Base24.px(&theme))
                .child(
                    div()
                        .w_full()
                        .max_w(px(CONTENT_MAX_WIDTH))
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(card)
                        .when(card_owns_footer, |column| column.child(footer)),
                )
                .into_any_element();
        }
        render_row(
            RowPaint {
                messages: messages.clone(),
                text_selection: text_selection.clone(),
                ix,
                row_count,
                theme: *theme::get(cx),
                nerd: nerd.clone(),
                agent_calls,
                expand_thinking,
                live,
                writing,
                settled,
                live_elapsed,
                live_tps,
                fold_open,
                copied: copied_now,
                suppress_footer: suppress_message_footer(card_owns_footer, ix, row_count),
                expanded_turns: expanded_turns.clone(),
                expanded_activities: expanded_activities.clone(),
                copied_at: copied.clone(),
                scroller: scroller.clone(),
                expanded_tools: expanded_tools.clone(),
                copied_sections: copied_sections.clone(),
                expanded_sections: expanded_sections.clone(),
                expanded_blocks: expanded_blocks.clone(),
                thinking_scrolls: thinking_scrolls.clone(),
                collapsed_thoughts: collapsed_thoughts.clone(),
                thinking_detached: thinking_detached.clone(),
                hovered_usage: hovered_usage.clone(),
                image_opener: image_opener.clone(),
                fork_session: fork_session.clone(),
                search_hit: search_hits
                    .as_ref()
                    .is_some_and(|hits| hits.borrow().contains(&ix)),
                search_active: search_active
                    .as_ref()
                    .is_some_and(|active| active.get() == Some(ix)),
                table_breakout,
                parse_generation: view.parse_generation,
            },
            cx,
        )
        .into_any_element()
    })
    .w_full()
    .h_full();

    // Same height chain as the sessions sidebar: this panel is a `flex_1` +
    // `min_h_0` child of a column, so `h_full` on the list is a definite
    // height. Jump-to-latest and the bottom fade live on the scroller wrap.
    let scroller = message_scroller::render_scroller(
        view.scroller.clone(), theme, super::perf::measure_list(list_el),
    );
    // Selection handlers ride a transparent canvas over the panel: its paint
    // callback registers global mouse listeners, so a drag that leaves the
    // panel keeps extending (clamped to the nearest text block) instead of
    // freezing at the edge.
    let events = {
        let state = events_selection;
        let message_text = events_message_text;
        canvas(
            // One hitbox for the whole panel: `is_hovered` respects occluding
            // overlays (the find bar, popovers), so presses there never start
            // a selection behind them.
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                register_text_selection(state, message_text, bounds, hitbox, window);
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    };
    let mut panel = div()
        .id(ElementId::Name("transcript-panel".into()))
        .w_full()
        .min_w_0()
        .h_full()
        .min_h_0()
        .relative()
        .child(scroller)
        .child(events)
        .when(show_rail, |shell| {
            shell.child(render_navigation_rail(
                hover_info,
                user_turns.as_slice(),
                active_turn,
                hovered_turn.clone(),
                view.scroller.clone(),
                view.viewport_height,
                rail_scroll,
                rail_autoscroll,
                theme,
                rail_hint_active,
                rail_hint_dismissed,
                rail_hint_shown_at,
            ))
        })
        // After the selection canvas, so a press on the thumb does not start
        // a selection. The text menu below still paints over it.
        .child(message_scroller::render_scrollbar(
            view.scroller.clone(),
            theme,
        ));
    let menu = menu_selection.borrow().menu.clone();
    if let Some(menu) = menu {
        panel = panel.child(text_selection_menu(
            &menu,
            menu_selection,
            theme,
            TRANSCRIPT_MENU_IDS,
        ));
    }
    panel
}

pub(crate) fn render_row(paint: RowPaint, cx: &gpui::App) -> AnyElement {
    let messages = paint.messages.borrow();
    let Some(message) = messages.get(paint.ix) else {
        return div().into_any_element();
    };
    // Every text block built below registers with the row's selection scope
    // (thread-local, mirroring the block-parse memo), so the low-level text
    // builders stay unaware of the transcript panel's selection state.
    let _scope = TextScopeGuard::enter(TextScope {
        state: paint.text_selection.clone(),
        message_ix: paint.ix,
    });
    let followup = starts_followup_turn(&messages, paint.ix);
    let first = paint.ix == 0;
    let last = paint.ix + 1 == paint.row_count;

    let inner = if let Some(summary) = message.summary.as_ref() {
        match summary.notice.as_deref() {
            Some(label) => render_notice_card(summary, label, &paint),
            None => render_summary_card(summary, &paint),
        }
    } else if message.user {
        render_user_bubble(message, &paint, cx).into_any_element()
    } else {
        render_assistant(message, &paint).into_any_element()
    };

    div()
        .id(ElementId::NamedInteger(
            "transcript-row".into(),
            paint.ix as u64,
        ))
        .debug_selector({
            let ix = paint.ix;
            move || format!("transcript-row-{ix}")
        })
        .w_full()
        .flex()
        .justify_center()
        .px(DynamicSpacing::Base20.px(&paint.theme))
        .py(DynamicSpacing::Base08.px(&paint.theme))
        .when(first, |row| row.pt(DynamicSpacing::Base24.px(&paint.theme)))
        .when(followup, |row| {
            row.pt(DynamicSpacing::Base32.px(&paint.theme))
        })
        .when(last, |row| row.pb(DynamicSpacing::Base24.px(&paint.theme)))
        // In-transcript find: matched rows get a quiet wash; the selected
        // hit is stronger. Painted on the full-width row so it reads as a
        // band, like a browser's find.
        .when(paint.search_hit, |row| {
            row.bg(paint.theme.overlay.opacity(0.5))
        })
        .when(paint.search_active, |row| {
            row.bg(paint.theme.accent.opacity(0.14))
        })
        .child(
            div()
                .debug_selector({
                    let ix = paint.ix;
                    move || format!("transcript-column-{ix}")
                })
                // Resolve the normal measure before any wide table is
                // measured; percentage widths can otherwise collapse during
                // GPUI's intrinsic sizing pass on a narrow pane.
                .w(paint.table_breakout.column_width)
                .flex_none()
                .min_w_0()
                .child(inner),
        )
        .into_any_element()
}

/// A context-boundary card: pi compacted the conversation, or summarized an
/// abandoned branch on `/tree` navigation. Collapsed by default (a summary
/// can be long); clicking the header toggles the markdown body — the same
/// per-row disclosure set the turn fold uses.
pub(crate) fn render_summary_card(row: &SummaryRow, paint: &RowPaint) -> AnyElement {
    let theme = paint.theme;
    let ix = paint.ix;
    let expanded = paint.fold_open;
    let (icon, label) = if row.branch {
        ("icons/branch.svg", tr!("transcript.branch_summary"))
    } else {
        ("icons/archive.svg", tr!("transcript.compaction"))
    };
    let detail = row
        .tokens_before
        .map(|tokens| {
            tr!(
                "transcript.compacted_from",
                tokens = crate::context_meter::format_tokens(tokens)
            )
        })
        .unwrap_or_default();
    let has_detail = !detail.is_empty();

    let header = div()
        .id(ElementId::NamedInteger("summary-head".into(), ix as u64))
        .h(DynamicSpacing::Base32.px(&theme))
        .px(DynamicSpacing::Base08.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        // Square hover fill over a rounded card otherwise; see the tool card.
        .rounded_t(conversation::card_radius(&theme))
        .when(!expanded, |header| {
            header.rounded_b(conversation::card_radius(&theme))
        })
        .cursor_pointer()
        .hover(|style| style.bg(theme.overlay_strong))
        .on_click({
            let expanded_turns = paint.expanded_turns.clone();
            let scroller = paint.scroller.clone();
            move |_, _, cx| {
                toggle_index(&expanded_turns, ix);
                scroller.remeasure_toggle(ix);
                cx.refresh_windows();
            }
        })
        .child(activity_badge(icon, theme.accent_text, theme))
        .child(
            Role::BodyStrong
                .of(&theme)
                .apply(div().flex_none().text_color(theme.text_primary))
                .child(label),
        )
        .when(has_detail, |header| {
            header.child(
                Role::Aside
                    .of(&theme)
                    .apply(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(theme.text_muted),
                    )
                    .child(detail),
            )
        })
        .when(!has_detail, |header| header.child(div().flex_1()))
        .child(glyph(
            if expanded {
                "icons/chevron-down.svg"
            } else {
                "icons/chevron-right.svg"
            },
            IconSize::XSmall.px(&theme),
            theme.text_muted,
        ));

    let mut card = div()
        .id(ElementId::NamedInteger("summary-card".into(), ix as u64))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(conversation::card_radius(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.overlay)
        .child(header);
    if expanded {
        card = card.child(summary_card_body(&row.summary, paint));
    }
    card.into_any_element()
}

/// The markdown body shared by the boundary and notice cards: a bordered
/// block that clips overflow and sits inset from the reading column.
pub(crate) fn summary_card_body(markdown: &str, paint: &RowPaint) -> impl IntoElement {
    let theme = paint.theme;
    div()
        .w_full()
        .min_w_0()
        .border_t_1()
        .border_color(conversation::hairline(&theme))
        .px(DynamicSpacing::Base12.px(&theme))
        .py(DynamicSpacing::Base08.px(&theme))
        .child(render_prose(
            markdown,
            paint.ix,
            4096,
            theme,
            theme.output_prose,
            paint.copied_sections.clone(),
            paint.expanded_blocks.clone(),
            true,
            true,
            Headings::Capped,
            paint.scroller.clone(),
            // Fit the table to the card interior so a wide table scrolls
            // inside the card instead of breaking out into the pane and
            // getting clipped.
            Some({
                let pad = f32::from(DynamicSpacing::Base12.px(&theme));
                let inner = (paint.table_breakout.column_width - px(pad * 2. + 2.)).max(px(0.));
                TableBreakout {
                    column_width: inner,
                }
            }),
            paint.parse_generation,
        ))
}

/// Longest notice (lines, characters) shown without a disclosure. Anything
/// longer collapses to a one-line preview and expands on click.
pub(crate) const NOTICE_INLINE_LINES: usize = 3;
pub(crate) const NOTICE_INLINE_CHARS: usize = 240;

/// An extension notice: a displayable `custom` message (the plan summary a
/// plugin injects at the start of a task) or a live `notify`. A short text
/// shows in full; a long one collapses behind the same per-row disclosure the
/// boundary cards use.
pub(crate) fn render_notice_card(row: &SummaryRow, label: &str, paint: &RowPaint) -> AnyElement {
    let theme = paint.theme;
    let ix = paint.ix;
    let label = if label.is_empty() {
        tr!("transcript.extension_notice")
    } else {
        label.to_string()
    };
    let text = row.summary.as_str();
    let collapsible =
        text.lines().count() > NOTICE_INLINE_LINES || text.chars().count() > NOTICE_INLINE_CHARS;
    let expanded = !collapsible || paint.fold_open;
    let preview = text.lines().next().unwrap_or_default().to_string();

    let header = div()
        .id(ElementId::NamedInteger("notice-head".into(), ix as u64))
        .h(DynamicSpacing::Base32.px(&theme))
        .px(DynamicSpacing::Base08.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .rounded_t(conversation::card_radius(&theme))
        .when(!expanded, |header| {
            header.rounded_b(conversation::card_radius(&theme))
        })
        .when(collapsible, |header| {
            header
                .cursor_pointer()
                .hover(|style| style.bg(theme.overlay_strong))
                .on_click({
                    let expanded_turns = paint.expanded_turns.clone();
                    let scroller = paint.scroller.clone();
                    move |_, _, cx| {
                        toggle_index(&expanded_turns, ix);
                        scroller.remeasure_toggle(ix);
                        cx.refresh_windows();
                    }
                })
        })
        .child(activity_badge("icons/info.svg", theme.accent_text, theme))
        .child(
            Role::BodyStrong
                .of(&theme)
                .apply(div().flex_none().text_color(theme.text_primary))
                .child(label),
        )
        .when(!expanded, |header| {
            header.child(
                Role::Aside
                    .of(&theme)
                    .apply(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(theme.text_muted),
                    )
                    .child(preview),
            )
        })
        .when(expanded, |header| header.child(div().flex_1()))
        .when(collapsible, |header| {
            header.child(glyph(
                if expanded {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                },
                IconSize::XSmall.px(&theme),
                theme.text_muted,
            ))
        });

    let mut card = div()
        .id(ElementId::NamedInteger("notice-card".into(), ix as u64))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(conversation::card_radius(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.overlay)
        .child(header);
    if expanded {
        card = card.child(summary_card_body(text, paint));
    }
    card.into_any_element()
}

/// User row: the typed prompt is a raised bar whose outer edges match the
/// reading column. The quiet footer stays end-aligned under it. Attached
/// images render as a tile grid above the text.
pub(crate) fn render_user_bubble(message: &ChatMessage, paint: &RowPaint, cx: &gpui::App) -> impl IntoElement {
    let theme = paint.theme;
    let ix = paint.ix;
    let text = message.text();
    // A prompt that carried files ends with the mention block the composer
    // folded in. Render that block as file rows — the same tile the composer
    // tray uses — while the typed prose stays prose. The split is read back
    // from the text itself, so a session reloaded from pi shows exactly what
    // the live send showed.
    let (body, attached) = match OrbitApp::split_attached_files(&text) {
        Some((body, paths)) => (body, paths),
        None => (text.as_str(), Vec::new()),
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .items_end()
        .gap(DynamicSpacing::Base04.px(&theme))
        // Attachment tiles (images queued with the prompt). Cover-cropped
        // squares; wrap when a message carries several.
        .when(!message.images.is_empty(), |column| {
            column.child(
                div()
                    .max_w(px(USER_BUBBLE_MAX_WIDTH))
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(DynamicSpacing::Base06.px(&theme))
                    .children(message.images.iter().enumerate().map(|(image_ix, image)| {
                        let image = image.clone();
                        let opener = paint.image_opener.clone();
                        div()
                            .id(ElementId::NamedInteger(
                                "user-image".into(),
                                (ix as u64) << 20 | image_ix as u64,
                            ))
                            .size(conversation::attachment_tile_size(&theme))
                            .rounded(conversation::card_radius(&theme))
                            .border_1()
                            .border_color(theme.border)
                            .overflow_hidden()
                            .bg(theme.surface_elevated)
                            .when(opener.is_some(), |tile| {
                                tile.cursor_pointer()
                                    .hover(|s| s.border_color(theme.border_strong))
                            })
                            .child(
                                img(ImageSource::Image(image.clone()))
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            )
                            .on_click(move |_, window, cx| {
                                if let Some(opener) = &opener {
                                    opener(image.clone(), window, cx);
                                }
                            })
                    })),
            )
        })
        .when(!body.trim().is_empty(), |column| {
            column.child(
                Role::Prose
                    .of(&theme)
                    .apply(
                        div()
                            .w_full()
                            .min_w_0()
                            .rounded(conversation::card_radius(&theme))
                            .bg(theme.output_user_bg)
                            .text_color(theme.output_user_fg)
                            .px(DynamicSpacing::Base12.px(&theme))
                            .py(DynamicSpacing::Base08.px(&theme))
                            .whitespace_normal(),
                    )
                    .child(render_prose(
                        body,
                        ix,
                        0,
                        theme,
                        theme.output_user_fg,
                        paint.copied_sections.clone(),
                        paint.expanded_blocks.clone(),
                        true,
                        true,
                        Headings::Capped,
                        paint.scroller.clone(),
                        None,
                        paint.parse_generation,
                    )),
            )
        })
        // The files the prompt referenced, in the order they were folded.
        .when(!attached.is_empty(), |column| {
            column.child(
                div()
                    .max_w(px(USER_BUBBLE_MAX_WIDTH))
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(DynamicSpacing::Base06.px(&theme))
                    .children(
                        attached
                            .iter()
                            .enumerate()
                            .map(|(file_ix, path)| user_file_chip(cx, path, ix, file_ix, theme)),
                    ),
            )
        })
        .child(render_message_footer(
            text,
            ix,
            message
                .finished_at
                .and_then(format_time)
                .map(|time| footer_time_stamp(time, theme)),
            message.usage(),
            message.generation_time(),
            paint.copied,
            true,
            theme,
            paint.copied_at.clone(),
            paint.hovered_usage.clone(),
            None,
        ))
}

/// One attached file under a sent user message: the same 20px file-type tile
/// the composer tray uses, beside the path the agent was given. The path is
/// real selectable text, not decoration — what a reader copies out of the chip
/// is what pi received.
pub(crate) fn user_file_chip(
    cx: &gpui::App,
    path: &str,
    ix: usize,
    file_ix: usize,
    theme: Theme,
) -> AnyElement {
    let key = ElementId::NamedInteger("user-file".into(), (ix as u64) << 16 | file_ix as u64);
    let scope = text_scope();
    let range = scope
        .as_ref()
        .and_then(|scope| scope.state.borrow().range_for(&key, path));
    let runs = highlight_runs(
        vec![code_run(path.len(), theme.text_secondary, &ui_font())],
        range,
        selection_color(theme),
    );
    // The chip anatomy is the conversation's: full radius, `px(sm) py(xxs)`,
    // an extra-small label. `Role::Chip`'s 16px line box is what keeps the
    // glyphs sitting level with the 20px tile instead of low in a taller
    // inherited line. It keeps its hairline edge because it stands alone on
    // the bubble rather than inside a bordered row.
    conversation::chip(&theme, None)
        .debug_selector(move || format!("user-file-{ix}-{file_ix}"))
        .gap(DynamicSpacing::Base06.px(&theme))
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .debug_selector(move || format!("user-file-tile-{ix}-{file_ix}"))
                .flex_none()
                .child(file_icon_tile(
                    cx,
                    path,
                    conversation::file_chip_tile_size(&theme),
                    theme,
                )),
        )
        // A deep path is clipped, never allowed to push the bubble past its
        // reading column; the full text still rides the selection and copy.
        .child(
            div()
                .debug_selector(move || format!("user-file-text-{ix}-{file_ix}"))
                .min_w_0()
                .max_w(conversation::file_chip_text_width(&theme))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(SelectableText::new(
                    key,
                    StyledText::new(path.to_string()).with_runs(runs),
                    path.to_string().into(),
                    Vec::new(),
                    scope,
                )),
        )
        .into_any_element()
}

pub(crate) fn render_assistant(message: &ChatMessage, paint: &RowPaint) -> impl IntoElement {
    let theme = paint.theme;
    let ix = paint.ix;
    let mut content = div()
        // Resolve the reading width at the shared ancestor, not on individual
        // prose blocks: GPUI must measure Thinking cards at their actual width
        // rather than reserve their height cap during intrinsic layout.
        .w(paint.table_breakout.column_width)
        .max_w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .items_start()
        .gap(DynamicSpacing::Base08.px(&theme));

    // A row folds everything it did into one line: every tool group and every
    // step's reasoning, in step order, behind `Worked for 5m 19s` (or
    // `Thought for 12s` when the turn only reasoned). Prose stays outside in
    // its own order.
    //
    // The row still running folds the same way, one step behind: the work of
    // the step the run has moved past goes behind the line at once, so a long
    // turn never stacks finished thoughts and tool groups above the answer it
    // is writing. Only the step being written stays in the timeline.
    let folded_upto = if paint.writing {
        message.steps.len().saturating_sub(1)
    } else if paint.settled {
        // A row the run has moved off — a finished turn, or the row a steer
        // left behind while the next one writes — has nothing left to show.
        message.steps.len()
    } else {
        0
    };
    // What the closed line really hides, group by group: a thought below the
    // fold, or a tool group that ends at or before it. A group straddling the
    // fold stays on screen, so it cannot be what the line is standing for —
    // otherwise the line hides nothing and clicking it drops tail-follow for
    // no visible change.
    let hidden = hidden_work(&message.steps, folded_upto);
    let worked = hidden.tools;
    // Folded and closed: the row's work is behind the line above. Opening the
    // fold puts every thought and tool group back in step order.
    let work_hidden = hidden.any && !paint.fold_open;
    // A step is behind the line when it is folded and the run has finished
    // writing it. A tool group is hidden once the whole group is past that
    // point, so the group holding the live step stays.
    let step_hidden = |step_ix: usize| work_hidden && step_ix < folded_upto;
    let group_hidden = |group_end: usize| work_hidden && group_end <= folded_upto;
    if hidden.any {
        content = content.child(render_turn_fold(
            ix,
            paint.fold_open,
            // Live rows count up like the footer's own clock.
            paint.live_elapsed.or(message.elapsed),
            worked,
            theme,
            paint.expanded_turns.clone(),
            paint.scroller.clone(),
        ));
    }
    let mut covered_until = 0usize;

    for (step_ix, step) in message.steps.iter().enumerate() {
        // Folded, a step's reasoning goes behind the one line above; the
        // prose below still paints.
        if !step.thinking.is_empty() && !step_hidden(step_ix) {
            let duration = step_thinking_duration(&message.steps, step_ix);
            let thinking_live =
                thinking_is_live(paint.writing, step_ix + 1 == message.steps.len(), step);
            content = content.child(render_thinking_body(
                &step.thinking,
                thinking_live,
                thinking_live,
                duration,
                theme,
                (ix, step_ix),
                paint.scroller.clone(),
                paint.thinking_scrolls.clone(),
                paint.collapsed_thoughts.clone(),
                paint.thinking_detached.clone(),
                paint.expand_thinking,
            ));
        }

        if !step.tools.is_empty() && step_ix >= covered_until {
            let group_end = tool_group_end(&message.steps, step_ix);
            // `covered_until` advances even for a hidden group, so the rest
            // of this group's steps do not draw a second card.
            covered_until = group_end;
            // Only the group is hidden. A step can carry prose and a tool
            // call together, and that sentence belongs to the answer.
            if !group_hidden(group_end) {
                let group_live = activity_group_is_live(paint.live, group_end, &message.steps);
                let open = paint
                    .expanded_activities
                    .borrow()
                    .get(&(ix, step_ix))
                    .copied()
                    .unwrap_or_else(|| paint.agent_calls.open_by_default(group_live));
                content = content.child(render_activity_group(
                    ix,
                    step_ix..group_end,
                    &message.steps,
                    open,
                    group_live,
                    theme,
                    paint.nerd.as_ref(),
                    paint.agent_calls,
                    paint.expanded_activities.clone(),
                    paint.expanded_tools.clone(),
                    paint.copied_sections.clone(),
                    paint.expanded_sections.clone(),
                    paint.scroller.clone(),
                ));
            }
        }

        if !step.text.is_empty() {
            // Live rows never collapse code blocks — a growing block's tail
            // edge must stay visible while it streams.
            let prose = step.text.as_str();
            content = content.child(
                div()
                    .debug_selector(move || format!("assistant-step-{ix}-{step_ix}"))
                    .w_full()
                    .min_w_0()
                    .pt(DynamicSpacing::Base04.px(&theme))
                    .child(render_prose(
                        prose,
                        ix,
                        (step_ix as u64 + 1) * 4096,
                        theme,
                        theme.output_prose,
                        paint.copied_sections.clone(),
                        paint.expanded_blocks.clone(),
                        !paint.writing,
                        !paint.writing,
                        Headings::Capped,
                        paint.scroller.clone(),
                        Some(paint.table_breakout),
                        paint.parse_generation,
                    )),
            );
        }
    }

    // Changed files render ONLY in the end-of-task summary card pinned
    // after the last row (once the run settles) — not per message.

    // A cancelled turn keeps its partial content and says so, quietly —
    // "Stopped", never an error card (the user asked for the stop).
    if message.aborted && !paint.live {
        content = content.child(render_stopped_marker(theme));
    }

    if paint.live {
        let activity = message.steps.last().and_then(working_activity_label);
        content = content.child(render_working_indicator(
            paint.live_elapsed.unwrap_or(Duration::ZERO),
            activity,
            paint.live_tps,
            theme,
        ));
    }

    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .items_start()
        .child(content);

    if !paint.writing && !paint.suppress_footer && !message.text().is_empty() {
        row = row.child(render_message_footer(
            message.text(),
            ix,
            message
                .finished_at
                .and_then(format_time)
                .map(|time| footer_time_stamp(time, theme)),
            message.usage(),
            message.generation_time(),
            paint.copied,
            false,
            theme,
            paint.copied_at.clone(),
            paint.hovered_usage.clone(),
            paint.fork_session.clone(),
        ));
    }

    row
}

/// End of a tool group that starts at `start`. Following steps join only
/// while they are tool-only: a thought or answer text starts a new segment.
pub(crate) fn tool_group_end(steps: &[Step], start: usize) -> usize {
    let mut end = start + 1;
    while end < steps.len()
        && steps[end].thinking.is_empty()
        && steps[end].text.trim().is_empty()
        && !steps[end].tools.is_empty()
    {
        end += 1;
    }
    end
}

/// Whether the turn that produced this row has ended: the row is not
/// streaming, and the open turn's clock (if any) starts after it. `None`
/// means the clock is closed — a finished turn, or a reloaded session.
///
/// A steer splits one turn across rows without reopening the clock, so the
/// caller folds the rows before the turn's last assistant row on top of this
/// (`render_assistant`).
pub(crate) fn assistant_row_is_settled(ix: usize, live: bool, open_turn_start: Option<usize>) -> bool {
    !live && !open_turn_start.is_some_and(|start| ix >= start)
}

/// What a fold line standing at `folded_upto` actually takes off the screen:
/// a thought on any step below it, and a tool group that ends at or before
/// it. A group straddling the fold keeps its card, so it does not count.
/// `tools` is what makes the line read "Worked" instead of "Thought".
pub(crate) struct HiddenWork {
    pub(crate) any: bool,
    pub(crate) tools: bool,
}

pub(crate) fn hidden_work(steps: &[Step], folded_upto: usize) -> HiddenWork {
    let mut hidden = HiddenWork {
        any: false,
        tools: false,
    };
    let mut probe = 0usize;
    for (step_ix, step) in steps.iter().enumerate() {
        if step_ix >= folded_upto {
            break;
        }
        if !step.thinking.is_empty() {
            hidden.any = true;
        }
        if !step.tools.is_empty() && step_ix >= probe {
            let group_end = tool_group_end(steps, step_ix);
            probe = group_end;
            if group_end <= folded_upto {
                hidden.any = true;
                hidden.tools = true;
            }
        }
    }
    hidden
}

/// Whether an activity group is the one still streaming: the row must be
/// live, the group must include the turn's newest step, and that step must
/// not have moved on to answer text. Older groups settle as soon as a newer
/// step starts, instead of waiting for the whole turn to end.
pub(crate) fn activity_group_is_live(row_live: bool, group_end: usize, all_steps: &[Step]) -> bool {
    row_live
        && group_end == all_steps.len()
        && all_steps
            .last()
            .is_some_and(|step| step.text.trim().is_empty())
}

/// A glyph in its category badge: a 22px rounded square washed at a low
/// alpha of the tone, the glyph at full strength. The wash lifts the icon out
/// of the prose column so a card reads as a control at a glance, in every
/// palette. `tone` is the card's own accent — a summary or notice card's
/// identity hue.
pub(crate) fn activity_badge(icon: &'static str, tone: Hsla, theme: Theme) -> impl IntoElement {
    let wash = match theme.mode {
        ThemeMode::Dark => 0.16,
        ThemeMode::Light => 0.12,
    };
    div()
        .flex_none()
        .size(ButtonSize::Default.height(&theme))
        .rounded(Radius::Medium.px(&theme))
        .bg(tone.opacity(wash))
        .flex()
        .items_center()
        .justify_center()
        .child(glyph(icon, IconSize::Small.px(&theme), tone))
}

pub(crate) fn active_user_index(
    messages: &[ChatMessage],
    streaming: Option<usize>,
    viewport_hint: Option<usize>,
) -> Option<usize> {
    if messages.is_empty() {
        return None;
    }
    // The reader scrolled away from the live edge: the active tick is the
    // turn the viewport is reading — the newest user turn at or above the
    // first visible row — not the latest turn in the transcript. This holds
    // while a run streams too: scrolling up to read history must move the
    // rail, and clicking a tick must be able to leave the streaming turn.
    if let Some(first_visible) = viewport_hint {
        let clamped = first_visible.min(messages.len() - 1);
        if let Some(ix) = messages[..clamped + 1]
            .iter()
            .enumerate()
            .rev()
            .find(|(_, message)| message.user)
            .map(|(ix, _)| ix)
        {
            return Some(ix);
        }
    }
    let end = streaming
        .unwrap_or(messages.len() - 1)
        .min(messages.len() - 1);
    messages[..end + 1]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, message)| message.user)
        .map(|(ix, _)| ix)
}

pub(crate) fn starts_followup_turn(messages: &[ChatMessage], ix: usize) -> bool {
    ix > 0 && messages[ix].user && !messages[ix - 1].user
}
