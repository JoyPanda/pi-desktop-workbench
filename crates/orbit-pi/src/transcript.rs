//! The transcript: pi `AgentMessage`s rendered as a virtualized chat list.
//!
//! Data flows in two ways and lands in the same model:
//! - **Snapshot** — session entries (`sessions::read_messages_payload` for a
//!   file, `apply_entries_snapshot` for a live `get_entries` reply) rebuild the
//!   whole transcript. The branch is projected, but pi's compaction cut is
//!   **not** applied: the log keeps what it summarized (D19).
//! - **Stream** — `message_start` / `message_update` / `message_end` events
//!   append and mutate messages live while the agent runs; `entry_appended`
//!   stamps the entry ids a compaction boundary is placed by, and
//!   `compaction_end` splices that boundary row in.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::Engine as _;
use gpui::{point, prelude::*, px, Image, Pixels, ScrollHandle};

use crate::message_scroller::MessageScrollerState;
use crate::transcript_view::{self, TranscriptView};
use orbit_rpc::{AssistantMessageEvent, Event, MessageUsage};
use serde_json::Value;

/// One streaming step of an assistant turn: the reasoning it did, the tool
/// calls it made, and the text it produced — rendered in sequence.
#[derive(Clone, Default)]
pub struct Step {
    pub thinking: String,
    pub tools: Vec<ToolCall>,
    pub text: String,
    /// Provider-reported usage for this LLM call, when pi supplies it.
    pub usage: Option<MessageUsage>,
    /// Wall time the reasoning streamed, measured client-side while live.
    /// Reloaded sessions leave this `None` and the view estimates it from
    /// [`Step::timestamp`] instead.
    pub thinking_duration: Option<Duration>,
    /// pi's per-step message timestamp (epoch millis), when supplied — the
    /// fallback for estimating reasoning time on reload.
    pub timestamp: Option<i64>,
    /// Active generation time measured client-side while this step
    /// streamed: text, thinking, and tool-call argument deltas, excluding
    /// gaps for tool execution, round-trips, and first-token latency.
    /// Reloaded sessions leave this `None` — pi does not persist per-step
    /// generation timing.
    pub generation_time: Option<Duration>,
    /// pi's own `durationMs` for this call: wall time from the provider
    /// request starting to the stream finishing, so prefill and decode are
    /// both included. The authoritative generation clock, preferred over
    /// the client-measured [`Step::generation_time`] (which only sees the
    /// bursts pi emits and so reads far too high). `None` on reload — pi
    /// does not persist it — and for user rows.
    pub duration: Option<Duration>,
}

/// A context-boundary summary row: pi compacted the conversation (or
/// summarized an abandoned branch on `/tree` navigation). It sits where the
/// summarized turns were — its own row, never merged into a user/assistant
/// turn.
#[derive(Clone)]
pub struct SummaryRow {
    /// `true` for a `/tree` branch summary, `false` for a compaction.
    pub branch: bool,
    /// The markdown summary pi generated.
    pub summary: String,
    /// Context tokens before compaction replaced them. Compaction only; pi
    /// does not report a token count for branch summaries.
    pub tokens_before: Option<u64>,
    /// `Some(label)` marks an extension notice instead of a pi boundary: a
    /// displayable `custom` message (`label` is its `customType`) or a live
    /// `notify`. `summary` then holds the notice text.
    pub notice: Option<String>,
}

pub struct ChatMessage {
    pub user: bool,
    /// A compaction/branch-summary boundary card instead of a turn.
    pub summary: Option<SummaryRow>,
    /// A turn's steps in sequence — thinking/tools/text per step.
    pub steps: Vec<Step>,
    /// Images attached to a user message (live prompt or session reload).
    pub images: Vec<Arc<Image>>,
    /// Wall time of this assistant turn, recorded when the stream ends.
    pub elapsed: Option<Duration>,
    /// When this message was completed (epoch millis). Snapshot messages
    /// carry pi's own `timestamp`; live ones are stamped at `message_end`.
    pub finished_at: Option<i64>,
    /// Provider/agent error that ended this assistant turn
    /// (`stopReason: "error"` + `errorMessage`). The composer banner shows
    /// this text; the transcript body does not repeat it.
    pub error: Option<String>,
    /// The turn was cancelled (`stopReason: "aborted"`). The partial answer
    /// stays; a quiet marker says the generation was stopped.
    pub aborted: bool,
    /// Session entry ids this row was built from, in append order. A merged
    /// assistant turn spans several entries, and a compaction's
    /// `firstKeptEntryId` may name any of them — the boundary is placed before
    /// the row that carries it. Empty for rows painted from a `get_messages`
    /// projection, which carries no ids at all.
    pub entry_ids: Vec<String>,
}

impl ChatMessage {
    /// A compaction/branch-summary boundary row.
    pub fn is_summary(&self) -> bool {
        self.summary.is_some()
    }

    /// An extension notice row (a displayable `custom` message or a `notify`).
    pub fn is_notice(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|row| row.notice.is_some())
    }

    /// A real assistant turn — the counterpart of [`Self::user`], and false
    /// for summary rows (which are also not user messages).
    pub fn is_assistant(&self) -> bool {
        !self.user && self.summary.is_none()
    }

    /// The concatenated answer text (steps in sequence).
    pub fn text(&self) -> String {
        self.steps
            .iter()
            .map(|step| step.text.as_str())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Every tool call of the turn, in order.
    pub fn tools(&self) -> impl Iterator<Item = &ToolCall> {
        self.steps.iter().flat_map(|step| step.tools.iter())
    }

    /// Turn-level usage: the sum of every step's provider-reported usage.
    /// `None` when no step carries usage (user turns, or providers that omit
    /// it), so the footer can hide the metric rather than invent zeros.
    pub fn usage(&self) -> Option<MessageUsage> {
        let mut total: Option<MessageUsage> = None;
        for usage in self.steps.iter().filter_map(|step| step.usage.as_ref()) {
            match &mut total {
                Some(total) => total.add(usage),
                None => total = Some(usage.clone()),
            }
        }
        total
    }

    /// Generation clock for this turn — the sum of its steps' values,
    /// preferring pi's own `durationMs` ([`Step::duration`]) over the
    /// client-measured fallback. `None` when no step carries either
    /// (reloaded sessions, or providers that deliver whole blocks).
    pub fn generation_time(&self) -> Option<Duration> {
        let mut total = Duration::ZERO;
        let mut any = false;
        for step in &self.steps {
            if let Some(duration) = step.duration.or(step.generation_time) {
                total += duration;
                any = true;
            }
        }
        any.then_some(total)
    }
}

/// The newest assistant turn, summarized for a background notification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnSummary {
    /// The turn's answer text, or the agent error that ended it.
    pub body: String,
    /// `stopReason: "error"` — the provider or agent failed the turn.
    pub failed: bool,
    /// The user stopped the turn; there is nothing to announce.
    pub aborted: bool,
}

/// Structured facts pi attaches to a tool result under `details`, reduced to
/// the few the transcript shows at a glance. Data pi did not send stays
/// absent — the UI never invents a count or a status.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolFacts {
    /// The result was capped (read/bash `truncation`, grep match limit, ls
    /// entry limit): the agent saw only part of the data.
    pub truncated: bool,
    /// Lines the agent actually received, when pi reported them.
    pub output_lines: Option<u64>,
    /// Lines the full result held, when pi reported them.
    pub total_lines: Option<u64>,
}

impl ToolFacts {
    /// Read facts from a raw tool-result envelope. Accepts the
    /// `{"content":[…],"details":…}` shape pi sends; a bare payload with no
    /// `details` yields empty facts.
    fn from_result(value: &Value) -> Self {
        let mut facts = Self::default();
        let Some(details) = value.get("details").filter(|details| !details.is_null()) else {
            return facts;
        };
        // read/bash attach a `truncation` object only when the output was cut;
        // it carries the line budget the agent actually saw.
        if let Some(truncation) = details.get("truncation").filter(|t| !t.is_null()) {
            facts.truncated = truncation
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            facts.output_lines = truncation.get("outputLines").and_then(Value::as_u64);
            facts.total_lines = truncation.get("totalLines").and_then(Value::as_u64);
        }
        // grep / ls cap the result without a truncation object.
        for key in ["matchLimitReached", "linesTruncated", "entryLimitReached"] {
            if details.get(key).and_then(Value::as_bool) == Some(true) {
                facts.truncated = true;
            }
        }
        facts
    }
}

/// One tool call row: name, args summary, and the file path it operates on
/// (when the tool is file-oriented — drives the devicons glyph).
#[derive(Clone)]
pub struct ToolCall {
    pub name: String,
    pub summary: String,
    pub path: Option<String>,
    /// Line counts from `edit` / `write` args. Zero for other tools.
    pub added: u64,
    pub removed: u64,
    /// pi `toolCallId` when known — links live `tool_execution_*` events
    /// (and their results) to this row.
    pub id: Option<String>,
    /// Full arguments as received; drives the expandable detail card.
    pub args: Option<Value>,
    /// Result payload captured from `tool_execution_end` (live runs).
    pub output: Option<Value>,
    /// The tool execution reported `isError`.
    pub failed: bool,
    /// Structured result facts (`details`) — surfaced at a glance on the
    /// card header instead of hiding inside the expanded output.
    pub facts: ToolFacts,
}

impl ToolCall {
    fn from_value(name: &str, args: Option<&Value>) -> Self {
        let empty = Value::Null;
        let args = args.unwrap_or(&empty);
        let (added, removed) = tool_line_stats(name, args);
        Self {
            name: name.to_string(),
            summary: summarize_value(args),
            path: args.get("path").and_then(Value::as_str).map(str::to_string),
            added,
            removed,
            id: None,
            args: if args.is_null() {
                None
            } else {
                Some(args.clone())
            },
            output: None,
            failed: false,
            facts: ToolFacts::default(),
        }
    }
}

impl ChatMessage {
    fn empty_assistant() -> Self {
        Self {
            user: false,
            summary: None,
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
            entry_ids: Vec::new(),
        }
    }

    /// Parse one `AgentMessage` JSON value from pi. Live message events wrap
    /// the message under `"message"`; snapshots list it flat — accept both.
    /// Blocks become ONE step: the reasoning, the calls, and the text.
    fn from_value(value: &Value) -> Option<ChatMessage> {
        let value = value.get("message").unwrap_or(value);
        let role = value.get("role")?.as_str()?;
        // Compaction and branch summaries are real boundary rows (pi's TUI
        // renders both): keep them visible in the conversation.
        if role == "compactionSummary" || role == "branchSummary" {
            return Some(Self::summary_row(role, value));
        }
        // Only user and assistant turns are conversational rows. pi
        // interleaves context-only entries — the `system` loadout/tool-change
        // update it emits right before a prompt's user echo, and extension
        // `custom` messages. Parsed as rows they would land between the
        // optimistic prompt and pi's echo, defeating the identical-echo
        // dedupe and showing the prompt twice.
        // The exception: a `custom` message its extension marked
        // `display: true` is a notice row (pi's TUI shows these too);
        // `display: false` context stays hidden. `on_message_boundary` keeps
        // such a row from breaking the prompt/echo dedupe.
        if role == "custom" {
            return Self::custom_notice(value);
        }
        if role != "user" && role != "assistant" {
            return None;
        }
        let user = role == "user";
        let error = message_error(value);
        let aborted = !user && value.get("stopReason").and_then(Value::as_str) == Some("aborted");
        let mut message = ChatMessage {
            user,
            summary: None,
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: parse_timestamp(value.get("timestamp")),
            error,
            aborted,
            entry_ids: entry_ids_of(value),
        };
        // Borrow the step field directly so image pushes below can touch
        // `message.images` without a whole-struct mutable borrow.
        let step = message.steps.first_mut()?;

        match value.get("content") {
            Some(Value::String(text)) => step.text = text.clone(),
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
                    match kind {
                        "text" => {
                            if let Some(text) = block.get("text").and_then(Value::as_str) {
                                if !step.text.is_empty() {
                                    step.text.push_str("\n\n");
                                }
                                step.text.push_str(text);
                            }
                        }
                        "thinking" => {
                            if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                                step.thinking.push_str(text);
                            }
                        }
                        "image" => {
                            if let Some(image) = image_from_block(block) {
                                message.images.push(image);
                            }
                        }
                        "toolCall" | "tool_call" => {
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let mut tool = ToolCall::from_value(name, block.get("arguments"));
                            tool.id = block
                                .get("id")
                                .or_else(|| block.get("toolCallId"))
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            // Some finalized entries carry the result inline.
                            let result = block
                                .get("result")
                                .or_else(|| block.get("output"))
                                .filter(|result| !result.is_null());
                            tool.facts = result.map(ToolFacts::from_result).unwrap_or_default();
                            tool.output = result.cloned();
                            tool.failed = block
                                .get("isError")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            step.tools.push(tool);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if user {
            // pi appends image hints (resize/conversion notes) to the prompt
            // text it echoes and persists. They are protocol metadata for the
            // model, not what the user typed — strip them so the echo matches
            // the optimistic row and reloads don't render the note.
            message.steps[0].text = strip_image_hints(&message.steps[0].text).to_string();
            if let Some((name, trailing)) = injected_skill(&message.steps[0].text) {
                message.steps[0].text = compact_skill_prompt(&name, &trailing);
            }
        }
        message.steps[0].usage = MessageUsage::from_value(value.get("usage"));
        let timestamp = message.finished_at;
        message.steps[0].timestamp = timestamp;
        // pi measures the whole call (`durationMs`) — prefill plus decode —
        // which is the honest generation clock. Use it when it lands.
        message.steps[0].duration = value
            .get("durationMs")
            .and_then(|millis| {
                millis
                    .as_u64()
                    .or_else(|| millis.as_f64().map(|f| f.round() as u64))
            })
            .map(Duration::from_millis);
        Some(message)
    }

    /// A displayable extension `custom` message as a notice row. `None` for
    /// `display: false` (context-only) and for empty content.
    fn custom_notice(value: &Value) -> Option<Self> {
        if value.get("display").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let text = match value.get("content")? {
            Value::String(text) => text.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n\n"),
            _ => return None,
        };
        let label = value
            .get("customType")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut row = Self::notice_row(label, &text)?;
        row.finished_at = parse_timestamp(value.get("timestamp"));
        row.entry_ids = entry_ids_of(value);
        Some(row)
    }

    /// An extension notice row; `None` when the text is blank. The step stays
    /// empty so `text()` keeps it out of turn navigation, search, and copy.
    fn notice_row(label: &str, text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        Some(Self {
            user: false,
            summary: Some(SummaryRow {
                branch: false,
                summary: text.to_string(),
                tokens_before: None,
                notice: Some(label.trim().to_string()),
            }),
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
            entry_ids: Vec::new(),
        })
    }

    /// One compaction/branch-summary boundary row. The step stays empty: the
    /// summary renders as its own card, and `text()` must stay clear of turn
    /// navigation, search, and answer-copy paths.
    fn summary_row(role: &str, value: &Value) -> Self {
        Self {
            user: false,
            summary: Some(SummaryRow {
                branch: role == "branchSummary",
                summary: value
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                tokens_before: value.get("tokensBefore").and_then(Value::as_u64),
                notice: None,
            }),
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: parse_timestamp(value.get("timestamp")),
            error: None,
            aborted: false,
            entry_ids: entry_ids_of(value),
        }
    }
}

/// pi appends image hints to a user prompt when an attachment was resized or
/// converted — `[Image: original …]`, `[Image converted from … to ….]`,
/// `[Image omitted: …]`. The model needs them for coordinate mapping, but they
/// are not the user's words. Drop the trailing hint paragraph(s) so a live echo
/// dedupes against the optimistic row and a reload shows only the prompt.
fn strip_image_hints(text: &str) -> &str {
    let trimmed = text.trim_end();
    let mut end = trimmed.len();
    while let Some(sep) = trimmed[..end].rfind("\n\n") {
        let tail = trimmed[sep + 2..end].trim();
        if tail.lines().all(is_image_hint_line) {
            end = sep;
        } else {
            break;
        }
    }
    trimmed[..end].trim_end()
}

/// One line of pi's image-hint block (`[Image: …]`, `[Image converted …]`,
/// `[Image omitted: …]`).
fn is_image_hint_line(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("[Image:")
        || line.starts_with("[Image converted")
        || line.starts_with("[Image omitted")
}

/// pi records a loaded skill as an ordinary user message: a
/// `<skill name="…" location="…">…SKILL.md body…</skill>` document with the
/// text the user typed after the slash command appended. Returns the skill
/// name and that trailing prompt.
///
/// The close tag is required, so prose that merely starts with `<skill` is
/// left alone.
fn injected_skill(text: &str) -> Option<(String, String)> {
    let rest = text.trim_start().strip_prefix("<skill")?;
    let header = &rest[..rest.find('>')?];
    let close = rest.find("</skill>")?;
    let name = header
        .split("name=\"")
        .nth(1)
        .and_then(|value| value.split('"').next())
        .unwrap_or("")
        .trim()
        .to_string();
    let trailing = rest[close + "</skill>".len()..].trim().to_string();
    Some((name, trailing))
}

/// The readable prompt a stored skill block is reduced to: the slash command
/// the user ran, plus whatever they typed after it. The skill body itself is
/// never rendered.
fn compact_skill_prompt(name: &str, trailing: &str) -> String {
    let name = if name.is_empty() { "skill" } else { name };
    if trailing.is_empty() {
        format!("/skill:{name}")
    } else {
        format!("/skill:{name} {trailing}")
    }
}

/// The newest row that is part of the conversation, skipping extension
/// notices. The prompt/echo dedupe compares against this so a notice landing
/// between the optimistic prompt and pi's echo cannot show the prompt twice.
fn last_turn_message(messages: &[ChatMessage]) -> Option<&ChatMessage> {
    messages.iter().rev().find(|message| !message.is_notice())
}

/// Whether a pi message value is that injected skill document.
fn injected_skill_message(value: &Value) -> bool {
    let value = value.get("message").unwrap_or(value);
    if value.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    match value.get("content") {
        Some(Value::String(text)) => injected_skill(text).is_some(),
        Some(Value::Array(blocks)) => blocks.iter().any(|block| {
            block.get("type").and_then(Value::as_str) == Some("text")
                && block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| injected_skill(text).is_some())
        }),
        _ => false,
    }
}

/// Decode an image content block — `{"type":"image","data":<base64>,
/// "mimeType":"image/png"}`, the shape this app prompts with — into a
/// renderable image. Covers pi echoes and session reloads from disk.
fn image_from_block(block: &Value) -> Option<Arc<Image>> {
    let mime = block
        .get("mimeType")
        .or_else(|| block.get("mime_type"))
        .and_then(Value::as_str)?;
    let format = match mime {
        "image/png" => gpui::ImageFormat::Png,
        "image/jpeg" | "image/jpg" => gpui::ImageFormat::Jpeg,
        "image/webp" => gpui::ImageFormat::Webp,
        "image/gif" => gpui::ImageFormat::Gif,
        "image/bmp" => gpui::ImageFormat::Bmp,
        _ => return None,
    };
    let data = block.get("data").and_then(Value::as_str)?;
    // Tolerate data URLs ("data:image/png;base64,…" → raw base64).
    let data = match data.split_once(',') {
        Some((prefix, rest)) if prefix.starts_with("data:") => rest,
        _ => data,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Extract a tool result message: `(toolCallId, output, isError, facts)`.
/// pi sends `role: "toolResult"` messages — not chat rows; their output and
/// structured `details` belong on the matching tool call (rendered on the
/// activity card and inside its detail).
fn tool_result_parts(value: &Value) -> Option<(String, Option<Value>, bool, ToolFacts)> {
    let value = value.get("message").unwrap_or(value);
    if value.get("role").and_then(Value::as_str) != Some("toolResult") {
        return None;
    }
    let id = value.get("toolCallId").and_then(Value::as_str)?.to_string();
    let output = tool_result_output(value);
    let failed = value
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let facts = ToolFacts::from_result(value);
    Some((id, output, failed, facts))
}

/// Joined text of a normalized tool result. Only a string counts.
fn tool_body_text(output: Option<&Value>) -> String {
    match output {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// Payload bytes of a JSON value: string contents and object keys. Used to
/// report how much tool text the transcript is holding, not the allocator's
/// overhead around each `Value`.
fn value_bytes(value: &Value) -> u64 {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(text) => text.len() as u64,
        Value::Array(items) => items.iter().map(value_bytes).sum(),
        Value::Object(map) => map
            .iter()
            .map(|(key, child)| key.len() as u64 + value_bytes(child))
            .sum(),
    }
}

/// Only the `subagent` tool. The "Task" label also covers `task` and `agent`,
/// which stay ordinary tool cards.
fn is_subagent_tool(name: &str) -> bool {
    name == "subagent"
}

/// Normalize a `tool_execution_*` result payload for display. pi wraps
/// results as `{"content": [{"type":"text","text":…}], "details":…}` — the
/// transcript shows the joined text, never the raw envelope (protocol data
/// is presentation-sanitized). Payloads with no text blocks (structured
/// results) pass through unchanged so they still highlight as JSON — except
/// an envelope whose `content` carries no text yet (the empty array that
/// streams before the first chunk), which reads as no output at all rather
/// than leaking the protocol wrapper into the detail card.
fn normalize_tool_result(value: &Value) -> Value {
    match value {
        Value::String(_) => value.clone(),
        Value::Object(map) => match tool_result_output(value) {
            Some(text) => text,
            // Only pi's envelope — an *array* `content` that carries no text
            // yet (the empty array that streams before the first chunk) — is
            // collapsed to empty output. A bare `{"content": "text"}` from
            // an older build, or any other shape, passes through unchanged.
            None if map.get("content").is_some_and(Value::is_array) => Value::String(String::new()),
            None => value.clone(),
        },
        _ => value.clone(),
    }
}

/// Tool result payloads: joined text blocks; images are skipped.
fn tool_result_output(value: &Value) -> Option<Value> {
    let blocks = value.get("content").and_then(Value::as_array)?;
    let mut text = String::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        if let Some(part) = block.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(part);
        }
    }
    if text.is_empty() {
        None
    } else {
        Some(Value::String(text))
    }
}

/// Attach a tool result to the newest tool call carrying `id` (snapshot
/// path — the live path routes through `attach_tool_result` positions).
fn attach_tool_output(
    messages: &mut [ChatMessage],
    id: &str,
    output: Option<Value>,
    failed: bool,
    facts: ToolFacts,
) {
    for message in messages.iter_mut().rev() {
        let Some(tool) = message
            .steps
            .iter_mut()
            .rev()
            .flat_map(|step| step.tools.iter_mut())
            .find(|t| t.id.as_deref() == Some(id))
        else {
            continue;
        };
        if tool.output.is_none() {
            tool.output = output;
        }
        tool.failed = failed;
        tool.facts = facts;
        return;
    }
}

/// Where the current assistant step began within its (possibly merged)
/// message — a turn's steps stream into one row, so a step's settled
/// content replaces only its own contribution.
#[derive(Clone, Copy, Default, PartialEq)]
struct StepMark {
    step: usize,
    text: usize,
    thinking: usize,
    tools: usize,
}

/// Drop a `message_start` seed when the first delta replays it. If the content
/// accumulated since `mark` starts with `delta`, the snapshot had already
/// captured that chunk, so clear back to `mark` before the delta is appended;
/// otherwise leave the seed in place. Only the first delta of a streamed block
/// passes `seeded = true`.
fn drop_seed(target: &mut String, mark: usize, delta: &str, seeded: bool) {
    if !seeded || delta.is_empty() {
        return;
    }
    if target.get(mark..).is_some_and(|t| t.starts_with(delta)) {
        target.truncate(mark);
    }
}

/// Merge one assistant step into its run's message: each step appends as
/// its own sequence entry, so the page can interleave thought/tool groups
/// with the texts between them.
fn merge_step(slot: &mut ChatMessage, step: ChatMessage) {
    for id in &step.entry_ids {
        if !slot.entry_ids.iter().any(|known| known == id) {
            slot.entry_ids.push(id.clone());
        }
    }
    let elapsed = step.elapsed;
    let finished_at = step.finished_at;
    let error = step.error.clone();
    let aborted = step.aborted;
    slot.steps.push(step.into_step());
    if elapsed.is_some() {
        slot.elapsed = elapsed;
    }
    if finished_at.is_some() {
        slot.finished_at = finished_at;
    }
    // A step that ended in an error labels the whole row.
    if error.is_some() {
        slot.error = error;
    }
    if aborted {
        slot.aborted = true;
    }
}

impl ChatMessage {
    /// A parsed message carries exactly one step — take it.
    fn into_step(mut self) -> Step {
        self.steps.pop().unwrap_or_default()
    }

    /// The step streamed text and tool calls append to. Parsed rows always
    /// carry one; a fresh default keeps a malformed stream from panicking.
    fn current_step_mut(&mut self) -> &mut Step {
        if self.steps.is_empty() {
            self.steps.push(Step::default());
        }
        let last = self.steps.len() - 1;
        &mut self.steps[last]
    }
}

/// Role of a message event payload — unwrapping the live envelope pi
/// wraps around message start/end events (`{"type":…, "message": {…}}`).
fn message_role(value: &Value) -> Option<&str> {
    value
        .get("message")
        .unwrap_or(value)
        .get("role")
        .and_then(Value::as_str)
}

/// The provider/agent error carried by a finalized assistant message, if any.
/// pi sets `stopReason: "error"` and `errorMessage` when the LLM call fails
/// (e.g. an unsupported model). The app raises the composer error banner
/// from this; the transcript body does not paint the same text again.
///
/// A user abort is not an agent failure: pi's `createAbortedMessage` marks the
/// message `stopReason: "aborted"` but still carries `errorMessage`
/// ("Request was aborted"). Treating that as an error would raise the banner
/// on top of the transcript's own quiet "Stopped" marker. An aborted turn
/// therefore reports no error here.
pub fn message_error(value: &Value) -> Option<String> {
    let value = value.get("message").unwrap_or(value);
    if value.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    if value.get("stopReason").and_then(Value::as_str) == Some("aborted") {
        return None;
    }
    value
        .get("errorMessage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
}

fn summarize_value(value: &Value) -> String {
    let text = value.to_string();
    if text.len() > 160 {
        let mut out: String = text.chars().take(160).collect();
        out.push('…');
        out
    } else {
        text
    }
}

/// Tolerant epoch-millis parser for message timestamps. pi may send an
/// RFC 3339 string, seconds, or milliseconds.
fn parse_timestamp(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(text) = value.as_str() {
        return chrono::DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|dt| dt.timestamp_millis());
    }
    let seconds = value
        .as_u64()
        .or_else(|| value.as_f64().filter(|f| *f >= 0.).map(|f| f as u64))?;
    let millis = if seconds > 1_000_000_000_000 {
        seconds
    } else {
        seconds * 1000
    };
    i64::try_from(millis).ok()
}

fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The entry ids a row can be looked up by. One entry has one id; a merged
/// assistant row accumulates them as its messages append.
fn entry_ids_of(entry: &Value) -> Vec<String> {
    // A session entry carries `id`; a row-shaped payload tags it as `entryId`
    // (see `sessions::read_messages_payload`). A live `get_messages` value has
    // neither — the live path stamps ids from `entry_appended` instead.
    entry
        .get("entryId")
        .or_else(|| entry.get("id"))
        .and_then(Value::as_str)
        .map(|id| vec![id.to_string()])
        .unwrap_or_default()
}

/// Added/removed lines from one `edit` or `write` tool's arguments.
fn tool_line_stats(name: &str, args: &Value) -> (u64, u64) {
    match name {
        "edit" => {
            let mut added = 0u64;
            let mut removed = 0u64;
            if let Some(edits) = args.get("edits").and_then(Value::as_array) {
                for edit in edits {
                    removed += count_lines(edit.get("oldText"));
                    added += count_lines(edit.get("newText"));
                }
            }
            (added, removed)
        }
        "write" => (count_lines(args.get("content")), 0),
        _ => (0, 0),
    }
}

fn count_lines(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_str)
        .map(|text| {
            if text.is_empty() {
                0
            } else {
                text.split('\n').count() as u64
            }
        })
        .unwrap_or(0)
}

/// Count added/removed lines from the `edit` / `write` tool calls inside a
/// message value. Counts are honest — they only reflect what the agent did.
pub(crate) fn diff_from_message(value: &Value) -> (u64, u64) {
    let mut added = 0u64;
    let mut removed = 0u64;
    let Some(Value::Array(blocks)) = value
        .get("message")
        .and_then(|m| m.get("content"))
        .or_else(|| value.get("content"))
    else {
        return (0, 0);
    };
    for block in blocks {
        let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "toolCall" && kind != "tool_call" {
            continue;
        }
        let name = block.get("name").and_then(Value::as_str).unwrap_or("");
        let args = block.get("arguments").unwrap_or(&Value::Null);
        let (a, r) = tool_line_stats(name, args);
        added += a;
        removed += r;
    }
    (added, removed)
}

type ExpandedActivities = Rc<RefCell<HashMap<(usize, usize), bool>>>;
type ExpandedTools = Rc<RefCell<HashSet<(usize, usize)>>>;
type CopiedSections = Rc<RefCell<HashMap<(usize, usize, u8), Instant>>>;
type CopiedPaths = Rc<RefCell<HashMap<(usize, usize), Instant>>>;
/// Tool detail sections expanded past their collapsed preview, keyed
/// `(message_ix, flat_tool_ix, section)`.
type ExpandedSections = Rc<RefCell<HashSet<(usize, usize, u8)>>>;
/// Code blocks expanded past their collapsed preview, keyed
/// `(message_ix, prose_salt, block_ix)` — the salt scopes the block index to
/// the step/user prose run it was parsed from.
type ExpandedBlocks = Rc<RefCell<HashSet<(usize, u64, usize)>>>;
/// `toolCallId` -> `(message_ix, tool_ix, flat_tool_ix)` so tool results land
/// on the right row.
type ToolPositions = Rc<RefCell<HashMap<String, (usize, usize, usize)>>>;

/// How long the one-time rail hint stays up before dismissing itself.
const RAIL_HINT_TTL: Duration = Duration::from_secs(10);

/// `~/.orbit-pi/hints.json` — one-time affordance hints, per install. Each
/// hint is a named boolean; the rail hint shows once the conversation rail
/// first appears, the sidebar star banner until it is dismissed.
fn hints_path() -> PathBuf {
    crate::platform::home_dir()
        .join(".orbit-pi")
        .join("hints.json")
}

/// The rail hint's key in `hints.json`.
const RAIL_HINT_KEY: &str = "rail_hint_seen";

/// Read one named hint. A missing file or key reads as false (not yet seen).
pub(crate) fn hint_seen(key: &str) -> bool {
    hint_seen_at(&hints_path(), key)
}

fn hint_seen_at(path: &Path, key: &str) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|value| value.get(key).and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// Persist one named hint as seen, preserving every other key in the file.
/// The whole file is a single JSON object shared by every affordance hint, so
/// dismissing one must never wipe another.
pub(crate) fn persist_hint(key: &str) {
    persist_hint_at(&hints_path(), key);
}

fn persist_hint_at(path: &Path, key: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut map = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| {
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&raw).ok()
        })
        .unwrap_or_default();
    map.insert(key.to_string(), serde_json::Value::Bool(true));
    let _ = std::fs::write(path, serde_json::Value::Object(map).to_string());
}

/// Shared rail-hint dismissal for the model and the view layer (the view
/// holds clones of the same cells). Returns true on the first call.
pub(crate) fn dismiss_rail_hint_state(
    dismissed: &Cell<bool>,
    shown_at: &Cell<Option<Instant>>,
) -> bool {
    if dismissed.replace(true) {
        return false;
    }
    shown_at.set(None);
    persist_hint(RAIL_HINT_KEY);
    true
}

/// Transcript state shared between the view and the RPC event pump.
pub struct Transcript {
    messages: Rc<RefCell<Vec<ChatMessage>>>,
    /// Cross-block text selection + right-click copy menu state.
    text_selection: transcript_view::TextSelectionState,
    scroller: MessageScrollerState,
    /// Index of the assistant message currently being streamed, if any.
    streaming: Rc<Cell<Option<usize>>>,
    /// When the current assistant turn started (for the live Working clock).
    stream_started: Rc<Cell<Option<Instant>>>,
    /// When the current turn's provider request began (`turn_start`). This
    /// is the same clock basis as pi's `durationMs`, so the live rate does
    /// not read the bursty gap between deltas as the whole generation.
    turn_started: Rc<Cell<Option<Instant>>>,
    /// When the current step's reasoning began (the per-thought clock).
    thinking_started: Rc<Cell<Option<Instant>>>,
    /// Active generation time for the step currently streaming — the sum
    /// of inter-delta gaps short enough to be decode rather than a stall.
    generation_time: Rc<Cell<Duration>>,
    /// When the last content delta arrived (text/thinking/tool-call args);
    /// `None` after a reset or a tool begins, so the following gap is not
    /// counted as generation.
    last_delta_at: Rc<Cell<Option<Instant>>>,
    /// Settled turns whose thinking/tools are disclosed (turn fold).
    expanded_turns: Rc<RefCell<HashSet<usize>>>,
    /// Messages whose changed-files list is fully expanded.
    expanded_files: Rc<RefCell<HashSet<usize>>>,
    /// Per-message activity cluster open state. Missing means "expanded iff live".
    expanded_activities: ExpandedActivities,
    /// When each assistant reply was last copied (Copy → Copied feedback).
    copied: Rc<RefCell<HashMap<usize, Instant>>>,
    /// Per-tool detail-card open state, keyed `(message_ix, tool_ix)`.
    expanded_tools: ExpandedTools,
    /// Per detail-section copy feedback, keyed `(message_ix, tool_ix, section)`.
    copied_sections: CopiedSections,
    /// Per changed-file row copy feedback, keyed `(message_ix, file_ix)`.
    copied_paths: CopiedPaths,
    /// Tool output sections expanded past their collapsed preview.
    expanded_sections: ExpandedSections,
    /// Code blocks expanded past their collapsed preview.
    expanded_blocks: ExpandedBlocks,
    /// Persistent scroll handles for the expandable "Thought" cards, keyed
    /// `(message_ix, step_ix)` — the card reads its offset/limit to chain the
    /// wheel to the transcript once it bottoms out.
    thinking_scrolls: transcript_view::ThinkingScrolls,
    /// Explicit open/closed choice for a "Thought" card, keyed
    /// `(message_ix, step_ix)`. Missing means the default: open only while
    /// that step is still reasoning and "expand thinking" is on.
    collapsed_thoughts: transcript_view::CollapsedThoughts,
    /// Live "Thought" cards the reader scrolled away from the newest line.
    /// Missing means the streaming card stays pinned to its latest line.
    thinking_detached: transcript_view::ThinkingDetached,
    /// `toolCallId` -> `(message_ix, tool_ix)` so `tool_execution_end` results
    /// land on the right row.
    tool_positions: ToolPositions,
    /// Rail tick currently hovered (drives the turn preview card).
    hovered_turn: Rc<Cell<Option<usize>>>,
    /// Assistant row whose footer usage metric is hovered (drives the
    /// per-message token/cost breakdown card).
    hovered_usage: Rc<Cell<Option<usize>>>,
    /// One-time rail hint still pending (per install, persisted). Cleared
    /// by using the rail, jumping turns, or the TTL below.
    rail_hint_dismissed: Rc<Cell<bool>>,
    /// When the hint first rendered — drives its self-dismiss timeout.
    rail_hint_shown_at: Rc<Cell<Option<Instant>>>,
    /// Scroll position of the conversation-turn rail.
    rail_scroll: ScrollHandle,
    /// Last turn the rail auto-scrolled to — re-fires only when it changes.
    rail_autoscroll: Rc<Cell<Option<usize>>>,
    /// Where the streaming step began in its (merged) message.
    step_mark: Rc<Cell<Option<StepMark>>>,
    /// Accumulated `toolcall_delta` argument text for the call currently
    /// streaming (pi sends the arguments as raw JSON text chunks). Reset on
    /// `toolcall_start`, applied to the row once the buffer parses as JSON,
    /// cleared on `toolcall_end`.
    toolcall_args: Rc<RefCell<String>>,
    /// Whether the current `message_start` snapshot already carries the first
    /// content chunk. Some providers buffer one delta and put it in the start
    /// message, then re-send that same chunk as the first delta; these flags
    /// let the first delta drop the seed instead of doubling the text.
    seed_text: Rc<Cell<bool>>,
    seed_thinking: Rc<Cell<bool>>,
    /// Whether the list currently carries the end-of-task summary row (an
    /// extra slot after the last message). Shown once the latest turn has
    /// landed an `edit` / `write`; removed when that turn has none.
    tail_summary: Rc<Cell<bool>>,
    /// Live `notify` rows that arrived before any conversation row. Landing
    /// one on an empty transcript would swap the new-task page for a chat
    /// view, so they wait and land just ahead of the first real message.
    held_notices: Vec<ChatMessage>,
    /// A `new_session` request is out and its reply has not cleared this
    /// transcript yet. Everything arriving meanwhile belongs to the new
    /// session, so notices are held, never landed on the old rows.
    awaiting_new_session: bool,
    /// Message index where the latest turn starts. `None` until the app's
    /// turn clock says which turn the card should describe.
    review_card_start: Option<usize>,
    /// Workspace used to normalize the card's paths the same way Review does.
    review_workspace: Option<PathBuf>,
    /// Latest-turn file list. Same paths and counts as that turn's Review.
    review_card_files: Vec<(String, u64, u64)>,
    /// A prompt is out and no assistant step has streamed yet. Drives the
    /// same tail slot as the summary card, showing the live "Working for…"
    /// row from the moment the user hits send instead of from the first
    /// token — otherwise a slow provider looks like a dropped keystroke.
    awaiting_reply: Rc<Cell<bool>>,
    /// Cached user-turn row indices, rebuilt only when the message count
    /// changes (messages only append or are rebuilt wholesale). The rail
    /// renders every frame; this keeps that O(message-count) pass off the
    /// hot path.
    user_turns: Rc<RefCell<(usize, Rc<Vec<usize>>)>>,
    /// User-row index that opened the turn still in progress. `None` when
    /// the app's turn clock is closed. Kept here so a new prompt can remeasure
    /// the assistant rows it just folded without the view owning the clock.
    open_turn_start: Cell<Option<usize>>,
    /// False while this transcript sits in a parked session. Layout and the
    /// changed-files card stay frozen; row heights that would have been
    /// invalidated are recorded in [`Self::dirty_rows`] instead.
    presented: bool,
    /// Bumped on `load_from` and `clear`. The markdown cache mixes it into
    /// the key so a reloaded session does not reuse blocks parsed for the
    /// previous contents of the same slot.
    load_generation: u64,
    /// Rows whose height changed while parked. Flushed on adopt, inside the
    /// update and before notify.
    dirty_rows: Rc<RefCell<HashSet<usize>>>,
    /// Rows whose text or open tool output changed and have not been
    /// invalidated yet. The heartbeat commits them on the 120ms cadence.
    /// Tool output keeps its own row: after `MessageEnd` nothing is streaming.
    stream_paint_rows: Rc<RefCell<HashSet<usize>>>,
    /// A foreground review-card refresh is waiting for the same cadence.
    /// `AgentSettled` and an explicit scope change do not wait.
    review_refresh_pending: Cell<bool>,
}

impl Transcript {
    #[cfg(test)]
    pub(crate) fn first_visible_index(&self) -> usize {
        self.scroller.first_visible_index()
    }

    pub fn new() -> Self {
        let messages = Rc::new(RefCell::new(Vec::new()));
        Self {
            messages,
            text_selection: Rc::new(RefCell::new(transcript_view::TextSelection::new())),
            scroller: MessageScrollerState::new(0),
            streaming: Rc::new(Cell::new(None)),
            stream_started: Rc::new(Cell::new(None)),
            turn_started: Rc::new(Cell::new(None)),
            thinking_started: Rc::new(Cell::new(None)),
            generation_time: Rc::new(Cell::new(Duration::ZERO)),
            last_delta_at: Rc::new(Cell::new(None)),
            expanded_turns: Rc::new(RefCell::new(HashSet::new())),
            expanded_files: Rc::new(RefCell::new(HashSet::new())),
            expanded_activities: Rc::new(RefCell::new(HashMap::new())),
            expanded_tools: Rc::new(RefCell::new(HashSet::new())),
            copied: Rc::new(RefCell::new(HashMap::new())),
            copied_sections: Rc::new(RefCell::new(HashMap::new())),
            copied_paths: Rc::new(RefCell::new(HashMap::new())),
            expanded_sections: Rc::new(RefCell::new(HashSet::new())),
            expanded_blocks: Rc::new(RefCell::new(HashSet::new())),
            thinking_scrolls: Rc::new(RefCell::new(HashMap::new())),
            collapsed_thoughts: Rc::new(RefCell::new(HashMap::new())),
            thinking_detached: Rc::new(RefCell::new(HashSet::new())),
            tool_positions: Rc::new(RefCell::new(HashMap::new())),
            hovered_turn: Rc::new(Cell::new(None)),
            hovered_usage: Rc::new(Cell::new(None)),
            rail_hint_dismissed: Rc::new(Cell::new(hint_seen(RAIL_HINT_KEY))),
            rail_hint_shown_at: Rc::new(Cell::new(None)),
            rail_scroll: ScrollHandle::new(),
            rail_autoscroll: Rc::new(Cell::new(None)),
            step_mark: Rc::new(Cell::new(None)),
            toolcall_args: Rc::new(RefCell::new(String::new())),
            seed_text: Rc::new(Cell::new(false)),
            seed_thinking: Rc::new(Cell::new(false)),
            tail_summary: Rc::new(Cell::new(false)),
            held_notices: Vec::new(),
            awaiting_new_session: false,
            review_card_start: None,
            review_workspace: None,
            review_card_files: Vec::new(),
            awaiting_reply: Rc::new(Cell::new(false)),
            user_turns: Rc::new(RefCell::new((0, Rc::new(Vec::new())))),
            open_turn_start: Cell::new(None),
            presented: true,
            load_generation: 0,
            dirty_rows: Rc::new(RefCell::new(HashSet::new())),
            stream_paint_rows: Rc::new(RefCell::new(HashSet::new())),
            review_refresh_pending: Cell::new(false),
        }
    }

    /// This transcript is on screen. Parked transcripts are data-only.
    pub(crate) fn is_presented(&self) -> bool {
        self.presented
    }

    /// Leave the render tree. Later height changes accumulate in the dirty set.
    /// Rows already waiting on the stream cadence move there too, so the
    /// resume frame measures them with everything that changed while parked.
    pub(crate) fn park_presentation(&mut self) {
        self.presented = false;
        self.dirty_rows
            .borrow_mut()
            .extend(self.stream_paint_rows.borrow_mut().drain());
    }

    /// Back on screen. Invalidate every row that changed while parked, before
    /// the adopt update notifies.
    pub(crate) fn present(&mut self) {
        self.presented = true;
        self.flush_dirty_rows();
    }

    /// Back on screen without measuring every row that changed while parked.
    /// The heartbeat measures a few of those rows per tick.
    pub(crate) fn present_deferred(&mut self) {
        self.presented = true;
    }

    /// Remeasure up to `limit` rows left dirty while this transcript was parked.
    pub(crate) fn flush_dirty_rows_limited(&mut self, limit: usize) -> bool {
        let rows: Vec<usize> = self.dirty_rows.borrow().iter().copied().take(limit).collect();
        if rows.is_empty() {
            return false;
        }
        for ix in rows {
            self.dirty_rows.borrow_mut().remove(&ix);
            self.scroller.remeasure_items(ix..ix + 1);
            self.scroller.note_activity();
        }
        true
    }

    fn bump_load_generation(&mut self) {
        self.load_generation = self.load_generation.wrapping_add(1);
    }

    #[cfg(test)]
    fn dirty_rows(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = self.dirty_rows.borrow().iter().copied().collect();
        rows.sort_unstable();
        rows
    }

    fn flush_dirty_rows(&mut self) {
        let rows: Vec<usize> = self.dirty_rows.borrow_mut().drain().collect();
        for ix in rows {
            self.scroller.remeasure_items(ix..ix + 1);
            self.scroller.note_activity();
        }
    }

    /// A streaming text or tool-output delta. The string is already current;
    /// the row height waits for the heartbeat unless the transcript is parked.
    fn defer_stream_row(&self, ix: usize) {
        if !self.presented {
            self.dirty_rows.borrow_mut().insert(ix);
            return;
        }
        self.stream_paint_rows.borrow_mut().insert(ix);
    }

    /// Invalidate every row deferred since the last commit.
    pub(crate) fn commit_pending_stream_row(&self) -> bool {
        if !self.presented {
            return false;
        }
        let rows: Vec<usize> = self.stream_paint_rows.borrow_mut().drain().collect();
        if rows.is_empty() {
            return false;
        }
        for ix in rows {
            self.remeasure_row(ix);
        }
        true
    }

    /// Apply a review-card refresh that was coalesced onto the stream cadence.
    pub(crate) fn flush_pending_review(&mut self) -> bool {
        if !self.presented || !self.review_refresh_pending.replace(false) {
            return false;
        }
        self.rebuild_review_card();
        true
    }

    /// Remember which user row opened the turn still in progress.
    ///
    /// `None` when the clock is closed. Rows the clock had been keeping
    /// visible fold when it closes or when another row takes over as the
    /// turn's last, so those rows are remeasured. A steer's own user row does
    /// not move the clock; the assistant row it precedes folds only once a
    /// new assistant row replaces it (see `remeasure_row` at the append
    /// sites), and the clock-closed case is handled by
    /// `remeasure_rows_behind_last_user`.
    pub(crate) fn set_open_turn_start(&mut self, start: Option<usize>) {
        let previous = self.open_turn_start.replace(start);
        if previous == start {
            return;
        }
        self.remeasure_open_turn_flip(previous, start);
    }

    /// Assistant rows whose `settled` status flipped — the turn they belong
    /// to started or ended. Every such row is remeasured, because folding is
    /// what changes its height.
    fn remeasure_open_turn_flip(&self, previous: Option<usize>, next: Option<usize>) {
        let messages = self.messages.borrow();
        let rows = messages
            .iter()
            .enumerate()
            .filter(|(ix, message)| {
                if !message.is_assistant() {
                    return false;
                }
                let was_inside = previous.is_some_and(|start| *ix >= start);
                let now_inside = next.is_some_and(|start| *ix >= start);
                was_inside != now_inside
            })
            .map(|(ix, _)| ix)
            .collect::<Vec<_>>();
        drop(messages);
        self.remeasure_rows(&rows);
    }

    /// A user row landed while the turn clock is closed (a resumed run that
    /// appended its prompt without opening one). `last_user` is what the
    /// renderer falls back on then, so every assistant row behind the new
    /// prompt now counts as finished and folds — those rows need their height
    /// re-measured even when they are off screen.
    fn remeasure_rows_behind_last_user(&self, previous_last_user: Option<usize>) {
        if self.open_turn_start.get().is_some() {
            return;
        }
        // The renderer only falls back to `last_user` while a run is in
        // flight; with nothing running, the closed clock already settles
        // every row and this prompt changes no fold.
        let run_in_flight = self.awaiting_reply.get()
            || self.streaming.get().is_some()
            || self.turn_started.get().is_some();
        if !run_in_flight {
            return;
        }
        let messages = self.messages.borrow();
        let rows = messages
            .iter()
            .enumerate()
            .filter(|(ix, message)| {
                message.is_assistant() && previous_last_user.is_none_or(|user| *ix > user)
            })
            .map(|(ix, _)| ix)
            .collect::<Vec<_>>();
        drop(messages);
        self.remeasure_rows(&rows);
    }

    fn remeasure_rows(&self, rows: &[usize]) {
        for ix in rows {
            self.remeasure_row(*ix);
        }
    }

    /// User-turn row indices for the navigation rail, recomputed only when
    /// the message list actually changes. Messages only ever append (or are
    /// rebuilt wholesale via `load_from`/`clear`), so the message count is a
    /// sufficient cache key once those two paths invalidate it.
    fn cached_user_turns(&self) -> Rc<Vec<usize>> {
        let messages = self.messages.borrow();
        let mut cache = self.user_turns.borrow_mut();
        if cache.0 == messages.len() {
            return cache.1.clone();
        }
        let turns = Rc::new(
            messages
                .iter()
                .enumerate()
                .filter(|(_, message)| message.user)
                .map(|(ix, _)| ix)
                .collect::<Vec<usize>>(),
        );
        *cache = (messages.len(), turns.clone());
        turns
    }

    /// Force the user-turn cache to rebuild on the next read (`load_from`
    /// and `clear` replace the message list wholesale, so a matching length
    /// is not proof the cached indices are still valid).
    fn invalidate_user_turns(&self) {
        self.user_turns.borrow_mut().0 = usize::MAX;
    }

    /// Message indices of real user prompts, in order. Summary rows are not turns.
    pub(crate) fn user_message_indices(&self) -> Vec<usize> {
        self.messages
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, message)| message.user)
            .map(|(index, _)| index)
            .collect()
    }

    /// `edit` / `write` calls in `messages[start..end]` that Last Turn can show.
    pub(crate) fn recorded_calls(
        &self,
        start: usize,
        end: usize,
    ) -> Vec<crate::turn_review::RecordedCall> {
        let messages = self.messages.borrow();
        let end = end.min(messages.len());
        let start = start.min(end);
        let tools = messages[start..end].iter().flat_map(|message| {
            let message_failed = message.aborted || message.error.is_some();
            message
                .tools()
                .map(move |tool| crate::turn_review::ToolView {
                    message_failed,
                    failed: tool.failed,
                    has_output: tool.output.is_some(),
                    name: tool.name.as_str(),
                    args: tool.args.as_ref(),
                })
        });
        crate::turn_review::recorded_calls(tools)
    }

    /// The current transcript text selection, if any — the keyboard copy
    /// path (`cmd-c`) reads it without stealing the composer's own copy.
    pub fn selected_text(&self) -> Option<String> {
        self.text_selection.borrow().selected_text()
    }

    /// Rebuild the whole transcript from a `get_messages` response payload.
    pub fn load_from(&mut self, data: &Value) {
        self.bump_load_generation();
        self.stream_paint_rows.borrow_mut().clear();
        self.text_selection.borrow_mut().clear();
        let mut parsed = Vec::new();
        let mut waiting: Vec<ChatMessage> = Vec::new();
        if let Some(messages) = data.get("messages").and_then(Value::as_array) {
            for message in messages {
                // Tool results are not chat rows — attach the output to the
                // matching tool call (by id) and keep the transcript clean.
                if let Some((id, output, failed, facts)) = tool_result_parts(message) {
                    attach_tool_output(&mut parsed, &id, output, failed, facts);
                    continue;
                }
                if let Some(parsed_message) = ChatMessage::from_value(message) {
                    // A notice never sits directly after an assistant row
                    // (it would split the run); it waits for the next row
                    // that is not part of that run, as in the live view.
                    if parsed_message.is_notice() {
                        if parsed.last().is_none_or(ChatMessage::is_assistant) {
                            waiting.push(parsed_message);
                        } else {
                            parsed.push(parsed_message);
                        }
                        continue;
                    }
                    // Consecutive assistant messages are one logical turn
                    // one row, one fold, one footer — not a stack of
                    // "Worked" dividers per streaming step. A user message
                    // always begins a new turn — never merged into the run
                    // before it (the whole trail used to collapse into one
                    // assistant blob when prompts followed a tool-heavy run).
                    match parsed.last_mut() {
                        Some(previous)
                            if parsed_message.is_assistant() && previous.is_assistant() =>
                        {
                            merge_step(previous, parsed_message);
                        }
                        _ => {
                            parsed.append(&mut waiting);
                            parsed.push(parsed_message);
                        }
                    }
                }
            }
        }
        let count = parsed.len();
        if count > 0 || !waiting.is_empty() {
            // This history replaces whatever was waiting; notices that trail
            // its last assistant row wait for the next prompt.
            self.held_notices = waiting;
        }
        // Drop the pending-reply or changed-files slot while the old message
        // list is still in place, so the list length below is a message count.
        // Comparing against the slot still attached mismatches by one and
        // either rebuilds the list or keeps a stale row.
        self.retire_pending_row();
        self.set_tail_row(false);
        *self.messages.borrow_mut() = parsed;
        self.invalidate_user_turns();
        // A second snapshot of the same rows (disk preview, then pi's
        // `get_messages`) must not rebuild the list. `reset` drops every
        // measured height, so the next frame paints a collapsed column and
        // then jumps back to the tail.
        if self.scroller.item_count() == count {
            if count > 0 {
                self.scroller.remeasure_items(0..count);
            }
        } else {
            self.scroller.reset(count);
        }
        self.streaming.set(None);
        self.seed_text.set(false);
        self.seed_thinking.set(false);
        self.stream_started.set(None);
        self.turn_started.set(None);
        self.thinking_started.set(None);
        self.reset_generation();
        self.expanded_turns.borrow_mut().clear();
        self.expanded_files.borrow_mut().clear();
        self.expanded_activities.borrow_mut().clear();
        self.expanded_tools.borrow_mut().clear();
        self.copied.borrow_mut().clear();
        self.copied_sections.borrow_mut().clear();
        self.copied_paths.borrow_mut().clear();
        self.expanded_sections.borrow_mut().clear();
        self.expanded_blocks.borrow_mut().clear();
        self.thinking_scrolls.borrow_mut().clear();
        self.collapsed_thoughts.borrow_mut().clear();
        self.thinking_detached.borrow_mut().clear();
        self.tool_positions.borrow_mut().clear();
        self.hovered_turn.set(None);
        self.rail_scroll.set_offset(point(px(0.), px(0.)));
        self.rail_autoscroll.set(None);
        self.step_mark.set(None);
        self.toolcall_args.borrow_mut().clear();
        // The app rebuilds the turn clock after this and points the card at
        // the latest turn. Until then the previous session's files must not
        // stay on screen.
        self.review_card_start = None;
        self.review_card_files.clear();
    }

    /// Bytes of tool arguments and results kept on the transcript. Strings
    /// count their contents; object keys count too. Numbers and bools are
    /// negligible next to a bash log, so they add nothing. The resident
    /// line prints this when a session snapshot lands.
    pub(crate) fn retained_tool_bytes(&self) -> u64 {
        self.messages
            .borrow()
            .iter()
            .flat_map(|message| message.steps.iter())
            .flat_map(|step| step.tools.iter())
            .map(|tool| {
                tool.args.as_ref().map(value_bytes).unwrap_or(0)
                    + tool.output.as_ref().map(value_bytes).unwrap_or(0)
            })
            .sum()
    }

    /// Clear for a fresh session.
    pub fn clear(&mut self) {
        self.bump_load_generation();
        *self.messages.borrow_mut() = Vec::new();
        self.held_notices.clear();
        self.awaiting_new_session = false;
        self.invalidate_user_turns();
        self.text_selection.borrow_mut().clear();
        self.scroller.reset(0);
        self.streaming.set(None);
        self.stream_paint_rows.borrow_mut().clear();
        self.seed_text.set(false);
        self.seed_thinking.set(false);
        self.stream_started.set(None);
        self.turn_started.set(None);
        self.thinking_started.set(None);
        self.reset_generation();
        self.expanded_turns.borrow_mut().clear();
        self.expanded_files.borrow_mut().clear();
        self.expanded_activities.borrow_mut().clear();
        self.expanded_tools.borrow_mut().clear();
        self.copied.borrow_mut().clear();
        self.copied_sections.borrow_mut().clear();
        self.copied_paths.borrow_mut().clear();
        self.expanded_sections.borrow_mut().clear();
        self.expanded_blocks.borrow_mut().clear();
        self.thinking_scrolls.borrow_mut().clear();
        self.collapsed_thoughts.borrow_mut().clear();
        self.thinking_detached.borrow_mut().clear();
        self.tool_positions.borrow_mut().clear();
        self.hovered_turn.set(None);
        self.rail_scroll.set_offset(point(px(0.), px(0.)));
        self.rail_autoscroll.set(None);
        self.step_mark.set(None);
        self.toolcall_args.borrow_mut().clear();
        self.review_card_start = None;
        self.review_workspace = None;
        self.review_card_files.clear();
        self.tail_summary.set(false);
        self.awaiting_reply.set(false);
    }

    /// Apply one protocol event; returns `true` if the transcript changed.
    pub fn apply_event(&mut self, event: &Event) -> bool {
        let flushed = self.held_notices_precede(event);
        if flushed {
            self.flush_held_notices();
        }
        self.apply_event_inner(event) || flushed
    }

    fn apply_event_inner(&mut self, event: &Event) -> bool {
        match event {
            Event::MessageStart { value } => {
                let changed = self.on_message_boundary(value);
                // A steer user row hides the card on the way in. The latest
                // turn's start did not move, so put that turn's files back.
                self.request_review_refresh();
                changed
            }
            Event::MessageUpdate { assistant, usage } => {
                let changed = self.on_message_update(assistant, usage);
                if matches!(assistant, Some(AssistantMessageEvent::ToolcallEnd { .. })) {
                    self.request_review_refresh();
                }
                changed
            }
            Event::MessageEnd { value } => {
                let changed = self.on_message_end(value);
                self.request_review_refresh();
                changed
            }
            Event::ToolExecutionStart { value } => self.on_tool_execution(value, false),
            Event::ToolExecutionUpdate { value } => self.on_tool_execution_update(value),
            Event::ToolExecutionEnd { value } => {
                let changed = self.on_tool_execution(value, true);
                self.request_review_refresh();
                changed
            }
            // The provider request began: start the clock the live rate
            // divides by, matching pi's settled `durationMs`.
            Event::TurnStart => {
                self.turn_started.set(Some(Instant::now()));
                false
            }
            // A settled run closes its working clock; the next run re-arms it.
            Event::AgentSettled { .. } => {
                self.end_live_run();
                false
            }
            // `agent_end` fires between loop iterations while queued
            // steering/follow-ups keep the run going — clear the live
            // stream state but leave the summary card until the settle.
            Event::AgentEnd { will_retry } => {
                if !*will_retry {
                    self.clear_live_state();
                }
                false
            }
            Event::ProcessExited => {
                self.end_live_run();
                false
            }
            // pi appended one session entry. It is the only live source of
            // entry ids and the only event a branch summary arrives on.
            Event::EntryAppended { value } => self.on_entry_appended(value),
            // A compaction finished. The boundary lands inline; everything
            // above it stays, because the entry log is the record (D19).
            Event::CompactionEnd { value } => self.on_compaction_end(value),
            _ => false,
        }
    }

    /// Stamp the row pi just finished with the entry id it was written as.
    ///
    /// Rows are created by `message_start` (which carries no id), so the id
    /// arrives one event later. Only user/assistant entries are stamped: a
    /// `toolResult` has no row of its own, and a merged assistant turn keeps
    /// every id it spans so a later boundary can still find it.
    fn on_entry_appended(&mut self, value: &Value) -> bool {
        let entry = value.get("entry").unwrap_or(value);
        match entry.get("type").and_then(Value::as_str) {
            Some("message") => self.stamp_entry_id(entry),
            Some("branch_summary") => {
                // A `/tree` branch summary is not a compaction: it has no
                // `tokensBefore` and no `firstKeptEntryId`, so it lands as the
                // card it already renders as, appended at the tail.
                let mut row = ChatMessage::summary_row("branchSummary", entry);
                row.entry_ids = entry_ids_of(entry);
                self.set_tail_row(false);
                self.flush_held_notices();
                self.messages.borrow_mut().push(row);
                self.insert_row();
                self.invalidate_user_turns();
                true
            }
            // Compaction entries are ignored on purpose: `compaction_end`
            // carries the same summary/`firstKeptEntryId`/`tokensBefore` and is
            // the event guaranteed to fire for every compaction, so the
            // boundary is inserted once, from there.
            _ => false,
        }
    }

    fn stamp_entry_id(&mut self, entry: &Value) -> bool {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            return false;
        };
        let role = entry
            .pointer("/message/role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        // Only conversational entries own a row. `toolResult` attaches to its
        // call, and `system` / `custom` context entries have no row to stamp —
        // stamping the nearest assistant row with them would corrupt the id
        // map a boundary is placed by.
        if role != "user" && role != "assistant" {
            return false;
        }
        let mut messages = self.messages.borrow_mut();
        let Some(row) = messages.iter_mut().rev().find(|message| {
            !message.is_summary() && !message.is_notice() && message.user == (role == "user")
        }) else {
            return false;
        };
        if row.entry_ids.iter().any(|known| known == id) {
            return false;
        }
        row.entry_ids.push(id.to_string());
        false
    }

    /// The row built from `id`, if the transcript has seen that entry.
    fn row_with_entry(&self, id: &str) -> Option<usize> {
        self.messages
            .borrow()
            .iter()
            .position(|message| message.entry_ids.iter().any(|known| known == id))
    }

    /// A compaction finished: land its boundary where the kept span begins.
    ///
    /// The position is the row carrying `firstKeptEntryId`, never the tail —
    /// the kept rows sit *above* the tail, and a boundary there would claim
    /// they were summarized. When the id is unknown (a projection-built row,
    /// a fixture, a pi that did not forward the entry) the boundary falls back
    /// to the tail at compaction time, which keeps it adjacent to the first
    /// row the model still sees.
    fn on_compaction_end(&mut self, value: &Value) -> bool {
        let Some(result) = value.get("result") else {
            return false;
        };
        // An aborted or failed compaction reports no summarized span, and a
        // partial `result` must not paint a boundary the banner contradicts.
        if value.get("aborted").and_then(Value::as_bool) == Some(true)
            || value.get("errorMessage").is_some()
        {
            return false;
        }
        let summary = result
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if summary.is_empty() {
            return false;
        }
        let at = result
            .get("firstKeptEntryId")
            .and_then(Value::as_str)
            .and_then(|id| self.row_with_entry(id))
            .unwrap_or_else(|| self.messages.borrow().len());
        let mut row = ChatMessage::summary_row(
            "compactionSummary",
            &serde_json::json!({
                "summary": summary,
                "tokensBefore": result.get("tokensBefore").cloned().unwrap_or(Value::Null),
                "timestamp": result.get("timestamp").cloned().unwrap_or(Value::Null),
            }),
        );
        // pi's compaction carries no duration and usually no timestamp: the
        // client stamps `now` for the live boundary and nothing else.
        if row.finished_at.is_none() {
            row.finished_at = Some(now_millis());
        }
        self.insert_row_at(at, row);
        true
    }

    fn on_message_boundary(&mut self, value: &Value) -> bool {
        // `toolResult` messages carry the output for an existing tool call —
        // never a chat row (a row here would also corrupt the stream target).
        if message_role(value) == Some("toolResult") {
            return self.attach_tool_result(value);
        }
        let Some(message) = ChatMessage::from_value(value) else {
            return false;
        };
        // A summary boundary is not a streamed turn: land it as its own row
        // (it cannot continue a run, and nothing may stream into it).
        if message.is_summary() {
            if message.is_notice() {
                return self.land_notice(message);
            }
            self.set_tail_row(false);
            self.flush_held_notices();
            let mut messages = self.messages.borrow_mut();
            messages.push(message);
            drop(messages);
            self.insert_row();
            return true;
        }
        let injected = injected_skill_message(value);
        if message.user {
            // A new turn begins: the previous run's end-of-task summary row
            // steps aside before the prompt row lands.
            self.set_tail_row(false);
            self.flush_held_notices();
        } else {
            // A streamed answer retires the pending row — the live message row
            // is the indicator now. Done before the list grows below so the
            // slot count stays exact. A user echo keeps the row: the answer is
            // still on its way.
            self.retire_pending_row();
        }
        let previous_last_user = self
            .messages
            .borrow()
            .iter()
            .rposition(|seen: &ChatMessage| seen.user);
        let mut messages = self.messages.borrow_mut();
        if message.user {
            // pi restates a loaded skill as its own user message (the body
            // plus the prompt text). The optimistic prompt — or the compact
            // row a reload rebuilt — already represents this turn, so the
            // restatement is dropped rather than shown as a second bubble.
            if injected && last_turn_message(&messages).is_some_and(|m| m.user) {
                return false;
            }
            // pi echoes the user's own message; show it (dedupe if identical).
            if last_turn_message(&messages).map(|m| m.user && m.text() == message.text())
                != Some(true)
            {
                messages.push(message);
                self.streaming.set(None);
                self.stream_started.set(None);
                self.reset_generation();
                drop(messages);
                self.insert_row();
                self.remeasure_rows_behind_last_user(previous_last_user);
                return true;
            }
            return false;
        }
        // Assistant message starts. A turn's steps stream into ONE row
        // when the previous row is an assistant message, this step
        // continues it instead of stacking another "Worked" fold.
        //
        // The start snapshot may already hold the first content chunk (some
        // providers buffer one delta before emitting it); the matching first
        // delta then re-sends it. Flag the seed so that delta can drop it.
        let seed = message.steps.last();
        self.seed_text.set(seed.is_some_and(|s| !s.text.is_empty()));
        self.seed_thinking
            .set(seed.is_some_and(|s| !s.thinking.is_empty()));
        // Each step starts a fresh reasoning clock; a buffered start snapshot
        // that already carries reasoning begins it now.
        self.thinking_started.set(None);
        self.reset_generation();
        if seed.is_some_and(|s| !s.thinking.is_empty()) {
            self.begin_thinking();
        }
        let continues_run = messages.last().is_some_and(ChatMessage::is_assistant);
        if continues_run {
            let ix = messages.len() - 1;
            let slot = &mut messages[ix];
            self.step_mark.set(Some(StepMark {
                step: slot.steps.len(),
                text: 0,
                thinking: 0,
                tools: 0,
            }));
            merge_step(slot, message);
            self.streaming.set(Some(ix));
            self.mark_stream_start();
            drop(messages);
            self.remeasure_row(ix);
            return true;
        }
        let previous_last = messages.iter().rposition(ChatMessage::is_assistant);
        messages.push(message);
        let ix = messages.len() - 1;
        self.streaming.set(Some(ix));
        self.step_mark.set(Some(StepMark::default()));
        self.mark_stream_start();
        drop(messages);
        self.insert_row();
        // A steer leaves the previous row behind: inside the open turn, only
        // the last assistant row is still being written, so the row this one
        // replaces folds now. That row sits above the viewport as often as
        // not, where layout never re-measures it on its own — the list would
        // keep the taller, unfolded height and jump when the reader scrolls
        // back. Outside an open turn nothing folds, so nothing is re-measured.
        if let Some(previous) = previous_last {
            // `previous` is the last assistant row before this one was
            // pushed, so it is always below `ix`.
            let folded_now = self
                .open_turn_start
                .get()
                .is_some_and(|start| previous >= start);
            if folded_now {
                self.remeasure_row(previous);
            }
        }
        true
    }

    fn on_message_update(
        &mut self,
        assistant: &Option<AssistantMessageEvent>,
        usage: &Option<Value>,
    ) -> bool {
        use AssistantMessageEvent as Am;
        // `message_update.usage` is the provider's latest cumulative usage
        // for the response; keep it on the streaming step so the live tok/s
        // indicator reads real output counts when the provider reports them.
        if let Some(reported) = MessageUsage::from_value(usage.as_ref()) {
            self.store_live_usage(reported);
        }
        let Some(assistant) = assistant else {
            return false;
        };
        let (changed, created) = match assistant {
            Am::TextDelta { delta } => {
                let seeded = self.seed_text.replace(false);
                let mark = self.step_mark.get().map(|k| k.text).unwrap_or(0);
                // The step moved on from reasoning to its answer.
                let thinking = self.finish_thinking();
                let generation = self.note_generation();
                self.with_streaming(move |m| {
                    let step = m.current_step_mut();
                    if let Some(duration) = thinking {
                        if !step.thinking.is_empty() {
                            step.thinking_duration = Some(duration);
                        }
                    }
                    step.generation_time = Some(generation);
                    drop_seed(&mut step.text, mark, delta, seeded);
                    step.text.push_str(delta);
                })
            }
            Am::ThinkingDelta { delta } => {
                let seeded = self.seed_thinking.replace(false);
                let mark = self.step_mark.get().map(|k| k.thinking).unwrap_or(0);
                let started = self.begin_thinking();
                let generation = self.note_generation();
                self.with_streaming(move |m| {
                    let step = m.current_step_mut();
                    step.generation_time = Some(generation);
                    drop_seed(&mut step.thinking, mark, delta, seeded);
                    step.thinking.push_str(delta);
                    // Keep the per-thought clock ticking while it streams.
                    if let Some(started) = started {
                        step.thinking_duration = Some(started.elapsed());
                    }
                })
            }
            Am::ToolcallStart { value } => {
                let name = value
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                // pi 0.85 names the call id `id` (rpc.md: "toolcall_start
                // provides the call `id` and `toolName`"); older builds sent
                // `toolCallId`. Arguments are not carried here — they stream
                // in as `toolcall_delta` chunks.
                let id = value
                    .get("id")
                    .or_else(|| value.get("toolCallId"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                // A fresh call streams a fresh argument buffer.
                self.toolcall_args.borrow_mut().clear();
                // Reasoning is done once the step starts emitting tool calls.
                let thinking = self.finish_thinking();
                let (changed, created) = self.with_streaming(|m| {
                    let step = m.current_step_mut();
                    if let Some(duration) = thinking {
                        if !step.thinking.is_empty() {
                            step.thinking_duration = Some(duration);
                        }
                    }
                    let mut tool = ToolCall::from_value(name, value.get("arguments"));
                    tool.id = id.clone();
                    step.tools.push(tool);
                });
                if changed {
                    let id = id.as_deref().map(str::to_string);
                    if let (Some(mix), Some(id)) = (self.streaming.get(), id) {
                        let messages = self.messages.borrow();
                        let step_ix = messages[mix].steps.len().saturating_sub(1);
                        let tool_ix = messages[mix].steps[step_ix].tools.len().saturating_sub(1);
                        self.tool_positions
                            .borrow_mut()
                            .insert(id, (mix, step_ix, tool_ix));
                    }
                }
                (changed, created)
            }
            Am::ToolcallDelta { value } => {
                // Arguments stream as raw JSON text chunks (rpc.md: "buffer
                // toolcall_delta.delta for arguments"). Apply them to the
                // row as soon as the accumulated buffer parses, so a command
                // or file path shows while the model is still writing it.
                if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                    let generation = self.note_generation();
                    let mut buffer = self.toolcall_args.borrow_mut();
                    buffer.push_str(delta);
                    // Only a buffer that looks like a complete JSON object
                    // is worth a parse attempt — mid-stream chunks stay
                    // cheap (no O(n²) re-parse per chunk).
                    let looks_complete = buffer.trim_end().ends_with('}');
                    let parsed = looks_complete
                        .then(|| serde_json::from_str::<Value>(&buffer).ok())
                        .flatten();
                    drop(buffer);
                    match parsed {
                        Some(args) => self.with_streaming(move |m| {
                            let step = m.current_step_mut();
                            step.generation_time = Some(generation);
                            let Some(tool) = step.tools.last_mut() else {
                                return;
                            };
                            if tool.args.as_ref() == Some(&args) {
                                return;
                            }
                            // Rebuild so summary/path/line stats derive from
                            // the parsed arguments; keep live result state.
                            let mut rebuilt = ToolCall::from_value(&tool.name, Some(&args));
                            rebuilt.id = tool.id.clone();
                            rebuilt.output = tool.output.take();
                            rebuilt.failed = tool.failed;
                            rebuilt.facts = std::mem::take(&mut tool.facts);
                            *tool = rebuilt;
                        }),
                        None => (false, false),
                    }
                } else {
                    (false, false)
                }
            }
            Am::ToolcallEnd { value } => {
                // pi 0.85 nests the completed call under `toolCall`
                // (rpc.md: "toolcall_end.toolCall contains the completed
                // call"); older builds carried the fields flat on the event.
                let call = value.get("toolCall").unwrap_or(value);
                let name = call
                    .get("name")
                    .or_else(|| call.get("toolName"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let id = call
                    .get("id")
                    .or_else(|| call.get("toolCallId"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                self.toolcall_args.borrow_mut().clear();
                self.with_streaming(|m| {
                    let mut tool = ToolCall::from_value(name, call.get("arguments"));
                    tool.id = id.clone();
                    // Replace the matching call (by id; the placeholder from
                    // `toolcall_start` carries it) but keep any result
                    // already captured. Without an id, adopt the newest
                    // id-less row for the same tool before falling back to
                    // the newest row at all.
                    let step = m.current_step_mut();
                    let position = id
                        .as_deref()
                        .and_then(|id| step.tools.iter().position(|t| t.id.as_deref() == Some(id)))
                        .or_else(|| {
                            step.tools
                                .iter()
                                .rposition(|t| t.id.is_none() && t.name == name)
                        });
                    match position {
                        Some(ix) => {
                            tool.output = step.tools[ix].output.take();
                            tool.failed = step.tools[ix].failed;
                            tool.facts = std::mem::take(&mut step.tools[ix].facts);
                            step.tools[ix] = tool;
                        }
                        None => {
                            if let Some(last) = step.tools.last_mut() {
                                tool.output = last.output.take();
                                tool.failed = last.failed;
                                tool.facts = std::mem::take(&mut last.facts);
                                *last = tool;
                            } else {
                                step.tools.push(tool);
                            }
                        }
                    }
                })
            }
            Am::Other { kind, value } => match kind.as_str() {
                // Providers without streaming deliver whole blocks at once —
                // land the content even though no delta ever arrived.
                "text_end" | "thinking_end" => {
                    let content = value
                        .get("content")
                        .or_else(|| value.get("thinking"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    match content {
                        Some(content) => {
                            let is_text = kind == "text_end";
                            let mark = self
                                .step_mark
                                .get()
                                .map(|m| if is_text { m.text } else { m.thinking })
                                .unwrap_or(0);
                            // A whole-block (non-streaming) provider finishes
                            // reasoning when it delivers this block.
                            let thinking = self.finish_thinking();
                            self.with_streaming(move |m| {
                                let step = m.current_step_mut();
                                if let Some(duration) = thinking {
                                    if !step.thinking.is_empty() {
                                        step.thinking_duration = Some(duration);
                                    }
                                }
                                let target = if is_text {
                                    &mut step.text
                                } else {
                                    &mut step.thinking
                                };
                                // Deltas may already have streamed this block.
                                if target.ends_with(&content) {
                                    return;
                                }
                                let streamed = target.get(mark..).unwrap_or("");
                                if content.starts_with(streamed) {
                                    target.truncate(mark);
                                } else if !target.is_empty() {
                                    target.push_str("\n\n");
                                }
                                target.push_str(&content);
                            })
                        }
                        None => (false, false),
                    }
                }
                _ => (false, false),
            },
        };
        if changed {
            if created {
                self.insert_row();
            } else if let Some(ix) = self.streaming.get() {
                let defer = matches!(
                    assistant,
                    Am::TextDelta { .. } | Am::ThinkingDelta { .. } | Am::ToolcallDelta { .. }
                );
                if defer {
                    self.defer_stream_row(ix);
                } else {
                    self.remeasure_row(ix);
                }
            }
        }
        changed
    }

    fn on_message_end(&mut self, value: &Value) -> bool {
        // A settled tool result lands on its call — not a chat row (and not
        // a replacement for the streaming assistant message).
        if message_role(value) == Some("toolResult") {
            return self.attach_tool_result(value);
        }
        let Some(mut final_message) = ChatMessage::from_value(value) else {
            return false;
        };
        // A summary boundary is never a streamed turn; land it as its own row.
        if final_message.is_summary() {
            return self.on_message_boundary(value);
        }
        if final_message.user {
            // A new turn arriving as a settled message (no live boundary):
            // the previous run's summary row steps aside first.
            self.set_tail_row(false);
            self.flush_held_notices();
        }
        if !final_message.user {
            // The step's wall clock runs from the start of its turn; the
            // settled step replaces only its own slice of the merged row.
            final_message.elapsed = self.stream_started.get().map(|started| started.elapsed());
            // Close the reasoning clock: the settled snapshot carries no
            // timing, so the measured value must ride its step.
            let thinking = self.finish_thinking();
            if let Some(step) = final_message.steps.last_mut() {
                if thinking.is_some() && !step.thinking.is_empty() {
                    step.thinking_duration = thinking;
                }
            }
        }
        let mut messages = self.messages.borrow_mut();
        if final_message.user {
            // pi restates a loaded skill as its own user message. Its compact
            // form can differ from the typed prompt (`/skill:a  do x` →
            // `/skill:a do x`), so the text comparison below misses it — drop
            // the restatement when it lands on the prompt's row, mirroring
            // `on_message_boundary`.
            if injected_skill_message(value) && last_turn_message(&messages).is_some_and(|m| m.user)
            {
                return false;
            }
            // A finalized user message replaces any optimistic copy.
            if last_turn_message(&messages)
                .is_some_and(|last| last.user && last.text() == final_message.text())
            {
                return false;
            }
            messages.push(final_message);
            drop(messages);
            self.insert_row();
            return true;
        }
        if let Some(ix) = self.streaming.get() {
            if let Some(slot) = messages.get_mut(ix) {
                // The settled step replaces only its own slice of the merged
                // row; results captured live by `tool_execution_end` survive
                // the replacement (pi's final toolCall blocks omit them).
                let mark = self.step_mark.get().unwrap_or(StepMark {
                    step: slot.steps.len().saturating_sub(1),
                    text: 0,
                    thinking: 0,
                    tools: 0,
                });
                let live_results: Vec<(Option<String>, Option<Value>, bool, ToolFacts)> = slot
                    .steps
                    .get(mark.step)
                    .map(|step| {
                        step.tools
                            .iter()
                            .skip(mark.tools)
                            .map(|t| (t.id.clone(), t.output.clone(), t.failed, t.facts.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                // The live step's measured reasoning clock survives the
                // settled replacement (pi's snapshot has no timing).
                let live_thinking = slot
                    .steps
                    .get(mark.step)
                    .and_then(|step| step.thinking_duration);
                // A provider that reports usage only while streaming (and
                // omits it from the final message) still leaves the
                // turn's token count intact.
                let live_usage = slot
                    .steps
                    .get(mark.step)
                    .and_then(|step| step.usage.clone());
                let live_generation = slot
                    .steps
                    .get(mark.step)
                    .and_then(|step| step.generation_time);
                // The settled step carries the run's wall clock — keep it
                // on the row (merge_step does this for non-stream paths).
                let step_elapsed = final_message.elapsed.take();
                let settled_error = final_message.error.take();
                let settled_aborted = final_message.aborted;
                let mut settled_step = final_message.into_step();
                // Re-attach results pi captured live (its settled blocks omit
                // them).
                if settled_step.thinking_duration.is_none() {
                    settled_step.thinking_duration = live_thinking;
                }
                if settled_step.usage.is_none() {
                    settled_step.usage = live_usage;
                }
                if settled_step.generation_time.is_none() {
                    settled_step.generation_time = live_generation;
                }
                for tool in &mut settled_step.tools {
                    if tool.output.is_some() {
                        continue;
                    }
                    let Some(id) = &tool.id else { continue };
                    if let Some((_, output, failed, facts)) = live_results
                        .iter()
                        .rev()
                        .find(|(live_id, _, _, _)| live_id.as_deref() == Some(id))
                    {
                        tool.output = output.clone();
                        tool.failed = *failed;
                        tool.facts = facts.clone();
                    }
                }
                match slot.steps.get_mut(mark.step) {
                    Some(step) => *step = settled_step,
                    None => slot.steps.push(settled_step),
                }
                if let Some(elapsed) = step_elapsed {
                    slot.elapsed = Some(elapsed);
                }
                if settled_error.is_some() {
                    slot.error = settled_error;
                }
                if settled_aborted {
                    slot.aborted = true;
                }
                if slot.finished_at.is_none() {
                    slot.finished_at = Some(now_millis());
                }
            }
            self.streaming.set(None);
            self.step_mark.set(None);
            drop(messages);
            self.remeasure_row(ix);
            return true;
        }
        // Settled without a stream target — continue the run's last row.
        let continues_run = messages.last().is_some_and(ChatMessage::is_assistant);
        if continues_run {
            let ix = messages.len() - 1;
            merge_step(&mut messages[ix], final_message);
            drop(messages);
            self.remeasure_row(ix);
            return true;
        }
        if final_message.finished_at.is_none() {
            final_message.finished_at = Some(now_millis());
        }
        let previous_last = messages.iter().rposition(ChatMessage::is_assistant);
        messages.push(final_message);
        drop(messages);
        self.insert_row();
        // Same as a streamed message start: inside the open turn the row this
        // one replaces folds, and needs its height re-measured off screen.
        if let Some(previous) = previous_last {
            // `previous` is the last assistant row before this one was
            // pushed, so it is always below `ix`.
            let folded_now = self
                .open_turn_start
                .get()
                .is_some_and(|start| previous >= start);
            if folded_now {
                self.remeasure_row(previous);
            }
        }
        true
    }

    /// Attach a `toolResult` message's output to the tool call it answers
    /// (by `toolCallId`). The live path knows positions from
    /// `tool_execution_start`; otherwise scan backwards through the loaded
    /// messages.
    fn attach_tool_result(&mut self, value: &Value) -> bool {
        let Some((id, output, failed, facts)) = tool_result_parts(value) else {
            return false;
        };
        let position = self.tool_positions.borrow().get(&id).copied();
        if let Some((mix, step_ix, tool_ix)) = position {
            let changed = {
                let mut messages = self.messages.borrow_mut();
                match messages
                    .get_mut(mix)
                    .and_then(|m| m.steps.get_mut(step_ix))
                    .and_then(|step| step.tools.get_mut(tool_ix))
                {
                    Some(tool) => {
                        let before = (tool.output.clone(), tool.failed, tool.facts.clone());
                        if tool.output.is_none() {
                            tool.output = output;
                        }
                        tool.failed = failed;
                        tool.facts = facts;
                        before != (tool.output.clone(), tool.failed, tool.facts.clone())
                    }
                    None => false,
                }
            };
            if changed {
                self.remeasure_row(mix);
            }
            return changed;
        }
        let mut messages = self.messages.borrow_mut();
        for message in messages.iter_mut().rev() {
            let Some(tool) = message
                .steps
                .iter_mut()
                .rev()
                .flat_map(|step| step.tools.iter_mut())
                .find(|t| t.id.as_deref() == Some(id.as_str()))
            else {
                continue;
            };
            let before = (tool.output.clone(), tool.failed, tool.facts.clone());
            if tool.output.is_none() {
                tool.output = output;
            }
            tool.failed = failed;
            tool.facts = facts;
            return before != (tool.output.clone(), tool.failed, tool.facts.clone());
        }
        false
    }

    /// `tool_execution_start` upserts the call on the streaming message and
    /// records where its result should land; `tool_execution_end` attaches it.
    fn on_tool_execution(&mut self, value: &Value, end: bool) -> bool {
        let id = value
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_string);
        if end {
            let Some(id) = id.as_deref() else {
                return false;
            };
            let Some(&(mix, step_ix, tool_ix)) = self.tool_positions.borrow().get(id) else {
                return false;
            };
            let changed = {
                let mut messages = self.messages.borrow_mut();
                let Some(tool) = messages
                    .get_mut(mix)
                    .and_then(|m| m.steps.get_mut(step_ix))
                    .and_then(|step| step.tools.get_mut(tool_ix))
                else {
                    return false;
                };
                let result = value.get("result").or_else(|| value.get("partialResult"));
                let next = result.map(normalize_tool_result);
                let next_text = tool_body_text(next.as_ref());
                let prev_text = tool_body_text(tool.output.as_ref());
                let before = (tool.output.clone(), tool.failed, tool.facts.clone());
                tool.facts = result.map(ToolFacts::from_result).unwrap_or_default();
                // A subagent's end often carries no text. Keep the body the
                // updates already showed, so the expanded card still has it.
                // Other tools still take the end payload, including a
                // structured result.
                let keep_body =
                    is_subagent_tool(&tool.name) && next_text.is_empty() && !prev_text.is_empty();
                if !keep_body {
                    tool.output = next;
                }
                tool.failed = value
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                before != (tool.output.clone(), tool.failed, tool.facts.clone())
            };
            if changed {
                self.remeasure_row(mix);
            }
            return changed;
        }
        // Start: upsert on the streaming message (creating it if a tool
        // execution begins before any `message_start`).
        // The gap until the next delta is execution, not decode.
        self.pause_generation();
        let name = value
            .get("toolName")
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_string();
        let mut created = false;
        let mut messages = self.messages.borrow_mut();
        let mix = match self.streaming.get() {
            Some(mix) => mix,
            None => {
                // Execution starts after the assistant step settled — adopt
                // the run's merged row instead of stacking a new one.
                if messages.last().is_some_and(ChatMessage::is_assistant) {
                    let ix = messages.len() - 1;
                    self.step_mark.set(Some(StepMark {
                        step: messages[ix].steps.len().saturating_sub(1),
                        text: 0,
                        thinking: 0,
                        tools: 0,
                    }));
                    self.streaming.set(Some(ix));
                    self.mark_stream_start();
                    ix
                } else {
                    messages.push(ChatMessage::empty_assistant());
                    let mix = messages.len() - 1;
                    self.streaming.set(Some(mix));
                    self.mark_stream_start();
                    created = true;
                    mix
                }
            }
        };
        let Some(message) = messages.get_mut(mix) else {
            return false;
        };
        let step_ix = message.steps.len().saturating_sub(1);
        let Some(step) = message.steps.get_mut(step_ix) else {
            return false;
        };
        let position = id
            .as_deref()
            .and_then(|id| step.tools.iter().position(|t| t.id.as_deref() == Some(id)))
            .or_else(|| {
                // Adopt an id-less row created by `toolcall_start` for the
                // same call instead of duplicating it.
                let last = step.tools.last_mut()?;
                if last.id.is_none() && last.name == name {
                    if let Some(id) = &id {
                        last.id = Some(id.clone());
                    }
                    Some(step.tools.len() - 1)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| {
                let mut tool = ToolCall::from_value(&name, value.get("args"));
                tool.id = id.clone();
                step.tools.push(tool);
                step.tools.len() - 1
            });
        if let Some(id) = &id {
            self.tool_positions
                .borrow_mut()
                .insert(id.clone(), (mix, step_ix, position));
        }
        drop(messages);
        if created {
            self.insert_row();
        } else {
            self.remeasure_row(mix);
        }
        true
    }

    /// `tool_execution_update` streams the accumulated `partialResult` —
    /// replace the call's output in place so an open detail card follows the
    /// command's progress. The row only remeasures when the growing output
    /// is visible (the tool's detail card is open); a closed card's height
    /// does not change, so streaming output never churns the list layout.
    fn on_tool_execution_update(&mut self, value: &Value) -> bool {
        let Some(id) = value.get("toolCallId").and_then(Value::as_str) else {
            return false;
        };
        let Some(partial) = value.get("partialResult") else {
            return false;
        };
        let Some(&(mix, step_ix, tool_ix)) = self.tool_positions.borrow().get(id) else {
            return false;
        };
        let output = normalize_tool_result(partial);
        let facts = ToolFacts::from_result(partial);
        let mut messages = self.messages.borrow_mut();
        let Some(message) = messages.get_mut(mix) else {
            return false;
        };
        // Flat tool index across the message's steps — the detail/copy key
        // space the view uses.
        let flat_ix = message
            .steps
            .iter()
            .take(step_ix)
            .map(|step| step.tools.len())
            .sum::<usize>()
            + tool_ix;
        let Some(tool) = message
            .steps
            .get_mut(step_ix)
            .and_then(|step| step.tools.get_mut(tool_ix))
        else {
            return false;
        };
        if tool.output.as_ref() == Some(&output) && tool.facts == facts {
            return false;
        }
        tool.output = Some(output);
        tool.facts = facts;
        let detail_open = self.expanded_tools.borrow().contains(&(mix, flat_ix));
        drop(messages);
        if detail_open {
            self.defer_stream_row(mix);
        }
        true
    }

    /// Mutate the assistant message currently being streamed. A turn's
    /// steps share one row: with no stream target, a previous assistant row
    /// continues (with a step mark) instead of stacking a new one. Returns
    /// `(changed, created)` — `created` inserts a list row.
    fn with_streaming(&mut self, mutate: impl FnOnce(&mut ChatMessage)) -> (bool, bool) {
        let mut messages = self.messages.borrow_mut();
        let (ix, created) = match self.streaming.get() {
            Some(ix) => (ix, false),
            None => {
                if messages.last().is_some_and(ChatMessage::is_assistant) {
                    // Continue the settled step's row with a fresh step.
                    let ix = messages.len() - 1;
                    self.step_mark.set(Some(StepMark {
                        step: messages[ix].steps.len(),
                        text: 0,
                        thinking: 0,
                        tools: 0,
                    }));
                    self.reset_generation();
                    self.streaming.set(Some(ix));
                    (ix, false)
                } else {
                    messages.push(ChatMessage::empty_assistant());
                    let ix = messages.len() - 1;
                    self.streaming.set(Some(ix));
                    self.step_mark.set(Some(StepMark::default()));
                    self.reset_generation();
                    (ix, true)
                }
            }
        };
        self.mark_stream_start();
        let changed = messages
            .get_mut(ix)
            .map(|message| {
                // Deltas stream into the run's current (last) step.
                if message.steps.is_empty() {
                    message.steps.push(Step::default());
                }
                mutate(message);
                true
            })
            .unwrap_or(false);
        (changed, created)
    }

    /// Keep the provider's latest cumulative `message_update.usage` on the
    /// step currently streaming. Never opens a row: a usage-only update is
    /// not a reason to create one.
    fn store_live_usage(&self, usage: MessageUsage) {
        let Some(ix) = self.streaming.get() else {
            return;
        };
        let mut messages = self.messages.borrow_mut();
        if let Some(step) = messages
            .get_mut(ix)
            .and_then(|message| message.steps.last_mut())
        {
            step.usage = Some(usage);
        }
    }

    /// Longest inter-delta gap still counted as generation. Tool execution,
    /// provider stalls, and the round-trip before a step's first token all
    /// exceed this, so they stay out of the rate.
    const GENERATION_GAP: Duration = Duration::from_millis(1_000);

    /// Begin a fresh step's generation clock.
    fn reset_generation(&self) {
        self.generation_time.set(Duration::ZERO);
        self.last_delta_at.set(None);
    }

    /// Stop counting until the next delta — a tool is running, so the gap
    /// is execution, not decode.
    fn pause_generation(&self) {
        self.last_delta_at.set(None);
    }

    /// Account for one content delta (text, thinking, or tool-call
    /// arguments) and return the step's accumulated generation time.
    fn note_generation(&self) -> Duration {
        let now = Instant::now();
        if let Some(previous) = self.last_delta_at.replace(Some(now)) {
            let gap = now.saturating_duration_since(previous);
            if gap <= Self::GENERATION_GAP {
                self.generation_time.set(self.generation_time.get() + gap);
            }
        }
        self.generation_time.get()
    }

    fn mark_stream_start(&self) {
        if self.stream_started.get().is_none() {
            self.stream_started.set(Some(Instant::now()));
        }
    }

    /// Mark the start of the current step's reasoning (once) and return the
    /// clock — `None` only if reasoning already finished.
    fn begin_thinking(&self) -> Option<Instant> {
        if self.thinking_started.get().is_none() {
            self.thinking_started.set(Some(Instant::now()));
        }
        self.thinking_started.get()
    }

    /// Close the current step's reasoning clock, returning how long it ran.
    fn finish_thinking(&self) -> Option<Duration> {
        self.thinking_started
            .take()
            .map(|started| started.elapsed())
    }

    fn insert_row(&self) {
        // The tail slot, when present, is the last list item. The new message
        // was already pushed, so it belongs at that index and the card's
        // measured height stays on the tail.
        let at = self.messages.borrow().len().saturating_sub(1);
        self.scroller.splice(at..at, 1);
        self.scroller.note_activity();
    }

    /// Insert one row at `at` and keep every row-indexed fold, scroll, hover
    /// and tool key pointing at the row it was opened on.
    ///
    /// A compaction boundary is the only mid-list insert; appending stays
    /// [`Self::insert_row`]. The alternative — clear the fold state, as
    /// `load_from` does — would collapse cards the reader had opened on every
    /// compaction, and shifting is the difference between "the log grew a
    /// row" and "the transcript was rebuilt".
    fn insert_row_at(&mut self, at: usize, message: ChatMessage) {
        self.set_tail_row(false);
        let at = at.min(self.messages.borrow().len());
        self.messages.borrow_mut().insert(at, message);
        self.shift_row_indices(at);
        self.invalidate_user_turns();
        self.scroller.splice(at..at, 1);
        self.scroller.note_activity();
    }

    /// Move every row index at or past `at` one row down.
    fn shift_row_indices(&mut self, at: usize) {
        let shift = |ix: usize| if ix >= at { ix + 1 } else { ix };

        fn rekey<K, V>(
            map: &Rc<RefCell<HashMap<K, V>>>,
            key: impl Fn(&K) -> usize + Copy,
            rebuild: impl Fn(K, usize) -> K,
        ) where
            K: std::hash::Hash + Eq + Clone,
        {
            let old = std::mem::take(&mut *map.borrow_mut());
            let mut out = HashMap::with_capacity(old.len());
            for (key_value, value) in old {
                out.insert(rebuild(key_value.clone(), key(&key_value)), value);
            }
            *map.borrow_mut() = out;
        }

        // Sets keyed only by the row, then by (row, …) tuples.
        for set in [&self.expanded_turns, &self.expanded_files] {
            let old = std::mem::take(&mut *set.borrow_mut());
            *set.borrow_mut() = old.into_iter().map(shift).collect();
        }
        let old = std::mem::take(&mut *self.copied.borrow_mut());
        *self.copied.borrow_mut() = old.into_iter().map(|(ix, at)| (shift(ix), at)).collect();
        for set in [&self.expanded_tools, &self.thinking_detached] {
            let old = std::mem::take(&mut *set.borrow_mut());
            *set.borrow_mut() = old.into_iter().map(|(ix, n)| (shift(ix), n)).collect();
        }
        rekey(&self.expanded_activities, |k| k.0, |k, ix| (ix, k.1));
        rekey(&self.thinking_scrolls, |k| k.0, |k, ix| (ix, k.1));
        rekey(&self.collapsed_thoughts, |k| k.0, |k, ix| (ix, k.1));
        let old = std::mem::take(&mut *self.expanded_sections.borrow_mut());
        *self.expanded_sections.borrow_mut() = old
            .into_iter()
            .map(|(ix, n, s)| (shift(ix), n, s))
            .collect();
        let old = std::mem::take(&mut *self.copied_sections.borrow_mut());
        *self.copied_sections.borrow_mut() = old
            .into_iter()
            .map(|((ix, n, s), at)| ((shift(ix), n, s), at))
            .collect();
        let old = std::mem::take(&mut *self.copied_paths.borrow_mut());
        *self.copied_paths.borrow_mut() = old
            .into_iter()
            .map(|((ix, f), at)| ((shift(ix), f), at))
            .collect();
        let old = std::mem::take(&mut *self.expanded_blocks.borrow_mut());
        *self.expanded_blocks.borrow_mut() = old
            .into_iter()
            .map(|(ix, salt, b)| (shift(ix), salt, b))
            .collect();
        let old = std::mem::take(&mut *self.tool_positions.borrow_mut());
        *self.tool_positions.borrow_mut() = old
            .into_iter()
            .map(|(id, (ix, t, f))| (id, (shift(ix), t, f)))
            .collect();

        // Single-slot pointers.
        for slot in [
            &self.hovered_turn,
            &self.hovered_usage,
            &self.streaming,
            &self.open_turn_start,
        ] {
            if let Some(ix) = slot.get() {
                slot.set(Some(shift(ix)));
            }
        }
        if let Some(ix) = self.review_card_start {
            self.review_card_start = Some(shift(ix));
        }
        // Rows waiting to be remeasured move with their row. A parked
        // transcript records heights here and nothing else would recompute
        // them: clearing would leave stale, clipped rows after adopt.
        for set in [&self.dirty_rows, &self.stream_paint_rows] {
            let old = std::mem::take(&mut *set.borrow_mut());
            *set.borrow_mut() = old.into_iter().map(shift).collect();
        }
        // A selection spanning the insert cannot be kept honest by moving an
        // index; drop it rather than silently select other text.
        self.text_selection.borrow_mut().clear();
    }

    /// Remeasure the row that is streaming, if any. A settings change that
    /// opens or closes the live thinking card changes that row's height
    /// without a new token to trigger the usual remeasure.
    pub(crate) fn remeasure_streaming_row(&self) {
        if let Some(ix) = self.streaming.get() {
            self.remeasure_row(ix);
        }
    }

    /// Same item count, new height — do not insert a blank row.
    fn remeasure_row(&self, ix: usize) {
        self.stream_paint_rows.borrow_mut().remove(&ix);
        if !self.presented {
            self.dirty_rows.borrow_mut().insert(ix);
            return;
        }
        self.scroller.remeasure_items(ix..ix + 1);
        self.scroller.note_activity();
    }

    /// Recover if stream updates previously inserted extra list slots.
    fn resync_list(&self) {
        let count = self.messages.borrow().len() + self.wants_tail_row() as usize;
        if self.scroller.item_count() != count {
            self.scroller.reset(count);
        }
    }

    /// One slot after the last message serves two ends: the pending-reply row
    /// while a prompt is out, and the end-of-task changed-files card once the
    /// run settles. Both are "a row after the last message", so they share the
    /// slot instead of leaving an empty row between them.
    fn wants_tail_row(&self) -> bool {
        self.tail_summary.get() || self.awaiting_reply.get()
    }

    /// Add or remove the tail slot to match [`Self::wants_tail_row`], leaving
    /// the message rows alone (a pending reply must not re-scroll the reader).
    fn sync_tail_row(&self) {
        let present = self.wants_tail_row();
        let count = self.scroller.item_count();
        let occupied = count > self.messages.borrow().len();
        match (present, occupied) {
            (true, false) => {
                self.scroller.append(1);
            }
            (false, true) => {
                self.scroller.splice(count.saturating_sub(1)..count, 0);
            }
            _ => {}
        }
    }

    /// Take the pending row down. Called *before* the message list grows, so
    /// the slot bookkeeping (row count == messages + tail) stays exact.
    fn retire_pending_row(&self) {
        if !self.awaiting_reply.get() {
            return;
        }
        self.awaiting_reply.set(false);
        self.sync_tail_row();
    }

    /// The prompt is away: show the live row now, and start the turn's clock
    /// at the send rather than at the first token, so the indicator cannot sit
    /// silent while the provider is thinking (or the process is still booting).
    pub fn expect_reply(&mut self) {
        self.awaiting_reply.set(true);
        self.mark_stream_start();
        self.sync_tail_row();
    }

    /// The turn never started (pi rejected the prompt) or the run is over:
    /// drop the pending row and its clock.
    pub fn abandon_reply(&mut self) {
        if !self.awaiting_reply.get() && self.stream_started.get().is_none() {
            return;
        }
        self.awaiting_reply.set(false);
        if self.streaming.get().is_none() {
            self.stream_started.set(None);
        }
        self.sync_tail_row();
    }

    /// Files the latest turn edited or wrote, with the same paths and +/−
    /// counts Review shows for that turn. Empty until [`Self::set_review_card_scope`]
    /// names the turn, and empty when that turn has no such calls.
    pub fn changed_files_summary(&self) -> Vec<(String, u64, u64)> {
        self.review_card_files.clone()
    }

    /// Point the changed-files card at the latest turn. `start` is that
    /// turn's first message index; `None` hides the card.
    pub(crate) fn set_review_card_scope(&mut self, start: Option<usize>, workspace: Option<&Path>) {
        self.review_card_start = start;
        self.review_workspace = workspace.map(Path::to_path_buf);
        self.review_refresh_pending.set(false);
        self.rebuild_review_card();
    }

    /// Coalesce onto the stream cadence. Parked transcripts skip the card.
    fn request_review_refresh(&mut self) {
        if !self.presented {
            return;
        }
        self.review_refresh_pending.set(true);
    }

    /// Rebuild the card from calls that have already landed in the latest turn.
    /// A parked transcript keeps the files it had when it left the screen.
    fn rebuild_review_card(&mut self) {
        if !self.presented {
            return;
        }
        let Some(start) = self.review_card_start else {
            self.review_card_files.clear();
            self.set_tail_row(false);
            return;
        };
        let calls = self.recorded_calls(start, self.message_count());
        let files = crate::turn_review::file_counts(&calls, self.review_workspace.as_deref());
        let show = !files.is_empty();
        self.review_card_files = files;
        self.set_tail_row(show);
    }

    /// Add or remove the end-of-task summary row (the extra list slot after
    /// the last message row). Shown once a run settles with file edits;
    /// removed when a new turn begins or the transcript rebuilds.
    fn set_tail_row(&self, present: bool) {
        if present == self.tail_summary.get() {
            return;
        }
        self.tail_summary.set(present);
        // A pending prompt owns the slot in between: adding the summary while
        // the live row is up must not double it, and removing it must not take
        // the live row down with it.
        self.sync_tail_row();
    }

    /// True when no messages are loaded (drives the empty state).
    pub fn is_empty(&self) -> bool {
        self.messages.borrow().is_empty()
    }

    /// Text of the first real user prompt, if any. The sidebar uses it as the
    /// placeholder row's preview while the session file is not yet on disk
    /// (pi flushes lazily), so the open session never reads as title-only.
    pub fn first_user_message(&self) -> Option<String> {
        self.messages
            .borrow()
            .iter()
            .find(|message| message.user && !message.text().trim().is_empty())
            .map(|message| message.text())
    }

    /// Mark the one-time rail hint as seen — it stops rendering and the
    /// dismissal persists for this install. Returns true on the first call
    /// (i.e. the UI should repaint).
    pub fn dismiss_rail_hint(&self) -> bool {
        dismiss_rail_hint_state(&self.rail_hint_dismissed, &self.rail_hint_shown_at)
    }

    /// Heartbeat check: self-dismiss the rail hint once its TTL elapsed.
    /// Returns true when the dismissal just happened (repaint needed).
    pub fn rail_hint_timed_out(&self) -> bool {
        let Some(shown_at) = self.rail_hint_shown_at.get() else {
            return false;
        };
        if self.rail_hint_dismissed.get() || shown_at.elapsed() < RAIL_HINT_TTL {
            return false;
        }
        self.dismiss_rail_hint()
    }

    /// Text of the most recent assistant response (streaming partials
    /// included), with its row index for the copy feedback — the keyboard
    /// mirror of the footer copy button.
    pub fn last_response_text(&self) -> Option<(usize, String)> {
        let messages = self.messages.borrow();
        let ix = messages
            .iter()
            .rposition(|message| message.is_assistant() && !message.text().trim().is_empty())?;
        Some((ix, messages[ix].text()))
    }

    /// The settled run's last assistant message usage, for the debug-build
    /// per-turn diagnostic log.
    pub fn last_message_usage(&self) -> Option<MessageUsage> {
        self.messages.borrow().last().and_then(ChatMessage::usage)
    }

    /// The settled run's last message generation clock — pi's `durationMs`
    /// (prefill plus decode), or the client-measured fallback.
    pub fn last_message_duration(&self) -> Option<Duration> {
        self.messages
            .borrow()
            .last()
            .and_then(ChatMessage::generation_time)
    }

    /// Summarize the turn that just settled for a background notification:
    /// the newest assistant message's answer (or the agent error that ended
    /// it) and whether the user aborted it. A user message newer than the
    /// newest answer means this run produced none — the summary stays empty
    /// rather than reporting the previous turn's text.
    pub fn latest_turn_summary(&self) -> Option<TurnSummary> {
        let messages = self.messages.borrow();
        let Some(ix) = messages.iter().rposition(ChatMessage::is_assistant) else {
            // A settle with no assistant message at all (the run failed
            // before any text); still worth a quiet "turn finished" ping.
            return Some(TurnSummary::default());
        };
        if ix + 1 != messages.len() {
            return Some(TurnSummary::default());
        }
        let message = &messages[ix];
        if message.aborted {
            return Some(TurnSummary {
                aborted: true,
                ..TurnSummary::default()
            });
        }
        let text = message.text();
        Some(TurnSummary {
            body: if text.trim().is_empty() {
                message.error.clone().unwrap_or_default()
            } else {
                text
            },
            failed: message.error.is_some(),
            aborted: false,
        })
    }

    /// Pin the per-message copy feedback (green check) as if the footer
    /// button had been clicked.
    pub fn mark_copied(&self, ix: usize) {
        self.copied.borrow_mut().insert(ix, Instant::now());
    }

    /// Jump the scroller to the previous (`direction < 0`) or next user
    /// turn relative to the current viewport — the keyboard mirror of the
    /// navigation rail's ticks. Returns `false` when there is nowhere to go.
    pub fn jump_turn(&self, direction: i32) -> bool {
        let target = {
            let messages = self.messages.borrow();
            let user_turns: Vec<usize> = messages
                .iter()
                .enumerate()
                .filter(|(_, message)| message.user)
                .map(|(ix, _)| ix)
                .collect();
            if user_turns.is_empty() {
                return false;
            }
            // At the live edge the reader is on the newest turn; the
            // viewport hint only anchors a reader who scrolled away. Without
            // this, ⌘↑ from the tail compared against a stale row 0 and never
            // moved.
            let current = if self.scroller.is_following_tail() {
                self.scroller.item_count()
            } else {
                self.scroller.first_visible_index()
            };
            // The turn the viewport is reading: the newest user turn at or
            // above the first visible row (same rule the rail uses).
            let pos = user_turns
                .iter()
                .rposition(|&ix| ix <= current)
                .unwrap_or(0);
            let next_pos = if direction < 0 {
                pos.saturating_sub(1)
            } else {
                (pos + 1).min(user_turns.len() - 1)
            };
            if next_pos == pos {
                return false;
            }
            user_turns[next_pos]
        };
        self.scroller.scroll_to_item(target)
    }

    /// Show the just-sent prompt immediately — pi does not echo user
    /// messages in RPC mode. A later identical echo is deduped. `images`
    /// are the attachments that rode along with the prompt.
    /// Show an extension's live `notify` as a feed row. Live-only: pi does not
    /// store a `notify`, so a reload drops the row. Returns whether the list
    /// changed (a held notice does not change it yet).
    pub fn push_notice(&mut self, label: &str, text: &str) -> bool {
        match ChatMessage::notice_row(label, text) {
            Some(notice) => self.land_notice(notice),
            None => false,
        }
    }

    /// Land an extension notice, or hold it. A notice never sits directly
    /// after an assistant row: that would split a run that is still streaming
    /// tool calls into a second row, and the end-of-task card and footer read
    /// the last row. It also never lands on an empty transcript, which would
    /// swap the new-task page for a chat view. Held notices land just ahead of
    /// the next user prompt.
    ///
    /// A repeat of the newest notice is dropped: pi emits `message_start` and
    /// `message_end` for a custom message, and the toast dedupes the same way.
    fn land_notice(&mut self, notice: ChatMessage) -> bool {
        let key = |message: &ChatMessage| {
            message
                .summary
                .as_ref()
                .map(|row| (row.notice.clone(), row.summary.clone()))
        };
        let mut messages = self.messages.borrow_mut();
        let newest = match self.held_notices.last() {
            Some(held) => Some(held),
            None if self.awaiting_new_session => None,
            None => messages.last().filter(|last| last.is_notice()),
        };
        if newest.is_some_and(|newest| key(newest) == key(&notice)) {
            return false;
        }
        if self.awaiting_new_session || messages.last().is_none_or(ChatMessage::is_assistant) {
            self.held_notices.push(notice);
            return false;
        }
        messages.push(notice);
        drop(messages);
        self.insert_row();
        true
    }

    /// Whether `event` is about to open an assistant row while notices are
    /// still held. Held notices exist past the first row only behind an
    /// assistant row, so this is the empty-transcript case: they belong ahead
    /// of the first row, as a reload would order them.
    fn held_notices_precede(&self, event: &Event) -> bool {
        if self.held_notices.is_empty() {
            return false;
        }
        match event {
            // Only a message that becomes a conversation row opens one: not a
            // `system` loadout, a `toolResult`, or a custom message (a notice
            // itself, which queues behind the others).
            Event::MessageStart { value } | Event::MessageEnd { value } => {
                if !matches!(
                    message_role(value),
                    Some("user" | "assistant" | "compactionSummary" | "branchSummary")
                ) {
                    return false;
                }
            }
            // Streamed content and tool runs open a row when no start came.
            Event::MessageUpdate {
                assistant: Some(_), ..
            }
            | Event::ToolExecutionStart { .. }
            | Event::ToolExecutionUpdate { .. }
            | Event::ToolExecutionEnd { .. } => {}
            _ => return false,
        }
        !self
            .messages
            .borrow()
            .last()
            .is_some_and(ChatMessage::is_assistant)
    }

    /// A session reused in place for a new task calls this before sending
    /// `new_session`: the old session's waiting notices are dropped, and
    /// notices arriving until the reply clears the transcript (the new
    /// session's `session_start` hooks) are held, not added to the old rows.
    pub fn begin_new_session(&mut self) {
        self.held_notices.clear();
        self.awaiting_new_session = true;
    }

    /// Land the held notices ahead of the message about to be pushed.
    fn flush_held_notices(&mut self) {
        for notice in std::mem::take(&mut self.held_notices) {
            self.messages.borrow_mut().push(notice);
            self.insert_row();
        }
    }

    /// [`Self::clear`] for the `new_session` reply: pi runs the new
    /// session's `session_start` hooks first, so a `notify` they raised is
    /// already waiting and belongs to the session this clear opens.
    pub fn clear_for_new_session(&mut self) {
        let held = std::mem::take(&mut self.held_notices);
        self.clear();
        self.held_notices = held;
        self.awaiting_new_session = false;
    }

    pub fn append_user_message(&mut self, text: &str, images: Vec<Arc<Image>>) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        // A new task begins: the previous run's summary row steps aside.
        self.set_tail_row(false);
        self.flush_held_notices();
        let mut messages = self.messages.borrow_mut();
        if last_turn_message(&messages).map(|m| m.user && m.text() == trimmed) == Some(true) {
            return false;
        }
        let previous_last_user = messages.iter().rposition(|seen| seen.user);
        messages.push(ChatMessage {
            user: true,
            summary: None,
            steps: vec![Step {
                text: trimmed.to_string(),
                ..Step::default()
            }],
            images,
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
            entry_ids: Vec::new(),
        });
        drop(messages);
        self.insert_row();
        self.remeasure_rows_behind_last_user(previous_last_user);
        true
    }

    /// Drop live streaming state so the working indicator and stop
    /// affordances clear even if a message end was missed.
    fn clear_live_state(&mut self) {
        self.streaming.set(None);
        self.step_mark.set(None);
        self.stream_started.set(None);
        self.turn_started.set(None);
        self.thinking_started.set(None);
        self.reset_generation();
        // A run that ends without ever streaming (an aborted first request, a
        // provider that answered with an error) stops waiting too.
        self.awaiting_reply.set(false);
        self.sync_tail_row();
    }

    /// Turn end (or abort): drop live streaming state, then pin the latest
    /// turn's changed-files card when that turn edited or wrote a file.
    fn end_live_run(&mut self) {
        self.clear_live_state();
        self.review_refresh_pending.set(false);
        self.rebuild_review_card();
    }

    /// True while an assistant message is still streaming.
    pub fn is_streaming(&self) -> bool {
        self.streaming.get().is_some()
    }

    /// True from the moment a prompt is sent until its first step streams (or
    /// the turn is abandoned). A turn is in flight across that whole window, so
    /// the app's `is_running` — and every gate built on it — must see it.
    pub fn is_awaiting_reply(&self) -> bool {
        self.awaiting_reply.get()
    }

    /// Message indices whose text contains `needle` (already lowercased), in
    /// append order — drives the in-transcript find.
    pub fn find_messages(&self, needle: &str) -> Vec<usize> {
        self.messages
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, message)| message.text().to_lowercase().contains(needle))
            .map(|(ix, _)| ix)
            .collect()
    }

    /// Number of messages currently held (the find uses it to notice new
    /// arrivals while the bar is open).
    pub fn message_count(&self) -> usize {
        self.messages.borrow().len()
    }

    /// One row's answer text — a test seam for "which rows survived".
    #[cfg(test)]
    pub(crate) fn row_text(&self, ix: usize) -> Option<String> {
        self.messages.borrow().get(ix).map(ChatMessage::text)
    }

    /// Whether row `ix` is a compaction/branch-summary boundary.
    #[cfg(test)]
    pub(crate) fn is_summary(&self, ix: usize) -> bool {
        self.messages
            .borrow()
            .get(ix)
            .is_some_and(ChatMessage::is_summary)
    }

    /// Scroll the transcript so message `ix` sits at the top of the viewport.
    pub fn scroll_to_message(&self, ix: usize) -> bool {
        self.scroller.scroll_to_item(ix)
    }

    /// chars/4 heuristic over loaded messages — same estimate pi's /context
    /// view uses when the provider-serialized payload isn't available.
    pub fn estimated_tokens(&self) -> u64 {
        let chars: usize = self
            .messages
            .borrow()
            .iter()
            .map(|message| {
                message
                    .steps
                    .iter()
                    .map(|step| {
                        step.text.chars().count()
                            + step.thinking.chars().count()
                            + step
                                .tools
                                .iter()
                                .map(|tool| {
                                    tool.name.chars().count() + tool.summary.chars().count()
                                })
                                .sum::<usize>()
                    })
                    .sum::<usize>()
            })
            .sum();
        chars.div_ceil(4) as u64
    }

    /// Whether row `ix` is a settled assistant turn the footer can fork from.
    pub(crate) fn is_assistant_message(&self, ix: usize) -> bool {
        self.messages
            .borrow()
            .get(ix)
            .is_some_and(ChatMessage::is_assistant)
    }

    /// `true` for each user row, in transcript order. A fork point is the
    /// next user message after the clicked assistant reply.
    pub(crate) fn user_flags(&self) -> Vec<bool> {
        self.messages
            .borrow()
            .iter()
            .map(|message| message.user)
            .collect()
    }

    /// Drop stale Copy feedback. Returns true while any entry still needs a tick.
    pub fn prune_copy_feedback(&self) -> bool {
        let mut copied = self.copied.borrow_mut();
        let mut sections = self.copied_sections.borrow_mut();
        let mut paths = self.copied_paths.borrow_mut();
        if copied.is_empty() && sections.is_empty() && paths.is_empty() {
            return false;
        }
        let cutoff = Duration::from_secs(2);
        copied.retain(|_, at| at.elapsed() < cutoff);
        sections.retain(|_, at| at.elapsed() < cutoff);
        paths.retain(|_, at| at.elapsed() < cutoff);
        true
    }

    /// Render into the chat panel — rail + centered 760px column. The
    /// workspace roots the changed-files Review git diff; the viewport
    /// height caps the rail, and the main-area width gates its visibility.
    /// `review_changes` wires the cards' Review buttons to the side pane.
    /// `fork_session` wires the assistant footer's fork button.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        workspace: Option<&Path>,
        viewport_height: Pixels,
        main_width: Pixels,
        agent_calls: crate::agent_call_display::AgentCallDisplay,
        expand_thinking: bool,
        review_changes: Option<crate::transcript_view::ReviewOpener>,
        image_opener: Option<crate::transcript_view::ImageOpener>,
        fork_session: Option<crate::transcript_view::ForkOpener>,
        search_hits: Option<HashSet<usize>>,
        search_active: Option<usize>,
        cx: &gpui::App,
    ) -> impl IntoElement + use<> {
        self.resync_list();
        // The tail slot exists only when a settled run left changed files.
        let summary_files = if self.tail_summary.get() {
            Some(self.changed_files_summary())
        } else {
            None
        };
        // Footer stamp: when the settled run's last message finished.
        let summary_finished_at = if summary_files.is_some() {
            self.messages.borrow().last().and_then(|m| m.finished_at)
        } else {
            None
        };
        // The run's whole usage rides the summary footer so the copy/time/
        // usage details show once, on the last element.
        let summary_usage = if summary_files.is_some() {
            self.messages.borrow().last().and_then(|m| m.usage())
        } else {
            None
        };
        transcript_view::render_transcript(
            TranscriptView {
                messages: self.messages.clone(),
                user_turns: self.cached_user_turns(),
                text_selection: self.text_selection.clone(),
                scroller: self.scroller.clone(),
                streaming: self.streaming.clone(),
                stream_started: self.stream_started.clone(),
                awaiting_reply: self.awaiting_reply.clone(),
                turn_started: self.turn_started.clone(),
                expanded_turns: self.expanded_turns.clone(),
                expanded_files: self.expanded_files.clone(),
                agent_calls,
                expand_thinking,
                expanded_activities: self.expanded_activities.clone(),
                expanded_tools: self.expanded_tools.clone(),
                copied: self.copied.clone(),
                copied_sections: self.copied_sections.clone(),
                copied_paths: self.copied_paths.clone(),
                expanded_sections: self.expanded_sections.clone(),
                expanded_blocks: self.expanded_blocks.clone(),
                thinking_scrolls: self.thinking_scrolls.clone(),
                collapsed_thoughts: self.collapsed_thoughts.clone(),
                thinking_detached: self.thinking_detached.clone(),
                hovered_turn: self.hovered_turn.clone(),
                hovered_usage: self.hovered_usage.clone(),
                rail_hint_dismissed: self.rail_hint_dismissed.clone(),
                rail_hint_shown_at: self.rail_hint_shown_at.clone(),
                workspace: workspace.map(Path::to_path_buf),
                viewport_height,
                main_width,
                rail_scroll: self.rail_scroll.clone(),
                rail_autoscroll: self.rail_autoscroll.clone(),
                summary_files,
                summary_finished_at,
                summary_usage,
                review_changes,
                image_opener,
                fork_session,
                search_hits: search_hits.map(|hits| Rc::new(RefCell::new(hits))),
                search_active: search_active.map(|ix| Rc::new(Cell::new(Some(ix)))),
                open_turn_start: self.open_turn_start.get(),
                parse_generation: self.load_generation,
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Sending a prompt must put the live row up at once — the regression is a
    /// transcript that stays silent from Enter until the first token lands.
    #[test]
    fn sending_a_prompt_shows_the_live_row_immediately() {
        let mut transcript = Transcript::new();
        transcript.append_user_message("ship it", Vec::new());
        assert!(!transcript.awaiting_reply.get(), "nothing is in flight yet");
        assert_eq!(transcript.scroller.item_count(), 1);

        transcript.expect_reply();
        assert!(transcript.awaiting_reply.get(), "the tail row goes up now");
        assert!(
            transcript.stream_started.get().is_some(),
            "the Working clock starts at the send, not at the first token"
        );
        // The row is the list's tail slot: messages + 1.
        assert_eq!(transcript.scroller.item_count(), 2);
    }

    /// The first streamed step takes the pending row down and leaves exactly
    /// one row per message (no phantom slot between the live row and the
    /// assistant turn).
    #[test]
    fn the_first_streamed_step_retires_the_pending_row() {
        let mut transcript = Transcript::new();
        transcript.append_user_message("ship it", Vec::new());
        transcript.expect_reply();

        transcript.apply_event(&Event::MessageStart {
            value: json!({
                "type": "message_start",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": "On it" }] },
            }),
        });

        assert!(!transcript.awaiting_reply.get());
        assert!(transcript.is_streaming());
        assert_eq!(transcript.message_count(), 2);
        assert_eq!(
            transcript.scroller.item_count(),
            transcript.message_count(),
            "the tail slot closed as the live row became a message row"
        );
    }

    /// A rejected prompt (or a run that ends without streaming) must stop
    /// waiting: otherwise the composer stays on Stop and the row spins forever.
    #[test]
    fn abandoning_a_prompt_closes_the_pending_row() {
        let mut transcript = Transcript::new();
        transcript.append_user_message("ship it", Vec::new());
        transcript.expect_reply();
        assert_eq!(transcript.scroller.item_count(), 2);

        transcript.abandon_reply();
        assert!(!transcript.awaiting_reply.get());
        assert!(transcript.stream_started.get().is_none());
        assert_eq!(transcript.scroller.item_count(), 1);
        // Idempotent: unwinding twice is not a second row operation.
        transcript.abandon_reply();
        assert_eq!(transcript.scroller.item_count(), 1);
    }

    /// The end-of-task summary and the pending row share the tail slot, so a
    /// settled task's card does not sit below an empty pending row.
    #[test]
    fn the_summary_and_the_pending_row_share_the_tail_slot() {
        let mut transcript = Transcript::new();
        transcript.append_user_message("ship it", Vec::new());
        transcript.expect_reply();
        assert_eq!(transcript.scroller.item_count(), 2);

        transcript.set_tail_row(true);
        assert_eq!(transcript.scroller.item_count(), 2, "no second tail row");
        transcript.retire_pending_row();
        assert_eq!(
            transcript.scroller.item_count(),
            2,
            "the card keeps the slot"
        );

        transcript.set_tail_row(false);
        assert_eq!(transcript.scroller.item_count(), 1);
    }

    #[test]
    fn assistant_error_message_surfaces_stop_reason_error() {
        // The exact shape pi emits when the provider rejects the request:
        // `stopReason: "error"` plus `errorMessage` (see agent-loop).
        let value = json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [],
                "stopReason": "error",
                "errorMessage": "Codex error: The 'gpt-5.3-codex-spark' model is not supported when using Codex with a ChatGPT account."
            }
        });
        let expected = "Codex error: The 'gpt-5.3-codex-spark' model is not supported when using Codex with a ChatGPT account.";
        assert_eq!(message_error(&value).as_deref(), Some(expected));
        let parsed = ChatMessage::from_value(&value).expect("assistant message");
        assert!(!parsed.user);
        assert_eq!(parsed.error.as_deref(), Some(expected));

        // A clean assistant message carries no error.
        let ok = json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "hi"}],
            "stopReason": "stop"
        });
        assert!(message_error(&ok).is_none());
        assert!(ChatMessage::from_value(&ok).unwrap().error.is_none());

        // User messages never surface a provider error.
        let user = json!({"role": "user", "content": "hi", "errorMessage": "ignored"});
        assert!(message_error(&user).is_none());
    }

    #[test]
    fn aborted_message_carries_no_agent_error() {
        // pi's `createAbortedMessage`: a user stop marks the message aborted
        // but still carries `errorMessage`. The transcript must show only its
        // "Stopped" marker, never an error card or the app banner.
        let value = json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "partial"}],
                "stopReason": "aborted",
                "errorMessage": "Request was aborted"
            }
        });
        assert!(message_error(&value).is_none());
        let parsed = ChatMessage::from_value(&value).expect("assistant message");
        assert!(parsed.aborted);
        assert!(parsed.error.is_none());
    }

    #[test]
    fn real_session_payload_renders_changed_files_card() {
        // Ground-truth check against the live pi session when present:
        // `get_messages` snapshots must yield edit/write tools with paths and
        // line counts, otherwise the changed-files card never appears.
        // Regenerates the payload from the newest real session on disk.
        let mut data = None;
        if let Ok(sample) = std::fs::read_to_string("/tmp/orbit-sample.json") {
            data = serde_json::from_str(&sample).ok();
        }
        let data = data.unwrap_or_else(|| {
            let pattern = format!(
                "{}/.pi/agent/sessions/*/*.jsonl",
                std::env::var("HOME").unwrap_or_default()
            );
            let mut files: Vec<std::path::PathBuf> = glob_files(&pattern);
            files.sort_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
            for path in files.into_iter().rev() {
                let Ok(content) = std::fs::read_to_string(path) else {
                    continue;
                };
                let messages: Vec<Value> = content
                    .lines()
                    .filter_map(|line| serde_json::from_str(line).ok())
                    .filter_map(|entry: Value| {
                        let message = entry.get("message").cloned();
                        message.filter(|m| {
                            m.get("role")
                                .and_then(Value::as_str)
                                .is_some_and(|role| role == "user" || role == "assistant")
                        })
                    })
                    .collect();
                if messages.iter().any(|m| {
                    serde_json::to_string(m).is_ok_and(|s| s.contains("\"name\":\"edit\""))
                }) {
                    return serde_json::json!({ "messages": messages });
                }
            }
            eprintln!("skipping: no real session data");
            serde_json::json!({ "messages": [] })
        });
        let mut transcript = Transcript::new();
        transcript.load_from(&data);
        let messages = transcript.messages.borrow();
        if messages.is_empty() {
            eprintln!("skipping: empty session");
            return;
        }
        let cards: Vec<_> = messages
            .iter()
            .filter(|message| {
                message
                    .tools()
                    .any(|tool| tool.path.is_some() && (tool.added > 0 || tool.removed > 0))
            })
            .collect();
        assert!(
            !cards.is_empty(),
            "edit/write tool calls must produce changed-files cards"
        );
        assert!(
            cards
                .iter()
                .any(|m| m.tools().any(|t| t.added > 0 || t.removed > 0)),
            "edit tools must carry line counts"
        );
    }

    /// Sorted file list for a glob-ish pattern (no glob dep — simple scan).
    fn glob_files(pattern: &str) -> Vec<std::path::PathBuf> {
        let (dir, _rest) = pattern.split_once("/*/").unwrap_or((pattern, ""));
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    if let Ok(sessions) = std::fs::read_dir(entry.path()) {
                        for session in sessions.flatten() {
                            if session.path().extension().is_some_and(|e| e == "jsonl") {
                                out.push(session.path());
                            }
                        }
                    }
                }
            }
        }
        out
    }

    #[test]
    fn tool_results_never_become_rows_and_attach_to_calls() {
        let payload = json!({
            "messages": [
                {"role": "user", "content": "fix it"},
                {
                    "role": "assistant",
                    "content": [{
                        "type": "toolCall",
                        "id": "call_1",
                        "name": "bash",
                        "arguments": {"command": "tsc"}
                    }]
                },
                {
                    "role": "toolResult",
                    "toolCallId": "call_1",
                    "toolName": "bash",
                    "isError": true,
                    "content": [{
                        "type": "text",
                        "text": "src/app.tsx(1,1): error TS1005: ')' expected."
                    }]
                }
            ]
        });
        let mut transcript = Transcript::new();
        transcript.load_from(&payload);
        let messages = transcript.messages.borrow();
        // Two rows: the prompt and the assistant call. The toolResult must
        // NOT add a prose row (that is what mangled code into paragraphs).
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].tools().count(), 1);
        let tool = messages[1].tools().next().unwrap();
        assert!(tool.failed);
        assert_eq!(
            tool.output
                .as_ref()
                .and_then(|v: &serde_json::Value| v.as_str()),
            Some("src/app.tsx(1,1): error TS1005: ')' expected.")
        );
    }

    #[test]
    fn live_nested_events_render_and_settle() {
        // pi wraps live message events: {"type": "message_end", "message": {...}}.
        // Unwrapped parsing previously dropped the echo, the streaming text
        // (for non-delta providers) and left the working state stuck.
        let mut t = Transcript::new();
        // Non-delta provider: whole content arrives via text_end.
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": {
                "role": "assistant", "content": [], "stopReason": "pending"
            }}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::Other {
                kind: "text_end".into(),
                value: json!({"type": "text_end", "content": "hello", "contentIndex": 0}),
            }),
        });
        assert!(t.is_streaming());
        {
            let messages = t.messages.borrow();
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].text(), "hello");
        }
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "hello"}],
                "stopReason": "stop"
            }}),
        });
        assert!(!t.is_streaming(), "message end must clear the live state");
        let messages = t.messages.borrow();
        assert_eq!(messages[0].text(), "hello");
        assert!(messages[0].finished_at.is_some());
    }

    /// Deltas accrue a client-measured generation clock, and the settled
    /// replacement must carry it forward so the footer's tok/s does not
    /// vanish when the turn ends.
    #[test]
    fn live_deltas_accrue_generation_time_and_survive_settle() {
        let mut t = Transcript::new();
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": {
                "role": "assistant", "content": [], "stopReason": "pending"
            }}),
        });
        for delta in ["Hel", "lo"] {
            t.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::TextDelta {
                    delta: delta.to_string(),
                }),
            });
        }
        {
            let messages = t.messages.borrow();
            assert_eq!(messages[0].text(), "Hello");
            assert!(
                messages[0].steps[0].generation_time.is_some(),
                "the live step must carry a generation clock"
            );
        }
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Hello"}],
                "stopReason": "stop"
            }}),
        });
        let messages = t.messages.borrow();
        assert!(
            messages[0].generation_time().is_some(),
            "generation time must survive the settled replacement"
        );
        assert!(!t.is_streaming());
    }

    /// pi's own `durationMs` rides the settled step and wins over any
    /// client-measured value — the client only ever saw pi's bursts, so its
    /// clock reads far too short (and the rate far too high).
    #[test]
    fn pi_duration_ms_wins_the_generation_clock() {
        let parsed = ChatMessage::from_value(&json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "hi"}],
                "stopReason": "stop",
                "durationMs": 5237,
                "usage": {"input": 10, "output": 4, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 14}
            }
        }))
        .expect("assistant message");
        assert_eq!(parsed.steps[0].duration, Some(Duration::from_millis(5237)));

        // When pi supplies a duration it wins; without it, the client
        // measurement is still used as the fallback.
        let mut message = ChatMessage {
            user: false,
            summary: None,
            steps: vec![Step {
                generation_time: Some(Duration::from_secs(3)),
                duration: Some(Duration::from_secs(9)),
                ..Step::default()
            }],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
            entry_ids: Vec::new(),
        };
        assert_eq!(message.generation_time(), Some(Duration::from_secs(9)));
        message.steps[0].duration = None;
        assert_eq!(message.generation_time(), Some(Duration::from_secs(3)));
    }

    /// `turn_start` arms the live rate's clock — the same basis as pi's
    /// `durationMs` — so a bursty stream is not mistaken for the whole
    /// generation. Clearing live state disarms it for the next run.
    #[test]
    fn turn_start_arms_the_live_rate_clock() {
        let mut t = Transcript::new();
        assert!(t.turn_started.get().is_none());
        assert!(!t.apply_event(&Event::TurnStart));
        assert!(t.turn_started.get().is_some());
        t.clear_live_state();
        assert!(t.turn_started.get().is_none());
    }

    /// `generation_time()` sums the turn's per-step clocks (multi-step
    /// turns), and reports nothing when no step measured one.
    #[test]
    fn generation_time_sums_every_step() {
        let message = ChatMessage {
            user: false,
            summary: None,
            steps: vec![
                Step {
                    generation_time: Some(Duration::from_millis(400)),
                    ..Step::default()
                },
                Step {
                    generation_time: Some(Duration::from_millis(600)),
                    ..Step::default()
                },
            ],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
            entry_ids: Vec::new(),
        };
        assert_eq!(message.generation_time(), Some(Duration::from_secs(1)));
        let bare = ChatMessage {
            user: false,
            summary: None,
            steps: vec![Step::default()],
            images: Vec::new(),
            elapsed: None,
            finished_at: None,
            error: None,
            aborted: false,
            entry_ids: Vec::new(),
        };
        assert_eq!(bare.generation_time(), None);
    }

    #[test]
    fn nested_user_echo_dedupes_optimistic_message() {
        let mut t = Transcript::new();
        assert!(t.append_user_message("fix it", Vec::new()));
        // pi's echo (nested) must not duplicate the optimistic row.
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": {
                "role": "user", "content": "fix it"
            }}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": {
                "role": "user", "content": "fix it"
            }}),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].user);
    }

    /// An attached image that pi resized gets a dimension note appended to
    /// the echoed prompt text. The optimistic row carries the typed text only,
    /// so the echo must still dedupe instead of stacking a second bubble.
    #[test]
    fn image_hint_in_user_echo_does_not_duplicate_the_prompt() {
        let mut t = Transcript::new();
        let prompt = "can you check the attached og image";
        assert!(t.append_user_message(prompt, Vec::new()));
        let echo = format!(
            "{prompt}\n\n[Image: original 2400x1260, displayed at 2000x1050. \
             Multiply coordinates by 1.20 to map to original image.]"
        );
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": {
                "role": "user", "content": [{"type": "text", "text": echo}]
            }}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": {
                "role": "user", "content": [{"type": "text", "text": echo}]
            }}),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 1, "the prompt must render once");
        assert_eq!(messages[0].text(), prompt);
    }

    /// Reloading from disk parses the persisted prompt with its image hint;
    /// the note must not render as user copy.
    #[test]
    fn reloaded_user_prompt_strips_image_hint() {
        let mut t = Transcript::new();
        t.load_from(&json!({"messages": [
            {"role": "user", "content": [{"type": "text", "text":
                "see this\n\n[Image converted from image/heic to image/png.]\n[Image: original 800x600, displayed at 400x300. Multiply coordinates by 2.00 to map to original image.]"}]
            },
        ]}));
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text(), "see this");
    }

    /// pi emits a context-only `system` loadout/tool-change update right
    /// before the user echo (its session files show a system entry between
    /// the prompt's turn and the echoed user message). It must not become a
    /// row — and, critically, must not break the echo dedupe: a live event
    /// sequence of system start/end then user start/end shows the prompt
    /// twice when the system message lands in between.
    #[test]
    fn system_loadout_message_does_not_duplicate_the_user_echo() {
        let mut t = Transcript::new();
        assert!(t.append_user_message("hello", Vec::new()));
        let system = json!({"type": "message_start", "message": {
            "role": "system", "content": "",
            "sections": {"preamble": "You are an expert…"}
        }});
        t.apply_event(&Event::MessageStart {
            value: system.clone(),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": {
                "role": "system", "content": "",
                "sections": {"preamble": "You are an expert…"}
            }}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": {
                "role": "user", "content": [{"type": "text", "text": "hello"}]
            }}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": {
                "role": "user", "content": [{"type": "text", "text": "hello"}]
            }}),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 1, "the prompt must render once");
        assert!(messages[0].user);
        assert_eq!(messages[0].text(), "hello");
    }

    /// The same system entry in a `get_messages`/disk snapshot must be
    /// skipped, not parsed as an empty assistant row between turns.
    #[test]
    fn system_messages_are_skipped_when_reloading() {
        let message = ChatMessage::from_value(&json!({
            "role": "system", "content": "",
            "sections": {"preamble": "You are an expert…"}
        }));
        assert!(message.is_none());

        let mut t = Transcript::new();
        t.load_from(&json!({"messages": [
            {"role": "user", "content": [{"type": "text", "text": "first"}]},
            {"role": "assistant", "content": [{"type": "text", "text": "answer"}]},
            {"role": "system", "content": "", "sections": {"preamble": "…"}},
            {"role": "user", "content": [{"type": "text", "text": "hello"}]},
        ]}));
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 3, "two user turns plus one assistant row");
        assert!(messages[2].user);
        assert_eq!(messages[2].text(), "hello");
    }

    #[test]
    fn injected_skill_blocks_are_reduced_to_the_command() {
        let body = "<skill name=\"impeccable\" location=\"/x/SKILL.md\">\nBody.\n</skill>\n\npolish the retail page";
        let (name, trailing) = injected_skill(body).expect("recognised");
        assert_eq!(name, "impeccable");
        assert_eq!(trailing, "polish the retail page");
        assert_eq!(
            compact_skill_prompt(&name, &trailing),
            "/skill:impeccable polish the retail page"
        );
        // A bare command keeps just the slash command.
        assert_eq!(compact_skill_prompt("impeccable", ""), "/skill:impeccable");
        // Prose that merely opens with the tag (no close) is left alone.
        assert!(injected_skill("<skill is a tag I am discussing").is_none());
    }

    #[test]
    fn injected_skill_restatement_is_dropped_after_the_optimistic_prompt() {
        let mut t = Transcript::new();
        assert!(t.append_user_message("/skill:impeccable polish the retail page", Vec::new()));
        // pi re-states the loaded skill as a second user message. Even though
        // its compact form differs from the typed prompt, it must not stack a
        // duplicate bubble on top of it.
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": {
                "role": "user",
                "content": [{"type": "text", "text":
                    "<skill name=\"impeccable\" location=\"/x/SKILL.md\">body</skill>\n\npolish the retail page thoroughly"}]
            }}),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].text(),
            "/skill:impeccable polish the retail page"
        );
    }

    /// pi emits both `message_start` and `message_end` for the injected skill
    /// document. The compacted form can differ from the typed prompt by
    /// whitespace (`/skill:a  do x` → `/skill:a do x`), which the text
    /// comparison in `on_message_end` misses — it still must not stack a
    /// second bubble.
    #[test]
    fn injected_skill_end_does_not_duplicate_when_compact_differs() {
        let mut t = Transcript::new();
        assert!(t.append_user_message("/skill:impeccable  polish the retail page", Vec::new()));
        let inner = json!({"role": "user", "content": [{"type": "text", "text":
            "<skill name=\"impeccable\" location=\"/x/SKILL.md\">body</skill>\n\n polish the retail page"}]});
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": inner.clone()}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": inner.clone()}),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 1, "the skill echo must render once");
        assert_eq!(
            messages[0].text(),
            "/skill:impeccable  polish the retail page"
        );
    }

    /// A `message_end` with no preceding `message_start` (a missed boundary)
    /// must dedupe the skill echo on its own.
    #[test]
    fn injected_skill_end_alone_dedupes_the_optimistic_prompt() {
        let mut t = Transcript::new();
        assert!(t.append_user_message("/skill:impeccable polish the retail page", Vec::new()));
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": {
                "role": "user",
                "content": [{"type": "text", "text":
                    "<skill name=\"impeccable\" location=\"/x/SKILL.md\">body</skill>\n\npolish the retail page thoroughly"}]
            }}),
        });
        assert_eq!(t.messages.borrow().len(), 1);
    }

    #[test]
    fn reloaded_injected_skill_renders_as_a_readable_prompt() {
        // A session opened from disk holds only pi's injected block, so it is
        // rebuilt as the slash command plus the user's trailing prompt — the
        // skill body is never shown.
        let message = ChatMessage::from_value(&json!({
            "role": "user",
            "content": [{"type": "text", "text":
                "<skill name=\"impeccable\" location=\"/x/SKILL.md\">SKILL body\n</skill>\n\npolish the retail page"}]
        }))
        .expect("user message");
        assert!(message.user);
        assert_eq!(message.text(), "/skill:impeccable polish the retail page");
    }

    /// Perf harness (P6): a 10k-message transcript is the documented scale
    /// (README/PRODUCT). This guards against accidental O(n²) regressions in
    /// the model layer; the virtualized list itself is count-agnostic.
    /// The bound is deliberately generous so it never flakes on a cold CI box.
    #[test]
    fn ten_thousand_messages_stay_workable() {
        const N: usize = 10_000;
        let start = Instant::now();
        let mut t = Transcript::new();
        for ix in 0..N {
            if ix % 7 == 0 {
                t.append_user_message(&format!("needle {ix}"), Vec::new());
            } else {
                t.append_user_message(&format!("message {ix}"), Vec::new());
            }
        }
        let appended = start.elapsed();
        assert_eq!(t.message_count(), N);

        let start = Instant::now();
        let hits = t.find_messages("needle");
        let search = start.elapsed();
        assert_eq!(hits.len(), N.div_ceil(7));
        assert!(
            appended + search < Duration::from_secs(10),
            "10k-message model work took {:?} (append) + {:?} (search)",
            appended,
            search
        );
        eprintln!("10k messages: append {:?}, search {:?}", appended, search);
    }

    #[test]
    fn find_messages_matches_case_insensitively_in_order() {
        let mut t = Transcript::new();
        t.append_user_message("Fix the login bug", Vec::new());
        t.append_user_message("unrelated", Vec::new());
        t.append_user_message("another LOGIN issue", Vec::new());
        assert_eq!(t.message_count(), 3);
        assert_eq!(t.find_messages("login"), vec![0, 2]);
        assert!(t.find_messages("missing").is_empty());
    }

    #[test]
    fn summary_roles_parse_as_boundary_rows() {
        let compaction = json!({
            "role": "compactionSummary",
            "summary": "## Goal\nShip the fix",
            "tokensBefore": 150_700,
            "timestamp": 1_733_234_400_000i64
        });
        let parsed = ChatMessage::from_value(&compaction).expect("compaction row");
        assert!(parsed.is_summary());
        assert!(!parsed.is_assistant());
        assert!(!parsed.user);
        let row = parsed.summary.as_ref().expect("summary");
        assert!(!row.branch);
        assert_eq!(row.tokens_before, Some(150_700));
        assert_eq!(row.summary, "## Goal\nShip the fix");
        // The summary stays out of answer/navigation/search text paths.
        assert!(parsed.text().is_empty());

        let branch = json!({
            "role": "branchSummary",
            "summary": "Explored approach A",
            "fromId": "abc123",
            "timestamp": 1_733_234_500_000i64
        });
        let parsed = ChatMessage::from_value(&branch).expect("branch row");
        let row = parsed.summary.as_ref().expect("summary");
        assert!(row.branch);
        assert_eq!(row.tokens_before, None);
        assert!(parsed.text().is_empty());
    }

    #[test]
    fn displayable_custom_messages_parse_as_notice_rows() {
        let shown = json!({
            "role": "custom", "customType": "pet-inject", "display": true,
            "content": [{"type": "text", "text": "  [pet] 3 plans  "}],
            "timestamp": 1_733_234_400_000i64
        });
        let parsed = ChatMessage::from_value(&shown).expect("notice row");
        assert!(parsed.is_notice());
        assert!(!parsed.is_assistant());
        assert!(parsed.text().is_empty());
        let row = parsed.summary.as_ref().expect("row");
        assert_eq!(row.notice.as_deref(), Some("pet-inject"));
        assert_eq!(row.summary, "[pet] 3 plans");

        let plain = json!({"role": "custom", "customType": "x", "display": true, "content": "hi"});
        assert_eq!(
            ChatMessage::from_value(&plain)
                .unwrap()
                .summary
                .unwrap()
                .summary,
            "hi"
        );
        // Context-only and empty custom messages stay hidden.
        for hidden in [
            json!({"role": "custom", "customType": "x", "display": false, "content": "ctx"}),
            json!({"role": "custom", "customType": "x", "content": "ctx"}),
            json!({"role": "custom", "customType": "x", "display": true, "content": "  "}),
        ] {
            assert!(ChatMessage::from_value(&hidden).is_none());
        }
    }

    /// pi emits start and end for a custom message; one row, and the prompt
    /// must still render once whichever side of the echo the notice lands on.
    #[test]
    fn live_custom_notice_lands_once_and_keeps_the_prompt_deduped() {
        let custom = json!({"role": "custom", "customType": "pet-inject", "display": true,
            "content": "[pet] 3 plans"});
        let user = json!({"role": "user", "content": [{"type": "text", "text": "hello"}]});
        let mut t = Transcript::new();
        assert!(t.append_user_message("hello", Vec::new()));
        // Notice first, then pi's echo of the prompt.
        for value in [&custom, &user] {
            t.apply_event(&Event::MessageStart {
                value: json!({"type": "message_start", "message": value}),
            });
            t.apply_event(&Event::MessageEnd {
                value: json!({"type": "message_end", "message": value}),
            });
        }
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2, "prompt once, notice once");
        assert!(messages[0].user);
        assert!(messages[1].is_notice());
    }

    #[test]
    fn notify_rows_wait_for_the_first_message_then_land_before_it() {
        let mut t = Transcript::new();
        assert!(!t.push_notice("Extension", "started"));
        assert!(t.is_empty(), "an empty transcript stays the new-task page");
        assert!(t.append_user_message("hello", Vec::new()));
        {
            let messages = t.messages.borrow();
            assert_eq!(messages.len(), 2);
            assert!(messages[0].is_notice());
            assert!(messages[1].user);
        }
        assert!(t.push_notice("Extension", "later"));
        assert!(t.messages.borrow()[2].is_notice());
        assert!(!t.push_notice("Extension", "   "));
    }

    /// A notice must not split a run: after an assistant row it waits, so the
    /// following tool execution still lands on that row and the next prompt
    /// is preceded by the held notice.
    #[test]
    fn notice_after_an_assistant_row_waits_for_the_next_prompt() {
        let mut t = Transcript::new();
        assert!(t.append_user_message("go", Vec::new()));
        let assistant = json!({"role": "assistant", "content": [
            {"type": "toolCall", "id": "c1", "name": "edit", "arguments": {"path": "a.rs"}}
        ]});
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": assistant}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": assistant}),
        });
        assert!(!t.push_notice("Extension", "mid-run"));
        t.apply_event(&Event::ToolExecutionStart {
            value: json!({"toolCallId": "c1", "toolName": "edit", "args": {"path": "a.rs"}}),
        });
        {
            let messages = t.messages.borrow();
            assert_eq!(messages.len(), 2, "the notice did not split the run");
            assert_eq!(messages[1].tools().count(), 1, "one copy of the call");
        }
        assert!(t.append_user_message("next", Vec::new()));
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 4);
        assert!(
            messages[2].is_notice(),
            "held notice lands before the prompt"
        );
        assert!(messages[3].user);
    }

    #[test]
    fn repeated_notice_is_dropped_and_new_session_keeps_held_ones() {
        let mut t = Transcript::new();
        t.push_notice("Extension", "started");
        t.push_notice("Extension", "started");
        t.clear_for_new_session();
        assert!(t.append_user_message("hi", Vec::new()));
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2, "one held notice, then the prompt");
        assert!(messages[0].is_notice());
        drop(messages);
        t.clear();
        assert!(t.append_user_message("hi", Vec::new()));
        assert_eq!(
            t.messages.borrow().len(),
            1,
            "a plain clear drops held notices"
        );
    }

    #[test]
    fn reload_keeps_a_run_whole_and_holds_a_trailing_notice() {
        let payload = json!({"messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": [{"type": "text", "text": "one"}]},
            {"role": "custom", "customType": "x", "display": true, "content": "mid"},
            {"role": "assistant", "content": [{"type": "text", "text": "two"}]},
            {"role": "custom", "customType": "x", "display": true, "content": "tail"}
        ]});
        let mut t = Transcript::new();
        t.load_from(&payload);
        {
            let messages = t.messages.borrow();
            assert_eq!(messages.len(), 2, "one user row, one merged assistant run");
            assert!(messages[1].is_assistant());
            assert_eq!(messages[1].text(), "one\n\ntwo");
        }
        // Both notices wait; they land before the next prompt.
        assert!(t.append_user_message("next", Vec::new()));
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 5);
        assert!(messages[2].is_notice() && messages[3].is_notice());
        assert!(messages[4].user);
    }

    #[test]
    fn held_notices_land_before_a_first_assistant_row() {
        let mut t = Transcript::new();
        t.push_notice("Extension", "started");
        let assistant = json!({"role": "assistant", "content": [{"type": "text", "text": "hi"}]});
        t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": assistant}),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2);
        assert!(messages[0].is_notice());
        assert!(messages[1].is_assistant());
    }

    #[test]
    fn dropped_held_notices_do_not_reach_the_next_session() {
        let mut t = Transcript::new();
        assert!(t.append_user_message("go", Vec::new()));
        let assistant = json!({"role": "assistant", "content": [{"type": "text", "text": "ok"}]});
        t.apply_event(&Event::MessageEnd {
            value: json!({"type": "message_end", "message": assistant}),
        });
        t.push_notice("Extension", "old session");
        t.begin_new_session();
        t.clear_for_new_session();
        t.push_notice("Extension", "new session");
        assert!(t.append_user_message("hi", Vec::new()));
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2, "only the new session's notice + prompt");
        assert_eq!(messages[0].summary.as_ref().unwrap().summary, "new session");
    }

    #[test]
    fn new_session_notice_is_not_added_to_the_old_rows() {
        let mut t = Transcript::new();
        // The old session ends on a user row (a rejected prompt).
        assert!(t.append_user_message("old", Vec::new()));
        t.begin_new_session();
        // session_start hook of the new session fires before the reply.
        assert!(!t.push_notice("Extension", "started"));
        assert_eq!(t.messages.borrow().len(), 1, "old rows are untouched");
        t.clear_for_new_session();
        assert!(t.is_empty());
        assert!(t.append_user_message("hi", Vec::new()));
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2);
        assert!(messages[0].is_notice());
    }

    #[test]
    fn a_system_message_does_not_flush_held_notices() {
        let mut t = Transcript::new();
        t.push_notice("Extension", "started");
        let system = json!({"role": "system", "content": "",
            "sections": {"preamble": "You are an expert…"}});
        let changed = t.apply_event(&Event::MessageStart {
            value: json!({"type": "message_start", "message": system}),
        });
        assert!(!changed);
        assert!(t.is_empty(), "the new-task page stays until a real row");
    }

    #[test]
    fn custom_notices_survive_a_reload() {
        let payload = json!({"messages": [
            {"role": "user", "content": "hello"},
            {"role": "custom", "customType": "pet-inject", "display": true, "content": "plans"},
            {"role": "custom", "customType": "pet-inject", "display": false, "content": "hb"},
            {"role": "assistant", "content": [{"type": "text", "text": "hi"}]}
        ]});
        let mut t = Transcript::new();
        t.load_from(&payload);
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 3);
        assert!(messages[1].is_notice());
        assert!(messages[2].is_assistant());
    }

    #[test]
    fn summaries_stay_their_own_rows_on_load() {
        let payload = json!({"messages": [
            {"role": "user", "content": "hello"},
            {"role": "assistant", "content": [{"type": "text", "text": "hi"}]},
            {"role": "compactionSummary", "summary": "earlier work", "tokensBefore": 90_000},
            {"role": "user", "content": "kept prompt"},
            {"role": "assistant", "content": [{"type": "text", "text": "kept answer"}]}
        ]});
        let mut t = Transcript::new();
        t.load_from(&payload);
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 5);
        // The summary is not merged into the assistant before it…
        assert!(messages[1].is_assistant());
        assert!(messages[2].is_summary());
        // …and the settled turn after it is a fresh row, not a summary step.
        assert!(messages[4].is_assistant());
        assert!(messages[4].summary.is_none());
        assert_eq!(messages[4].text(), "kept answer");
    }

    #[test]
    fn assistant_after_summary_starts_a_new_row() {
        let payload = json!({"messages": [
            {"role": "compactionSummary", "summary": "boundary", "tokensBefore": 1_000},
            {"role": "assistant", "content": [{"type": "text", "text": "resumed"}]}
        ]});
        let mut t = Transcript::new();
        t.load_from(&payload);
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2);
        assert!(messages[1].is_assistant());
        assert_eq!(messages[1].text(), "resumed");
    }

    /// Stamp the newest row of `role` the way pi's `entry_appended` does.
    fn stamp_entry(t: &mut Transcript, id: &str, role: &str) {
        t.apply_event(&Event::EntryAppended {
            value: json!({
                "type": "entry_appended",
                "entry": {"type": "message", "id": id, "message": {"role": role}}
            }),
        });
    }

    fn live_assistant(t: &mut Transcript, text: &str) {
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}
            }),
        });
    }

    /// D19: a finished compaction lands ONE boundary row at the row carrying
    /// `firstKeptEntryId`, and every summarized row above it stays. This is the
    /// whole point: the log is the record, `get_messages` no longer rebuilds.
    #[test]
    fn a_compaction_boundary_lands_before_the_kept_row() {
        let mut t = Transcript::new();
        t.append_user_message("old prompt", Vec::new());
        stamp_entry(&mut t, "u1", "user");
        live_assistant(&mut t, "old answer");
        stamp_entry(&mut t, "a1", "assistant");
        t.append_user_message("kept prompt", Vec::new());
        stamp_entry(&mut t, "u2", "user");
        live_assistant(&mut t, "kept answer");
        stamp_entry(&mut t, "a2", "assistant");

        t.apply_event(&Event::CompactionEnd {
            value: json!({
                "type": "compaction_end",
                "reason": "manual",
                "aborted": false,
                "result": {
                    "summary": "## Goal\nShip it",
                    "firstKeptEntryId": "u2",
                    "tokensBefore": 553_481
                }
            }),
        });

        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 5, "history + one boundary, nothing dropped");
        assert_eq!(messages[0].text(), "old prompt");
        assert_eq!(messages[1].text(), "old answer");
        // The boundary sits BETWEEN the summarized span and the kept span —
        // not at the tail, where it would claim the kept rows were summarized.
        assert!(messages[2].is_summary() && !messages[2].is_notice());
        let row = messages[2].summary.as_ref().expect("boundary row");
        assert_eq!(row.tokens_before, Some(553_481));
        assert!(!row.branch);
        assert_eq!(messages[3].text(), "kept prompt");
        assert_eq!(messages[4].text(), "kept answer");
    }

    /// A compaction whose kept id the transcript never saw (a projection-built
    /// row, a fixture, a pi that forwarded no entry) still lands a boundary —
    /// at the tail, adjacent to the first row the model still sees.
    #[test]
    fn a_compaction_with_an_unknown_kept_id_lands_at_the_tail() {
        let mut t = Transcript::new();
        t.append_user_message("one", Vec::new());
        live_assistant(&mut t, "two");
        t.apply_event(&Event::CompactionEnd {
            value: json!({
                "result": {"summary": "earlier", "firstKeptEntryId": "never-seen"}
            }),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].text(), "one");
        assert_eq!(messages[1].text(), "two");
        assert!(messages[2].is_summary());
        assert_eq!(
            messages[2]
                .summary
                .as_ref()
                .and_then(|row| row.tokens_before),
            None
        );
    }

    /// An aborted or failed compaction has no `result` and must not paint a
    /// boundary — the rows and the banner carry that story.
    #[test]
    fn a_failed_compaction_paints_no_boundary() {
        let mut t = Transcript::new();
        t.append_user_message("one", Vec::new());
        t.apply_event(&Event::CompactionEnd {
            value: json!({"aborted": false, "errorMessage": "No API key"}),
        });
        assert_eq!(t.message_count(), 1);
    }

    /// A merged assistant turn spans several entries; every id is kept so a
    /// later boundary can still name any of them.
    #[test]
    fn a_merged_turn_keeps_every_entry_id() {
        let mut t = Transcript::new();
        t.append_user_message("prompt", Vec::new());
        stamp_entry(&mut t, "u1", "user");
        live_assistant(&mut t, "first");
        stamp_entry(&mut t, "a1", "assistant");
        live_assistant(&mut t, "second");
        stamp_entry(&mut t, "a2", "assistant");
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2, "one user row + one merged assistant row");
        assert_eq!(messages[0].entry_ids, vec!["u1".to_string()]);
        assert_eq!(
            messages[1].entry_ids,
            vec!["a1".to_string(), "a2".to_string()]
        );
        assert!(t.row_with_entry("a2").is_some());
        assert!(t.row_with_entry("nope").is_none());
    }

    /// Inserting mid-list moves every row-indexed fold, tool key and hover with
    /// its row. The alternative (clearing, as `load_from` does) would collapse
    /// cards the reader opened every time a compaction lands.
    #[test]
    fn a_boundary_insert_moves_open_state_with_its_row() {
        let mut t = Transcript::new();
        t.append_user_message("one", Vec::new());
        t.append_user_message("two", Vec::new());
        t.expanded_turns.borrow_mut().insert(1);
        t.expanded_tools.borrow_mut().insert((1, 0));
        t.tool_positions
            .borrow_mut()
            .insert("call".into(), (1, 0, 0));
        t.insert_row_at(
            1,
            ChatMessage::summary_row("compactionSummary", &json!({"summary": "boundary"})),
        );
        assert_eq!(t.message_count(), 3);
        assert!(t.messages.borrow()[1].is_summary());
        assert!(!t.expanded_turns.borrow().contains(&1));
        assert!(t.expanded_turns.borrow().contains(&2));
        assert!(t.expanded_tools.borrow().contains(&(2, 0)));
        assert_eq!(t.tool_positions.borrow()["call"].0, 2);
    }

    #[test]
    fn live_thinking_duration_rides_the_step() {
        let mut t = Transcript::new();
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::ThinkingDelta {
                delta: "reason".into(),
            }),
        });
        // The reasoning clock starts with the first delta (a running value).
        {
            let messages = t.messages.borrow();
            assert!(messages[0].steps[0].thinking_duration.is_some());
        }
        std::thread::sleep(Duration::from_millis(5));
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [{"type": "thinking", "thinking": "reason"}],
                "timestamp": 1_700_000_000_000i64
            }),
        });
        // The settled snapshot has no timing, so the measured value survives.
        let messages = t.messages.borrow();
        assert!(messages[0].steps[0].thinking_duration.is_some());
        assert_eq!(messages[0].steps[0].timestamp, Some(1_700_000_000_000));
    }

    #[test]
    fn live_assistant_steps_merge_into_one_row() {
        // One turn, many steps: each step is a separate assistant message
        // from pi, but the transcript renders ONE row with ONE fold.
        let mut t = Transcript::new();
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::TextDelta {
                delta: "step one".into(),
            }),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::ToolcallStart {
                value: json!({"toolCallId": "c1", "toolName": "bash", "arguments": {"command": "ls"}}),
            }),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "step one"},
                    {"type": "toolCall", "id": "c1", "name": "bash", "arguments": {"command": "ls"}}
                ]
            }),
        });
        t.apply_event(&Event::ToolExecutionStart {
            value: json!({"toolCallId": "c1", "toolName": "bash", "args": {"command": "ls"}}),
        });
        t.apply_event(&Event::ToolExecutionEnd {
            value: json!({"toolCallId": "c1", "result": "out", "isError": false}),
        });
        // Step 2 continues the same row.
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::TextDelta {
                delta: "step two".into(),
            }),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"role": "assistant", "content": "step two"}),
        });
        {
            let messages = t.messages.borrow();
            assert_eq!(messages.len(), 1, "steps must share one row");
            assert_eq!(messages[0].text(), "step one\n\nstep two");
            assert_eq!(messages[0].tools().count(), 1);
            assert_eq!(
                messages[0]
                    .tools()
                    .next()
                    .unwrap()
                    .output
                    .as_ref()
                    .and_then(|v: &serde_json::Value| v.as_str()),
                Some("out")
            );
            assert!(messages[0].elapsed.is_some(), "fold carries the run clock");
        }
        // A new prompt starts a fresh row.
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "next"}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"role": "user", "content": "next"}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::TextDelta {
                delta: "second".into(),
            }),
        });
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[2].text(), "second");
        assert!(messages[2].tools().next().is_none());
    }

    #[test]
    fn seeded_message_start_does_not_double_the_first_think_chunk() {
        // Some providers buffer the first chunk and put it in `message_start`,
        // then re-send that same chunk as the first `thinking_delta`. The
        // transcript must drop the seed rather than render "TheThe".
        let mut t = Transcript::new();
        t.apply_event(&Event::MessageStart {
            value: json!({
                "role": "assistant",
                "content": [{"type": "thinking", "thinking": "The", "thinkingSignature": "reasoning"}],
            }),
        });
        for delta in ["The", " user", " asks"] {
            t.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::ThinkingDelta {
                    delta: delta.into(),
                }),
            });
        }
        assert_eq!(t.messages.borrow()[0].steps[0].thinking, "The user asks");

        // The settled message replaces the step with the authoritative text.
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [{"type": "thinking", "thinking": "The user asks", "thinkingSignature": "reasoning"}],
            }),
        });
        assert_eq!(t.messages.borrow()[0].steps[0].thinking, "The user asks");
    }

    #[test]
    fn seeded_message_start_does_not_double_the_first_text_chunk() {
        let mut t = Transcript::new();
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": [{"type": "text", "text": "A"}]}),
        });
        for delta in ["A", " code"] {
            t.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::TextDelta {
                    delta: delta.into(),
                }),
            });
        }
        assert_eq!(t.messages.borrow()[0].steps[0].text, "A code");
    }

    #[test]
    fn repeated_identical_deltas_are_not_collapsed() {
        // A seeded start must not make the seed logic eat genuinely repeated
        // chunks ("aa" from two "a" deltas).
        let mut t = Transcript::new();
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        for _ in 0..2 {
            t.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::TextDelta { delta: "a".into() }),
            });
        }
        assert_eq!(t.messages.borrow()[0].steps[0].text, "aa");
    }

    #[test]
    fn snapshot_merges_consecutive_assistants() {
        let payload = json!({
            "messages": [
                {"role": "user", "content": "do it"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "hmm"},
                    {"type": "toolCall", "id": "c1", "name": "read", "arguments": {"path": "a.rs"}},
                    {"type": "text", "text": "first part"}
                ]},
                {"role": "toolResult", "toolCallId": "c1", "toolName": "read",
                 "content": [{"type": "text", "text": "contents"}]},
                {"role": "assistant", "content": "second part"}
            ]
        });
        let mut t = Transcript::new();
        t.load_from(&payload);
        let messages = t.messages.borrow();
        assert_eq!(messages.len(), 2, "user + merged assistant turn");
        assert_eq!(messages[1].text(), "first part\n\nsecond part");
        assert_eq!(messages[1].steps[0].thinking, "hmm");
        assert_eq!(messages[1].tools().count(), 1);
        assert_eq!(
            messages[1]
                .tools()
                .next()
                .unwrap()
                .output
                .as_ref()
                .and_then(|v: &serde_json::Value| v.as_str()),
            Some("contents")
        );
        assert!(messages[1].tools().next().is_some());
    }

    /// A transcript painted from a session file on disk (the cold-session
    /// preview) must parse to the same rows as pi's `get_messages` snapshot:
    /// user/assistant turns merge the same way and tool results attach by id.
    #[test]
    fn disk_session_payload_rebuilds_a_transcript() {
        let dir = std::env::temp_dir().join(format!("orbit-disk-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        std::fs::write(
            &path,
            r#"{"type":"session","id":"s","cwd":"/tmp/ws"}
{"type":"model_change","provider":"ollama","modelId":"m"}
{"type":"message","message":{"role":"user","content":"do it"}}
{"type":"message","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"toolCall","id":"c1","name":"read","arguments":{"path":"a.rs"}},{"type":"text","text":"first part"}]}}
{"type":"message","message":{"role":"toolResult","toolCallId":"c1","toolName":"read","content":[{"type":"text","text":"contents"}]}}
{"type":"message","message":{"role":"assistant","content":"second part"}}
"#,
        )
        .unwrap();

        let payload = crate::sessions::read_messages_payload(&path).expect("payload");
        let mut transcript = Transcript::new();
        transcript.load_from(&payload);
        let messages = transcript.messages.borrow();
        assert_eq!(messages.len(), 2, "user + merged assistant turn");
        assert_eq!(messages[1].text(), "first part\n\nsecond part");
        assert_eq!(messages[1].steps[0].thinking, "hmm");
        assert_eq!(messages[1].tools().count(), 1);
        assert_eq!(
            messages[1]
                .tools()
                .next()
                .unwrap()
                .output
                .as_ref()
                .and_then(|v: &serde_json::Value| v.as_str()),
            Some("contents")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_tool_result_message_attaches_without_a_row() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::TextDelta {
                delta: "working".into(),
            }),
        });
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "call_9",
                "toolName": "bash",
                "args": {"command": "ls"}
            }),
        });
        // pi settles a tool call with a `toolResult` message — it must not
        // replace the streaming assistant message with tool output.
        transcript.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "toolResult",
                "toolCallId": "call_9",
                "toolName": "bash",
                "isError": false,
                "content": [{"type": "text", "text": "file-a\nfile-b"}]
            }),
        });
        assert!(transcript.is_streaming());
        {
            let messages = transcript.messages.borrow();
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].text(), "working");
            assert_eq!(messages[0].tools().count(), 1);
        }
        assert!(transcript.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "working"},
                    {
                        "type": "toolCall",
                        "id": "call_9",
                        "name": "bash",
                        "arguments": {"command": "ls"}
                    }
                ]
            }),
        }));
        let messages = transcript.messages.borrow();
        assert_eq!(
            messages[0]
                .tools()
                .next()
                .unwrap()
                .output
                .as_ref()
                .and_then(|v: &serde_json::Value| v.as_str()),
            Some("file-a\nfile-b")
        );
    }

    #[test]
    fn edit_counts_old_and_new_text() {
        let args = json!({
            "path": "src/main.rs",
            "edits": [
                {"oldText": "a\nb", "newText": "a\nb\nc"}
            ]
        });
        assert_eq!(tool_line_stats("edit", &args), (3, 2));
    }

    #[test]
    fn write_counts_content_as_added() {
        let args = json!({ "path": "a.txt", "content": "one\ntwo\nthree" });
        assert_eq!(tool_line_stats("write", &args), (3, 0));
    }

    #[test]
    fn write_with_empty_content_counts_zero() {
        let args = json!({ "path": "a.txt", "content": "" });
        assert_eq!(tool_line_stats("write", &args), (0, 0));
    }

    #[test]
    fn other_tools_have_no_diff() {
        let args = json!({ "path": "a.txt" });
        assert_eq!(tool_line_stats("read", &args), (0, 0));
    }

    #[test]
    fn tool_call_from_value_keeps_path_and_stats() {
        let args = json!({
            "path": "lib.rs",
            "edits": [{"oldText": "x", "newText": "x\ny"}]
        });
        let tool = ToolCall::from_value("edit", Some(&args));
        assert_eq!(tool.path.as_deref(), Some("lib.rs"));
        assert_eq!((tool.added, tool.removed), (2, 1));
    }

    #[test]
    fn assistant_usage_parses_and_aggregates_across_steps() {
        let first = json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "hi"}],
            "usage": {
                "input": 100, "output": 50, "cacheRead": 20, "cacheWrite": 5,
                "cost": {"input": 0.0003, "output": 0.00075, "cacheRead": 0,
                    "cacheWrite": 0, "total": 0.00105}
            }
        });
        let mut message = ChatMessage::from_value(&first).expect("message");
        let usage = message.usage().expect("usage");
        assert_eq!(usage.input, 100);
        assert_eq!(usage.total, 175);
        assert_eq!(usage.cost, Some(0.00105));

        // A tool-loop turn merges another LLM call into the same row; the
        // turn-level usage is the sum of its steps.
        let second = json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "more"}],
            "usage": {"input": 10, "output": 2, "cacheRead": 0, "cacheWrite": 0,
                "totalTokens": 12}
        });
        merge_step(
            &mut message,
            ChatMessage::from_value(&second).expect("message"),
        );
        let total = message.usage().expect("usage");
        assert_eq!(total.input, 110);
        assert_eq!(total.output, 52);
        assert_eq!(total.total, 187);
        assert_eq!(total.cost, Some(0.00105));
    }

    #[test]
    fn usage_is_absent_without_provider_report() {
        let user = json!({"role": "user", "content": "hi"});
        assert!(ChatMessage::from_value(&user)
            .expect("message")
            .usage()
            .is_none());

        let no_usage = json!({"role": "assistant", "content": [{"type": "text", "text": "hi"}]});
        assert!(ChatMessage::from_value(&no_usage)
            .expect("message")
            .usage()
            .is_none());
    }

    #[test]
    fn diff_from_message_sums_edit_and_write() {
        let message = json!({
            "role": "assistant",
            "content": [
                {
                    "type": "toolCall",
                    "name": "edit",
                    "arguments": {
                        "path": "a.rs",
                        "edits": [{"oldText": "old", "newText": "new\nline"}]
                    }
                },
                {
                    "type": "toolCall",
                    "name": "write",
                    "arguments": { "path": "b.rs", "content": "a\nb" }
                },
                {
                    "type": "toolCall",
                    "name": "read",
                    "arguments": { "path": "c.rs" }
                }
            ]
        });
        assert_eq!(diff_from_message(&message), (4, 1));
    }

    #[test]
    fn diff_from_message_unwraps_nested_message() {
        let value = json!({
            "message": {
                "content": [{
                    "type": "tool_call",
                    "name": "write",
                    "arguments": { "content": "hi" }
                }]
            }
        });
        assert_eq!(diff_from_message(&value), (1, 0));
    }

    #[test]
    fn parking_carries_a_deferred_row_into_the_resume_flush() {
        let mut transcript = Transcript::new();
        transcript.defer_stream_row(3);
        transcript.park_presentation();
        assert!(transcript.stream_paint_rows.borrow().is_empty());
        assert_eq!(transcript.dirty_rows(), vec![3]);
        transcript.present();
        assert!(transcript.dirty_rows().is_empty());
        assert!(!transcript.commit_pending_stream_row());
    }

    #[test]
    fn a_deferred_tool_row_commits_even_when_nothing_is_streaming() {
        let transcript = Transcript::new();
        transcript.defer_stream_row(2);
        transcript.defer_stream_row(4);
        assert!(transcript.commit_pending_stream_row());
        assert!(
            transcript.stream_paint_rows.borrow().is_empty(),
            "the commit consumes every deferred row"
        );
        assert!(!transcript.commit_pending_stream_row());
    }

    /// Closing the turn clock is what folds a settled row, so it must also
    /// remeasure it — including when nothing is appended afterwards.
    #[test]
    fn closing_the_turn_clock_remeasures_the_row_it_folds() {
        let mut t = Transcript::new();
        t.park_presentation();
        t.set_open_turn_start(Some(0));
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "go"}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "toolCall", "id": "c1", "name": "bash",
                     "arguments": {"command": "echo hi"}}
                ]
            }),
        });
        // Drop what the settle already queued; the flip must queue it again.
        t.flush_dirty_rows();
        assert!(t.dirty_rows().is_empty());
        t.set_open_turn_start(None);
        assert!(
            t.dirty_rows().contains(&1),
            "the assistant row folds when the turn ends, got {:?}",
            t.dirty_rows()
        );
    }

    /// A resumed run appends its prompt without opening a turn clock, so the
    /// renderer falls back to `last_user` to tell finished rows from the row
    /// being written. A prompt appended under that fallback folds the rows it
    /// leaves behind, so it has to re-measure them.
    #[test]
    fn a_prompt_under_a_closed_clock_remeasures_the_row_it_folds() {
        let mut t = Transcript::new();
        t.park_presentation();
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "go"}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "toolCall", "id": "c1", "name": "bash",
                     "arguments": {"command": "echo hi"}}
                ]
            }),
        });
        // The run is going, but no clock was ever opened for it.
        t.expect_reply();
        assert!(t.open_turn_start.get().is_none());
        t.flush_dirty_rows();
        assert!(t.dirty_rows().is_empty());
        assert!(t.append_user_message("steer", Vec::new()));
        assert!(
            t.dirty_rows().contains(&1),
            "the assistant row now sits behind the prompt, so it folds, got {:?}",
            t.dirty_rows()
        );
    }

    #[test]
    fn parked_transcript_keeps_review_files_and_flushes_every_dirty_row() {
        let edit_args = json!({
            "path": "a.rs",
            "edits": [{ "oldText": "x", "newText": "y\nz" }]
        });
        let mut t = Transcript::new();
        t.set_review_card_scope(Some(0), None);
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "build it"}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "toolCall", "id": "c1", "name": "edit", "arguments": edit_args}
                ]
            }),
        });
        assert!(t.flush_pending_review());
        let files = t.changed_files_summary();
        assert_eq!(files, vec![("a.rs".into(), 2, 1)]);
        t.park_presentation();
        assert!(!t.is_presented());
        // A later user row still drops the tail. The file list stays put.
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "next"}),
        });
        assert!(!t.tail_summary.get());
        assert_eq!(t.changed_files_summary(), files);
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::TextDelta {
                delta: "more".into(),
            }),
        });
        let dirty = t.dirty_rows();
        assert!(
            !dirty.contains(&1),
            "folding is decided by the turn ending, not by the next prompt, got {dirty:?}"
        );
        assert!(
            dirty.contains(&3),
            "the streaming row is dirty, got {dirty:?}"
        );
        t.present();
        assert!(t.is_presented());
        assert!(t.dirty_rows().is_empty());
    }

    #[test]
    fn settled_run_pins_changed_files_summary() {
        let edit_args = json!({
            "path": "a.rs",
            "edits": [{ "oldText": "x", "newText": "y\nz" }]
        });
        let mut t = Transcript::new();
        t.set_review_card_scope(Some(0), None);
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "build it"}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::ToolcallStart {
                value: json!({
                    "toolCallId": "c1",
                    "toolName": "edit",
                    "arguments": edit_args
                }),
            }),
        });
        // Mid-run: no summary row yet.
        assert_eq!(t.scroller.item_count(), 2);
        assert!(!t.tail_summary.get());
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "toolCall", "id": "c1", "name": "edit", "arguments": edit_args}
                ]
            }),
        });
        // The edit has landed. The card waits for the heartbeat, then paints
        // before the run settles.
        assert!(!t.tail_summary.get());
        assert!(t.flush_pending_review());
        assert!(t.tail_summary.get());
        assert_eq!(t.scroller.item_count(), 3);
        assert_eq!(t.changed_files_summary(), vec![("a.rs".into(), 2, 1)]);
        t.apply_event(&Event::AgentSettled { aborted: false });
        assert!(t.tail_summary.get());
        assert_eq!(t.changed_files_summary(), vec![("a.rs".into(), 2, 1)]);
        // The next send opens a new turn before its user row is appended.
        // That turn has no edit yet, so the previous turn leaves the card.
        t.set_review_card_scope(Some(t.message_count()), None);
        assert!(!t.tail_summary.get());
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "more"}),
        });
        assert!(!t.tail_summary.get());
        t.apply_event(&Event::AgentSettled { aborted: false });
        assert!(!t.tail_summary.get());
        assert_eq!(t.scroller.item_count(), 3);
    }

    /// `agent_end` fires between loop iterations while steering is queued.
    /// A file the turn already edited stays on the card; the loop boundary
    /// does not clear it.
    #[test]
    fn agent_end_mid_run_keeps_a_landed_edit_on_the_card() {
        let edit_args = json!({
            "path": "a.rs",
            "edits": [{ "oldText": "x", "newText": "y\nz" }]
        });
        let mut t = Transcript::new();
        t.set_review_card_scope(Some(0), None);
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "build it"}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "toolCall", "id": "c1", "name": "edit", "arguments": edit_args}
                ]
            }),
        });
        assert!(t.flush_pending_review());
        assert!(t.tail_summary.get());
        t.apply_event(&Event::AgentEnd { will_retry: false });
        assert!(t.tail_summary.get());
        assert_eq!(t.changed_files_summary(), vec![("a.rs".into(), 2, 1)]);
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": "continuing"}),
        });
        assert!(t.is_streaming());
        assert!(t.tail_summary.get());
        t.apply_event(&Event::AgentSettled { aborted: false });
        assert_eq!(t.changed_files_summary(), vec![("a.rs".into(), 2, 1)]);
    }

    #[test]
    fn loaded_session_shows_changed_files_summary() {
        let payload = json!({
            "messages": [
                {"role": "user", "content": "do it"},
                {"role": "assistant", "content": [
                    {"type": "toolCall", "id": "c1", "name": "write",
                     "arguments": {"path": "n.rs", "content": "a\nb\nc"}}
                ]}
            ]
        });
        let mut t = Transcript::new();
        t.load_from(&payload);
        assert!(!t.tail_summary.get());
        t.set_review_card_scope(Some(0), None);
        assert!(t.tail_summary.get());
        assert_eq!(t.scroller.item_count(), 3, "2 messages + summary row");
        assert_eq!(t.changed_files_summary(), vec![("n.rs".into(), 3, 0)]);
    }

    #[test]
    fn the_changed_files_card_lists_only_the_latest_turn() {
        let payload = json!({
            "messages": [
                {"role": "user", "content": "first"},
                {"role": "assistant", "content": [
                    {"type": "toolCall", "id": "c1", "name": "write",
                     "arguments": {"path": "a.rs", "content": "a\n"}}
                ]},
                {"role": "user", "content": "second"},
                {"role": "assistant", "content": [
                    {"type": "toolCall", "id": "c2", "name": "write",
                     "arguments": {"path": "b.rs", "content": "b\n"}}
                ]}
            ]
        });
        let mut t = Transcript::new();
        t.load_from(&payload);
        t.set_review_card_scope(Some(2), None);
        assert_eq!(t.changed_files_summary(), vec![("b.rs".into(), 1, 0)]);
    }

    /// A steer user row sits inside the open turn, then the next assistant
    /// row is inserted while the card already occupies the tail slot. The
    /// card has to stay the last list item.
    #[test]
    fn a_steer_user_row_keeps_the_card_in_the_tail_slot() {
        let edit_args = json!({
            "path": "a.rs",
            "edits": [{ "oldText": "x", "newText": "y" }]
        });
        let mut t = Transcript::new();
        t.set_review_card_scope(Some(0), None);
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "build it"}),
        });
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [
                    {"type": "toolCall", "id": "c1", "name": "edit", "arguments": edit_args}
                ]
            }),
        });
        assert!(t.flush_pending_review());
        assert!(t.tail_summary.get());
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "steer"}),
        });
        // The steer hides the card; the heartbeat puts that turn's files back.
        assert!(t.flush_pending_review());
        assert!(t.tail_summary.get());
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": "continuing"}),
        });
        assert!(t.tail_summary.get());
        assert_eq!(t.scroller.item_count(), t.message_count() + 1);
    }

    #[test]
    fn rail_hint_state_dismisses_once() {
        let dismissed = Cell::new(false);
        let shown_at = Cell::new(None);
        assert!(dismiss_rail_hint_state(&dismissed, &shown_at));
        assert!(dismissed.get());
        assert!(shown_at.get().is_none());
        // Second dismissal is a no-op (already persisted).
        assert!(!dismiss_rail_hint_state(&dismissed, &shown_at));
    }

    /// `hints.json` is one JSON object shared by every affordance hint:
    /// persisting one must preserve the others, and a missing file reads as
    /// "not seen".
    #[test]
    fn hints_round_trip_without_clobbering_siblings() {
        let dir = std::env::temp_dir().join(format!(
            "orbit-hints-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("hints.json");
        assert!(!hint_seen_at(&path, RAIL_HINT_KEY));
        persist_hint_at(&path, RAIL_HINT_KEY);
        assert!(hint_seen_at(&path, RAIL_HINT_KEY));
        persist_hint_at(&path, "another_hint");
        assert!(hint_seen_at(&path, "another_hint"));
        assert!(
            hint_seen_at(&path, RAIL_HINT_KEY),
            "persisting a hint must not wipe its siblings"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jump_turn_walks_and_refuses_edges() {
        let payload = json!({
            "messages": [
                {"role": "user", "content": "one"},
                {"role": "assistant", "content": "a"},
                {"role": "user", "content": "two"}
            ]
        });
        let mut t = Transcript::new();
        t.load_from(&payload);
        // The transcript opens at the live edge, so the reader is on the
        // newest turn: previous jumps back to the first user turn.
        assert!(t.jump_turn(-1));
        assert_eq!(t.scroller.first_visible_index(), 0);
        // Already on the first user turn: previous has nowhere to go.
        assert!(!t.jump_turn(-1));
        // Next walks forward to the second user turn.
        assert!(t.jump_turn(1));
        assert_eq!(t.scroller.first_visible_index(), 2);
        // Past the last user turn: next has nowhere to go.
        assert!(!t.jump_turn(1));
        // Empty transcripts have nothing to jump to.
        let t = Transcript::new();
        assert!(!t.jump_turn(1));
        assert!(!t.jump_turn(-1));
    }

    #[test]
    fn chat_message_parses_tool_stats() {
        let value = json!({
            "role": "assistant",
            "content": [{
                "type": "toolCall",
                "name": "write",
                "arguments": { "path": "n.rs", "content": "a\nb\nc" }
            }]
        });
        let message = ChatMessage::from_value(&value).unwrap();
        assert_eq!(message.tools().count(), 1);
        assert_eq!(message.tools().next().unwrap().added, 3);
        assert_eq!(
            message.tools().next().unwrap().path.as_deref(),
            Some("n.rs")
        );
    }

    #[test]
    fn stream_updates_keep_one_list_row() {
        let mut transcript = Transcript::new();
        assert!(transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        }));
        assert_eq!(transcript.scroller.item_count(), 1);
        for _ in 0..8 {
            assert!(transcript.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::TextDelta { delta: "x".into() }),
            }));
        }
        assert_eq!(transcript.scroller.item_count(), 1);
        assert_eq!(transcript.messages.borrow()[0].text(), "xxxxxxxx");
        assert!(transcript.apply_event(&Event::MessageEnd {
            value: json!({"role": "assistant", "content": "xxxxxxxx"}),
        }));
        assert_eq!(transcript.scroller.item_count(), 1);
    }

    #[test]
    fn mcp_tool_execution_keeps_the_wire_name_and_attaches_the_result() {
        // Pi names MCP tools `mcp__<server>__<tool>`; the transcript must
        // preserve the exact wire name (the card parses it) and still attach
        // the result by call id like any other tool.
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "m1",
                "toolName": "mcp__github__search_repositories",
                "args": {"query": "rust gpui"}
            }),
        });
        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "m1",
                "toolName": "mcp__github__search_repositories",
                "result": {"content": [{"type": "text", "text": "3 results"}]},
                "isError": false
            }),
        });
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert_eq!(tool.name, "mcp__github__search_repositories");
        assert!(!tool.failed);
        assert!(tool.output.is_some());
        assert_eq!(
            crate::transcript_view::mcp_tool_parts(&tool.name),
            Some(("github", "search_repositories"))
        );
        drop(messages);

        // A failed MCP call keeps the same wire name and marks the row.
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "m2",
                "toolName": "mcp__sentry__create_issue",
                "args": {"title": "boom"}
            }),
        });
        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "m2",
                "toolName": "mcp__sentry__create_issue",
                "result": {"content": [{"type": "text", "text": "401 Unauthorized"}]},
                "isError": true
            }),
        });
        let messages = transcript.messages.borrow();
        let failed = messages[0]
            .tools()
            .find(|tool| tool.name == "mcp__sentry__create_issue")
            .unwrap();
        assert!(failed.failed);
        assert_eq!(
            crate::transcript_view::mcp_tool_parts(&failed.name),
            Some(("sentry", "create_issue"))
        );
    }

    #[test]
    fn tool_execution_events_attach_results_by_id() {
        let mut transcript = Transcript::new();
        assert!(transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        }));
        assert!(transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "t1",
                "toolName": "read",
                "args": {"path": "lib.rs"}
            })
        }));
        assert!(transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "t1",
                "result": {"content": "contents"},
                "isError": false
            })
        }));
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert_eq!(tool.name, "read");
        assert_eq!(tool.path.as_deref(), Some("lib.rs"));
        assert_eq!(
            tool.output
                .as_ref()
                .and_then(|v| v.get("content"))
                .and_then(Value::as_str),
            Some("contents")
        );
        assert!(!tool.failed);
    }

    #[test]
    fn tool_execution_update_streams_accumulated_output() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "t1",
                "toolName": "bash",
                "args": {"command": "cargo test"}
            }),
        });
        // The accumulated partialResult replaces the display each update.
        transcript.apply_event(&Event::ToolExecutionUpdate {
            value: json!({
                "toolCallId": "t1",
                "toolName": "bash",
                "partialResult": {
                    "content": [{"type": "text", "text": "running 1 test\n"}],
                    "details": {"truncation": null}
                }
            }),
        });
        transcript.apply_event(&Event::ToolExecutionUpdate {
            value: json!({
                "toolCallId": "t1",
                "toolName": "bash",
                "partialResult": {
                    "content": [{"type": "text", "text": "running 1 test\nrunning 2 tests\n"}]
                }
            }),
        });
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        // The envelope is normalized away — the output is the joined text.
        assert_eq!(
            tool.output.as_ref().and_then(Value::as_str),
            Some("running 1 test\nrunning 2 tests\n")
        );
    }

    #[test]
    fn tool_execution_end_normalizes_the_result_envelope() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "t1",
                "toolName": "bash",
                "args": {"command": "ls"}
            }),
        });
        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "t1",
                "result": {
                    "content": [{"type": "text", "text": "a.rs\nb.rs"}],
                    "details": {}
                },
                "isError": false
            }),
        });
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert_eq!(
            tool.output.as_ref().and_then(Value::as_str),
            Some("a.rs\nb.rs")
        );
    }

    fn start_subagent(transcript: &mut Transcript, id: &str, agent: &str) {
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": id,
                "toolName": "subagent",
                "args": {"agent": agent}
            }),
        });
    }

    fn update_subagent(transcript: &mut Transcript, id: &str, text: &str) {
        transcript.apply_event(&Event::ToolExecutionUpdate {
            value: json!({
                "toolCallId": id,
                "toolName": "subagent",
                "partialResult": {"content": [{"type": "text", "text": text}]}
            }),
        });
    }

    fn subagent_output(transcript: &Transcript, id: &str) -> Option<(String, bool)> {
        let messages = transcript.messages.borrow();
        for message in messages.iter().rev() {
            for tool in message.tools() {
                if tool.id.as_deref() == Some(id) {
                    let text = tool
                        .output
                        .as_ref()
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    return Some((text, tool.failed));
                }
            }
        }
        None
    }

    #[test]
    fn subagent_output_follows_updates_and_keeps_an_empty_end() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        start_subagent(&mut transcript, "s1", "reviewer");
        assert_eq!(subagent_output(&transcript, "s1"), Some(("".into(), false)));

        update_subagent(&mut transcript, "s1", "hello");
        assert_eq!(
            subagent_output(&transcript, "s1"),
            Some(("hello".into(), false))
        );
        update_subagent(&mut transcript, "s1", "hello\nmore");
        assert_eq!(
            subagent_output(&transcript, "s1"),
            Some(("hello\nmore".into(), false))
        );

        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "s1",
                "result": {"content": []},
                "isError": false
            }),
        });
        assert_eq!(
            subagent_output(&transcript, "s1"),
            Some(("hello\nmore".into(), false))
        );

        start_subagent(&mut transcript, "s2", "worker");
        update_subagent(&mut transcript, "s2", "draft");
        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "s2",
                "result": {"content": [{"type": "text", "text": "final"}]},
                "isError": true
            }),
        });
        assert_eq!(
            subagent_output(&transcript, "s2"),
            Some(("final".into(), true))
        );
    }

    #[test]
    fn a_non_subagent_end_still_replaces_the_partial_text() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "b1",
                "toolName": "bash",
                "args": {"command": "ls"}
            }),
        });
        transcript.apply_event(&Event::ToolExecutionUpdate {
            value: json!({
                "toolCallId": "b1",
                "partialResult": {"content": [{"type": "text", "text": "partial"}]}
            }),
        });
        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "b1",
                "result": {"content": []},
                "isError": false
            }),
        });
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert_eq!(tool.output.as_ref().and_then(Value::as_str), Some(""));
    }

    #[test]
    fn tool_facts_read_pi_details() {
        // read/bash attach a `truncation` object only when the output was cut.
        let facts = ToolFacts::from_result(&json!({
            "content": [{"type": "text", "text": "x"}],
            "details": {"truncation": {"truncated": true, "outputLines": 200, "totalLines": 1303}}
        }));
        assert!(facts.truncated);
        assert_eq!(facts.output_lines, Some(200));
        assert_eq!(facts.total_lines, Some(1303));
        // grep / ls cap the result without a truncation object.
        assert!(ToolFacts::from_result(&json!({"details": {"matchLimitReached": true}})).truncated);
        assert!(ToolFacts::from_result(&json!({"details": {"entryLimitReached": true}})).truncated);
        // No details is no facts — never invented.
        assert_eq!(
            ToolFacts::from_result(&json!("plain")),
            ToolFacts::default()
        );
        assert_eq!(
            ToolFacts::from_result(&json!({"content": [], "details": {}})),
            ToolFacts::default()
        );
    }

    #[test]
    fn live_tool_result_captures_truncation_facts() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({"toolCallId": "r1", "toolName": "read", "args": {"path": "big.rs"}}),
        });
        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({
                "toolCallId": "r1",
                "result": {
                    "content": [{"type": "text", "text": "…"}],
                    "details": {"truncation": {"truncated": true, "outputLines": 200, "totalLines": 5000}}
                },
                "isError": false
            }),
        });
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert!(tool.facts.truncated);
        assert_eq!(tool.facts.output_lines, Some(200));
        assert_eq!(tool.facts.total_lines, Some(5000));
    }

    #[test]
    fn loaded_tool_results_keep_truncation_facts() {
        let mut transcript = Transcript::new();
        transcript.load_from(&json!({"messages": [
            {"role": "assistant", "content": [
                {"type": "toolCall", "id": "g1", "name": "grep", "arguments": {"pattern": "foo"}}
            ]},
            {"role": "toolResult", "toolCallId": "g1", "toolName": "grep",
             "content": [{"type": "text", "text": "many lines"}],
             "details": {"matchLimitReached": true}, "isError": false}
        ]}));
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert!(tool.facts.truncated);
        assert_eq!(tool.facts.output_lines, None);
        drop(messages);
        // "pattern" + "foo" in the arguments, "many lines" in the result.
        assert_eq!(transcript.retained_tool_bytes(), 7 + 3 + 10);
    }

    /// Ground-truth capture from pi 0.85.1 (`pi --mode rpc`, docs:
    /// pi.dev/docs/latest/rpc): `toolcall_start` carries the call id as `id`
    /// (not `toolCallId`) and no arguments; arguments stream as raw JSON text
    /// in `toolcall_delta`; `toolcall_end` nests the completed call under
    /// `toolCall`. One call must produce ONE correctly-named row whose
    /// arguments and result land on it — never a duplicate or a bare "tool".
    #[test]
    fn real_toolcall_wire_shape_produces_one_named_tool_row() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::ToolcallStart {
                value: json!({"type": "toolcall_start", "contentIndex": 0, "id": "call_1", "toolName": "bash"}),
            }),
        });
        transcript.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::ToolcallDelta {
                value: json!({"type": "toolcall_delta", "contentIndex": 0, "delta": "{\"command\":\"echo hello-world\"}"}),
            }),
        });
        transcript.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::ToolcallEnd {
                value: json!({"type": "toolcall_end", "contentIndex": 0, "toolCall": {"type": "toolCall", "id": "call_1", "name": "bash", "arguments": {"command": "echo hello-world"}}}),
            }),
        });
        transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({"type": "tool_execution_start", "toolCallId": "call_1", "toolName": "bash", "args": {"command": "echo hello-world"}}),
        });
        transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({"type": "tool_execution_end", "toolCallId": "call_1", "toolName": "bash", "result": {"content": [{"type": "text", "text": "hello-world\n"}]}, "isError": false}),
        });
        let messages = transcript.messages.borrow();
        let tools: Vec<_> = messages[0].tools().collect();
        assert_eq!(tools.len(), 1, "one call must not duplicate the tool row");
        let tool = tools[0];
        assert_eq!(tool.name, "bash");
        assert_eq!(tool.id.as_deref(), Some("call_1"));
        assert_eq!(
            tool.args
                .as_ref()
                .and_then(|args| args.get("command"))
                .and_then(Value::as_str),
            Some("echo hello-world")
        );
        assert_eq!(
            tool.output.as_ref().and_then(Value::as_str),
            Some("hello-world\n")
        );
        assert!(!tool.failed);
    }

    /// Two parallel calls in one step: each `toolcall_end` must replace its
    /// own placeholder (matched by id), never clobber the sibling's row.
    #[test]
    fn parallel_toolcalls_keep_their_own_rows() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        for (ix, id, path) in [(0u8, "call_a", "src/a.rs"), (1u8, "call_b", "src/b.rs")] {
            transcript.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::ToolcallStart {
                    value: json!({"type": "toolcall_start", "contentIndex": ix, "id": id, "toolName": "read"}),
                }),
            });
            transcript.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::ToolcallEnd {
                    value: json!({"type": "toolcall_end", "contentIndex": ix, "toolCall": {"type": "toolCall", "id": id, "name": "read", "arguments": {"path": path}}}),
                }),
            });
        }
        let messages = transcript.messages.borrow();
        let tools: Vec<_> = messages[0].tools().collect();
        assert_eq!(tools.len(), 2);
        assert_eq!(
            tools[0]
                .args
                .as_ref()
                .and_then(|a| a.get("path"))
                .and_then(Value::as_str),
            Some("src/a.rs")
        );
        assert_eq!(
            tools[1]
                .args
                .as_ref()
                .and_then(|a| a.get("path"))
                .and_then(Value::as_str),
            Some("src/b.rs")
        );
    }

    /// Arguments that stream in several chunks apply once the accumulated
    /// buffer parses — the row shows the command before the call ends.
    #[test]
    fn toolcall_delta_applies_arguments_when_the_buffer_parses() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::ToolcallStart {
                value: json!({"type": "toolcall_start", "contentIndex": 0, "id": "call_1", "toolName": "bash"}),
            }),
        });
        for chunk in ["{\"comm", "and\":\"cargo", " test\"}"] {
            transcript.apply_event(&Event::MessageUpdate {
                usage: None,
                assistant: Some(AssistantMessageEvent::ToolcallDelta {
                    value: json!({"type": "toolcall_delta", "contentIndex": 0, "delta": chunk}),
                }),
            });
        }
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert_eq!(
            tool.args
                .as_ref()
                .and_then(|args| args.get("command"))
                .and_then(Value::as_str),
            Some("cargo test")
        );
    }

    #[test]
    fn structured_results_keep_their_json_form() {
        // A tool whose result has no text blocks (structured data) keeps the
        // payload so the detail card highlights it as JSON.
        let value = normalize_tool_result(&json!({"rows": [1, 2, 3]}));
        assert_eq!(value, json!({"rows": [1, 2, 3]}));
        let text = normalize_tool_result(&json!("plain"));
        assert_eq!(text, json!("plain"));
    }

    #[test]
    fn empty_result_envelope_never_leaks_protocol_json() {
        // pi streams `partialResult: {"content": []}` before the first chunk
        // (real 0.85.1 capture). Normalizing must yield empty output — the
        // detail card hides empty sections — never render the raw envelope.
        let value = normalize_tool_result(&json!({"content": [], "details": {}}));
        assert_eq!(value, json!(""));
        // An image-only envelope (no text blocks) reads the same way.
        let value = normalize_tool_result(
            &json!({"content": [{"type": "image", "data": "…"}], "details": {}}),
        );
        assert_eq!(value, json!(""));
        // Structured payloads without pi's `content` envelope are untouched.
        let value = normalize_tool_result(&json!({"rows": []}));
        assert_eq!(value, json!({"rows": []}));
    }

    #[test]
    fn turn_summary_prefers_the_answer_and_skips_aborted() {
        let mut t = Transcript::new();
        // No assistant turn yet: an empty summary, not a stale one.
        assert_eq!(t.latest_turn_summary(), Some(TurnSummary::default()));

        t.apply_event(&Event::MessageStart {
            value: json!({"role": "user", "content": "fix it"}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({"role": "user", "content": "fix it"}),
        });
        // A user turn with no answer yet must not report the previous turn.
        assert_eq!(t.latest_turn_summary(), Some(TurnSummary::default()));

        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::TextDelta {
                delta: "done".into(),
            }),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [{"type": "text", "text": "done"}],
                "stopReason": "stop"
            }),
        });
        let summary = t.latest_turn_summary().expect("summary");
        assert_eq!(summary.body, "done");
        assert!(!summary.failed && !summary.aborted);

        // A user aborted the turn: nothing to announce.
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [{"type": "text", "text": "half"}],
                "stopReason": "aborted"
            }),
        });
        assert!(t.latest_turn_summary().expect("summary").aborted);
    }

    #[test]
    fn turn_summary_reports_the_agent_error() {
        let mut t = Transcript::new();
        t.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        t.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [],
                "stopReason": "error",
                "errorMessage": "rate limited"
            }),
        });
        let summary = t.latest_turn_summary().expect("summary");
        assert_eq!(summary.body, "rate limited");
        assert!(summary.failed);
        assert!(!summary.aborted);
    }

    #[test]
    fn aborted_stop_reason_marks_the_turn() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::MessageUpdate {
            usage: None,
            assistant: Some(AssistantMessageEvent::TextDelta {
                delta: "partial answer".into(),
            }),
        });
        transcript.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [{"type": "text", "text": "partial answer"}],
                "stopReason": "aborted"
            }),
        });
        let messages = transcript.messages.borrow();
        assert!(messages[0].aborted);
        assert_eq!(messages[0].text(), "partial answer");
        assert!(messages[0].error.is_none());
        // A completed turn is not marked.
        let settled = ChatMessage::from_value(&json!({
            "role": "assistant", "content": "done", "stopReason": "stop"
        }))
        .unwrap();
        assert!(!settled.aborted);
    }

    #[test]
    fn message_end_carries_live_results_into_final_message() {
        let mut transcript = Transcript::new();
        assert!(transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        }));
        assert!(transcript.apply_event(&Event::ToolExecutionStart {
            value: json!({
                "toolCallId": "t1",
                "toolName": "bash",
                "args": {"command": "ls"}
            })
        }));
        assert!(transcript.apply_event(&Event::ToolExecutionEnd {
            value: json!({"toolCallId": "t1", "result": "done", "isError": true})
        }));
        assert!(transcript.apply_event(&Event::MessageEnd {
            value: json!({
                "role": "assistant",
                "content": [{
                    "type": "toolCall",
                    "id": "t1",
                    "name": "bash",
                    "arguments": {"command": "ls"}
                }]
            })
        }));
        let messages = transcript.messages.borrow();
        let tool = messages[0].tools().next().unwrap();
        assert_eq!(tool.output.as_ref(), Some(&Value::String("done".into())));
        assert!(tool.failed);
        assert!(messages[0].finished_at.is_some());
    }

    #[test]
    fn snapshot_timestamps_parse_rfc3339_and_epochs() {
        let message = json!({
            "role": "assistant",
            "content": "hi",
            "timestamp": "2026-08-01T10:30:00Z"
        });
        let parsed = ChatMessage::from_value(&message).unwrap();
        assert!(parsed.finished_at.is_some());

        let seconds = ChatMessage::from_value(&json!({
            "role": "assistant", "content": "hi", "timestamp": 1_800_000_000u64
        }))
        .unwrap();
        let millis = ChatMessage::from_value(&json!({
            "role": "assistant", "content": "hi", "timestamp": 1_800_000_000_000u64
        }))
        .unwrap();
        assert_eq!(seconds.finished_at, millis.finished_at);
    }

    #[test]
    fn live_assistant_end_stamps_wall_time() {
        let mut transcript = Transcript::new();
        transcript.apply_event(&Event::MessageStart {
            value: json!({"role": "assistant", "content": ""}),
        });
        transcript.apply_event(&Event::MessageEnd {
            value: json!({"role": "assistant", "content": "answer"}),
        });
        assert!(transcript.messages.borrow()[0].finished_at.is_some());
    }

    #[test]
    fn resync_drops_extra_list_slots() {
        let transcript = Transcript::new();
        transcript.scroller.splice(0..0, 5);
        *transcript.messages.borrow_mut() = vec![ChatMessage::empty_assistant()];
        transcript.resync_list();
        assert_eq!(transcript.scroller.item_count(), 1);
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;

    #[test]
    #[ignore] // manual: cargo test -p orbit-pi debug_load -- --ignored --nocapture
    fn debug_load() {
        let raw = std::fs::read_to_string("/tmp/get_messages_payload.json").unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let mut transcript = Transcript::new();
        transcript.load_from(&value["data"]);
        let messages = transcript.messages.borrow();
        let mut user_turns = 0;
        let mut tool_calls = 0;
        let mut text_chars = 0usize;
        for m in messages.iter() {
            if m.user {
                user_turns += 1;
            }
            for step in &m.steps {
                tool_calls += step.tools.len();
                text_chars += step.text.chars().count();
            }
        }
        println!(
            "raw=197 parsed turns={} user_turns={} tool_calls={} text_chars={}",
            messages.len(),
            user_turns,
            tool_calls,
            text_chars
        );
        for (ix, m) in messages.iter().enumerate().take(6) {
            let text: String = m.text().chars().take(50).collect();
            println!(
                "  [{ix}] user={} '{}' tools={}",
                m.user,
                text.replace('\n', " "),
                m.steps.iter().map(|s| s.tools.len()).sum::<usize>()
            );
        }
        assert!(
            messages.len() > 1,
            "load_from collapsed the trail to one message!"
        );
    }
}
