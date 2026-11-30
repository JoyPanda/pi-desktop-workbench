//! Tool activity: the activity group, the tool cards with their detail
//! sections, the inline edit diff, and the ask card.

use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::Path,
    rc::Rc,
    time::Instant,
};
use serde_json::Value;
use gpui::{
    AnyElement,
    ClipboardItem,
    ElementId,
    FontWeight,
    Hsla,
    SharedString,
    StyledText,
    div,
    prelude::*,
};
use gpui_ai::{stream::{ProgressState, Progressive}, tool_call::ToolInvocation};
use gpui_ai::tool_call as gpui_ai_tool;
use gpui_component::IconNamed;
use crate::agent_call_display::AgentCallDisplay;
use crate::app::{TipExt, button_frame, file_badge, file_glyph, icon_button_frame};
use crate::highlight::{self, Token};
use crate::message_scroller::MessageScrollerState;
use crate::theme::{self, Theme, ThemeMode};
use crate::theme::tokens::{
    BORDER_WIDTH,
    ButtonSize,
    DynamicSpacing,
    IconSize,
    Radius,
    conversation::{self, Role, StatusTone},
};
use crate::transcript::{Step, ToolCall, ToolFacts};

use super::code::{code_run, syntax_line, syntax_runs, syntax_styled};
use super::footer::{
    activity_preview,
    display_url,
    file_preview_path,
    render_line_delta,
    tool_command,
    tool_url,
};
use super::helpers::{cap_chars, glyph};
use super::prose::ui_font;
use super::selection::{SelectableText, highlight_runs, selection_color, text_scope};
use super::state::{
    COPY_FEEDBACK,
    CopiedSections,
    ExpandedActivities,
    ExpandedSections,
    ExpandedTools,
};

/// Detail JSON/outputs are truncated to keep one virtualized row bounded.
pub(crate) const DETAIL_TEXT_CAP: usize = 4000;
/// Tool *output* gets a much larger budget than arguments — logs are the
/// point of the Output section. The collapsed preview keeps the row small;
/// expanding paints up to [`OUTPUT_EXPANDED_PAINT_LINES`] lines.
pub(crate) const OUTPUT_TEXT_CAP: usize = 100_000;
/// A detail section taller than this collapses to a preview…
pub(crate) const OUTPUT_COLLAPSE_LINES: usize = 16;
/// …showing this many lines collapsed.
pub(crate) const OUTPUT_PREVIEW_LINES: usize = 12;
/// Even expanded, one virtualized row paints at most this many output lines
/// (the copy button always carries the full captured text).
pub(crate) const OUTPUT_EXPANDED_PAINT_LINES: usize = 400;
/// Inline edit diff — an edit/write tool's `oldText`/`newText` shown as a
/// compact diff. Text rides [`Role::Mono`]; the row is one code line.
///
/// Copy feedback for an inline edit diff; section `3` never collides with
/// Arguments (`0`) / Output (`1`) / code block (`2`).
pub(crate) const EDIT_DIFF_COPY_SECTION: u8 = 3;
/// A diff taller than this collapses to a preview so one virtualized row
/// stays bounded; expanding paints at most [`EDIT_DIFF_PAINT_LINES`].
pub(crate) const EDIT_DIFF_COLLAPSE_LINES: usize = 40;
pub(crate) const EDIT_DIFF_PREVIEW_LINES: usize = 24;
pub(crate) const EDIT_DIFF_PAINT_LINES: usize = 400;

/// The group's activity summary: counts every tool kind across its steps —
/// "Ran 7 commands", "Ran 1 file read", "Ran 2 commands · 3 file reads".
/// Thoughts render as their own cards, so they are not counted here.
pub(crate) fn activity_title(steps: &[Step], live: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    let (mut commands, mut reads, mut edits, mut other) = (0usize, 0usize, 0usize, 0usize);
    for step in steps {
        for tool in &step.tools {
            match tool.name.as_str() {
                "bash" | "shell" | "terminal" | "exec" | "run" => commands += 1,
                "read" | "view" | "grep" | "find" | "glob" | "search" | "list" | "ls" | "tree" => {
                    reads += 1
                }
                "edit" | "write" => edits += 1,
                _ => other += 1,
            }
        }
    }
    let unit = |count: usize, one: &str, other: &str| {
        if count == 1 {
            tr!(one, count = count)
        } else {
            tr!(other, count = count)
        }
    };
    if commands > 0 {
        parts.push(unit(
            commands,
            "transcript_view.ran_command_one",
            "transcript_view.ran_command_other",
        ));
    }
    if reads > 0 {
        parts.push(unit(
            reads,
            "transcript_view.ran_file_read_one",
            "transcript_view.ran_file_read_other",
        ));
    }
    if edits > 0 {
        parts.push(unit(
            edits,
            "transcript_view.ran_file_edit_one",
            "transcript_view.ran_file_edit_other",
        ));
    }
    if other > 0 {
        parts.push(unit(
            other,
            "transcript_view.ran_tool_one",
            "transcript_view.ran_tool_other",
        ));
    }
    if parts.is_empty() {
        return if live {
            tr!("transcript.working")
        } else {
            tr!("transcript.worked")
        };
    }
    parts.join(" · ")
}

/// A run of tool calls between thoughts: a collapsed summary line ("Ran 2
/// commands · 3 file reads") that expands into the tool cards in `range`.
/// Keyed `(message_ix, start step)`. Thoughts are not members of the group.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_activity_group(
    ix: usize,
    range: std::ops::Range<usize>,
    all_steps: &[Step],
    open: bool,
    live: bool,
    theme: Theme,
    nerd: Option<&SharedString>,
    agent_calls: AgentCallDisplay,
    expanded_activities: ExpandedActivities,
    expanded_tools: ExpandedTools,
    copied_sections: CopiedSections,
    expanded_sections: ExpandedSections,
    scroller: MessageScrollerState,
) -> impl IntoElement {
    let steps = &all_steps[range.clone()];
    let title = activity_title(steps, live);
    let tool_base = all_steps[..range.start]
        .iter()
        .map(|step| step.tools.len())
        .sum::<usize>();
    // The tool that may still be running is the turn's newest call — not
    // merely this group's newest (a live turn can carry several groups).
    let last_tool = all_steps
        .iter()
        .map(|step| step.tools.len())
        .sum::<usize>()
        .saturating_sub(1);
    let key = (ix, range.start);
    let count = steps.iter().map(|step| step.tools.len()).sum::<usize>();
    // gpui-ai's `ToolGroup` folds the run: its header carries the chevron, the
    // app's counted title and the call count, and it emits the toggle the app
    // maps back onto `ExpandedActivities`. Its children are arbitrary elements,
    // so the cards below stay app-rendered — which is what lets the group's
    // body be adopted while every card's body keeps the app's selection.
    let mut group = gpui_ai_tool::ToolGroup::new(SharedString::from(format!(
        "activity-{ix}-{}",
        key.1
    )))
    .title(title)
    .count(count)
    .active(live)
    // The app owns the state; the component only proposes the next value.
    .open(open)
    .on_event({
        let expanded_activities = expanded_activities.clone();
        let scroller = scroller.clone();
        move |event: &gpui_ai_tool::ToolGroupEvent, _window, cx| {
            // `Toggled` is the group's only interaction: an expansion-state
            // request the app performs.
            let gpui_ai_tool::ToolGroupEvent::Toggled { open, .. } = event;
            expanded_activities.borrow_mut().insert(key, *open);
            scroller.remeasure_toggle(ix);
            cx.refresh_windows();
        }
    })
    // Let the summary hug its content so it reads as a control instead of a
    // full-width band across the answer column; the cards below keep their
    // own full width.
    .items_start();

    if open {
        let mut body = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base08.px(&theme));
        let mut tool_base = tool_base;
        for step in steps {
            body = body.children(step.tools.iter().enumerate().map(|(tool_ix, tool)| {
                let flat = tool_base + tool_ix;
                // Only the turn's newest call can still be running; every
                // earlier call is done and shows its check even while a
                // later step streams.
                let pulse = live && flat == last_tool;
                // An explicit open wins; otherwise the reader's preference
                // decides (a tool card has no run state of its own, so
                // `follow_run` means closed — the pre-#80 behavior).
                let explicit_open = expanded_tools.borrow().contains(&(ix, flat));
                let tool_open = explicit_open || agent_calls.open_by_default(false);
                render_activity_card(
                    tool,
                    pulse,
                    theme,
                    nerd,
                    (ix, flat),
                    tool_open,
                    expanded_tools.clone(),
                    copied_sections.clone(),
                    expanded_sections.clone(),
                    scroller.clone(),
                )
            }));
            tool_base += step.tools.len();
        }
        group = group.child(body);
    }
    // The app addresses the row by this selector (tests and nothing else).
    div()
        .debug_selector(move || format!("activity-group-{ix}-{}", key.1))
        .w_full()
        .min_w_0()
        .child(group)
}

/// The `ask_user_question` card: a compact question record for the transcript.
/// While the tool waits the options read as a plain numbered list; once it
/// answers, the chosen option is marked (or the typed custom answer shown).
/// The live, answerable version is the inline panel above the composer.
pub(crate) fn render_ask_card(tool: &ToolCall, theme: Theme, key: (usize, usize)) -> AnyElement {
    use crate::ask;

    let questions = ask::questions_from_args(tool.args.as_ref());
    let answered = ask::answer_envelope(tool.output.as_ref());
    let declined = ask::is_declined(tool.output.as_ref());
    let waiting = tool.output.is_none() && !tool.failed;

    let mut card = div()
        .id(ElementId::NamedInteger(
            "ask-card".into(),
            (key.0 as u64) << 16 | key.1 as u64,
        ))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(conversation::card_radius(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.overlay)
        .flex()
        .flex_col();

    // ── header ──
    let mut header = div()
        .h(DynamicSpacing::Base32.px(&theme))
        .px(DynamicSpacing::Base08.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .child(glyph(
            "icons/task.svg",
            IconSize::Small.px(&theme),
            theme.text_muted,
        ))
        .child(
            Role::BodyStrong.of(&theme)
                .apply(div().flex_none().text_color(theme.accent_text))
                .child(tr!("transcript_view.question")),
        );
    if questions.len() > 1 {
        header = header.child(
            Role::Aside
                .of(&theme)
                .apply(div().flex_none().text_color(theme.text_muted))
                .child(tr!("transcript.asked", count = questions.len())),
        );
    }
    if declined {
        header = header.child(
            Role::Aside
                .of(&theme)
                .apply(div().flex_1().flex().justify_end().text_color(theme.text_muted))
                .child(tr!("transcript_view.no_answer")),
        );
    } else if tool.failed {
        header = header.child(div().flex_1().flex().justify_end().child(glyph(
            "icons/stop.svg",
            IconSize::XSmall.px(&theme),
            StatusTone::Danger.color(&theme),
        )));
    }
    card = card.child(header);

    // ── body: one block per question ──
    let mut body = div()
        .px(DynamicSpacing::Base12.px(&theme))
        .pb(DynamicSpacing::Base12.px(&theme))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base12.px(&theme));
    for question in &questions {
        let mut block = div()
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base04.px(&theme));
        let mut head = div()
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base06.px(&theme));
        if !question.header.trim().is_empty() {
            // The question's own tag: a neutral chip, so a header reads as a
            // tag instead of a second line of text.
            head = head.child(
                conversation::chip(&theme, None).child(SharedString::from(question.header.clone())),
            );
        }
        head = head.child(
            Role::BodyStrong
                .of(&theme)
                .apply(div().min_w_0().flex_1().whitespace_normal().text_color(theme.text_primary))
                .child(SharedString::from(question.question.clone())),
        );
        block = block.child(head);

        // The answer, when the tool completed with one. A selection is marked
        // in the list below; a typed custom answer gets its own row.
        let answer =
            answered.and_then(|envelope| ask::envelope_answer(envelope, &question.question));
        let custom = answer.filter(|answer| !ask::answer_is_option_selection(question, answer));

        let mut list = div().flex().flex_col().gap(DynamicSpacing::Base01.px(&theme));
        for (ix, option) in question.options.iter().enumerate() {
            let chosen =
                answer.is_some_and(|answer| ask::answer_includes_label(answer, &option.label));
            let mut row = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base08.px(&theme))
                .px(DynamicSpacing::Base08.px(&theme))
                .py(DynamicSpacing::Base04.px(&theme))
                .rounded(Radius::Medium.px(&theme))
                .when(chosen, |row| row.bg(theme.surface_selected));
            // A plain number keeps the list readable at a glance.
            row = row.child(
                Role::Aside
                    .of(&theme)
                    .apply(div().flex_none().text_color(if chosen {
                        theme.accent_text
                    } else {
                        theme.text_muted
                    }))
                    .child(format!("{}.", ix + 1)),
            );
            row = row.child(
                Role::Aside
                    .of(&theme)
                    .apply(div().min_w_0().flex_1().whitespace_normal().text_color(if chosen {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    }))
                    .child(SharedString::from(option.label.clone())),
            );
            if chosen {
                row = row.child(glyph(
                    "icons/check.svg",
                    IconSize::XSmall.px(&theme),
                    theme.accent_text,
                ));
            }
            list = list.child(row);
        }
        if let Some(answer) = custom {
            list = list.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .px(DynamicSpacing::Base08.px(&theme))
                    .py(DynamicSpacing::Base04.px(&theme))
                    .rounded(Radius::Medium.px(&theme))
                    .bg(theme.accent.opacity(0.10))
                    .child(
                        Role::Aside
                            .of(&theme)
                            .apply(div().flex_none().text_color(theme.accent_text))
                            .child("A."),
                    )
                    .child(
                        Role::Aside
                            .of(&theme)
                            .apply(div().min_w_0().flex_1().whitespace_normal().text_color(theme.text_primary))
                            .child(SharedString::from(answer.to_string())),
                    ),
            );
        }
        block = block.child(list);

        if waiting {
            block = block.child(
                Role::Aside
                    .of(&theme)
                    .apply(
                        div()
                            .px(DynamicSpacing::Base08.px(&theme))
                            .text_color(theme.text_muted),
                    )
                    .child(tr!("transcript_view.waiting_for_an_answer")),
            );
        }
        body = body.child(block);
    }
    card = card.child(body);
    card.into_any_element()
}

/// One tool glyph from this app's own asset tree, addressed by path.
///
/// gpui-ai's `ToolCall` takes its icon as an `IconNamed`, and `IconNamed` is
/// implemented for the bundled icon enum, not for a path. This is the
/// adapter for the other side of the asset multiplexer: the path resolves
/// through the window's `AssetSource`, so a tool glyph is our artwork when
/// both trees carry the same name.
pub(crate) struct ToolGlyph(&'static str);

impl IconNamed for ToolGlyph {
    fn path(self) -> SharedString {
        SharedString::from(self.0)
    }
}

/// The lifecycle gpui-ai's card vocabulary needs for one call: a failure
/// wins, then a call that is still running, then settled work.
pub(crate) fn tool_card_state(tool: &ToolCall, pulse: bool) -> ProgressState {
    if tool.failed {
        ProgressState::Failed(error_snippet(tool).into())
    } else if pulse {
        ProgressState::Running
    } else {
        ProgressState::Complete
    }
}

/// The header's identity slot, rendered by gpui-ai's `ToolCall`: the shared
/// status glyph for the call's lifecycle (spinner, check, cross, in one
/// fixed slot), the tool's own icon, the verb, and the status badge.
///
/// It is a snapshot, not a card: the component's disclosure stays shut
/// (`open(false)`) and it gets no event handler, because the body it would
/// open is app-rendered. Everything else in the row — the preview column, the
/// truncation and line-count chips, the copy-diff control, the chevron — is
/// app chrome the component has no slot for, and the shell keeps the card's
/// own click. Wrapping the identity this way is what plan D7 asks for: the
/// component's vocabulary is adopted, the app's behaviors interleave rather
/// than being forked into it.
pub(crate) fn tool_card_identity(
    tool: &ToolCall,
    action: &str,
    pulse: bool,
    key: (usize, usize),
    id_prefix: &str,
) -> impl IntoElement {
    let invocation = ToolInvocation::new(
        SharedString::from(format!("{id_prefix}-{}-{}", key.0, key.1)),
        SharedString::from(action.to_string()),
    )
    .icon(ToolGlyph(activity_icon(&tool.name)));
    let call = match tool_card_state(tool, pulse) {
        ProgressState::Failed(reason) => Progressive::failed(invocation, reason),
        ProgressState::Running => Progressive::running(invocation),
        // A settled call is complete; the app has no `Pending` tool, so that
        // arm folds into the settled one rather than inventing a third state.
        ProgressState::Complete | ProgressState::Pending => Progressive::complete(invocation),
    };
    gpui_ai_tool::ToolCall::new(&call)
        .open(false)
        // A snapshot, not a card: intrinsic width, because every slot to its
        // right is app-owned and must keep its place...
        .flex_none()
        .w_auto()
        // ...and no surface of its own. These are style refinements, which the
        // component applies last, so clearing the background and border leaves
        // no second card drawn around three glyphs.
        .bg(gpui::transparent_black())
        .border_color(gpui::transparent_black())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_activity_card(
    tool: &ToolCall,
    pulse: bool,
    theme: Theme,
    nerd: Option<&SharedString>,
    key: (usize, usize),
    tool_open: bool,
    expanded_tools: ExpandedTools,
    copied_sections: CopiedSections,
    expanded_sections: ExpandedSections,
    scroller: MessageScrollerState,
) -> AnyElement {
    // A structured questionnaire gets its own card — the raw arguments JSON
    // and the generic "Command/Arguments" detail would bury the question.
    if crate::ask::is_ask_tool(&tool.name)
        && !crate::ask::questions_from_args(tool.args.as_ref()).is_empty()
    {
        return render_ask_card(tool, theme, key);
    }
    let mcp = mcp_tool_parts(&tool.name);
    let action = match mcp {
        Some((server, _)) => tr!("mcp.card_action", server = server),
        None => activity_action_label(&tool.name),
    };
    let detail = match mcp {
        Some((_, tool_name)) => tool_name.to_string(),
        None => activity_preview(tool),
    };
    let is_command = tool_command(tool).is_some();
    let has_diff = tool.added > 0 || tool.removed > 0;
    let added = tool.added;
    let removed = tool.removed;
    // Expandable activity rows: full arguments and, when captured
    // live, the tool result.
    let has_detail =
        tool.args.as_ref().is_some_and(|args| !args.is_null()) || tool.output.is_some();
    // An edit/write tool carries its own change; the header copy button and
    // the expanded body both read from it.
    let diff = edit_diff(tool);
    // File-content tools get their file's devicon in the header; the
    // devicons palette follows the theme.
    let file_path = file_preview_path(tool);
    let dark = theme.mode == ThemeMode::Dark;

    // gpui 0.2.2's `overflow_hidden` clips a rectangle, not the border radius
    // (`Style::overflow_mask` builds the `ContentMask` from `bounds` alone), so
    // a child background reaching the card's edge paints square corners over
    // the rounded border. The first and last children carry the card's own
    // radius instead.
    let detail_shown = tool_open && has_detail;
    let header_is_only_child = !detail_shown && !tool.failed;
    let mut card = div()
        .id(ElementId::NamedInteger(
            "activity-card".into(),
            (key.0 as u64) << 16 | key.1 as u64,
        ))
        .debug_selector(move || format!("tool-card-{}-{}", key.0, key.1))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(conversation::card_radius(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.overlay)
        .child(
            Role::Body.of(&theme).apply(
                div()
                    .min_h(DynamicSpacing::Base32.px(&theme))
                    // The identity slot brings gpui-component's header padding
                    // (`md`), which is the same inset the detail sections below
                    // use; the row adds only its trailing inset.
                    .pr(DynamicSpacing::Base08.px(&theme))
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .rounded_t(conversation::card_radius(&theme))
                    .when(header_is_only_child, |row| {
                        row.rounded_b(conversation::card_radius(&theme))
                    })
                    .when(has_detail, |row| row.cursor_pointer())
                    .hover(|style| style.bg(theme.overlay_strong)),
            )
            .child(tool_card_identity(tool, &action, pulse, key, "tool"))
                .when(!detail.is_empty(), |row| {
                    if is_command {
                        // Terminal preview: a muted prompt sigil then the
                        // command in the code face, syntax-colored exactly
                        // like the expanded detail.
                        let tokens = highlight::tokenize_cached(highlight::Lang::Shell, &detail);
                        row.child(
                            Role::Aside.of(&theme).apply(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(DynamicSpacing::Base06.px(&theme))
                                    .font_family(theme::code_font_family()),
                            )
                            .child(div().flex_none().text_color(theme.text_muted).child("$"))
                            .child(
                                div().min_w_0().overflow_hidden().whitespace_nowrap().child(
                                    syntax_styled(
                                        &detail,
                                        tokens.first().map(Vec::as_slice),
                                        theme.text_secondary,
                                        theme,
                                    ),
                                ),
                            ),
                        )
                    } else if let Some(url) = tool_url(tool) {
                        // A fetch tool's preview is the URL itself: a link
                        // that opens the browser without toggling the card
                        // (the row's own click expands the detail).
                        row.child(
                            div()
                                .id(ElementId::NamedInteger(
                                    "tool-link".into(),
                                    (key.0 as u64) << 16 | key.1 as u64,
                                ))
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(DynamicSpacing::Base04.px(&theme))
                                .cursor_pointer()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(theme.accent_text)
                                        .underline()
                                        .child(display_url(&url).to_string()),
                                )
                                .child(glyph(
                                    "icons/arrow-up-right.svg",
                                    IconSize::XSmall.px(&theme),
                                    theme.accent_text,
                                ))
                                .on_click(move |_, _, cx| {
                                    cx.open_url(&url);
                                    cx.stop_propagation();
                                }),
                        )
                    } else {
                        let mut preview = div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(DynamicSpacing::Base06.px(&theme));
                        if let Some(path) = file_path {
                            preview = preview.child(file_glyph(
                                path,
                                dark,
                                nerd,
                                IconSize::Small.px(&theme),
                                file_badge(path, theme),
                            ));
                        }
                        row.child(
                            preview.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.text_secondary)
                                    .child(detail),
                            ),
                        )
                    }
                })
            .when_some(truncation_chip(&tool.facts, theme), |row, chip| {
                row.child(chip)
            })
            .when(has_diff, |row| {
                row.child(render_line_delta(added, removed, theme))
            })
            .when_some(diff.clone(), |row, rows| {
                let copied = copied_sections
                    .borrow()
                    .get(&(key.0, key.1, EDIT_DIFF_COPY_SECTION))
                    .is_some_and(|at| at.elapsed() < COPY_FEEDBACK);
                let patch = edit_patch_text(&rows);
                let copied_sections = copied_sections.clone();
                row.child(
                    icon_button_frame(
                        div().id(ElementId::NamedInteger(
                            "copy-edit-diff".into(),
                            (key.0 as u64) << 16 | key.1 as u64,
                        )),
                        &theme,
                        ButtonSize::Compact,
                    )
                    .tip(tr!("transcript.copy_diff"))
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
                        cx.write_to_clipboard(ClipboardItem::new_string(patch.clone()));
                        copied_sections
                            .borrow_mut()
                            .insert((key.0, key.1, EDIT_DIFF_COPY_SECTION), Instant::now());
                        cx.stop_propagation();
                        cx.refresh_windows();
                    }),
                )
            })
            .child(glyph(
                if has_detail && tool_open {
                    "icons/chevron-down.svg"
                } else if has_detail {
                    "icons/chevron-right.svg"
                } else {
                    // Placeholder keeps the row height stable either way.
                    "icons/chevron-right.svg"
                },
                IconSize::XSmall.px(&theme),
                if has_detail {
                    theme.text_muted
                } else {
                    theme.text_muted.opacity(0.)
                },
            )),
        );
    // A failed run carries its first error line right on the card — the
    // fact a user scanning the turn needs, without opening the detail.
    if tool.failed {
        card = card.child(render_tool_error_strip(tool, !detail_shown, theme));
    }
    card = card.when(has_detail, |row| {
        let scroller = scroller.clone();
        row.on_click(move |_, _, cx| {
            let mut open = expanded_tools.borrow_mut();
            if !open.remove(&key) {
                open.insert(key);
            }
            drop(open);
            scroller.remeasure_toggle(key.0);
            cx.refresh_windows();
        })
    });

    if tool_open && has_detail {
        card = card.child(render_tool_detail(
            tool,
            key,
            copied_sections,
            expanded_sections,
            scroller.clone(),
            theme,
        ));
    }
    card.into_any_element()
}

/// The header label for a capped result: "truncated" alone, or
/// "truncated · 1,172/1,303" when pi reported the line budget. `None` for an
/// uncapped tool.
pub(crate) fn truncation_label(facts: &ToolFacts) -> Option<String> {
    if !facts.truncated {
        return None;
    }
    Some(match (facts.output_lines, facts.total_lines) {
        (Some(shown), Some(total)) if total > shown => {
            format!("{} · {shown}/{total}", tr!("transcript.truncated"))
        }
        _ => tr!("transcript.truncated"),
    })
}

/// A compact header chip for a tool whose result pi capped. Warning-toned —
/// the agent saw only part of the data — so the reader learns it without
/// expanding the output.
pub(crate) fn truncation_chip(facts: &ToolFacts, theme: Theme) -> Option<AnyElement> {
    let label = truncation_label(facts)?;
    let warning = StatusTone::Warning.color(&theme);
    Some(
        conversation::chip(&theme, Some(warning))
            .child(glyph(
                "icons/tools/truncated.svg",
                IconSize::XSmall.px(&theme),
                warning,
            ))
            .child(label)
            .into_any_element(),
    )
}

/// First human-readable error line from a failed tool's captured output.
pub(crate) fn first_error_line(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| cap_chars(line, 200)),
        Value::Array(items) => items.iter().find_map(first_error_line),
        Value::Object(map) => map.values().find_map(first_error_line),
        _ => None,
    }
}

/// The fact a failed call shows on its card: the first readable error line
/// from its captured output, or the fallback that says nothing was captured.
/// Never invented — the card, its strip and its accessibility description all
/// read this one string.
pub(crate) fn error_snippet(tool: &ToolCall) -> String {
    tool.output
        .as_ref()
        .and_then(first_error_line)
        .unwrap_or_else(|| tr!("transcript.run_failed"))
}

/// One-line error strip on a failed tool card: red-washed, drawn stop
/// glyph, and the actual error text (never invented — the fallback says
/// when nothing was captured).
pub(crate) fn render_tool_error_strip(tool: &ToolCall, round_bottom: bool, theme: Theme) -> impl IntoElement {
    let snippet = error_snippet(tool);
    let danger = StatusTone::Danger.color(&theme);
    div()
        .w_full()
        .border_t_1()
        .border_color(conversation::hairline(&theme))
        .bg(danger.opacity(0.07))
        .when(round_bottom, |s| s.rounded_b(conversation::card_radius(&theme)))
        .px(DynamicSpacing::Base08.px(&theme))
        .py(DynamicSpacing::Base04.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base06.px(&theme))
        .flex_none()
        .child(glyph(
            "icons/stop.svg",
            IconSize::XSmall.px(&theme),
            danger,
        ))
        .child(
            Role::Aside
                .of(&theme)
                .apply(div().min_w_0().flex_1().truncate().text_color(danger))
                .child(snippet),
        )
}

/// The expandable detail card: a Command (terminal-highlighted shell), or
/// Arguments (JSON) when the tool is not a shell command, then the Output.
/// Each section carries its own copy button; tall sections collapse to a
/// preview so a long log never buries the answer that follows it.
/// The subagent dock's tool-call snapshot: text-level data only (plan §5).
/// The dock has no args JSON, no diff counts and no structured facts, so the
/// snapshot carries just the name and the error flag — every other field stays
/// at its empty default so the shared chrome never invents a detail.
pub(crate) fn dock_tool_snapshot(name: &str, is_error: bool) -> ToolCall {
    ToolCall {
        name: name.to_string(),
        summary: String::new(),
        path: None,
        added: 0,
        removed: 0,
        id: None,
        args: None,
        output: None,
        failed: is_error,
        facts: ToolFacts::default(),
    }
}

/// The subagent dock's tool-call card: the transcript's identity slot and
/// conversation chrome, sized for text-level data. The card is always open
/// (the dock keeps its own scroll state and has no fold cells, D4); the body
/// is the call text in the same inset panel the transcript's detail uses.
pub(crate) fn render_dock_tool_card(
    name: &str,
    text: &str,
    pending: bool,
    is_error: bool,
    key: (usize, usize),
    theme: Theme,
) -> AnyElement {
    let tool = dock_tool_snapshot(name, is_error);
    let action = activity_action_label(name);
    let has_body = !text.trim().is_empty();
    let color = if is_error {
        theme.error
    } else {
        theme.text_secondary
    };
    div()
        .id(ElementId::NamedInteger(
            "dock-tool-card".into(),
            (key.0 as u64) << 16 | key.1 as u64,
        ))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(conversation::card_radius(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.overlay)
        .child(
            Role::Body.of(&theme).apply(
                div()
                    .min_h(DynamicSpacing::Base32.px(&theme))
                    .pr(DynamicSpacing::Base08.px(&theme))
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .rounded_t(conversation::card_radius(&theme))
                    .when(!has_body, |row| {
                        row.rounded_b(conversation::card_radius(&theme))
                    }),
            )
            .child(tool_card_identity(&tool, &action, pending, key, "dock-tool")),
        )
        .when(has_body, |card| {
            card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(conversation::inset_padding(&theme))
                    .pb(conversation::inset_padding(&theme))
                    .border_t_1()
                    .border_color(conversation::hairline(&theme))
                    .child(conversation::inset(&theme).child(
                        Role::Output.of(&theme).apply(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(color)
                                .child(dock_card_text(
                                    ElementId::NamedInteger(
                                        "dock-tool-text".into(),
                                        (key.0 as u64) << 16 | key.1 as u64,
                                    ),
                                    text,
                                    color,
                                    theme,
                                )),
                        ),
                    )),
            )
        })
        .into_any_element()
}

/// The dock's tool-result block: the inset output panel without a card header
/// (the result follows its call as the next message; the dock's row sequence
/// and scroll math stay untouched). Error results read in the error ink.
pub(crate) fn render_dock_tool_output(
    text: &str,
    is_error: bool,
    key: (usize, usize),
    theme: Theme,
) -> AnyElement {
    let color = if is_error {
        theme.error
    } else {
        theme.text_secondary
    };
    conversation::inset(&theme)
        .border_1()
        .border_color(conversation::hairline(&theme))
        .child(
            Role::Output.of(&theme).apply(
                div()
                    .w_full()
                    .min_w_0()
                    .whitespace_normal()
                    .text_color(color)
                    .child(dock_card_text(
                        ElementId::NamedInteger(
                            "dock-tool-output".into(),
                            (key.0 as u64) << 16 | key.1 as u64,
                        ),
                        text,
                        color,
                        theme,
                    )),
            ),
        )
        .into_any_element()
}

/// A dock card's text: not markdown, but still what a reader copies. Inside a
/// selection scope it paints as one selectable block (keyed per message), so a
/// drag that starts in the markdown above runs through the card; with no scope
/// it stays the bare text leaf the card always painted.
fn dock_card_text(key: ElementId, text: &str, color: Hsla, theme: Theme) -> AnyElement {
    let Some(scope) = text_scope() else {
        return div().child(text.to_string()).into_any_element();
    };
    if text.is_empty() {
        return div().into_any_element();
    }
    let range = scope.state.borrow().range_for(&key, text);
    let runs = highlight_runs(
        vec![code_run(text.len(), color, &ui_font())],
        range,
        selection_color(theme),
    );
    SelectableText::new(
        key,
        StyledText::new(text.to_string()).with_runs(runs),
        text.to_string().into(),
        Vec::new(),
        Some(scope),
    )
    .into_any_element()
}

pub(crate) fn render_tool_detail(
    tool: &ToolCall,
    key: (usize, usize),
    copied_sections: CopiedSections,
    expanded_sections: ExpandedSections,
    scroller: MessageScrollerState,
    theme: Theme,
) -> impl IntoElement {
    // An edit/write tool shows its change as an inline diff — the arguments
    // JSON would just be the same text, unread. Everything else: a command
    // tool shows its shell command as terminal input, and the rest show the
    // JSON arguments. The result is JSON-highlighted when the tool returned
    // structured data, plain otherwise.
    let diff = edit_diff(tool);
    let first = match tool_command(tool) {
        Some(command) => Some((
            tr!("transcript.command"),
            command,
            Some(highlight::Lang::Shell),
            true,
        )),
        None if diff.is_some() => None,
        None => tool.args.as_ref().map(|args| {
            (
                tr!("transcript.arguments"),
                display_value_capped(args, DETAIL_TEXT_CAP),
                section_lang(Some(args)),
                false,
            )
        }),
    };
    let second = tool.output.as_ref().map(|output| {
        (
            tr!("transcript.output"),
            display_value_capped(output, OUTPUT_TEXT_CAP),
            section_lang(Some(output)),
            false,
        )
    });
    let sections: Vec<_> = [
        first.map(|(label, content, lang, prompt)| (0u8, label, content, lang, prompt)),
        second.map(|(label, content, lang, prompt)| (1u8, label, content, lang, prompt)),
    ]
    .into_iter()
    .flatten()
    .filter(|(_, _, content, _, _)| !content.trim().is_empty())
    .collect();
    let has_sections = !sections.is_empty();

    let mut container = div().w_full().min_w_0().flex().flex_col();
    if let Some(rows) = diff.as_ref() {
        container = container.child(
            div()
                .w_full()
                .min_w_0()
                .border_t_1()
                .border_color(conversation::hairline(&theme))
                // With no sections below it, the diff is the card's last
                // child and carries its bottom radius.
                .when(!has_sections, |d| {
                    d.rounded_b(conversation::card_radius(&theme))
                })
                .child(render_edit_diff(
                    rows,
                    key,
                    expanded_sections.clone(),
                    scroller.clone(),
                    theme,
                )),
        );
    }
    if has_sections {
        // One inset panel holds every section, divided by a hairline: a
        // command reads top-to-bottom — input, then output — the way a shell
        // transcript does, instead of two blocks whose only boundary is a
        // gap. It is the code plane (`conversation::inset`), the same
        // treatment a markdown code block's body takes, and it sits one card
        // padding in from the frame so the card reads as a card instead of a
        // full-bleed slab.
        let mut sections_panel = conversation::inset(&theme).flex().flex_col();
        for (section_ix, (section, label, content, lang, prompt)) in
            sections.into_iter().enumerate()
        {
            if section_ix > 0 {
                // One hairline between sections: a command reads input then
                // output, divided like a shell transcript rather than by a
                // gap.
                sections_panel = sections_panel.child(
                    div()
                        .w_full()
                        .h(BORDER_WIDTH)
                        .flex_none()
                        .bg(conversation::hairline(&theme)),
                );
            }
            sections_panel = sections_panel.child(render_detail_section(
                key,
                section,
                &label,
                content,
                lang,
                prompt,
                copied_sections.clone(),
                expanded_sections.clone(),
                scroller.clone(),
                theme,
            ));
        }
        container = container.child(
            div()
                .w_full()
                .min_w_0()
                .px(conversation::inset_padding(&theme))
                .pb(conversation::inset_padding(&theme))
                // Without a diff above it, this wrapper owns the rule that
                // separates the panel from the card header.
                .when(diff.is_none(), |s| {
                    s.border_t_1().border_color(conversation::hairline(&theme))
                })
                .child(sections_panel),
        );
    }
    container
}

/// A structured (non-string) value highlights as JSON; strings and scalars
/// stay plain so raw command output is not mislabeled as a document.
pub(crate) fn section_lang(value: Option<&Value>) -> Option<highlight::Lang> {
    match value {
        Some(Value::String(_)) | None => None,
        Some(_) => Some(highlight::Lang::Json),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_detail_section(
    key: (usize, usize),
    section: u8,
    label: &str,
    content: String,
    lang: Option<highlight::Lang>,
    prompt: bool,
    copied_sections: CopiedSections,
    expanded_sections: ExpandedSections,
    scroller: MessageScrollerState,
    theme: Theme,
) -> impl IntoElement {
    let copied = copied_sections
        .borrow()
        .get(&(key.0, key.1, section))
        .is_some_and(|at| at.elapsed() < COPY_FEEDBACK);
    let copy_content = content.clone();
    // Tall sections (a test run's log, a big edit's arguments) collapse to a
    // prefix preview; the toggle remeasures the row. Copy always carries the
    // full captured text, folded or not.
    let lines: Vec<&str> = content.split('\n').collect();
    let foldable = lines.len() > OUTPUT_COLLAPSE_LINES;
    let expanded = foldable
        && expanded_sections
            .borrow()
            .contains(&(key.0, key.1, section));
    let visible: &[&str] = if foldable && !expanded {
        &lines[..OUTPUT_PREVIEW_LINES]
    } else if lines.len() > OUTPUT_EXPANDED_PAINT_LINES {
        &lines[..OUTPUT_EXPANDED_PAINT_LINES]
    } else {
        &lines
    };
    let paint_clipped = expanded && lines.len() > OUTPUT_EXPANDED_PAINT_LINES;
    let card = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        // The label row: a quiet heading on the inset panel, with the copy
        // control pinned right so every section's action shares one axis.
        // The panel's own `p(md)` is the horizontal inset here.
        .child(
            div()
                .w_full()
                .min_w_0()
                .h(ButtonSize::Default.height(&theme))
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base08.px(&theme))
                .child(
                    Role::Label
                        .of(&theme)
                        .apply(div().flex_1().min_w_0().truncate().text_color(theme.text_muted))
                        .child(label.to_string()),
                )
                .child(
                    icon_button_frame(
                        div().id(ElementId::NamedInteger(
                            "copy-activity-section".into(),
                            ((key.0 as u64) << 16 | key.1 as u64) << 8 | section as u64,
                        )),
                        &theme,
                        ButtonSize::Default,
                    )
                    .tip(tr!("transcript.copy_section"))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.overlay_strong))
                    .child(glyph(
                        if copied {
                            "icons/check.svg"
                        } else {
                            "icons/copy.svg"
                        },
                        ButtonSize::Default.icon_size().px(&theme),
                        if copied {
                            StatusTone::Success.color(&theme)
                        } else {
                            theme.text_muted
                        },
                    ))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_content.clone()));
                        copied_sections
                            .borrow_mut()
                            .insert((key.0, key.1, section), Instant::now());
                        cx.refresh_windows();
                    }),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .pb(DynamicSpacing::Base04.px(&theme))
                .flex()
                .items_start()
                .gap(DynamicSpacing::Base08.px(&theme))
                .when(prompt, |row| {
                    row.child(
                        Role::Aside
                            .of(&theme)
                            .apply(
                                div()
                                    .flex_none()
                                    .font_family(theme::code_font_family())
                                    .text_color(theme.text_muted),
                            )
                            .child("$"),
                    )
                })
                .child(render_detail_body(
                    &content, visible, lang, key, section, theme,
                )),
        );
    if foldable {
        let total = lines.len();
        let toggle_label = if expanded {
            tr!("transcript.show_less")
        } else {
            // The key's placeholder is `%{count}` — binding `total` left the
            // literal `%{count}` printed in the fold label.
            tr!("transcript.show_all_lines", count = total)
        };
        card.child(
            button_frame(
                div().id(ElementId::NamedInteger(
                    "section-fold".into(),
                    ((key.0 as u64) << 16 | key.1 as u64) << 8 | section as u64,
                )),
                &theme,
                ButtonSize::Default,
            )
            // Full width with its label at the start, so the paint-cap note
            // can fill the rest of the row.
            .w_full()
            .justify_start()
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_muted)
            .hover(|style| style.text_color(theme.text_primary))
            .child(glyph(
                if expanded {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                },
                IconSize::XSmall.px(&theme),
                theme.text_muted,
            ))
            .child(toggle_label)
            .when(paint_clipped, |toggle| {
                toggle.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme.text_muted)
                        .child(tr!(
                            "transcript.showing_first_output",
                            count = OUTPUT_EXPANDED_PAINT_LINES
                        )),
                )
            })
            .on_click(move |_, _, cx| {
                let fold_key = (key.0, key.1, section);
                let mut open = expanded_sections.borrow_mut();
                if !open.remove(&fold_key) {
                    open.insert(fold_key);
                }
                drop(open);
                scroller.remeasure_toggle(key.0);
                cx.refresh_windows();
            }),
        )
    } else {
        card
    }
}

/// Highlighted, wrapping tool text: one line per row so a long command or
/// blob wraps inside the card rather than forcing it wide. `visible` is the
/// prefix slice actually painted (collapse preview / paint cap); token
/// ranges index lines absolutely, and a prefix slice keeps them aligned.
pub(crate) fn render_detail_body(
    content: &str,
    visible: &[&str],
    lang: Option<highlight::Lang>,
    key: (usize, usize),
    section: u8,
    theme: Theme,
) -> AnyElement {
    let tokens = lang.map(|lang| highlight::tokenize_cached(lang, content));
    Role::Output
        .of(&theme)
        .apply(
            div()
                .flex_1()
                .min_w_0()
                .font_family(theme::code_font_family())
                .text_color(theme.output_code_fg)
                .whitespace_normal()
                .flex()
                .flex_col(),
        )
        .children(visible.iter().enumerate().map(move |(line_ix, line)| {
            let line_id = ElementId::NamedInteger(
                "detail-line".into(),
                ((key.0 as u64) << 34)
                    | ((key.1 as u64) << 18)
                    | ((section as u64) << 12)
                    | line_ix as u64,
            );
            div().w_full().min_w_0().child(syntax_line(
                line,
                tokens
                    .as_deref()
                    .and_then(|lines| lines.get(line_ix))
                    .map(Vec::as_slice),
                line_id,
                theme.output_code_fg,
                theme,
            ))
        }))
        .into_any_element()
}

// ── inline edit diff ───────────────────────────────────────────────────────

/// Kind of one row in an inline edit diff. `Break` separates two edits that
/// arrived in the same tool call so their hunks don't run together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffRowKind {
    Context,
    Addition,
    Deletion,
    Break,
}

/// One painted row: the text plus the syntax tokens resolved for its line.
#[derive(Clone)]
pub(crate) struct DiffRow {
    pub(crate) kind: DiffRowKind,
    pub(crate) text: String,
    pub(crate) tokens: Option<Vec<Token>>,
}

pub(crate) type EditDiffCache = HashMap<u64, Rc<Vec<DiffRow>>>;

thread_local! {
    /// Bounded per-tool edit-diff memo. A card repaints every frame (and on
    /// every streaming tick); the line diff and token pass run only when the
    /// tool's text actually changes.
    static EDIT_DIFF_CACHE: RefCell<EditDiffCache> = RefCell::new(HashMap::new());
}

/// The inline diff for an `edit` / `write` tool, or `None` when its arguments
/// carry no text to diff. Content comes only from the tool itself.
pub(crate) fn edit_diff(tool: &ToolCall) -> Option<Rc<Vec<DiffRow>>> {
    let key = {
        let mut hasher = DefaultHasher::new();
        tool.name.hash(&mut hasher);
        tool.path.hash(&mut hasher);
        if let Some(args) = tool.args.as_ref() {
            if let Some(edits) = args.get("edits").and_then(Value::as_array) {
                for edit in edits {
                    edit.get("oldText")
                        .and_then(Value::as_str)
                        .hash(&mut hasher);
                    edit.get("newText")
                        .and_then(Value::as_str)
                        .hash(&mut hasher);
                }
            }
            if let Some(content) = args.get("content").and_then(Value::as_str) {
                content.hash(&mut hasher);
            }
        }
        hasher.finish()
    };
    EDIT_DIFF_CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(&key) {
            return Some(hit.clone());
        }
        let rows = Rc::new(build_edit_diff(tool)?);
        let mut cache = cache.borrow_mut();
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(key, rows.clone());
        Some(rows)
    })
}

pub(crate) fn build_edit_diff(tool: &ToolCall) -> Option<Vec<DiffRow>> {
    let lang = tool.path.as_deref().and_then(path_language);
    match tool.name.as_str() {
        "edit" => {
            let edits = tool.args.as_ref()?.get("edits")?.as_array()?;
            let mut rows: Vec<DiffRow> = Vec::new();
            for edit in edits {
                let (Some(old), Some(new)) = (
                    edit.get("oldText").and_then(Value::as_str),
                    edit.get("newText").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if !rows.is_empty() {
                    rows.push(DiffRow {
                        kind: DiffRowKind::Break,
                        text: String::new(),
                        tokens: None,
                    });
                }
                rows.extend(line_diff(old, new, lang));
            }
            (!rows.is_empty()).then_some(rows)
        }
        "write" => {
            let content = tool.args.as_ref()?.get("content")?.as_str()?;
            let lines = split_diff_lines(content);
            let tokens = lang.map(|lang| highlight::tokenize(lang, content));
            Some(
                lines
                    .iter()
                    .enumerate()
                    .map(|(ix, text)| DiffRow {
                        kind: DiffRowKind::Addition,
                        text: (*text).to_string(),
                        tokens: tokens.as_ref().and_then(|t| t.get(ix)).cloned(),
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

/// Language for a file path's extension, when the lexer knows it.
pub(crate) fn path_language(path: &str) -> Option<highlight::Lang> {
    let ext = Path::new(path).extension()?.to_str()?;
    highlight::lang_for_tag(ext)
}

/// Split a code block into lines, dropping a single trailing newline so a
/// file that ends `\n` doesn't paint a phantom empty row.
pub(crate) fn split_diff_lines(text: &str) -> Vec<&str> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    }
}

/// Longest-common-subsequence line diff: unchanged lines become context, the
/// rest are deletions (old only) and additions (new only). Oversized edits
/// fall back to a whole-block replacement so the paint stays bounded.
pub(crate) fn line_diff(old: &str, new: &str, lang: Option<highlight::Lang>) -> Vec<DiffRow> {
    let old_lines = split_diff_lines(old);
    let new_lines = split_diff_lines(new);
    let old_tokens = lang.map(|lang| highlight::tokenize(lang, old));
    let new_tokens = lang.map(|lang| highlight::tokenize(lang, new));
    let ops = crate::turn_review::diff_line_ops(&old_lines, &new_lines);
    ops.into_iter()
        .map(|(kind, old_ix, new_ix)| {
            let kind = match kind {
                crate::turn_review::DiffLineKind::Context => DiffRowKind::Context,
                crate::turn_review::DiffLineKind::Addition => DiffRowKind::Addition,
                crate::turn_review::DiffLineKind::Deletion => DiffRowKind::Deletion,
            };
            (kind, old_ix, new_ix)
        })
        .map(|(kind, old_ix, new_ix)| {
            let (text, tokens) = match kind {
                DiffRowKind::Deletion => (
                    old_ix.and_then(|ix| old_lines.get(ix)).copied(),
                    old_tokens
                        .as_ref()
                        .and_then(|t| old_ix.and_then(|ix| t.get(ix))),
                ),
                _ => (
                    new_ix.and_then(|ix| new_lines.get(ix)).copied(),
                    new_tokens
                        .as_ref()
                        .and_then(|t| new_ix.and_then(|ix| t.get(ix))),
                ),
            };
            DiffRow {
                kind,
                text: text.unwrap_or("").to_string(),
                tokens: tokens.cloned(),
            }
        })
        .collect()
}

/// Unified-patch text for the copy button — `+`/`-`/space prefixes, minus the
/// cosmetic break rows.
pub(crate) fn edit_patch_text(rows: &[DiffRow]) -> String {
    let mut out = String::new();
    for row in rows {
        let marker = match row.kind {
            DiffRowKind::Addition => Some('+'),
            DiffRowKind::Deletion => Some('-'),
            DiffRowKind::Context => Some(' '),
            DiffRowKind::Break => None,
        };
        if let Some(marker) = marker {
            out.push(marker);
            out.push_str(&row.text);
            out.push('\n');
        }
    }
    out
}

/// The diff body inside an expanded edit card, full-bleed like the Review
/// pane's rows. Long diffs fold to a preview; copy always carries the whole
/// patch.
pub(crate) fn render_edit_diff(
    rows: &[DiffRow],
    key: (usize, usize),
    expanded_sections: ExpandedSections,
    scroller: MessageScrollerState,
    theme: Theme,
) -> AnyElement {
    let total = rows.len();
    let foldable = total > EDIT_DIFF_COLLAPSE_LINES;
    let expanded = foldable
        && expanded_sections
            .borrow()
            .contains(&(key.0, key.1, EDIT_DIFF_COPY_SECTION));
    let visible = if foldable && !expanded {
        EDIT_DIFF_PREVIEW_LINES.min(total)
    } else {
        EDIT_DIFF_PAINT_LINES.min(total)
    };
    let clipped = expanded && total > EDIT_DIFF_PAINT_LINES;
    let mut body = div()
        .w_full()
        .min_w_0()
        .py(DynamicSpacing::Base04.px(&theme))
        .flex()
        .flex_col()
        .children(
            rows.iter()
                .take(visible)
                .enumerate()
                .map(|(line_ix, row)| render_edit_diff_row(row, line_ix, key, theme)),
        );
    if foldable {
        let label = if expanded {
            tr!("transcript.show_less")
        } else {
            tr!("transcript.show_all_lines", count = total)
        };
        body = body.child(
            button_frame(
                div().id(ElementId::NamedInteger(
                    "edit-diff-fold".into(),
                    ((key.0 as u64) << 16 | key.1 as u64) << 8 | EDIT_DIFF_COPY_SECTION as u64,
                )),
                &theme,
                ButtonSize::Default,
            )
            // Full width with its label at the start, so the paint-cap note
            // can fill the rest of the row.
            .w_full()
            .justify_start()
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_muted)
            .hover(|style| style.text_color(theme.text_primary))
            .child(glyph(
                if expanded {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                },
                IconSize::XSmall.px(&theme),
                theme.text_muted,
            ))
            .child(label)
            .when(clipped, |toggle| {
                toggle.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme.text_muted)
                        .child(tr!(
                            "transcript.showing_first_diff",
                            count = EDIT_DIFF_PAINT_LINES
                        )),
                )
            })
            .on_click(move |_, _, cx| {
                let fold_key = (key.0, key.1, EDIT_DIFF_COPY_SECTION);
                let mut open = expanded_sections.borrow_mut();
                if !open.remove(&fold_key) {
                    open.insert(fold_key);
                }
                drop(open);
                scroller.remeasure_toggle(key.0);
                // The fold is not a card toggle — don't collapse the card
                // out from under the click.
                cx.stop_propagation();
                cx.refresh_windows();
            }),
        );
    }
    body.into_any_element()
}

pub(crate) fn render_edit_diff_row(
    row: &DiffRow,
    line_ix: usize,
    key: (usize, usize),
    theme: Theme,
) -> AnyElement {
    if row.kind == DiffRowKind::Break {
        return div()
            .w_full()
            .flex_none()
            .h(DynamicSpacing::Base08.px(&theme))
            .border_t_1()
            .border_color(conversation::hairline(&theme))
            .into_any_element();
    }
    let line_id = ElementId::NamedInteger(
        "diff-line".into(),
        ((key.0 as u64) << 34) | ((key.1 as u64) << 18) | line_ix as u64,
    );
    let (body_bg, gutter_bg, edge, marker_color, marker) = match row.kind {
        DiffRowKind::Addition => (
            Some(theme.success.opacity(diff_body_wash(theme))),
            Some(theme.success.opacity(diff_gutter_wash(theme))),
            Some(theme.success),
            theme.success,
            "+",
        ),
        DiffRowKind::Deletion => (
            Some(theme.error.opacity(diff_body_wash(theme))),
            Some(theme.error.opacity(diff_gutter_wash(theme))),
            Some(theme.error),
            theme.error,
            "-",
        ),
        _ => (None, None, None, theme.text_muted, ""),
    };
    let mono = Role::Mono.of(&theme);
    mono.apply(div()
        .w_full()
        .min_w_0()
        .min_h(mono.line_height)
        .flex()
        .font_family(theme::code_font_family())
        .when_some(edge, |row, edge| row.border_l_2().border_color(edge))
        .child(
            div()
                .w(DynamicSpacing::Base24.px(&theme))
                .flex_none()
                .flex()
                .items_start()
                .justify_center()
                .text_color(marker_color)
                .when_some(gutter_bg, |gutter, bg| gutter.bg(bg))
                .child(marker),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .pr(DynamicSpacing::Base12.px(&theme))
                .overflow_hidden()
                // A long line wraps to the next row instead of being clipped —
                // the diff must stay readable at any pane width.
                .whitespace_normal()
                .when_some(body_bg, |body, bg| body.bg(bg))
                .text_color(theme.code_text)
                .child(diff_row_text(row, line_id, theme)),
        ))
        .into_any_element()
}

pub(crate) fn diff_body_wash(theme: Theme) -> f32 {
    if theme.mode == ThemeMode::Dark {
        0.18
    } else {
        0.12
    }
}

pub(crate) fn diff_gutter_wash(theme: Theme) -> f32 {
    if theme.mode == ThemeMode::Dark {
        0.24
    } else {
        0.15
    }
}

/// Syntax-colored text for one diff row (tokens are already per-line); the
/// row's text (with its `+`/`-` marker) is what a selection copies.
pub(crate) fn diff_row_text(row: &DiffRow, key: ElementId, theme: Theme) -> SelectableText {
    let (display, runs) = syntax_runs(&row.text, row.tokens.as_deref(), theme.code_text, theme);
    let scope = text_scope();
    let range = scope
        .as_ref()
        .and_then(|scope| scope.state.borrow().range_for(&key, &display));
    let runs = highlight_runs(runs, range, selection_color(theme));
    SelectableText::new(
        key,
        StyledText::new(display).with_runs(runs),
        row.text.clone().into(),
        Vec::new(),
        scope,
    )
}

/// Arguments / result text: strings as-is, everything else pretty-printed.
pub(crate) fn display_value_capped(value: &Value, cap: usize) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    };
    cap_chars(&text, cap)
}

/// The leading glyph for a tool card — a HugeIcons stroke-rounded SVG from
/// `assets/icons/tools/`. Tools are grouped by the kind of work so a turn
/// scans by shape: explore (read/search/find/list), mutate (edit/write),
/// execute (bash), delegate (task/skill/mcp/web), and a wrench fallback so
/// an unknown tool still renders a real mark.
pub(crate) fn activity_icon(name: &str) -> &'static str {
    match name {
        "edit" => "icons/tools/edit.svg",
        "write" => "icons/tools/write.svg",
        "read" | "view" => "icons/tools/read.svg",
        "grep" | "search" => "icons/tools/search.svg",
        "find" | "glob" => "icons/tools/find.svg",
        "list" | "ls" | "tree" => "icons/tools/list.svg",
        "bash" | "shell" | "terminal" | "exec" | "run" => "icons/tools/bash.svg",
        "task" | "agent" | "subagent" => "icons/tools/task.svg",
        "web_search" | "websearch" | "search_web" | "browse" => "icons/tools/web.svg",
        "web_fetch" | "webfetch" | "fetch" | "open_url" => "icons/tools/fetch.svg",
        "skill" => "icons/tools/skill.svg",
        "ask" | "ask_user" | "question" | "elicit" => "icons/tools/ask.svg",
        "todo" | "todo_write" | "plan" | "update_plan" => "icons/tools/todo.svg",
        "notebook" | "eval" | "execute_code" | "codemode" => "icons/tools/code.svg",
        "tool_search" => "icons/tools/search.svg",
        name if name.starts_with("mcp") || name.contains("mcp_resource") => "icons/tools/mcp.svg",
        _ => "icons/tools/tool.svg",
    }
}

/// Split a Pi MCP tool name (`mcp__<server>__<tool>`) into `(server, tool)`
/// for the card header. Pi sanitizes both halves to `[A-Za-z0-9_-]` and joins
/// them with `__`; a server name that itself contains `__` would split early,
/// which is the one lossy case — the full name still reaches the model and the
/// expanded args.
pub(crate) fn mcp_tool_parts(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some((server, tool))
}

/// Human label for a tool card header. Known pi tools get a short, scannable
/// verb ("Run", "Read", "Find files"); anything else falls back to the
/// capitalized tool name so an unknown tool never renders blank.
pub(crate) fn activity_action_label(name: &str) -> String {
    let known = match name {
        "bash" | "shell" | "terminal" | "exec" | "run" => Some("Run"),
        "read" | "view" => Some("Read"),
        "edit" => Some("Edit"),
        "write" => Some("Write"),
        "grep" | "search" => Some("Search"),
        "find" | "glob" => Some("Find files"),
        "list" | "ls" | "tree" => Some("List"),
        "task" | "agent" | "subagent" => Some("Task"),
        "web_search" | "websearch" | "search_web" | "browse" => Some("Web search"),
        "web_fetch" | "webfetch" | "fetch" | "open_url" => Some("Fetch"),
        "skill" => Some("Skill"),
        "ask" | "ask_user" | "question" | "elicit" => Some("Ask"),
        "todo" | "todo_write" | "plan" | "update_plan" => Some("Plan"),
        "notebook" | "eval" | "execute_code" | "codemode" => Some("Run code"),
        "tool_search" => Some("Find tools"),
        "list_mcp_resources" | "list_mcp_resource_templates" => Some("List resources"),
        "read_mcp_resource" => Some("Read resource"),
        _ => None,
    };
    if let Some(label) = known {
        return label.to_string();
    }
    if name.starts_with("mcp") {
        return "MCP".to_string();
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Tool".to_string(),
    }
}
