//! The transcript's state cells: the [`TranscriptView`] the app builds, the
//! paint context every row carries ([`RowPaint`]), the shared type aliases, and
//! the block-key encoding the code-fold and the dock's `markdown_code_sites`
//! both decode. Every rendering module reads these; state reads no renderer.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use orbit_rpc::MessageUsage;
use gpui::{App, Image, Pixels, ScrollHandle, SharedString, Window};
use crate::agent_call_display::AgentCallDisplay;
use crate::markdown::{Block, MdBlock, parse_blocks};
use crate::message_scroller::MessageScrollerState;
use crate::theme::Theme;
use crate::transcript::ChatMessage;

use super::prose::TableBreakout;
use super::selection::TextSelectionState;
use super::thinking::WheelGesture;

/// Opens the changed-files Review in the side pane (see `sidepane.rs`) —
/// handed down from the app so the transcript's Review buttons can point
/// at it without knowing the pane exists. `Some(path)` lands the pane on that
/// one file; the card's own Review chip passes `None` for the whole turn.
pub(crate) type ReviewOpener = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;

/// Opens one attachment image in the app's full-window lightbox. Handed down
/// from the app so an image tile can open a surface it doesn't own.
pub(crate) type ImageOpener = Rc<dyn Fn(Arc<Image>, &mut Window, &mut App)>;

/// Forks the open session through the assistant message at this index.
/// Handed down from the app; the footer does not own the session.
pub(crate) type ForkOpener = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The transcript content column's max width — the conversation measure the
/// composer also lays out against ([`crate::app::CONVERSATION_MAX_W`]).
/// Message content, including tables, keeps this centered measure. A wide
/// table scrolls inside the column instead of growing into the pane margins.
pub(crate) const CONTENT_MAX_WIDTH: f32 = 768.0;

pub(crate) const COPY_FEEDBACK: Duration = Duration::from_secs(2);

pub(crate) type ExpandedActivities = Rc<RefCell<HashMap<(usize, usize), bool>>>;
pub(crate) type ExpandedTools = Rc<RefCell<HashSet<(usize, usize)>>>;
pub(crate) type CopiedSections = Rc<RefCell<HashMap<(usize, usize, u8), Instant>>>;
/// Per changed-file row copy feedback, keyed `(message_ix, file_ix)`.
pub(crate) type CopiedPaths = Rc<RefCell<HashMap<(usize, usize), Instant>>>;
/// Tool detail sections expanded past their collapsed preview, keyed
/// `(message_ix, flat_tool_ix, section)`.
pub(crate) type ExpandedSections = Rc<RefCell<HashSet<(usize, usize, u8)>>>;
/// Code blocks expanded past their collapsed preview, keyed
/// `(message_ix, prose_salt, block_ix)`.
pub(crate) type ExpandedBlocks = Rc<RefCell<HashSet<(usize, u64, usize)>>>;
/// One "Thought" card's scroll position, plus the wheel gesture in progress.
/// Both have to survive re-renders. A gesture only lasts a few hundred
/// milliseconds, and this map already outlives those frames.
#[derive(Clone)]
pub(crate) struct ThoughtScroll {
    pub(crate) handle: ScrollHandle,
    pub(crate) gesture: Rc<RefCell<WheelGesture>>,
}

impl Default for ThoughtScroll {
    fn default() -> Self {
        Self {
            handle: ScrollHandle::default(),
            gesture: Rc::new(RefCell::new(WheelGesture::default())),
        }
    }
}

/// Persistent scroll handles for expandable "Thought" cards, keyed
/// `(message_ix, step_ix)`. The handle lets the card read its own
/// offset and limit. The gesture remembers whether this scroll started
/// with room to move, so hitting the edge does not hand it to the transcript.
pub(crate) type ThinkingScrolls = Rc<RefCell<HashMap<(usize, usize), ThoughtScroll>>>;
/// Explicit open/closed choice for a "Thought" card, keyed
/// `(message_ix, step_ix)`. `true` is open, `false` is closed. Missing means
/// the default: open only while that step is still reasoning and Settings →
/// Behavior has "expand thinking" on.
pub(crate) type CollapsedThoughts = Rc<RefCell<HashMap<(usize, usize), bool>>>;
/// Live "Thought" cards the reader scrolled away from the newest line,
/// keyed `(message_ix, step_ix)`. Missing means following: while a card
/// streams, its view stays pinned to the bottom so each new line of
/// reasoning is visible. Present means detached — the reader scrolled up
/// and the card stops chasing the stream until they return to the bottom.
pub(crate) type ThinkingDetached = Rc<RefCell<HashSet<(usize, usize)>>>;

pub(crate) struct TranscriptView {
    pub messages: Rc<RefCell<Vec<ChatMessage>>>,
    /// Cross-block text selection + the right-click copy menu.
    pub text_selection: TextSelectionState,
    pub scroller: MessageScrollerState,
    pub streaming: Rc<Cell<Option<usize>>>,
    pub stream_started: Rc<Cell<Option<Instant>>>,
    /// A prompt is out and nothing has streamed yet: the tail slot shows the
    /// live row so the send is acknowledged before the first token.
    pub awaiting_reply: Rc<Cell<bool>>,
    /// When the current turn's provider request began (`turn_start`). The
    /// live rate divides by this clock, the same basis as pi's settled
    /// `durationMs`, so a bursty stream is not read as the generation.
    pub turn_started: Rc<Cell<Option<Instant>>>,
    pub expanded_turns: Rc<RefCell<HashSet<usize>>>,
    pub expanded_files: Rc<RefCell<HashSet<usize>>>,
    pub expanded_activities: ExpandedActivities,
    /// What an agent call the reader has not toggled should do (Settings →
    /// Agent). See [`crate::agent_call_display`].
    pub agent_calls: AgentCallDisplay,
    /// Open a thinking step while it is still reasoning (Settings → Behavior).
    pub expand_thinking: bool,
    /// Per-tool detail-card open state, keyed `(message_ix, tool_ix)`.
    pub expanded_tools: ExpandedTools,
    pub copied: Rc<RefCell<HashMap<usize, Instant>>>,
    /// Per detail-section copy feedback, keyed `(message_ix, tool_ix, section)`.
    pub copied_sections: CopiedSections,
    /// Per changed-file row copy feedback, keyed `(message_ix, file_ix)`.
    pub copied_paths: CopiedPaths,
    /// Tool output sections expanded past their collapsed preview.
    pub expanded_sections: ExpandedSections,
    /// Code blocks expanded past their collapsed preview.
    pub expanded_blocks: ExpandedBlocks,
    /// Persistent scroll handles for the "Thought" cards.
    pub thinking_scrolls: ThinkingScrolls,
    /// "Thought" cards collapsed by the reader.
    pub collapsed_thoughts: CollapsedThoughts,
    /// Live "Thought" cards the reader scrolled away from the newest line.
    pub thinking_detached: ThinkingDetached,
    /// Rail tick currently hovered (drives the turn preview card).
    pub hovered_turn: Rc<Cell<Option<usize>>>,
    /// Assistant row whose footer usage metric is hovered (drives the
    /// per-message token/cost breakdown card).
    pub hovered_usage: Rc<Cell<Option<usize>>>,
    /// One-time rail hint: dismissal state (per install) + when it was
    /// first shown (drives its self-dismiss timeout).
    pub rail_hint_dismissed: Rc<Cell<bool>>,
    pub rail_hint_shown_at: Rc<Cell<Option<Instant>>>,
    /// Workspace of the open session — roots the Review git diff.
    pub workspace: Option<PathBuf>,
    /// Viewport height (caps the rail at 80%).
    pub viewport_height: Pixels,
    /// Main-area width (gates the rail at 872px).
    pub main_width: Pixels,
    /// Rail scroll position + last auto-scrolled turn.
    pub rail_scroll: ScrollHandle,
    pub rail_autoscroll: Rc<Cell<Option<usize>>>,
    /// End-of-task changed-files summary — `Some` renders one extra row
    /// after the last message (the list's tail slot).
    pub summary_files: Option<Vec<(String, u64, u64)>>,
    /// When the settled run finished (last message's timestamp) — shown in
    /// the summary card's footer next to the copy affordance.
    pub summary_finished_at: Option<i64>,
    /// The whole run's reported usage — carried onto the summary footer so
    /// the copy/time/usage details are shown once, on the last element,
    /// instead of duplicated above and below the changed-files card.
    pub summary_usage: Option<MessageUsage>,
    /// Opens the changed-files Review in the side pane (the cards'
    /// "Review" buttons); `None` hides the buttons.
    pub review_changes: Option<ReviewOpener>,
    /// Opens an attachment image in the full-window lightbox; `None` leaves
    /// the tiles non-interactive.
    pub image_opener: Option<ImageOpener>,
    /// Forks through an assistant message; `None` hides the footer button
    /// (tests, and any surface that renders a transcript without a session).
    pub fork_session: Option<ForkOpener>,
    /// Message indices matching the open find query; `None` when find is
    /// closed. Rows get a quiet wash.
    pub search_hits: Option<Rc<RefCell<HashSet<usize>>>>,
    /// The selected find hit (stronger wash + a ring); `None` when find is
    /// closed.
    pub search_active: Option<Rc<Cell<Option<usize>>>>,
    /// User-turn row indices, cached in `Transcript` and shared here so the
    /// rail's O(message-count) pass does not run every frame.
    pub user_turns: Rc<Vec<usize>>,
    /// Message index of the user row that opened the turn still in progress.
    /// `None` when no turn is open: the run has settled, or a reloaded
    /// session whose clock cannot tell a steer from a new request. Rows at
    /// or after this index stay unfolded while that turn is open.
    pub open_turn_start: Option<usize>,
    /// Transcript load generation mixed into the markdown block cache key.
    pub parse_generation: u64,
}

// ── text selection ─────────────────────────────────────────────────────────

pub(crate) struct RowPaint {
    pub(crate) messages: Rc<RefCell<Vec<ChatMessage>>>,
    /// Selection state threaded to every text block this row renders.
    pub(crate) text_selection: TextSelectionState,
    pub(crate) ix: usize,
    pub(crate) row_count: usize,
    pub(crate) theme: Theme,
    /// The Nerd Fonts family for devicons file glyphs, resolved once per
    /// frame; `None` when no Nerd Font is available (extension badges fall
    /// back).
    pub(crate) nerd: Option<SharedString>,
    /// What an agent call the reader has not toggled should do — the
    /// Settings → Agent preference (issue #80).
    pub(crate) agent_calls: AgentCallDisplay,
    /// Open a thinking step while it is still reasoning.
    pub(crate) expand_thinking: bool,
    pub(crate) live: bool,
    /// The run is still writing this row. True for the streaming row, and for
    /// the open turn's last row between two provider messages, when
    /// `streaming` has already been cleared but the turn clock still says the
    /// run is going. Its steps fold behind the one line one at a time,
    /// leaving only the step being written in the timeline; everything that
    /// must stay steady across that gap keys off this rather than `live`.
    ///
    /// False for a row the clock does not claim — a reloaded session, or an
    /// aborted run whose clock has been closed (see `show_prompt_turn`).
    pub(crate) writing: bool,
    /// This row is a finished turn: its tool groups fold behind one
    /// Worked for line, which the reader can open.
    pub(crate) settled: bool,
    pub(crate) live_elapsed: Option<Duration>,
    /// Live output rate for the streaming row (`None` until meaningful).
    pub(crate) live_tps: Option<f64>,
    pub(crate) fold_open: bool,
    pub(crate) copied: bool,
    /// True for the last message when the tail summary owns the footer, so
    /// the per-message footer is not drawn a second time above it.
    pub(crate) suppress_footer: bool,
    pub(crate) expanded_turns: Rc<RefCell<HashSet<usize>>>,
    pub(crate) expanded_activities: ExpandedActivities,
    pub(crate) copied_at: Rc<RefCell<HashMap<usize, Instant>>>,
    pub(crate) scroller: MessageScrollerState,
    pub(crate) expanded_tools: ExpandedTools,
    pub(crate) copied_sections: CopiedSections,
    pub(crate) expanded_sections: ExpandedSections,
    pub(crate) expanded_blocks: ExpandedBlocks,
    pub(crate) thinking_scrolls: ThinkingScrolls,
    pub(crate) collapsed_thoughts: CollapsedThoughts,
    pub(crate) thinking_detached: ThinkingDetached,
    pub(crate) hovered_usage: Rc<Cell<Option<usize>>>,
    pub(crate) image_opener: Option<ImageOpener>,
    pub(crate) fork_session: Option<ForkOpener>,
    pub(crate) search_hit: bool,
    pub(crate) search_active: bool,
    /// Prose-column width tables must fit. Wide tables scroll inside it.
    pub(crate) table_breakout: TableBreakout,
    pub(crate) parse_generation: u64,
}

/// Code-block identity inside one message row. Fits in the 32 bits the
/// scroll and copy element ids keep beside the row index.
///
/// Adding `salt + block_ix` makes a veiled tail (`salt + 1`, index 0) share
/// a key with the prefix block at index 1. The step number and a veil bit
/// stay in separate fields, so those two blocks do not.
pub(crate) fn block_key(salt: u64, block_ix: usize) -> usize {
    let step = ((salt / 4096) as usize) & 0x7fff;
    let veiled = salt % 4096 != 0;
    (step << 17) | (usize::from(veiled) << 16) | (block_ix & 0xffff)
}

/// Code fences in `text`, as `(message index, block index, content hash)`.
/// The block index matches the one [`render_prose`] uses for fold keys.
pub(crate) fn markdown_code_sites(text: &str, message_ix: usize) -> Vec<(usize, usize, u64)> {
    let mut sites = Vec::new();
    collect_code_sites(&parse_blocks(text), message_ix, &mut sites);
    sites
}

pub(crate) fn collect_code_sites(blocks: &[MdBlock], message_ix: usize, sites: &mut Vec<(usize, usize, u64)>) {
    for block in blocks {
        match &block.kind {
            Block::Code(language, lines) => {
                let hash = code_block_hash(language.as_deref(), &lines.join("\n"));
                sites.push((subagent_message_ix(message_ix), block.index as usize, hash));
            }
            Block::Quote(children) | Block::Alert(_, children) => {
                collect_code_sites(children, message_ix, sites);
            }
            _ => {}
        }
    }
}

/// Above any transcript row index, so a subagent code fold does not share an
/// element id with a message in the main session.
pub(crate) fn subagent_message_ix(message_ix: usize) -> usize {
    message_ix.saturating_add(1_000_000)
}

pub(crate) fn code_block_hash(language: Option<&str>, body: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    language.unwrap_or("").hash(&mut hasher);
    body.hash(&mut hasher);
    hasher.finish()
}
