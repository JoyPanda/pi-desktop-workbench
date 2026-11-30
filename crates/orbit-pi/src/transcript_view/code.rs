//! Code fences: the collapsible block, mermaid diagrams, and the syntax
//! highlight-as-paint line runs.

use std::{rc::Rc, time::Instant};
use gpui::{
    AnyElement,
    ClipboardItem,
    ElementId,
    Font,
    FontFeatures,
    FontStyle,
    FontWeight,
    Hsla,
    SharedString,
    StyledText,
    TextRun,
    div,
    prelude::*,
    px,
};
use crate::app::{TipExt, icon_button_frame};
use crate::highlight::{self, Token};
use crate::message_scroller::MessageScrollerState;
use crate::theme::{self, Theme};
use crate::theme::tokens::{ButtonSize, DynamicSpacing, IconSize, TextSize, panel};

use super::helpers::{glyph};
use super::selection::{SelectableText, highlight_runs, selection_color, text_scope};
use super::state::{COPY_FEEDBACK, CopiedSections, ExpandedBlocks, block_key};

/// A settled code block taller than this collapses to a preview…
pub(crate) const CODE_COLLAPSE_LINES: usize = 28;
/// …showing this many lines collapsed. Live (streaming) rows never collapse
/// — a growing block's edge must stay visible.
pub(crate) const CODE_PREVIEW_LINES: usize = 24;
/// Code-block copy feedback shares the detail-section feedback map; section
/// `2` never collides with Arguments (`0`) / Output (`1`).
pub(crate) const CODE_COPY_SECTION: u8 = 2;
pub(crate) const CODE_COPY_BUTTON: ButtonSize = ButtonSize::Medium;

/// A first-class code block: a title strip naming the language with a copy
/// affordance, then syntax-highlighted monospace lines that scroll
/// horizontally rather than wrapping or clipping. Highlight colors come from
/// [`Theme::token_color`], the same map the review diff uses, so a snippet
/// reads identically in the transcript and the side pane.
///
/// Settled blocks taller than [`CODE_COLLAPSE_LINES`] show a
/// [`CODE_PREVIEW_LINES`]-line preview with a "Show remaining N lines" bar;
/// copy always carries the complete code regardless of the fold.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_code_block(
    language: Option<&str>,
    lines: &[String],
    ix: usize,
    salt: u64,
    block_ix: usize,
    theme: Theme,
    copied_sections: CopiedSections,
    expanded_blocks: ExpandedBlocks,
    collapsible: bool,
    settled: bool,
    scroller: MessageScrollerState,
) -> AnyElement {
    let code = lines.join("\n");
    // A mermaid fence Orbit can lay out becomes a diagram (D2); one it cannot
    // — another diagram type, or a statement outside the supported subset —
    // keeps the source block below, so a fence never reads as a broken preview.
    // Only once the text settles: a half-streamed fence is not a graph yet, and
    // laying one out per heartbeat would trade a frame for a flicker.
    let diagram = if settled {
        mermaid_diagram(language, &code)
    } else {
        None
    };
    if let Some(diagram) = diagram {
        return render_mermaid_block(
            diagram,
            lines,
            ix,
            salt,
            block_ix,
            theme,
            copied_sections,
            expanded_blocks,
            scroller,
        );
    }
    let tokens = language
        .and_then(highlight::lang_for_tag)
        .map(|lang| highlight::tokenize_cached(lang, &code));
    let label = code_block_label(language);
    // Block identity within the message: the prose salt scopes the index to
    // the step/user run it was parsed from, so two steps' third blocks
    // never share copy feedback, element state, or fold state.
    let block_key = block_key(salt, block_ix);
    let copy_button = code_copy_button(ix, block_key, &code, &copied_sections, theme);
    // Title strip: the language name and the copy affordance in one row, so
    // context and action sit in the same place on every code block.
    let header = div()
        .w_full()
        .min_w_0()
        .h(px(34.))
        .px(DynamicSpacing::Base12.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .bg(theme.output_code_header_bg)
        // The title strip is the card's first child; gpui clips children to a
        // rectangle, so the strip carries the card's top radius itself.
        .rounded_t(panel::RADIUS.px(&theme))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(TextSize::Small.px(&theme))
                .line_height(theme.ui_px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.output_code_header_fg)
                .child(label),
        )
        .child(copy_button);

    // Long settled blocks fold to a prefix preview; the fold state is keyed
    // by (message, prose run, block) so steps never collide.
    let folded = collapsible && lines.len() > CODE_COLLAPSE_LINES;
    let expanded = folded && expanded_blocks.borrow().contains(&(ix, salt, block_ix));
    let visible = if folded && !expanded {
        &lines[..CODE_PREVIEW_LINES]
    } else {
        lines
    };

    let mut card = div()
        .w_full()
        .min_w_0()
        .rounded(panel::RADIUS.px(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.output_code_bg)
        .overflow_hidden()
        .child(header)
        .child(code_lines_body(
            visible,
            tokens.as_deref(),
            ix,
            salt,
            block_ix,
            theme,
        ));

    if folded {
        let hidden = lines.len() - CODE_PREVIEW_LINES;
        let label = if expanded {
            tr!("transcript.show_less")
        } else {
            tr!("transcript_view.show_remaining_lines", count = hidden)
        };
        card = card.child(
            div()
                .id(ElementId::NamedInteger(
                    "code-fold".into(),
                    (ix as u64) << 32 | block_key as u64,
                ))
                .w_full()
                .h(px(30.))
                .px(DynamicSpacing::Base12.px(&theme))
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
                .child(label)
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
                    let key = (ix, salt, block_ix);
                    let mut open = expanded_blocks.borrow_mut();
                    if !open.remove(&key) {
                        open.insert(key);
                    }
                    drop(open);
                    scroller.remeasure_toggle(ix);
                    cx.refresh_windows();
                }),
        );
    }

    card.into_any_element()
}

/// The copy affordance shared by code blocks and diagrams: copies `code` and
/// flashes a check for [`COPY_FEEDBACK`], keyed by block so two blocks never
/// share the flash.
pub(crate) fn code_copy_button(
    ix: usize,
    block_key: usize,
    code: &str,
    copied_sections: &CopiedSections,
    theme: Theme,
) -> AnyElement {
    let code = code.to_string();
    let copied_sections = copied_sections.clone();
    let copied = copied_sections
        .borrow()
        .get(&(ix, block_key, CODE_COPY_SECTION))
        .is_some_and(|at| at.elapsed() < COPY_FEEDBACK);
    icon_button_frame(
        div().id(ElementId::NamedInteger(
            "copy-code".into(),
            (ix as u64) << 32 | block_key as u64,
        )),
        &theme,
        CODE_COPY_BUTTON,
    )
    .tip(tr!("transcript.copy_code"))
    .cursor_pointer()
    .hover(|style| style.bg(theme.overlay_strong))
    .child(glyph(
        if copied {
            "icons/check.svg"
        } else {
            "icons/copy.svg"
        },
        CODE_COPY_BUTTON.icon_size().px(&theme),
        if copied {
            theme.success
        } else {
            theme.text_muted
        },
    ))
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
        copied_sections
            .borrow_mut()
            .insert((ix, block_key, CODE_COPY_SECTION), Instant::now());
        cx.refresh_windows();
    })
    .into_any_element()
}

/// One code block's body: syntax-highlighted monospace lines that scroll
/// horizontally rather than wrapping or clipping. Shared by the code block
/// and a diagram's source disclosure.
pub(crate) fn code_lines_body(
    lines: &[String],
    tokens: Option<&Vec<Vec<Token>>>,
    ix: usize,
    salt: u64,
    block_ix: usize,
    theme: Theme,
) -> impl IntoElement {
    let block_key = block_key(salt, block_ix);
    div()
        .id(ElementId::NamedInteger(
            "code-scroll".into(),
            (ix as u64) << 32 | block_key as u64,
        ))
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .overflow_x_scroll()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .px(DynamicSpacing::Base16.px(&theme))
                .pt(DynamicSpacing::Base08.px(&theme))
                .pb(DynamicSpacing::Base12.px(&theme))
                .font_family(theme::code_font_family())
                .text_size(theme.code_block_px())
                .line_height(theme.code_block_line_px())
                .text_color(theme.output_code_fg)
                .children(lines.iter().enumerate().map(|(line_ix, line)| {
                    let line_id = ElementId::NamedInteger(
                        "code-line".into(),
                        code_line_id(ix, salt, block_ix, line_ix),
                    );
                    code_line(
                        line,
                        tokens
                            .and_then(|lines| lines.get(line_ix))
                            .map(Vec::as_slice),
                        line_id,
                        theme,
                    )
                })),
        )
}

/// The laid-out diagram for a fence, or `None` when it is not a mermaid fence
/// this build can draw.
pub(crate) fn mermaid_diagram(language: Option<&str>, code: &str) -> Option<Rc<crate::mermaid::Flowchart>> {
    match language {
        Some(tag) if tag.eq_ignore_ascii_case("mermaid") => crate::mermaid::diagram(code),
        _ => None,
    }
}

/// A rendered mermaid fence: the diagram on the code block's card, with the
/// source one click away.
///
/// The diagram is the fast path — reading a flow at a glance — but the source
/// stays a real code block, selectable and copyable, because that is what a
/// reader takes to their editor. The disclosure reuses the code fold's state:
/// the two never coexist for one block, so one key covers both.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_mermaid_block(
    diagram: Rc<crate::mermaid::Flowchart>,
    lines: &[String],
    ix: usize,
    salt: u64,
    block_ix: usize,
    theme: Theme,
    copied_sections: CopiedSections,
    expanded_blocks: ExpandedBlocks,
    scroller: MessageScrollerState,
) -> AnyElement {
    let code = lines.join("\n");
    let block_key = block_key(salt, block_ix);
    let showing_source = expanded_blocks.borrow().contains(&(ix, salt, block_ix));
    let copy_button = code_copy_button(ix, block_key, &code, &copied_sections, theme);

    let header = div()
        .w_full()
        .min_w_0()
        .h(px(34.))
        .px(DynamicSpacing::Base12.px(&theme))
        .flex()
        .items_center()
        .gap(DynamicSpacing::Base08.px(&theme))
        .bg(theme.output_code_header_bg)
        .rounded_t(panel::RADIUS.px(&theme))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(TextSize::Small.px(&theme))
                .line_height(theme.ui_px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.output_code_header_fg)
                .child(tr!("transcript_view.mermaid_diagram")),
        )
        .child(copy_button);

    let body: AnyElement = if showing_source {
        let tokens =
            highlight::lang_for_tag("mermaid").map(|lang| highlight::tokenize_cached(lang, &code));
        code_lines_body(lines, tokens.as_deref(), ix, salt, block_ix, theme).into_any_element()
    } else {
        div()
            .id(ElementId::NamedInteger(
                "diagram-scroll".into(),
                (ix as u64) << 32 | block_key as u64,
            ))
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .overflow_x_scroll()
            .child(
                div()
                    .flex_none()
                    .p(DynamicSpacing::Base16.px(&theme))
                    .child(crate::mermaid::render_diagram(&diagram, theme)),
            )
            .into_any_element()
    };

    let toggle_label = if showing_source {
        tr!("transcript.show_less")
    } else {
        tr!("transcript_view.show_source")
    };
    let toggle = div()
        .id(ElementId::NamedInteger(
            "diagram-source".into(),
            (ix as u64) << 32 | block_key as u64,
        ))
        .w_full()
        .min_w_0()
        .h(px(30.))
        .px(DynamicSpacing::Base12.px(&theme))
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
        .child(toggle_label)
        .child(div().flex_1())
        .child(glyph(
            if showing_source {
                "icons/chevron-down.svg"
            } else {
                "icons/chevron-right.svg"
            },
            IconSize::XSmall.px(&theme),
            theme.text_muted,
        ))
        .on_click(move |_, _, cx| {
            let key = (ix, salt, block_ix);
            let mut open = expanded_blocks.borrow_mut();
            if !open.remove(&key) {
                open.insert(key);
            }
            drop(open);
            scroller.remeasure_toggle(ix);
            cx.refresh_windows();
        });

    div()
        .w_full()
        .min_w_0()
        .rounded(panel::RADIUS.px(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.output_code_bg)
        .overflow_hidden()
        .child(header)
        .child(body)
        .child(toggle)
        .into_any_element()
}

/// Display label for a code block's title strip: a friendly language name
/// for known fences, the raw tag when the language is unrecognized, and
/// `Plain text` for a bare fence.
pub(crate) fn code_block_label(language: Option<&str>) -> String {
    match language {
        // D2: this is the *fallback* label. A mermaid fence that lays out is
        // drawn by `render_mermaid_block` and never reaches here; one that does
        // not keeps its source, and the label says so instead of pretending to
        // preview.
        Some(tag) if tag.eq_ignore_ascii_case("mermaid") => {
            tr!("transcript_view.mermaid_source")
        }
        Some(tag) => highlight::language_label(tag)
            .map(str::to_string)
            .unwrap_or_else(|| tag.to_string()),
        None => tr!("transcript_view.plain_text"),
    }
}

/// One code line as syntax-colored `TextRun`s over the monospace face.
/// `whitespace_nowrap` keeps indentation exact and lets the block scroll
/// instead of wrap; an empty line carries a space so its row keeps height.
pub(crate) fn code_line(text: &str, tokens: Option<&[Token]>, key: ElementId, theme: Theme) -> AnyElement {
    div()
        .flex_none()
        .whitespace_nowrap()
        .child(syntax_line(text, tokens, key, theme.output_code_fg, theme))
        .into_any_element()
}

/// A selectable syntax-highlighted line; the selection wash rides the line's
/// runs, so wrapped/folded lines highlight exactly with the text.
pub(crate) fn syntax_line(
    text: &str,
    tokens: Option<&[Token]>,
    key: ElementId,
    base: Hsla,
    theme: Theme,
) -> SelectableText {
    let (display, runs) = syntax_runs(text, tokens, base, theme);
    let plain: SharedString = text.to_string().into();
    let scope = text_scope();
    let range = scope
        .as_ref()
        .and_then(|scope| scope.state.borrow().range_for(&key, &display));
    let runs = highlight_runs(runs, range, selection_color(theme));
    SelectableText::new(
        key,
        StyledText::new(display).with_runs(runs),
        plain,
        Vec::new(),
        scope,
    )
}

/// Build a line of syntax-colored text: plain gaps and token spans over the
/// monospace face, with an empty line carrying a space so its row keeps
/// height. Shared by code blocks (no-wrap) and tool detail (wrapping).
pub(crate) fn syntax_styled(text: &str, tokens: Option<&[Token]>, base: Hsla, theme: Theme) -> StyledText {
    let (display, runs) = syntax_runs(text, tokens, base, theme);
    StyledText::new(display).with_runs(runs)
}

pub(crate) fn syntax_runs(
    text: &str,
    tokens: Option<&[Token]>,
    base: Hsla,
    theme: Theme,
) -> (SharedString, Vec<TextRun>) {
    let font = mono_font();
    let display: SharedString = if text.is_empty() {
        " ".into()
    } else {
        text.to_string().into()
    };
    let mut runs: Vec<TextRun> = Vec::new();
    if let Some(spans) = tokens {
        let mut offset = 0usize;
        for token in spans {
            let start = token.range.start.min(text.len());
            let end = token.range.end.min(text.len());
            if start > offset {
                runs.push(code_run(start - offset, base, &font));
            }
            if end > start {
                runs.push(code_run(end - start, theme.token_color(token.class), &font));
            }
            offset = offset.max(end);
        }
        if offset < text.len() {
            runs.push(code_run(text.len() - offset, base, &font));
        }
    }
    if runs.is_empty() {
        runs.push(code_run(display.len(), base, &font));
    }
    (display, runs)
}

/// Element id for one line inside a code block.
pub(crate) fn code_line_id(ix: usize, salt: u64, block_ix: usize, line_ix: usize) -> u64 {
    ((ix as u64) << 40) | ((salt & 0xff_ffff) << 16) | ((block_ix as u64) << 10) | line_ix as u64
}

pub(crate) fn code_run(len: usize, color: Hsla, font: &Font) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

pub(crate) fn mono_font() -> Font {
    Font {
        family: theme::code_font_family(),
        features: FontFeatures::default(),
        fallbacks: None,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}
