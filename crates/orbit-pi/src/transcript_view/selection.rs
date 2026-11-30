//! Cross-block text selection: hit-testing, word/line snapping, the
//! [`SelectableText`] element every text leaf paints through, and the
//! right-click copy menu. A leaf — it calls into no other transcript module, so
//! [`TextScope`] and [`SelectableText`] always live in the same file.

use std::{cell::RefCell, collections::HashMap, ops::Range, rc::Rc, time::{Duration, Instant}};
use unicode_segmentation::UnicodeSegmentation;
use gpui::{
    AnyElement,
    App,
    Bounds,
    ClipboardItem,
    CursorStyle,
    DispatchPhase,
    Element,
    ElementId,
    GlobalElementId,
    Hitbox,
    HitboxBehavior,
    Hsla,
    InspectorElementId,
    LayoutId,
    MouseButton,
    MouseDownEvent,
    MouseMoveEvent,
    MouseUpEvent,
    Pixels,
    SharedString,
    StyledText,
    TextLayout,
    TextRun,
    TransformationMatrix,
    Window,
    anchored,
    deferred,
    div,
    point,
    prelude::*,
    px,
};
use crate::app::{picker_entry, picker_surface};
use crate::theme::{Theme, ThemeMode};
use crate::theme::tokens::{DynamicSpacing, context_menu, picker, popover};


/// One rendered text block from the last painted frame, in visual order.
/// Registered by [`SelectableText`] so the transcript panel's mouse handlers
/// can hit-test a window position to a (block, byte offset) without owning
/// the layout themselves.
pub(crate) struct TextBlock {
    pub(crate) key: ElementId,
    /// The block's plain text — what a selection contributes to the clipboard.
    pub(crate) text: SharedString,
    /// Message this block rendered from — right-click "Copy Message" target.
    pub(crate) message_ix: usize,
    /// Link ranges inside `text` (markdown links), resolved on a plain click.
    pub(crate) links: Vec<(Range<usize>, String)>,
    pub(crate) layout: TextLayout,
    pub(crate) bounds: Bounds<Pixels>,
}

/// A block captured when a selection began; the selection's `blocks` list is
/// the visual order at that moment, so copying does not depend on later
/// frames or virtualization.
pub(crate) struct SelectedBlock {
    pub(crate) key: ElementId,
    pub(crate) text: SharedString,
}

/// One endpoint of a selection: index into [`Selection::blocks`] plus a byte
/// offset into that block's text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SelectPoint {
    pub(crate) block: usize,
    pub(crate) offset: usize,
}

/// How far a press-and-drag grows. Character is a plain click; word and line
/// are the double- and triple-click grains, and stay in force until mouse-up
/// so a twitch does not collapse the span back to a caret.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectGranularity {
    Character,
    Word,
    Line,
}

/// The span a word or line press started on. Drags snap against this instead
/// of the raw caret, matching Pi's `selectionInitialRange`.
#[derive(Clone, Copy)]
pub(crate) struct SelectionOrigin {
    pub(crate) block: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// An active cross-block selection. Intermediate blocks are fully selected;
/// only the anchor and focus blocks carry partial ranges.
pub(crate) struct Selection {
    pub(crate) blocks: Vec<SelectedBlock>,
    pub(crate) anchor: SelectPoint,
    pub(crate) focus: SelectPoint,
    pub(crate) granularity: SelectGranularity,
    /// Set for word and line presses; character drags leave it empty.
    pub(crate) initial: Option<SelectionOrigin>,
}

impl Selection {
    pub(crate) fn normalized(&self) -> (SelectPoint, SelectPoint) {
        if (self.focus.block, self.focus.offset) < (self.anchor.block, self.anchor.offset) {
            (self.focus, self.anchor)
        } else {
            (self.anchor, self.focus)
        }
    }
}

/// The right-click menu over transcript text: `Copy Selection` reads the live
/// selection, `Copy Message` carries the message text captured on open.
#[derive(Clone)]
pub(crate) struct TextMenu {
    pub(crate) position: gpui::Point<Pixels>,
    pub(crate) message_text: String,
}

/// What a surface has to hand the selection protocol so `Copy Message` can
/// resolve a block's message index: its own data source, by index. The
/// transcript passes its live message list, the subagent dock its inspect
/// window — this leaf never learns either type.
pub(crate) type MessageText = Rc<dyn Fn(usize) -> String>;

/// Element ids of the right-click menu. The transcript panel and the subagent
/// dock paint the same menu with their own selection state; separate ids keep
/// both trees valid in one window.
#[derive(Clone, Copy)]
pub(crate) struct TextMenuIds {
    pub(crate) menu: &'static str,
    pub(crate) copy_selection: &'static str,
    pub(crate) copy_message: &'static str,
}

pub(crate) const TRANSCRIPT_MENU_IDS: TextMenuIds = TextMenuIds {
    menu: "transcript-text-menu",
    copy_selection: "transcript-copy-selection",
    copy_message: "transcript-copy-message",
};

/// The dock's menu: same items, its own block ids.
pub(crate) const DOCK_MENU_IDS: TextMenuIds = TextMenuIds {
    menu: "subagent-text-menu",
    copy_selection: "subagent-copy-selection",
    copy_message: "subagent-copy-message",
};

/// Shared text-selection state — one per transcript, cloned into every text
/// element and the panel's mouse handlers so all of them see the same drag.
pub(crate) struct TextSelection {
    /// Blocks registered by the current frame's paint, in visual order.
    pub(crate) blocks: Vec<TextBlock>,
    /// Key -> index into [`TextSelection::blocks`] (dedupe + lookup).
    pub(crate) index: HashMap<ElementId, usize>,
    /// Bumped once per transcript render; the first block painted after a
    /// bump drops the previous frame's registrations.
    pub(crate) frame: u64,
    pub(crate) painted_frame: u64,
    pub(crate) selection: Option<Selection>,
    pub(crate) dragging: bool,
    /// The drag moved away from the anchor — mouse-up is not a link click.
    pub(crate) moved: bool,
    /// The press that started the drag, for link resolution on release.
    /// Word and line presses leave this empty so mouse-up does not open a link.
    pub(crate) down: Option<(ElementId, usize)>,
    /// Previous text press, for the 1-2-3 click cycle. GPUI's `click_count`
    /// ignores word identity and never wraps back to a single click.
    pub(crate) last_click: Option<LastClick>,
    pub(crate) menu: Option<TextMenu>,
}

/// One text press remembered long enough to recognize a double- or triple-click.
pub(crate) struct LastClick {
    pub(crate) at: Instant,
    pub(crate) count: usize,
    pub(crate) block: ElementId,
    pub(crate) line_start: usize,
    pub(crate) line_end: usize,
    pub(crate) word_start: usize,
    pub(crate) word_end: usize,
}

pub(crate) type TextSelectionState = Rc<RefCell<TextSelection>>;

impl TextSelection {
    pub(crate) fn new() -> Self {
        Self {
            blocks: Vec::new(),
            index: HashMap::new(),
            frame: 0,
            painted_frame: 0,
            selection: None,
            dragging: false,
            moved: false,
            down: None,
            last_click: None,
            menu: None,
        }
    }

    /// Start a new render frame: blocks registered by the next paint replace
    /// the previous frame's registrations.
    pub(crate) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    pub(crate) fn register(&mut self, block: TextBlock) {
        if self.painted_frame != self.frame {
            self.painted_frame = self.frame;
            self.blocks.clear();
            self.index.clear();
        }
        match self.index.get(&block.key).copied() {
            Some(existing) => self.blocks[existing] = block,
            None => {
                self.index.insert(block.key.clone(), self.blocks.len());
                self.blocks.push(block);
            }
        }
    }

    /// Index and byte offset of the text under `position`: the containing
    /// block, or the nearest one when the pointer sits in a gutter.
    ///
    /// The bool is set when the pointer is past that row's last glyph.
    /// `index_for_position` then returns the next row's first byte, which
    /// word and line hits must step back from. Character drags keep it.
    pub(crate) fn hit(&self, position: gpui::Point<Pixels>) -> Option<(usize, usize, bool)> {
        let index = self
            .blocks
            .iter()
            .position(|block| block.bounds.contains(&position))
            .or_else(|| self.nearest_block(position))?;
        let block = &self.blocks[index];
        let local = point(
            position.x.clamp(block.bounds.left(), block.bounds.right()),
            position.y.clamp(block.bounds.top(), block.bounds.bottom()),
        );
        let (offset, past_end) = match block.layout.index_for_position(local) {
            Ok(offset) => (offset, false),
            Err(offset) => {
                // Err is either shy of the row or past its glyphs. The caret
                // for a past-the-end hit sits at or left of the pointer.
                let past_end = match block.layout.position_for_index(offset) {
                    Some(caret) => local.x >= caret.x,
                    None => true,
                };
                (offset, past_end)
            }
        };
        Some((index, offset.min(block.text.len()), past_end))
    }

    pub(crate) fn nearest_block(&self, position: gpui::Point<Pixels>) -> Option<usize> {
        self.blocks
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let da = gutter_distance(a, position);
                let db = gutter_distance(b, position);
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(index, _)| index)
    }

    pub(crate) fn begin_selection(&mut self, position: gpui::Point<Pixels>) {
        self.begin_selection_at(position, Instant::now());
    }

    /// Press at `position`. A hit inside a text block cycles click count the
    /// way Pi's `getClickCount` does; a press in the gutter clears that count
    /// and keeps the character drag (nearest block), without starting a word.
    pub(crate) fn begin_selection_at(&mut self, position: gpui::Point<Pixels>, now: Instant) {
        self.menu = None;
        self.moved = false;
        self.down = None;
        let inside = self
            .blocks
            .iter()
            .position(|block| block.bounds.contains(&position));
        let Some((hit_index, offset, past_end)) = self.hit(position) else {
            self.last_click = None;
            self.selection = None;
            self.dragging = false;
            return;
        };
        // A gutter press still starts a character drag on the nearest block,
        // but it is not a click on a word, so the 1-2-3 count resets.
        let Some(index) = inside else {
            self.last_click = None;
            self.place_character(hit_index, offset);
            return;
        };
        let text = self.blocks[index].text.clone();
        let probe = unit_probe(&text, offset, past_end);
        let word = word_range_at(&text, probe);
        if word.is_empty() {
            self.last_click = None;
            self.place_character(index, offset);
            return;
        }
        let line = visual_line_range(&text, &self.blocks[index].layout, probe);
        let count = self.note_click(index, &word, &line, now);
        match count {
            2 => self.place_unit(index, word, SelectGranularity::Word),
            3 => self.place_unit(index, line, SelectGranularity::Line),
            _ => self.place_character(index, offset),
        }
    }

    pub(crate) fn note_click(
        &mut self,
        index: usize,
        word: &Range<usize>,
        line: &Range<usize>,
        now: Instant,
    ) -> usize {
        let key = self.blocks[index].key.clone();
        let count = next_click_count(self.last_click.as_ref(), now, &key, line, word);
        self.last_click = Some(LastClick {
            at: now,
            count,
            block: key,
            line_start: line.start,
            line_end: line.end,
            word_start: word.start,
            word_end: word.end,
        });
        count
    }

    pub(crate) fn snapshot_blocks(&self) -> Vec<SelectedBlock> {
        self.blocks
            .iter()
            .map(|block| SelectedBlock {
                key: block.key.clone(),
                text: block.text.clone(),
            })
            .collect()
    }

    pub(crate) fn place_character(&mut self, index: usize, offset: usize) {
        let key = self.blocks[index].key.clone();
        let point = SelectPoint {
            block: index,
            offset,
        };
        self.down = Some((key, offset));
        self.selection = Some(Selection {
            blocks: self.snapshot_blocks(),
            anchor: point,
            focus: point,
            granularity: SelectGranularity::Character,
            initial: None,
        });
        self.dragging = true;
    }

    /// Word or line press. `down` stays empty: the release must not open a link.
    pub(crate) fn place_unit(&mut self, index: usize, range: Range<usize>, granularity: SelectGranularity) {
        self.down = None;
        self.selection = Some(Selection {
            blocks: self.snapshot_blocks(),
            anchor: SelectPoint {
                block: index,
                offset: range.start,
            },
            focus: SelectPoint {
                block: index,
                offset: range.end,
            },
            granularity,
            initial: Some(SelectionOrigin {
                block: index,
                start: range.start,
                end: range.end,
            }),
        });
        self.dragging = true;
    }

    pub(crate) fn extend_selection(&mut self, position: gpui::Point<Pixels>) {
        if !self.dragging {
            return;
        }
        let Some((index, offset, past_end)) = self.hit(position) else {
            return;
        };
        let key = self.blocks[index].key.clone();
        let granularity = self
            .selection
            .as_ref()
            .map(|selection| selection.granularity);
        let Some(granularity) = granularity else {
            return;
        };
        let Some(target) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.blocks.iter().position(|block| block.key == key))
        else {
            return;
        };
        if granularity == SelectGranularity::Character {
            let Some(selection) = self.selection.as_mut() else {
                return;
            };
            let next = SelectPoint {
                block: target,
                offset,
            };
            if next != selection.anchor {
                self.moved = true;
            }
            selection.focus = next;
            return;
        }
        let text = self
            .selection
            .as_ref()
            .map(|selection| selection.blocks[target].text.clone());
        let Some(text) = text else {
            return;
        };
        let probe = unit_probe(&text, offset, past_end);
        let unit = if granularity == SelectGranularity::Word {
            word_range_at(&text, probe)
        } else {
            let live = &self.blocks[index];
            if live.text.as_ref() == text.as_ref() {
                visual_line_range(&text, &live.layout, probe)
            } else {
                logical_line_range(&text, probe)
            }
        };
        self.retarget_unit(target, unit);
    }

    /// Move the word or line selection so `unit` is the end under the pointer.
    pub(crate) fn retarget_unit(&mut self, target_block: usize, unit: Range<usize>) {
        if unit.is_empty() {
            return;
        }
        let Some(selection) = self.selection.as_mut() else {
            return;
        };
        if target_block >= selection.blocks.len() {
            return;
        }
        let Some(origin) = selection.initial else {
            let next = SelectPoint {
                block: target_block,
                offset: unit.start,
            };
            if next != selection.anchor {
                self.moved = true;
            }
            selection.focus = next;
            return;
        };
        let (anchor, focus) = snap_to_unit(origin, target_block, unit);
        if anchor != selection.anchor || focus != selection.focus {
            self.moved = true;
        }
        selection.anchor = anchor;
        selection.focus = focus;
    }

    /// End a drag; a press that never moved resolves to the link under it.
    pub(crate) fn finish_selection(&mut self) -> Option<String> {
        self.dragging = false;
        if self.moved {
            return None;
        }
        let (key, offset) = self.down.take()?;
        let block = self.blocks.iter().find(|block| block.key == key)?;
        block
            .links
            .iter()
            .find(|(range, _)| range.contains(&offset))
            .map(|(_, url)| url.clone())
    }

    pub(crate) fn clear_selection(&mut self) -> bool {
        let had = self.selection.take().is_some();
        self.dragging = false;
        self.down = None;
        self.moved = false;
        self.last_click = None;
        had
    }

    /// Drop the selection and any open menu (session switch, outside click).
    pub(crate) fn clear(&mut self) {
        self.clear_selection();
        self.menu = None;
    }

    /// Message index of the block under `position` (context menu). A press in
    /// the row padding between blocks still counts when it lands close to one.
    pub(crate) fn message_at(&self, position: gpui::Point<Pixels>) -> Option<usize> {
        if let Some(index) = self
            .blocks
            .iter()
            .position(|block| block.bounds.contains(&position))
        {
            return Some(self.blocks[index].message_ix);
        }
        let (index, distance) = self
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (index, gutter_distance(block, position)))
            .min_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))?;
        (distance < 24.).then(|| self.blocks[index].message_ix)
    }

    /// Byte range of this block that is selected, clamped to its current
    /// text and snapped to char boundaries (the text can shrink mid-stream).
    pub(crate) fn range_for(&self, key: &ElementId, text: &str) -> Option<Range<usize>> {
        let selection = self.selection.as_ref()?;
        let (start, end) = selection.normalized();
        let index = selection
            .blocks
            .iter()
            .position(|block| &block.key == key)?;
        if index < start.block || index > end.block {
            return None;
        }
        let from = if index == start.block {
            byte_boundary(text, start.offset)
        } else {
            0
        };
        let to = if index == end.block {
            byte_boundary(text, end.offset)
        } else {
            text.len()
        };
        (from < to).then_some(from..to)
    }

    /// The selected text, one line per selected block (the clipboard form).
    pub(crate) fn selected_text(&self) -> Option<String> {
        let selection = self.selection.as_ref()?;
        let (start, end) = selection.normalized();
        if start == end {
            return None;
        }
        let mut parts: Vec<&str> = Vec::new();
        for (index, block) in selection.blocks.iter().enumerate() {
            if index < start.block || index > end.block {
                continue;
            }
            let from = if index == start.block {
                byte_boundary(&block.text, start.offset)
            } else {
                0
            };
            let to = if index == end.block {
                byte_boundary(&block.text, end.offset)
            } else {
                block.text.len()
            };
            if from < to {
                parts.push(&block.text[from..to]);
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n"))
        }
    }
}

pub(crate) fn gutter_distance(block: &TextBlock, position: gpui::Point<Pixels>) -> f32 {
    let dx: f32 = (position.x - position.x.clamp(block.bounds.left(), block.bounds.right()))
        .abs()
        .into();
    let dy: f32 = (position.y - position.y.clamp(block.bounds.top(), block.bounds.bottom()))
        .abs()
        .into();
    dx + dy
}

/// Snap a byte offset back to a char boundary (layout offsets are glyph
/// boundaries already; this guards stale offsets from a streaming edit).
pub(crate) fn byte_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Pi fullscreen selection waits this long between presses (`DOUBLE_CLICK_INTERVAL_MS`).
pub(crate) const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(500);

/// iTerm2's default "characters considered part of a word", which Pi copies
/// for fullscreen mouse selection.
pub(crate) fn is_word_joiner(c: char) -> bool {
    matches!(c, '/' | '-' | '+' | '\\' | '~' | '_' | '.')
}

/// One UAX #29 word-break segment, plus whether Pi would treat it as part of
/// a selectable run.
pub(crate) struct WordSegment {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) selectable: bool,
    pub(crate) joiner: bool,
}

/// Word span under `offset`, matching Pi TUI `getWordSelection`: split on
/// UAX #29, then merge a segment into its neighbors when both sides are
/// selectable and at least one is a joiner. A click on whitespace or other
/// punctuation stays on that segment.
pub(crate) fn word_range_at(text: &str, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let segments = word_segments(text);
    let probe = probe_offset(text, offset);
    let Some(index) = segments
        .iter()
        .position(|segment| probe >= segment.start && probe < segment.end)
    else {
        return probe..probe;
    };
    let mut start = segments[index].start;
    let mut end = segments[index].end;
    let mut cursor = index;
    while cursor > 0 && can_join_words(&segments[cursor - 1], &segments[cursor]) {
        cursor -= 1;
        start = segments[cursor].start;
    }
    cursor = index;
    while cursor + 1 < segments.len() && can_join_words(&segments[cursor], &segments[cursor + 1]) {
        cursor += 1;
        end = segments[cursor].end;
    }
    start..end
}

pub(crate) fn word_segments(text: &str) -> Vec<WordSegment> {
    text.split_word_bound_indices()
        .map(|(start, piece)| {
            let joiner = is_joiner_segment(piece);
            WordSegment {
                start,
                end: start + piece.len(),
                // Letters and digits, or a run of joiners. A segmenter that
                // glues `--` into one piece still joins `a--b`.
                selectable: joiner || piece.chars().any(|c| c.is_alphanumeric()),
                joiner,
            }
        })
        .collect()
}

/// True when every character is a word joiner. Pi asks this of a one-character
/// segment; a run of the same joiners is the same answer when the segmenter
/// does not split them.
pub(crate) fn is_joiner_segment(piece: &str) -> bool {
    let mut chars = piece.chars();
    match chars.next() {
        Some(first) if is_word_joiner(first) => chars.all(is_word_joiner),
        _ => false,
    }
}

pub(crate) fn can_join_words(left: &WordSegment, right: &WordSegment) -> bool {
    left.selectable && right.selectable && (left.joiner || right.joiner)
}

/// Offset used for a word or line hit. A pointer past the row's glyphs is
/// reported as the next row's first byte; step back one character so the
/// unit stays on the row under the pointer. Character drags do not use this.
pub(crate) fn unit_probe(text: &str, offset: usize, past_end: bool) -> usize {
    let offset = offset.min(text.len());
    if !past_end || offset == 0 {
        return offset;
    }
    let offset = byte_boundary(text, offset);
    text[..offset]
        .char_indices()
        .next_back()
        .map(|(index, _)| index)
        .unwrap_or(offset)
}

/// Caret at the end of the text belongs to the last character, so a click
/// past the final glyph still selects that word.
pub(crate) fn probe_offset(text: &str, offset: usize) -> usize {
    let offset = byte_boundary(text, offset);
    if offset < text.len() {
        return offset;
    }
    text.char_indices()
        .next_back()
        .map(|(index, _)| index)
        .unwrap_or(0)
}

/// The logical line around `offset`, excluding its trailing newline.
pub(crate) fn logical_line_range(text: &str, offset: usize) -> Range<usize> {
    let offset = byte_boundary(text, offset);
    let start = text[..offset]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let end = text[offset..]
        .find('\n')
        .map(|index| offset + index)
        .unwrap_or(text.len());
    start..end
}

/// The wrapped row containing `offset`. Boundaries come from the laid-out
/// line; a layout that is not ready falls back to the logical line.
pub(crate) fn visual_line_range(text: &str, layout: &TextLayout, offset: usize) -> Range<usize> {
    let logical = logical_line_range(text, offset);
    if logical.is_empty() {
        return logical;
    }
    let Some(wrapped) = layout.line_layout_for_index(offset.min(text.len())) else {
        return logical;
    };
    let local = offset.min(text.len()).saturating_sub(logical.start);
    let mut start = 0usize;
    let mut end = wrapped.len().min(logical.len());
    for boundary in wrapped.wrap_boundaries() {
        let Some(run) = wrapped.unwrapped_layout.runs.get(boundary.run_ix) else {
            continue;
        };
        let Some(glyph) = run.glyphs.get(boundary.glyph_ix) else {
            continue;
        };
        if local < glyph.index {
            end = glyph.index;
            break;
        }
        start = glyph.index;
    }
    let abs_start = logical.start + start;
    let abs_end = (logical.start + end).min(logical.end);
    if abs_start < abs_end {
        abs_start..abs_end
    } else {
        logical
    }
}

/// Pi's `getClickCount`: same block, same visual line, same word, within
/// [`DOUBLE_CLICK_INTERVAL`]. The count cycles 1 → 2 → 3 → 1.
pub(crate) fn next_click_count(
    previous: Option<&LastClick>,
    now: Instant,
    block: &ElementId,
    line: &Range<usize>,
    word: &Range<usize>,
) -> usize {
    match previous {
        Some(previous)
            if now.saturating_duration_since(previous.at) <= DOUBLE_CLICK_INTERVAL
                && &previous.block == block
                && previous.line_start == line.start
                && previous.line_end == line.end
                && previous.word_start == word.start
                && previous.word_end == word.end =>
        {
            (previous.count % 3) + 1
        }
        _ => 1,
    }
}

/// Anchor and focus after a word- or line-granularity drag. Staying inside
/// the original span keeps it whole; moving past either end takes that end
/// of the unit under the pointer.
pub(crate) fn snap_to_unit(
    origin: SelectionOrigin,
    target_block: usize,
    target: Range<usize>,
) -> (SelectPoint, SelectPoint) {
    let before = target_block < origin.block
        || (target_block == origin.block && target.start < origin.start);
    if before {
        (
            SelectPoint {
                block: origin.block,
                offset: origin.end,
            },
            SelectPoint {
                block: target_block,
                offset: target.start,
            },
        )
    } else {
        (
            SelectPoint {
                block: origin.block,
                offset: origin.start,
            },
            SelectPoint {
                block: target_block,
                offset: target.end,
            },
        )
    }
}

/// Split `runs` so the selected byte range carries the selection wash as a
/// run background — gpui paints run backgrounds itself, so the highlight
/// needs no separate layout math and never reflows text.
pub(crate) fn highlight_runs(
    runs: Vec<TextRun>,
    range: Option<Range<usize>>,
    color: Hsla,
) -> Vec<TextRun> {
    let Some(range) = range else {
        return runs;
    };
    if range.is_empty() {
        return runs;
    }
    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut offset = 0usize;
    for run in runs {
        let start = offset;
        let end = offset + run.len;
        offset = end;
        let hi_from = range.start.max(start);
        let hi_to = range.end.min(end);
        if hi_from >= hi_to {
            out.push(run);
            continue;
        }
        if hi_from > start {
            out.push(TextRun {
                len: hi_from - start,
                ..run.clone()
            });
        }
        out.push(TextRun {
            len: hi_to - hi_from,
            background_color: Some(color),
            ..run.clone()
        });
        if hi_to < end {
            out.push(TextRun {
                len: end - hi_to,
                ..run
            });
        }
    }
    out
}

pub(crate) fn selection_color(theme: Theme) -> Hsla {
    theme.accent.opacity(if theme.mode == ThemeMode::Dark {
        0.30
    } else {
        0.20
    })
}

thread_local! {
    /// The active selectable-text scope, set while a transcript row's element
    /// tree is built. `None` outside the transcript (the skills viewer), where
    /// prose keeps the plain clickable [`InteractiveText`].
    static TEXT_SCOPE: RefCell<Option<TextScope>> = const { RefCell::new(None) };
}

#[derive(Clone)]
pub(crate) struct TextScope {
    pub(crate) state: TextSelectionState,
    pub(crate) message_ix: usize,
}

pub(crate) struct TextScopeGuard(Option<TextScope>);

impl TextScopeGuard {
    pub(crate) fn enter(scope: TextScope) -> Self {
        Self(TEXT_SCOPE.with(|current| current.replace(Some(scope))))
    }
}

impl Drop for TextScopeGuard {
    fn drop(&mut self) {
        TEXT_SCOPE.with(|current| current.replace(self.0.take()));
    }
}

pub(crate) fn text_scope() -> Option<TextScope> {
    TEXT_SCOPE.with(|current| current.borrow().clone())
}

/// A [`StyledText`] that registers itself with the transcript's selection
/// state so the panel can hit-test it. Styling comes from the caller's wrapper
/// div, exactly as with a bare [`StyledText`].
pub(crate) struct SelectableText {
    pub(crate) key: ElementId,
    pub(crate) text: StyledText,
    /// Plain text this block contributes to the clipboard.
    pub(crate) plain: SharedString,
    pub(crate) links: Vec<(Range<usize>, String)>,
    /// Byte ranges whose font glyph is blanked and replaced by a hugeicon
    /// painted over the reserved space — the external-link arrow after a
    /// bare URL in prose.
    pub(crate) marks: Vec<Range<usize>>,
    pub(crate) mark_color: Hsla,
    pub(crate) mark_size: Pixels,
    pub(crate) scope: Option<TextScope>,
}

impl SelectableText {
    pub(crate) fn new(
        key: ElementId,
        text: StyledText,
        plain: SharedString,
        links: Vec<(Range<usize>, String)>,
        scope: Option<TextScope>,
    ) -> Self {
        Self {
            key,
            text,
            plain,
            links,
            marks: Vec::new(),
            mark_color: Hsla::transparent_black(),
            mark_size: px(0.),
            scope,
        }
    }

    /// Paint the given byte ranges as hugeicon arrows in `color`; their font
    /// glyphs must already be invisible (see [`hide_autolink_marks`]).
    pub(crate) fn with_marks(mut self, marks: Vec<Range<usize>>, color: Hsla, size: Pixels) -> Self {
        self.marks = marks;
        self.mark_color = color;
        self.mark_size = size;
        self
    }
}

/// Draw the hugeicon external-link arrow over the glyph space an autolink
/// reserves. `range` covers just the arrow character: the runs keep its
/// advance (so the mark stays part of the clickable link and the copied
/// selection), while the icon centers on the box where the font glyph sat.
pub(crate) fn paint_link_mark(
    layout: &TextLayout,
    range: &Range<usize>,
    color: Hsla,
    size: Pixels,
    window: &mut Window,
    cx: &App,
) {
    let Some(start) = layout.position_for_index(range.start) else {
        return;
    };
    // A mark that wrapped alone still sits on its own line; the end position
    // must share it for the box to be the arrow's, not a whole row's.
    let center_x = match layout.position_for_index(range.end) {
        Some(end) if end.y == start.y => (start.x + end.x) * 0.5,
        _ => start.x + size * 0.5,
    };
    let top = start.y + (layout.line_height() - size) * 0.5;
    let bounds = Bounds::new(point(center_x - size * 0.5, top), gpui::size(size, size));
    let _ = window.paint_svg(
        bounds,
        "icons/arrow-up-right.svg".into(),
        None,
        TransformationMatrix::unit(),
        color,
        cx,
    );
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, TextLayout);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> (Hitbox, TextLayout) {
        self.text
            .prepaint(None, inspector_id, bounds, &mut (), window, cx);
        let layout = self.text.layout().clone();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        (hitbox, layout)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        (hitbox, layout): &mut (Hitbox, TextLayout),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
        for mark in &self.marks {
            paint_link_mark(layout, mark, self.mark_color, self.mark_size, window, cx);
        }
        if let Some(scope) = self.scope.as_ref() {
            // The cursor rides this block's own hitbox: an I-beam over text,
            // a hand on links. A block's request wins only while the pointer
            // is actually on the text, so in-row buttons keep their pointer.
            if hitbox.is_hovered(window) {
                let position = window.mouse_position();
                let offset = match layout.index_for_position(position) {
                    Ok(offset) | Err(offset) => offset,
                };
                let over_link = self.links.iter().any(|(range, _)| range.contains(&offset));
                let style = if over_link {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::IBeam
                };
                window.set_cursor_style(style, hitbox);
            }
            scope.state.borrow_mut().register(TextBlock {
                key: self.key.clone(),
                text: self.plain.clone(),
                message_ix: scope.message_ix,
                links: self.links.clone(),
                layout: layout.clone(),
                bounds,
            });
        }
    }
}

impl IntoElement for SelectableText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Register one surface's mouse handlers: drag-select (cross-block),
/// right-click menu, link clicks, and click-outside clearing. The canvas
/// listener receives every window mouse event, so a drag that leaves the
/// surface keeps updating (clamped to the nearest text block). `state` is that
/// surface's own selection cell — two surfaces never share one (D4) — and
/// `message_text` is how its `Copy Message` resolves a block's message index.
pub(crate) fn register_text_selection(
    state: TextSelectionState,
    message_text: MessageText,
    bounds: Bounds<Pixels>,
    hitbox: Hitbox,
    window: &mut Window,
) {
    window.on_mouse_event({
        let state = state.clone();
        move |event: &MouseDownEvent, phase, window, _| {
            if phase != DispatchPhase::Capture || !hitbox.is_hovered(window) {
                return;
            }
            let menu_open = state.borrow().menu.is_some();
            match event.button {
                MouseButton::Left => {
                    // The open menu owns the next press; its outside-click
                    // handler dismisses it without disturbing the selection.
                    if menu_open {
                        return;
                    }
                    state.borrow_mut().begin_selection(event.position);
                    window.refresh();
                }
                MouseButton::Right => {
                    let Some(message_ix) = state.borrow().message_at(event.position) else {
                        return;
                    };
                    state.borrow_mut().menu = Some(TextMenu {
                        position: event.position,
                        message_text: message_text(message_ix),
                    });
                    window.refresh();
                }
                _ => {}
            }
        }
    });
    window.on_mouse_event({
        let state = state.clone();
        move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Capture || !state.borrow().dragging {
                return;
            }
            state.borrow_mut().extend_selection(event.position);
            window.refresh();
        }
    });
    window.on_mouse_event({
        let state = state.clone();
        move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            let url = state.borrow_mut().finish_selection();
            if let Some(url) = url {
                cx.open_url(&url);
            }
            window.refresh();
        }
    });
    window.on_mouse_event({
        let state = state.clone();
        move |event: &MouseDownEvent, phase, window, _| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            if bounds.contains(&event.position) {
                return;
            }
            if state.borrow_mut().clear_selection() {
                window.refresh();
            }
        }
    });
}

/// The right-click menu: `Copy Selection` (disabled without one) and
/// `Copy Message` (the clicked message's full text). Wears the branch
/// selector's picker shell, like every other dropdown in the app. `ids`
/// namespaces the element ids per surface (transcript panel, subagent dock).
pub(crate) fn text_selection_menu(
    menu: &TextMenu,
    state: TextSelectionState,
    theme: Theme,
    ids: TextMenuIds,
) -> AnyElement {
    let selected = state.borrow().selected_text();
    let copy_selection = selected.clone();
    let close = state.clone();
    let copy_selection_item = selection_menu_item(
        ids.copy_selection,
        "icons/copy.svg",
        tr!("transcript.copy_selection"),
        selected.is_some(),
        theme,
        move |window, cx| {
            if let Some(text) = copy_selection.clone() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            close.borrow_mut().menu = None;
            cx.stop_propagation();
            window.refresh();
        },
    );
    let copy_message = menu.message_text.clone();
    let close = state.clone();
    let copy_message_item = selection_menu_item(
        ids.copy_message,
        "icons/chat.svg",
        tr!("transcript.copy_message"),
        true,
        theme,
        move |window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_message.clone()));
            close.borrow_mut().menu = None;
            cx.stop_propagation();
            window.refresh();
        },
    );
    let dismiss = state.clone();
    deferred(
        anchored()
            .position(menu.position)
            .snap_to_window_with_margin(popover::WINDOW_MARGIN)
            .child(
                picker_surface(div().id(ids.menu), &theme)
                    .w(px(220.))
                    .py(picker::list_padding_y(&theme))
                    .flex()
                    .flex_col()
                    .gap(DynamicSpacing::Base01.px(&theme))
                    .overflow_hidden()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down_out(move |_, window, _| {
                        dismiss.borrow_mut().menu = None;
                        window.refresh();
                    })
                    .child(copy_selection_item)
                    .child(copy_message_item),
            ),
    )
    .into_any_element()
}

pub(crate) fn selection_menu_item(
    id: &'static str,
    icon_path: &'static str,
    label: String,
    enabled: bool,
    theme: Theme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    picker_entry(div().id(id), &theme)
        .h(picker::entry_height(&theme))
        .flex_none()
        .text_color(if enabled {
            theme.text_secondary
        } else {
            theme.text_muted
        })
        .when(enabled, |item| {
            item.cursor_pointer()
                .hover(|style| style.bg(theme.surface_hover).text_color(theme.text_primary))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_click(window, cx);
                })
        })
        .child(crate::app::icon(
            icon_path,
            context_menu::ICON.px(&theme),
            theme.text_muted,
        ))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .into_any_element()
}
