//! Markdown prose: the block renderer, the streaming veil, the parse cache,
//! and GFM tables. Tables measure their cells at paint time, so they stay in
//! this module.

use std::{cell::RefCell, collections::{HashMap, HashSet}, ops::Range, rc::Rc};
use gpui::{
    AnyElement,
    ElementId,
    Font,
    FontFeatures,
    FontStyle,
    FontWeight,
    Hsla,
    InteractiveText,
    ObjectFit,
    Pixels,
    SharedString,
    StrikethroughStyle,
    StyledText,
    TextAlign,
    TextRun,
    UnderlineStyle,
    div,
    img,
    prelude::*,
    px,
};
use crate::markdown::{
    AlertKind,
    Block,
    InlineSpan,
    ListItem,
    MdBlock,
    RichText,
    TableAlign,
    parse_blocks,
    unclosed_block_start,
};
use crate::message_scroller::MessageScrollerState;
use crate::theme::{self, Theme};
use crate::theme::tokens::{
    BORDER_WIDTH,
    DynamicSpacing,
    IconSize,
    Radius,
    conversation::{self, BlockGap, Role, TextRole},
};
use crate::theme::weight;

use super::code::render_code_block;
use super::helpers::glyph;
use super::selection::{SelectableText, highlight_runs, selection_color, text_scope};
use super::state::{CONTENT_MAX_WIDTH, CopiedSections, ExpandedBlocks, subagent_message_ix};

/// Flattened inline runs: `(text, runs, links, autolink marks)`. Each link
/// is a `(byte range, url)` pair into the body; each mark is the byte range
/// of an autolink's arrow glyph.
pub(crate) type InlineRuns = (
    SharedString,
    Vec<TextRun>,
    Vec<(Range<usize>, String)>,
    Vec<Range<usize>>,
);

/// Build `(text, runs, links)` for a [`StyledText`] from inline spans. Each
/// link is a `(byte range, url)` pair into the flattened body.
pub(crate) fn inline_runs(
    spans: &[InlineSpan],
    base_weight: FontWeight,
    base_color: Hsla,
    theme: Theme,
) -> InlineRuns {
    let mut body = String::new();
    let mut runs: Vec<TextRun> = Vec::new();
    let mut links: Vec<(Range<usize>, String)> = Vec::new();
    let mut marks: Vec<Range<usize>> = Vec::new();
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let start = body.len();
        body.push_str(&span.text);
        // A bare URL wears an external-link mark so it reads as a link at a
        // glance: a gap, then the arrow the mark run carries. The whole mark
        // rides the link run, so clicking it opens the URL too. The arrow
        // gets its own run so the transcript can blank the font glyph and
        // paint the hugeicon arrow over it.
        if span.autolink {
            body.push(' ');
        }
        let len = body.len() - start;
        let mut font = ui_font();
        if span.code {
            font.family = theme::code_font_family();
            font.weight = FontWeight::NORMAL;
            font.style = FontStyle::Normal;
        } else {
            font.weight = if span.bold {
                weight::heavy()
            } else {
                base_weight
            };
            font.style = if span.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            };
        }
        // Only links take the output link color — they are the interactive
        // token. Inline code keeps the surrounding ink unless the theme sets
        // its own inline foreground, and is marked by the mono face and the
        // neutral chip fill behind it.
        let color = if span.link.is_some() {
            theme.output_link
        } else if span.code {
            theme.output_inline_fg.unwrap_or(base_color)
        } else {
            base_color
        };
        let run = TextRun {
            len,
            font,
            color,
            background_color: span.code.then_some(theme.inline_code_bg),
            underline: span.link.is_some().then(|| UnderlineStyle {
                thickness: BORDER_WIDTH,
                color: None,
                wavy: false,
            }),
            strikethrough: span.strikethrough.then(|| StrikethroughStyle {
                thickness: BORDER_WIDTH,
                color: None,
            }),
        };
        if span.autolink {
            let mark_start = body.len();
            body.push_str(AUTOLINK_ARROW);
            marks.push(mark_start..body.len());
            runs.push(run.clone());
            runs.push(TextRun {
                len: body.len() - mark_start,
                ..run
            });
        } else {
            runs.push(run);
        }
        if let Some(url) = &span.link {
            links.push((start..body.len(), url.clone()));
        }
    }
    (body.into(), runs, links, marks)
}

/// Blank the font glyphs the autolink mark runs carry; [`paint_link_mark`]
/// draws the hugeicon arrow over that space instead. The run stays in the
/// text, so the click target and copied selection still cover the mark.
pub(crate) fn hide_autolink_marks(runs: Vec<TextRun>, marks: &[Range<usize>]) -> Vec<TextRun> {
    if marks.is_empty() {
        return runs;
    }
    let mut offset = 0usize;
    runs.into_iter()
        .map(|mut run| {
            let start = offset;
            offset += run.len;
            if marks
                .iter()
                .any(|mark| mark.start < offset && mark.end > start)
            {
                run.color = Hsla::transparent_black();
                run.underline = None;
            }
            run
        })
        .collect()
}

/// The north-east arrow a bare URL reserves after its gap. Kept as plain
/// Unicode in the text — the copied selection stays readable, unlike a
/// private-use glyph — while the transcript blanks the font's glyph and
/// paints the hugeicon arrow over it.
pub(crate) const AUTOLINK_ARROW: &str = "\u{2197}";

/// The window's default UI face (Zed's IBM Plex Sans), explicit for
/// [`TextRun`] construction.
pub(crate) fn ui_font() -> Font {
    Font {
        family: theme::ui_font_family(),
        features: FontFeatures::default(),
        fallbacks: None,
        weight: weight::base(),
        style: FontStyle::Normal,
    }
}

/// A styled, word-wrapping paragraph. In the transcript the text is
/// selectable and links resolve through the panel's mouse handlers; outside
/// it (the skills viewer) the plain clickable [`InteractiveText`] is kept.
///
/// Line height must clear inline-code chips. GPUI paints a run background at
/// the line box height, so 14/24 stays inside the line. 14/22 let the next
/// wrapped line paint through the previous chip.
pub(crate) fn paragraph_text(
    text: &RichText,
    role: TextRole,
    color: Hsla,
    key: ElementId,
    theme: Theme,
) -> impl IntoElement {
    let (body, runs, links, marks) = inline_runs(&text.spans, role.weight, color, theme);
    let wrapper = role.apply(
        div()
            .w_full()
            .min_w_0()
            .whitespace_normal()
            .text_color(color),
    );
    if let Some(scope) = text_scope() {
        // The font's arrow would pick a fallback/emoji face; the hugeicon
        // paints crisper and on-theme (see `paint_link_mark`).
        let runs = hide_autolink_marks(runs, &marks);
        let range = scope.state.borrow().range_for(&key, body.as_ref());
        let runs = highlight_runs(runs, range, selection_color(theme));
        let plain = body.clone();
        wrapper
            .child(
                SelectableText::new(
                    key,
                    StyledText::new(body).with_runs(runs),
                    plain,
                    links,
                    Some(scope),
                )
                .with_marks(marks, theme.output_link, IconSize::Small.px(&theme)),
            )
            .into_any_element()
    } else {
        let ranges: Vec<Range<usize>> = links.iter().map(|(range, _)| range.clone()).collect();
        wrapper
            .child(
                InteractiveText::new(key, StyledText::new(body).with_runs(runs)).on_click(
                    ranges,
                    move |range_ix: usize, _, cx| {
                        if let Some((_, url)) = links.get(range_ix) {
                            cx.open_url(url);
                        }
                    },
                ),
            )
            .into_any_element()
    }
}

pub(crate) fn md_id(ix: usize, salt: u64, block_ix: usize, sub: usize) -> ElementId {
    ElementId::NamedInteger(
        "md".into(),
        ((ix as u64) << 40) | ((salt & 0xffff) << 24) | ((block_ix as u64) << 8) | sub as u64,
    )
}

impl TableAlign {
    pub(crate) fn text_align(self) -> TextAlign {
        match self {
            Self::Left => TextAlign::Left,
            Self::Center => TextAlign::Center,
            Self::Right => TextAlign::Right,
        }
    }
}

impl AlertKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Important => "Important",
            Self::Warning => "Warning",
            Self::Caution => "Caution",
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Note | Self::Important | Self::Warning => "icons/info.svg",
            Self::Tip => "icons/spark.svg",
            Self::Caution => "icons/stop.svg",
        }
    }

    pub(crate) fn color(self, theme: Theme) -> Hsla {
        match self {
            Self::Note | Self::Important => theme.accent_text,
            Self::Tip => theme.success,
            Self::Warning => theme.warning,
            Self::Caution => theme.error,
        }
    }
}

thread_local! {
    /// Memoized markdown block parses. The key is the load generation plus a
    /// hash of the full text, so same-length edits and a reloaded session do
    /// not reuse another body. A hit still pays the hash; it skips the parse.
    static BLOCK_PARSE_CACHE: RefCell<HashMap<u64, Rc<Vec<MdBlock>>>> =
        RefCell::new(HashMap::new());
}

/// Added to the unclosed tail's salt. Step salts are multiples of 4096, and
/// `md_id` keeps only the low 16 bits, so an offset of `0x8000` aliases the
/// step eight positions later. One keeps the tail off that lattice.
pub(crate) const VEIL_SALT: u64 = 1;

/// Parse markdown into blocks, memoized by content and load generation. The
/// cache is small and cleared when full — a stale-entry miss costs one
/// reparse, never a wrong render.
pub(crate) fn parse_blocks_cached(text: &str, generation: u64) -> Rc<Vec<MdBlock>> {
    let key = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&generation, &mut hasher);
        std::hash::Hash::hash(text, &mut hasher);
        std::hash::Hasher::finish(&hasher)
    };
    BLOCK_PARSE_CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(&key) {
            return hit.clone();
        }
        let blocks = Rc::new(parse_blocks(text));
        let mut cache = cache.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key, blocks.clone());
        blocks
    })
}

/// Split a live body at the last unclosed block. `None` when that block is
/// the whole text, so a single growing paragraph keeps the prefix salt.
pub(crate) fn veil_split<'a>(text: &'a str, generation: u64) -> Option<(&'a str, &'a str)> {
    let blocks = parse_blocks_cached(text, generation);
    let start = unclosed_block_start(&blocks)?;
    if start == 0 || start >= text.len() || !text.is_char_boundary(start) {
        return None;
    }
    Some((&text[..start], &text[start..]))
}

/// Gap the unsplit body would have put above the veiled tail. Each half is
/// its own column, so the tail's first block would otherwise sit flush.
pub(crate) fn veil_boundary_gap(text: &str, generation: u64) -> Option<BlockGap> {
    let blocks = parse_blocks_cached(text, generation);
    let start = unclosed_block_start(&blocks)?;
    let pos = blocks
        .iter()
        .position(|block| block.source.start == start)?;
    if pos == 0 {
        return None;
    }
    Some(block_gap(&blocks[pos - 1].kind, &blocks[pos].kind))
}

/// The reading column a table is fitted to.
///
/// A definite width keeps the scrollport from collapsing during GPUI's
/// intrinsic pass. Tables stay inside this measure.
#[derive(Clone, Copy)]
pub(crate) struct TableBreakout {
    /// Width of the prose column, or a card's interior when the table is nested.
    pub(crate) column_width: Pixels,
}

/// Column width for a row's prose: the row minus the horizontal padding its
/// caller puts around the measure, capped at the reading measure. In the
/// transcript the rail sits in the margin outside this column, so a table
/// aligned with the prose covers no more of the rail than the prose already
/// does; the dock uses the same measure so its tables stay inside the pane.
pub(crate) fn table_breakout_for(main_width: Pixels, theme: &Theme) -> TableBreakout {
    let available_width = (main_width - DynamicSpacing::Base20.px(theme) * 2.).max(px(0.));
    let column_width = available_width.min(px(CONTENT_MAX_WIDTH));
    TableBreakout { column_width }
}

/// Markdown body uses the theme's conversation measure. Spacing is graded by block pair rather
/// than one uniform gap, so a heading reads as a section start, a list hugs
/// the paragraph that introduces it, and consecutive paragraphs breathe.
///
/// Tables use the same measure as the other blocks. `collapsible` is false for live
/// rows — streaming code blocks
/// never collapse out from under their own growing edge.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_prose(
    text: &str,
    ix: usize,
    salt: u64,
    theme: Theme,
    ink: Hsla,
    copied_sections: CopiedSections,
    expanded_blocks: ExpandedBlocks,
    collapsible: bool,
    settled: bool,
    headings: Headings,
    scroller: MessageScrollerState,
    table_breakout: Option<TableBreakout>,
    generation: u64,
) -> AnyElement {
    // A live row veils only the last unclosed block. The committed prefix
    // keeps `salt`, so its expand and copy keys do not move. The tail uses
    // its own salt because its block indices start again at 0.
    if !settled {
        if let Some((prefix, tail)) = veil_split(text, generation) {
            let gap = veil_boundary_gap(text, generation);
            return div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .child(render_prose_body(
                    prefix,
                    ix,
                    salt,
                    theme,
                    ink,
                    copied_sections.clone(),
                    expanded_blocks.clone(),
                    collapsible,
                    settled,
                    headings,
                    scroller.clone(),
                    table_breakout,
                    generation,
                ))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .when_some(gap, |node, gap| node.mt(gap.px(&theme)))
                        .child(render_prose_body(
                            tail,
                            ix,
                            salt.wrapping_add(VEIL_SALT),
                            theme,
                            ink,
                            copied_sections,
                            expanded_blocks,
                            collapsible,
                            settled,
                            headings,
                            scroller,
                            table_breakout,
                            generation,
                        )),
                )
                .into_any_element();
        }
    }
    render_prose_body(
        text,
        ix,
        salt,
        theme,
        ink,
        copied_sections,
        expanded_blocks,
        collapsible,
        settled,
        headings,
        scroller,
        table_breakout,
        generation,
    )
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_prose_body(
    text: &str,
    ix: usize,
    salt: u64,
    theme: Theme,
    ink: Hsla,
    copied_sections: CopiedSections,
    expanded_blocks: ExpandedBlocks,
    collapsible: bool,
    settled: bool,
    headings: Headings,
    scroller: MessageScrollerState,
    table_breakout: Option<TableBreakout>,
    generation: u64,
) -> impl IntoElement + use<> {
    let blocks = parse_blocks_cached(text, generation);
    let gaps: Vec<Option<BlockGap>> = blocks
        .iter()
        .enumerate()
        .map(|(i, block)| {
            if i == 0 {
                None
            } else {
                Some(block_gap(&blocks[i - 1].kind, &block.kind))
            }
        })
        .collect();
    div().w_full().min_w_0().flex().flex_col().children(
        blocks
            .iter()
            .enumerate()
            .map(move |(position, block)| {
                let gap = gaps[position];
                let block_ix = block.index as usize;
                // One plan for the wrapper and the cells. Measuring twice
                // could disagree once widths come from shaped text.
                let plan = match &block.kind {
                    Block::Table { header, rows, .. } => Some(plan_table(
                        header,
                        rows,
                        table_breakout.map(|breakout| f32::from(breakout.column_width)),
                        theme,
                    )),
                    _ => None,
                };
                div()
                    .w_full()
                    .min_w_0()
                    .when_some(
                        plan.as_ref().filter(|_| table_breakout.is_some()),
                        |node, plan| {
                            // Definite px width: a percentage collapses to 0 during
                            // GPUI's intrinsic pass on a narrow pane. `outer` is at
                            // most the prose column, so a wide table scrolls inside
                            // it. Short tables stay at their content width.
                            node.w(px(plan.outer)).max_w_full()
                        },
                    )
                    .when_some(gap, |node, gap| node.mt(gap.px(&theme)))
                    .child(render_block(
                        &block.kind,
                        ix,
                        salt,
                        block_ix,
                        theme,
                        ink,
                        ink,
                        copied_sections.clone(),
                        expanded_blocks.clone(),
                        collapsible,
                        settled,
                        headings,
                        scroller.clone(),
                        plan,
                    ))
            })
            .collect::<Vec<_>>(),
    )
}

/// Render a standalone markdown document — a skill's `SKILL.md` body, the
/// explorer's Markdown preview, an issue body — with the transcript's block
/// renderer and no transcript-specific state, so the two surfaces can never
/// drift. The one deliberate difference is headings: a document paints the
/// theme's authored h1–h4 ladder ([`Headings::Authored`]), where agent output
/// caps them at the body step.
pub(crate) fn render_markdown_document(text: &str, theme: Theme) -> impl IntoElement + use<> {
    let copied: CopiedSections = Rc::new(RefCell::new(HashMap::new()));
    let expanded: ExpandedBlocks = Rc::new(RefCell::new(HashSet::new()));
    // Not collapsible: the page has no persistent fold state for a document
    // preview, and a fold control that could not remember its state would be
    // a broken affordance.
    render_prose(
        text,
        0,
        0,
        theme,
        theme.output_prose,
        copied,
        expanded,
        false,
        true,
        Headings::Authored,
        MessageScrollerState::new(1),
        None,
        0,
    )
}

/// Markdown for one subagent message. Code folds use [`crate::subagent_status::FOLD_SALT`]
/// so the pane can turn a click back into a content hash. The dummy scroller
/// has no rows: a fold click must not move the main transcript.
///
/// The dock reads at the transcript's own scale — no `TypeScale` override. It
/// passes a breakout fitted to the dock's width instead, so a table scrolls
/// inside the pane rather than widening the scrollport.
pub(crate) fn render_subagent_markdown(
    text: &str,
    message_ix: usize,
    theme: Theme,
    expanded: ExpandedBlocks,
    copied: CopiedSections,
    table_breakout: Option<TableBreakout>,
) -> impl IntoElement + use<> {
    render_prose(
        text,
        subagent_message_ix(message_ix),
        crate::subagent_status::FOLD_SALT,
        theme,
        theme.output_prose,
        copied,
        expanded,
        true,
        true,
        Headings::Capped,
        MessageScrollerState::new(0),
        table_breakout,
        0,
    )
}

/// Vertical space to place *above* `next`, given `prev`, on the conversation
/// rhythm's 8/12/16 scale. More room above a heading than below it, a list
/// hugging the paragraph that introduces it, and a clear section break
/// around code, quotes, alerts, tables and rules.
pub(crate) fn block_gap(prev: &Block, next: &Block) -> BlockGap {
    use Block::{Alert, Code, Heading, Image, List, Paragraph, Quote, Rule, Table};
    match (prev, next) {
        // A heading opens a section above it and hugs its own body below.
        (_, Heading(..)) => BlockGap::Break,
        (Heading(..), _) => BlockGap::Tight,
        (Paragraph(..), Paragraph(..)) => BlockGap::Section,
        (_, Code(..)) | (Code(..), _) => BlockGap::Section,
        (_, List(..)) => BlockGap::Tight,
        (List(..), _) => BlockGap::Section,
        (_, Quote(..)) | (Quote(..), _) => BlockGap::Section,
        (_, Alert(..)) | (Alert(..), _) => BlockGap::Section,
        (_, Table { .. }) | (Table { .. }, _) => BlockGap::Section,
        (Rule, _) => BlockGap::Section,
        (_, Image { .. }) | (Image { .. }, _) => BlockGap::Section,
        _ => BlockGap::Tight,
    }
}

/// How a markdown heading resolves its type step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Headings {
    /// Agent output — the transcript's rows (assistant prose, the user bubble,
    /// the compaction summary) and the subagent dock. Headings take the body
    /// step, so agent markdown never outgrows the text size the reader set;
    /// weight and the heading ink carry the hierarchy.
    Capped,
    /// A document the reader opened — a `SKILL.md`, the explorer's Markdown
    /// preview, an issue body. The authored h1–h4 ladder paints: those
    /// headings are the document's own structure, not agent output.
    Authored,
}

/// The type step a markdown heading paints at. On agent surfaces that is the
/// body size and body leading, whatever the authored step says; on a document
/// it is the theme's own heading step.
pub(crate) fn heading_step(theme: &Theme, level: u8, headings: Headings) -> (Pixels, Pixels) {
    match headings {
        Headings::Capped => (theme.body_px(), theme.body_line_px()),
        Headings::Authored => theme.heading_px(level),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_block(
    block: &Block,
    ix: usize,
    salt: u64,
    block_ix: usize,
    theme: Theme,
    ink: Hsla,
    body_ink: Hsla,
    copied_sections: CopiedSections,
    expanded_blocks: ExpandedBlocks,
    collapsible: bool,
    settled: bool,
    headings: Headings,
    scroller: MessageScrollerState,
    table_plan: Option<TablePlan>,
) -> AnyElement {
    match block {
        Block::Paragraph(text) => paragraph_text(
            text,
            Role::Prose.of(&theme),
            ink,
            md_id(ix, salt, block_ix, 0),
            theme,
        )
        .into_any_element(),
        Block::Heading(level, text) => {
            let (size, line_height) = heading_step(&theme, *level, headings);
            paragraph_text(
                text,
                TextRole {
                    size,
                    line_height,
                    weight: weight::strong(),
                },
                theme.output_heading,
                md_id(ix, salt, block_ix, 0),
                theme,
            )
            .into_any_element()
        }
        Block::Code(language, lines) => render_code_block(
            language.as_deref(),
            lines,
            ix,
            salt,
            block_ix,
            theme,
            copied_sections,
            expanded_blocks,
            collapsible,
            settled,
            scroller,
        )
        .into_any_element(),
        Block::Rule => div()
            .w_full()
            .h(BORDER_WIDTH)
            .bg(conversation::hairline(&theme))
            .into_any_element(),
        Block::Alert(kind, children) => render_alert(
            *kind,
            render_children(
                children,
                ix,
                salt,
                theme,
                body_ink,
                body_ink,
                copied_sections,
                expanded_blocks,
                collapsible,
                settled,
                headings,
                scroller,
            ),
            theme,
        )
        .into_any_element(),
        Block::Quote(children) => div()
            .w_full()
            .min_w_0()
            .border_l_2()
            .border_color(theme.output_quote_border)
            .bg(theme.output_quote_bg)
            .rounded_r(Radius::Large.px(&theme))
            .pl(DynamicSpacing::Base12.px(&theme))
            .pr(DynamicSpacing::Base12.px(&theme))
            .py(DynamicSpacing::Base08.px(&theme))
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base04.px(&theme))
            .children(render_children(
                children,
                ix,
                salt,
                theme,
                theme.output_quote_fg,
                body_ink,
                copied_sections,
                expanded_blocks,
                collapsible,
                settled,
                headings,
                scroller,
            ))
            .into_any_element(),
        Block::List(items) => div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base08.px(&theme))
            .children(items.iter().enumerate().map(move |(sub, item)| {
                render_list_item(item, ix, salt, block_ix, sub, ink, theme)
            }))
            .into_any_element(),
        Block::Table {
            header,
            rows,
            aligns,
        } => {
            let plan = table_plan.unwrap_or_else(|| plan_table(header, rows, None, theme));
            render_table(header, rows, aligns, ix, salt, block_ix, ink, theme, &plan)
                .into_any_element()
        }
        Block::Image { alt, url } => {
            render_markdown_image(alt, url, ix, salt, block_ix, 0, theme).into_any_element()
        }
    }
}

/// A block-level image. Remote sources (the GitHub issue screenshots) load
/// through gpui's image cache; a load failure falls back to the alt text or a
/// quiet "image unavailable" note instead of leaving a hole. Clicking opens
/// the source in the browser so a private/expired URL is still reachable.
pub(crate) fn render_markdown_image(
    alt: &str,
    url: &str,
    ix: usize,
    salt: u64,
    block_ix: usize,
    sub: usize,
    theme: Theme,
) -> impl IntoElement {
    let url = url.to_string();
    let open = url.clone();
    let fallback_alt = alt.to_string();
    div().w_full().min_w_0().flex().child(
        img(url)
            .id(md_id(ix, salt, block_ix, sub))
            // `min_w_0` is load-bearing: a replaced element's automatic minimum
            // width is its intrinsic width, so without it `max_w_full` loses
            // and a large screenshot overflows the column and the rail.
            .min_w_0()
            .max_w_full()
            // Leave the height auto so gpui derives it from the decoded image
            // and taffy re-derives it from the aspect ratio once
            // `max_w_full` clamps the width. A definite height (including 0)
            // makes gpui compute the width *from* it instead — 0 × ratio —
            // and the loaded image collapses to nothing.
            .rounded(conversation::card_radius(&theme))
            .border_1()
            .border_color(theme.border)
            .object_fit(ObjectFit::Contain)
            .cursor_pointer()
            .with_fallback(move || markdown_image_fallback(&fallback_alt, theme))
            .on_click(move |_, _, cx| cx.open_url(&open)),
    )
}

/// The fallback shown when a markdown image cannot load: the alt text when it
/// says something, otherwise a muted "image unavailable" note.
pub(crate) fn markdown_image_fallback(alt: &str, theme: Theme) -> AnyElement {
    let label = if alt.trim().is_empty() {
        tr!("markdown.image_unavailable")
    } else {
        alt.to_string()
    };
    Role::Aside
        .of(&theme)
        .apply(
            div()
                .px(DynamicSpacing::Base08.px(&theme))
                .py(DynamicSpacing::Base08.px(&theme))
                .rounded(conversation::card_radius(&theme))
                .border_1()
                .border_color(theme.border)
                .bg(theme.overlay)
                .text_color(theme.text_muted),
        )
        .child(label)
        .into_any_element()
}

/// Paint `children` with their own preorder indices.
///
/// `ink` is the color for ordinary children (quote foreground inside a quote).
/// `body_ink` is the document body color. An alert keeps it even when a quote
/// is nested inside another quote; passing the quote's own ink would tint the
/// alert with the quote foreground.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_children(
    children: &[MdBlock],
    ix: usize,
    salt: u64,
    theme: Theme,
    ink: Hsla,
    body_ink: Hsla,
    copied_sections: CopiedSections,
    expanded_blocks: ExpandedBlocks,
    collapsible: bool,
    settled: bool,
    headings: Headings,
    scroller: MessageScrollerState,
) -> Vec<AnyElement> {
    children
        .iter()
        .map(|child| {
            let child_ink = if matches!(child.kind, Block::Alert(..)) {
                body_ink
            } else {
                ink
            };
            render_block(
                &child.kind,
                ix,
                salt,
                child.index as usize,
                theme,
                child_ink,
                body_ink,
                copied_sections.clone(),
                expanded_blocks.clone(),
                collapsible,
                settled,
                headings,
                scroller.clone(),
                None,
            )
        })
        .collect()
}

/// A GitHub-style callout: a tinted, rounded container with a semantic
/// icon + label and readable body copy. Deliberately no accent bar — the
/// tint, icon, and label carry the meaning without a heavy left edge.

pub(crate) fn render_alert(kind: AlertKind, body: Vec<AnyElement>, theme: Theme) -> impl IntoElement {
    let color = kind.color(theme);
    div()
        .w_full()
        .min_w_0()
        .rounded(conversation::card_radius(&theme))
        .bg(color.opacity(0.08))
        .px(DynamicSpacing::Base12.px(&theme))
        .py(DynamicSpacing::Base12.px(&theme))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base06.px(&theme))
        .child(
            div()
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base08.px(&theme))
                .child(glyph(kind.icon(), IconSize::Small.px(&theme), color))
                .child(
                    Role::Label
                        .of(&theme)
                        .apply(div().text_color(color))
                        .child(kind.label()),
                ),
        )
        .children(body)
}

/// Left padding for a list item `depth` levels in. Codex and Cursor hang the
/// marker at the measure's left edge and indent only the item text, so a
/// top-level bullet starts where a paragraph does and nesting adds one marker
/// step per level.
///
/// Known edge: the cell of a marker wider than one column (a five-digit ordered
/// number) grows past that step, but the depth step does not, so a child of
/// such an item can start left of its parent's text. The depth cap of two in
/// `markdown.rs` keeps this out of reach for real lists.
pub(crate) fn list_item_indent(theme: &Theme, depth: usize) -> Pixels {
    conversation::list_marker_width(theme) * depth as f32
}

/// Bullet / numbered item whose marker sits in a fixed column at the row's
/// left edge, with the text indented one column and wrapping there. GFM task
/// items swap the marker for a checkbox and mute checked text.
pub(crate) fn render_list_item(
    item: &ListItem,
    ix: usize,
    salt: u64,
    block_ix: usize,
    sub: usize,
    ink: Hsla,
    theme: Theme,
) -> AnyElement {
    let marker: AnyElement = match item.checked {
        Some(checked) => task_checkbox(checked, theme),
        None => {
            let text = if item.ordered {
                format!("{}.", item.number)
            } else {
                "•".to_string()
            };
            Role::Prose
                .of(&theme)
                // An ordered marker can be wider than the one-column cell
                // ("10.", "100."); nowrap keeps it on one line and the cell's
                // `min_w` lets it push the text instead of overdrawing it.
                .apply(div().whitespace_nowrap().text_color(if item.ordered {
                    theme.text_primary
                } else {
                    theme.text_muted
                }))
                .child(text)
                .into_any_element()
        }
    };
    // Completed tasks recede but stay above the 4.5:1 body-contrast floor.
    let text_color = if item.checked == Some(true) {
        theme.text_secondary
    } else {
        ink
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        // Codex and Cursor hang the marker at the measure's left edge and
        // indent only the text; nesting adds one marker step per level.
        .pl(list_item_indent(&theme, item.depth))
        .child(
            div()
                .flex_none()
                // One marker column by default; a wider ordered marker grows
                // the cell rather than wrapping or overdrawing the item text.
                .min_w(conversation::list_marker_width(&theme))
                .flex()
                .items_center()
                .justify_start()
                .child(marker),
        )
        .child(div().min_w_0().flex_1().child(paragraph_text(
            &item.text,
            Role::Prose.of(&theme),
            text_color,
            md_id(ix, salt, block_ix, sub),
            theme,
        )))
        .into_any_element()
}

/// GFM task-list checkbox: accent-filled check when done, hairline empty box
/// when open. The `action_fg` check color stays legible on the fill in both
/// appearances.
pub(crate) fn task_checkbox(checked: bool, theme: Theme) -> AnyElement {
    let mut box_ = div()
        .flex_none()
        .size(conversation::task_checkbox_size(&theme))
        .rounded(Radius::Small.px(&theme))
        .flex()
        .items_center()
        .justify_center();
    if checked {
        box_ = box_.bg(theme.accent).child(glyph(
            "icons/check.svg",
            IconSize::Indicator.px(&theme),
            theme.accent_fg,
        ));
    } else {
        box_ = box_.border_1().border_color(theme.border_strong);
    }
    div()
        // One body line plus a hair of slack, so the box centres on the
        // first line of the item's text.
        .h(DynamicSpacing::Base24.px(&theme) + DynamicSpacing::Base02.px(&theme))
        .flex()
        .items_center()
        .child(box_)
        .into_any_element()
}

/// Column widths for one table, in pixels, plus the border-box outer width.
///
/// `cols[i]` is the cell's border box (text plus horizontal padding). The
/// text wraps in `cols[i] - 2 * pad`. `outer` is `sum(cols) + 2` for the
/// border, capped at `available` when the caller has a pane width.
#[derive(Clone, Debug)]
pub(crate) struct TablePlan {
    pub(crate) cols: Vec<f32>,
    pub(crate) outer: f32,
}

/// Fit already-measured column boxes into `budget` (the pane width minus the
/// 2px border). `None` keeps the content widths. Columns never grow past
/// their content, and never shrink below `floor`.
pub(crate) fn fit_columns(content: &[i32], floor: i32, budget: Option<i32>) -> Vec<i32> {
    if content.is_empty() {
        return Vec::new();
    }
    let Some(budget) = budget else {
        return content.to_vec();
    };
    if budget <= 0 {
        return vec![floor; content.len()];
    }
    let sum: i32 = content.iter().sum();
    if sum <= budget {
        return content.to_vec();
    }
    let floors = floor.saturating_mul(content.len() as i32);
    if floors >= budget {
        return vec![floor; content.len()];
    }
    let excess = sum - budget;
    let shrinkable: Vec<i32> = content.iter().map(|width| (width - floor).max(0)).collect();
    let total: i32 = shrinkable.iter().sum();
    let mut widths: Vec<i32> = content
        .iter()
        .zip(&shrinkable)
        .map(|(width, slack)| {
            let share =
                (excess as i64 * i64::from(*slack) + i64::from(total) - 1) / i64::from(total);
            width - share as i32
        })
        .collect();
    let mut remainder = budget - widths.iter().sum::<i32>();
    while remainder > 0 {
        let Some(index) = widths
            .iter()
            .zip(content)
            .zip(&shrinkable)
            .enumerate()
            .filter(|(_, ((width, cap), _))| *width < *cap)
            .max_by_key(|(_, ((_, _), slack))| *slack)
            .map(|(index, _)| index)
        else {
            break;
        };
        widths[index] += 1;
        remainder -= 1;
    }
    widths
}

/// Longest unwrapped line in a cell, in pixels. Newlines are measured apart:
/// the shaper rejects them, and a `<br>` must not widen the column.
pub(crate) fn cell_line_width(text: &RichText, weight: FontWeight, theme: Theme) -> f32 {
    let size = f32::from(theme.ui_px(theme.type_scale.body));
    let (body, runs, _, _) = inline_runs(&text.spans, weight, theme.output_prose, theme);
    line_group_width(body.as_ref(), &runs, size)
}

pub(crate) fn line_group_width(body: &str, runs: &[TextRun], size: f32) -> f32 {
    if body.is_empty() {
        return 0.0;
    }
    let mut max_width = 0.0f32;
    let mut byte = 0usize;
    let mut run_ix = 0usize;
    let mut run_off = 0usize;
    while byte <= body.len() {
        let rest = body.get(byte..).unwrap_or("");
        let newline = rest.find('\n');
        let line_len = newline.unwrap_or(rest.len());
        let line = rest.get(..line_len).unwrap_or("");
        let mut line_runs = Vec::new();
        let mut need = line_len;
        while need > 0 && run_ix < runs.len() {
            let run = &runs[run_ix];
            let avail = run.len.saturating_sub(run_off);
            let take = avail.min(need);
            if take > 0 {
                line_runs.push(TextRun {
                    len: take,
                    ..run.clone()
                });
            }
            need -= take;
            run_off += take;
            if run_off >= run.len {
                run_ix += 1;
                run_off = 0;
            }
        }
        if !line.is_empty() {
            max_width = max_width.max(crate::text_measure::line_width_runs(line, size, &line_runs));
        }
        if newline.is_none() {
            break;
        }
        // The newline byte belongs to whichever run covered it.
        if run_ix < runs.len() {
            run_off += 1;
            if run_off >= runs[run_ix].len {
                run_ix += 1;
                run_off = 0;
            }
        }
        byte += line_len + 1;
        if byte > body.len() {
            break;
        }
    }
    max_width
}

pub(crate) fn plan_table(
    header: &[RichText],
    rows: &[Vec<RichText>],
    available: Option<f32>,
    theme: Theme,
) -> TablePlan {
    let columns = header
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if columns == 0 {
        return TablePlan {
            cols: Vec::new(),
            outer: 0.0,
        };
    }
    let pad = f32::from(DynamicSpacing::Base12.px(&theme));
    let em = f32::from(theme.ui_px(theme.type_scale.body));
    let floor = (2.0 * pad + 4.0 * em).ceil() as i32;
    let mut content = Vec::with_capacity(columns);
    for col in 0..columns {
        let mut longest = 0.0f32;
        if let Some(cell) = header.get(col) {
            longest = longest.max(cell_line_width(cell, weight::strong(), theme));
        }
        for row in rows {
            if let Some(cell) = row.get(col) {
                longest = longest.max(cell_line_width(cell, weight::base(), theme));
            }
        }
        let measured = (longest.ceil() + 2.0 * pad + 1.0).ceil() as i32;
        content.push(measured.max(floor));
    }
    let budget = available.map(|width| (width - 2.0).floor() as i32);
    let fitted = fit_columns(&content, floor, budget);
    let sum: i32 = fitted.iter().sum();
    let outer = match available {
        Some(width) => ((sum as f32) + 2.0).min(width.max(0.0)),
        None => (sum as f32) + 2.0,
    };
    TablePlan {
        cols: fitted.into_iter().map(|width| width as f32).collect(),
        outer,
    }
}

/// GFM table: outer border, semibold header, dividers, columns fitted to the
/// pane from shaped text (`th`/`td` markdown-table styling).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_table(
    header: &[RichText],
    rows: &[Vec<RichText>],
    aligns: &[TableAlign],
    ix: usize,
    salt: u64,
    block_ix: usize,
    ink: Hsla,
    theme: Theme,
    plan: &TablePlan,
) -> AnyElement {
    let widths = &plan.cols;
    let columns = widths.len();
    if columns == 0 {
        return div().into_any_element();
    }
    let table_width: f32 = widths.iter().sum();
    let empty = RichText::default();
    let make_cell = |text: &RichText,
                     col: usize,
                     strong: bool,
                     align: TableAlign,
                     sub: usize,
                     salt: u64,
                     theme: Theme| {
        div()
            .flex_none()
            .w(px(widths[col]))
            .min_w_0()
            .px(DynamicSpacing::Base12.px(&theme))
            .py(DynamicSpacing::Base08.px(&theme))
            .text_align(align.text_align())
            .child(paragraph_text(
                text,
                TextRole {
                    weight: if strong {
                        weight::strong()
                    } else {
                        weight::base()
                    },
                    ..Role::Prose.of(&theme)
                },
                ink,
                // Table cells get their own id namespace: `md_id`'s 8-bit
                // `sub` overflows for taller tables and would collide with
                // other blocks (selection keys depend on unique ids).
                ElementId::NamedInteger(
                    "md-table".into(),
                    ((ix as u64) << 40)
                        | ((salt & 0xffff) << 24)
                        | ((block_ix as u64) << 16)
                        | (sub as u64 & 0xffff),
                ),
                theme,
            ))
    };
    let align_at = |col: usize| aligns.get(col).copied().unwrap_or_default();
    let mut inner = div()
        .flex_none()
        // Keep the actual content extent for horizontal scrolling. Neither
        // the table nor its last column should grow into unused space.
        .w(px(table_width))
        .flex()
        .flex_col();
    inner = inner.child(
        div()
            .w_full()
            .flex_none()
            .flex()
            .bg(theme.overlay)
            .children((0..columns).map(|col| {
                make_cell(
                    header.get(col).unwrap_or(&empty),
                    col,
                    true,
                    align_at(col),
                    col,
                    salt,
                    theme,
                )
            })),
    );
    for (row_ix, row) in rows.iter().enumerate() {
        inner = inner.child(
            div()
                .w_full()
                .flex_none()
                .flex()
                .border_t_1()
                .border_color(theme.border)
                .children((0..columns).map(|col| {
                    make_cell(
                        row.get(col).unwrap_or(&empty),
                        col,
                        false,
                        align_at(col),
                        64 + (row_ix * 64) + col,
                        salt,
                        theme,
                    )
                })),
        );
    }
    div()
        .debug_selector(|| "md-table-frame".into())
        .w(px(plan.outer))
        .max_w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(conversation::card_radius(&theme))
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .id(ElementId::NamedInteger(
                    "table-scroll".into(),
                    ((ix as u64) << 40) | ((salt & 0xffff) << 24) | ((block_ix as u64) << 8),
                ))
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .child(inner),
        )
        .into_any_element()
}
