# The transcript is an append-only log

Status: accepted (D19) · rev 3 · Scope: transcript data source, history rendering, find,
context inspector

## Status (what is in the tree)

Shipped: the branch-projected entries loader (`sessions::read_branch_entries` / `branch_entries`
/ `entries_to_payload`, used by the cold preview *and* by `apply_entries_snapshot`), row↔entry
identity (`ChatMessage::entry_ids`, stamped by `entry_appended` live and by the loader on reload),
the boundary insert at `firstKeptEntryId` (`Transcript::on_compaction_end` + `insert_row_at`, with
`shift_row_indices` moving every row-keyed fold/tool/hover slot instead of clearing it), and every
rebuild site now asks for `get_entries` and routes the reply by command id
(`runtime.rs::request_transcript_entries`, the `get_entries` arm in `on_response`,
`ParkedSession::continue_resume`); `compaction_end` no longer re-reads `get_messages`.

Post-review fixes in the same change (see the review log at the end of this file): footer fork is
cut-free again (`context_user_entry_ids` no longer drops pre-`firstKeptEntryId` prompts — with the
log keeping those rows, the old cut made *every* fork on a compacted session miss); the app's turn
clock is rebuilt after a mid-list boundary insert, so Last Turn / Review do not fold in the
previous turn; a parked transcript's pending remeasures (`dirty_rows` / `stream_paint_rows`) shift
with their rows instead of being dropped; `pending_transcript_entries` is scoped to its session
(restored on adopt, cleared on switch and process drop) so a late reply cannot install another
session's rows; an aborted/failed `compaction_end` never paints a boundary; the unreachable
`get_messages` reply arm is gone.

Open: the one-line boundary (a card still renders), tail paging + the "earlier history" row and
its escape hatch, find over tool arguments and output, date separators, and the inspector's
"summarized earlier" line. Until paging lands, a resume hands the whole entry list to the UI
thread's loader in one payload — correctness first, scale second. Two mechanisms still want a real
session's confirmation: that pi emits `entry_appended` after the message it names (the tail
fallback covers the gap), and that a resume parked mid-handshake restores the request id on adopt
(unit-covered only).
Owners: `crates/orbit-pi/src/{transcript,transcript_view,sessions,context_meter}*`,
`crates/orbit-pi/src/app/{events,session,search,helpers,runtime}.rs`, `crates/orbit-rpc/src/types.rs`

## The problem

Orbit rebuilds the transcript from pi's `get_messages` projection. After a compaction that
projection is *already trimmed*: the `compaction` entry becomes a `compactionSummary` message and
everything before `firstKeptEntryId` is gone. So the desktop app deletes history the user still
owns, and the deletion is deliberate — `app/events.rs:456` re-reads `get_messages` on a successful
`compaction_end` (the send is at `:484`) precisely so "pre-compaction rows drop".

`get_messages` is a **full snapshot, never an increment**
(`rpc-mode.js:545–547` → `session.messages`), and Orion installs it at more sites than the
compaction event: `runtime.rs:407` (`begin_resumed_session`), `session.rs:1318` (parked resume),
`events.rs:1760` (switch), `events.rs:2151` (adopt branched session) → `events.rs:1693` →
`apply_messages_snapshot` (`events.rs:1241`), and `app.rs:437` (`continue_resume`) →
`transcript.load_from` (`transcript.rs:1414`). Open a compacted cold session (disk preview = full
history), press send → pi resumes, `get_messages` answers with the trimmed projection, and the rows
vanish. Every one of these sites must install the entries payload instead.

Measured on a real session (`~/.pi/agent/sessions/…/2026-11-26T05-23-05-514Z_…jsonl`):

| fact | value |
|---|---|
| non-blank lines / `type:"message"` entries | 1285 / **1233** (629 toolResult, 589 assistant, 12 user, 3 system) |
| `compaction` entries | 1 — line 924, `tokensBefore: 553481`, `firstKeptEntryId: dc4496c0` (line **867**) |
| entries before the cut | **866** = 834 messages (6 user, 396 assistant, 430 toolResult, 2 system) + 12 `custom_message` + 11 `custom` + 5 `context_edit` + `session`/`model_change`/`thinking_level_change`/`session_info` |
| rendered rows for that span | **12** (6 user rows + 6 merged assistant turns) |
| messages between the cut and the compaction entry (the "kept" span) | 50 (2 user, 26 assistant, 22 toolResult) |
| entries after the compaction entry | 361 |
| `context_edit` entries (`replacement: null` = removed from context) | 8 — 5 target entries before the cut (117/288/371/375/448), 3 after (914/921/1152) |

Nothing is deleted on disk: pi appends one `compaction` line (`session-manager.js:905–924`,
`appendFileSync` at `:826`) and rewrites a file only to create it, migrate a version, or fork.

The user's goal is **traceability** — "look back and find what happened" — not restoring what the
model remembers. Compaction is lossy for the model by design; nothing here brings tokens back.

## Units (define once, use everywhere)

- **entry** — one JSONL line. This is the boundary line's unit: the entries the compaction covers.
- **message** — an entry of `type:"message"` (user / assistant / toolResult / system).
- **row** — what the transcript paints: a user row, or one merged assistant turn (`Step`s).
  Consecutive assistant messages merge into one row.

The example session: 866 entries / 834 messages / 12 rows before the cut. "Compacted N turns"
would have said 6 — an order of magnitude off, because a single autonomous run was 396 assistant
messages under one prompt. **The boundary line counts entries.**

## What the other products do

| | pre-compaction rows visible | boundary | tool output | "no longer in context" |
|---|---|---|---|---|
| **Codex** (`codex-rs/tui/src/chatwidget/compaction.rs:42–56`) | yes — append-only; nothing in the compaction path clears (`/clear` is a separate command, `slash_dispatch.rs:364`) | `• Context compacted · 2s`, one dim line | yes, ordinary cells | no per-row dimming; token meter only |
| **Cursor** (staff, forum 2026-08-13) | yes — "The visible chat transcript doesn't change… Only what gets sent to the model changes" | a marker | yes | no; a **"Summarized conversation"** bucket in the context-breakdown tray |
| **Claude Code** | scrollback yes since v2.1.101 (#34718), in-app `ctrl+o` **no** (#27242, open) | `✻ Conversation compacted (ctrl+o for history)` | yes in scrollback | no; `/context` |
| **pi CLI** (`interactive-mode.js:3158–3196`, `chatContainer.clear()` at 3175) | **no** — clear, then re-render kept entries + summary card | full summary card, collapsible | kept span only | n/a |

Two lessons taken: the log is append-only and **is not visually demoted** (dimming a log lies about
what happened), and "what is in context" is an inspector's job. One gap is left open by all three:
none exposes the summary text (Codex closed the request as NOT_PLANNED, #10336). Orbit already
renders it — keep it.

## Decisions

1. **Data source.** The transcript is built from session entries projected along the branch
   (`leafId → parentId`), **without** the `firstKeptEntryId` cut. `get_entries` feeds a live
   session; the `.jsonl` feeds a cold one and backfills pages. `get_messages` is no longer a
   rebuild source at any site — it is not an increment channel either; the live path is the
   `message_*` events, and the boundary arrives as `entry_appended` (today discarded as
   `Event::Unknown`, `orbit-rpc/src/types.rs:293`).
   **The entries payload installs the transcript at every rebuild site**: `runtime.rs:407`,
   `session.rs:1318`, `events.rs:1693/1760/2151`, `app.rs:437`. Two behaviours ride on the
   `get_messages` reply today and must be re-pointed at the entries reply, or they never fire:
   `deliver_resume_prompt` (`events.rs:1696`) and `deliver_pending_compact` (`events.rs:1698`,
   D18's cold Compact).
2. **Pre-compaction rows are ordinary rows.** Full fidelity, in place, above the boundary. No
   elision, no collapse-by-default, no dimming, no per-row badges. Existing tool-card defaults
   (collapsed) still apply.
3. **The boundary is one line, not a card.** `• Compacted 866 entries · 553K tokens · 1m42s ▸
   summary`, inserted at the **row that carries `firstKeptEntryId`** — the semantic position, not
   the `compaction` entry's file position, which sits *after* the kept span and would claim the
   kept span was summarized.
   - **Identity.** `ChatMessage` has no entry id today (`transcript.rs:76–97`), and the app's only
     entry-id knowledge is a positional match of `get_entries` against user rows
     (`app/session.rs:1990–2000`, `helpers.rs:1480`). Add `entry_id: Option<String>` to
     `ChatMessage`, fed by the entry-backed loader and by a typed `entry_appended` event; resolve
     the boundary index by id. When the id is unknown (a legacy `compactionSummary` message, a
     fixture without ids, a resumed session whose projection is all we have), fall back to the
     tail at compaction time.
   - **Duration** has no persisted source: the compaction entry carries
     `[type, id, parentId, timestamp, summary, firstKeptEntryId, tokensBefore, details, usage,
     fromHook, systemMessage]`, and `compaction_end.result` is `{summary, firstKeptEntryId,
     tokensBefore, estimatedTokensAfter, usage, details}` — no elapsed time. It is client-measured
     from `CompactionStart`→`CompactionEnd`, so it is shown **only on the live boundary** and
     omitted entirely on reload.
   - Clicking expands pi's summary markdown, because that summary is the model's only memory of
     the span.
4. **Trust signal lives in the inspector.** A legend line under the context-ring bar
   (`context_meter.rs`, `usage_slices` at `:120–158` builds 1–2 slices of *current* usage and the
   ring's sum must stay honest) reading "Summarized earlier · 553K tokens", sourced from the
   **currently effective** compaction's `tokensBefore` (pi's projection honors only the latest
   `compaction` on the path, `session-manager.js:201–226`). It is **not** a slice of the
   segmented bar and not part of the ring's sum. The boundary line repeats the number. The
   transcript itself carries no "out of context" styling.
5. **`context_edit` entries do not remove rows.** `replacement: null` means "the model no longer
   receives this entry", not "this did not happen". Rows stay; only targets **after** the cut get
   an inspector note. Targets before the cut get nothing. `targetId` may dangle after a fork
   (fork rewrites `parentId`/`firstKeptEntryId`, `session-manager.js:1252–1258`, not `targetId`),
   so the matcher tolerates a miss. `context_edit` can never target a compaction entry —
   `appendContextEdit` throws unless the target is `custom_message` or a user/assistant/toolResult
   message (`:1000–1004`).
6. **Find reaches everything the row holds**: user/assistant prose, thinking, tool name +
   arguments (command, path, diff), tool output, and the summary text (today explicitly excluded,
   `transcript.rs:3881`). A hit inside a collapsed tool card expands that card to the matched
   section. **Scope = loaded rows**: the find bar says so while pages remain, because a tail
   window makes unloaded history silently unsearchable and D19 promises omissions are never
   silent.
7. **Time is navigable**: a date separator row where the calendar day changes; per-turn time stays
   on hover/footer (`format_time`, `%H:%M`, `transcript_view/footer.rs:374`).
8. **Scale is bounded by paging, never by truncation.** First paint loads a tail window; an
   "earlier history" placeholder row at the top backfills a page when scrolled into view
   (`MessageScrollerState::prepend`, `message_scroller.rs:244`, already preserves the anchor).
   The placeholder lives in **its own slot**, like the pending/tail row (`retire_pending_row`,
   `transcript.rs:1470`) — `Transcript::is_empty()` (`:2669`) must keep meaning "no conversation
   rows", because five behaviours read it: the new-task page (`app/view.rs:960`), the unwind rule
   (`app/session.rs:436`), blank-launch detection (`:468`), `draft_awaits_first_process`
   (`app/composer_ops.rs:1307`), and the cold preview gate (`:3541`). It doubles as the escape
   hatch (reveal `.jsonl` / copy path / export markdown) — the omission is never silent.
9. Navigation (rail) treats pre-compaction turns as ordinary jump targets; tick styling
   distinguishes the compacted span from the live one.
10. **Insert is not rebuild.** `compaction_end` splices one row (`MessageScrollerState::splice`,
    `message_scroller.rs:227`) instead of replacing the list. Index-keyed UI state must shift, not
    be ignored: `expanded_turns` (`transcript.rs:1017`), `expanded_tools` (`:1025`),
    `tool_positions` (`:1045`), `expanded_sections`/`copied`/`copied_sections`/
    `collapsed_thoughts`/`thinking_scrolls` (`:1496–1506`), the `user_turns` cache (`:1101`), the
    app's turn clock/`turn_records`, `app/search.rs` hits, and `TextSelection` (drop the selection
    honestly when it spans the insert point). `load_from` survives today only because it clears
    all of them (`:1473–1510`).

## Entries → rows

The mapper converts entries into the shapes `from_value` / `summary_row` / `custom_notice` /
`tool_result_parts` already understand, then reuses them — it does not re-implement parsing.

| entry `type` | row |
|---|---|
| `message` role `user` | user row |
| `message` role `assistant` | assistant row (merged with its predecessor) |
| `message` role `toolResult` | no row — attaches to its `toolCallId` |
| `message` role `system` | **no row** (today pinned by `transcript.rs:4102`) |
| `compaction` | boundary line (decision 3) |
| `branch_summary` | **keeps the existing card** (`SummaryRow.branch`, `transcript.rs:462`): it has `summary`/`fromId`/`timestamp` and no `tokensBefore`, `usage` or `firstKeptEntryId`, so decision 3's line does not apply; it lands where the branch summary sits on the path, and a live client learns of one from `entry_appended`/the entries reply, not from `compaction_end` |
| `custom_message` | notice row, via the existing `display` rule (`transcript.rs:307–309`) |
| `custom` (quota bridge, `VIRTUAL_MODEL_STATE_ENTRY`, `compact-transcript-summary`, …) | **never a row** |
| `context_edit`, `label`, `session`, `session_info`, `model_change`, `thinking_level_change`, `usage` | no row (metadata; `usage` may feed the meter later) |

The compaction entry's `systemMessage` checkpoint is **not** a row — pi's projection emits it
immediately before the summary (`session-manager.js:187–189`) and the log has no business
rendering a system prompt.

## Multiple compactions

Position rule: the row carrying `firstKeptEntryId`; if that id is unknown, the tail at compaction
time. N = entries strictly between the previous boundary's position (or the first entry) and this
one — a later boundary never re-counts what an earlier one already covered, and two adjacent
boundaries are simply two lines in a row. Retain-none compactions
(`firstKeptEntryId === id`, `session-manager.js:915`) have nothing kept: "before `firstKeptEntryId`"
and "the compaction entry's own position" collapse, and the line lands at the tail — the rule above
covers it, no special case.

## Phases

**Phase 1 — entries as the source of truth**
- `sessions::read_messages_payload` (`sessions.rs:843`) → a branch-projection entries loader
  (reuse `complete_lines` for tail paging); keep a documented id-less fallback for fixtures.
- An entries→`ChatMessage` mapper beside `from_value` (`transcript.rs:290–400`) / `summary_row`
  (`:458`) / `custom_notice`, per the table above; `ChatMessage.entry_id`.
- Boundary lines from `compaction` entries at the `firstKeptEntryId` row; `branch_summary` keeps
  its card.
- `Transcript::load_from` (`:1414`) accepts both shapes; a new `insert_row` over
  `MessageScrollerState::splice` (`:227`) with the index shifts of decision 10.
- The six rebuild sites install the entries payload (decision 1); `deliver_resume_prompt` and
  `deliver_pending_compact` re-pointed at the entries reply.
- `CompactionEnd` (`events.rs:456–490`) parses `result` and splices the boundary; it sends no
  `get_messages`.
- Paging: tail window, placeholder row in its own slot, escape-hatch menu.
- Locales: every new string through `locales/en.yml` + `scripts/gen_locales.py` +
  `scripts/check_i18n.py` (AGENT.md i18n contract).
- Acceptance: after a compaction the rows above the boundary are still there; relaunching shows
  the same list; a cold session shows the same rows as a live one; send → resume on a compacted
  session does not shrink the list; a 50 MB session paints its tail without a stall; the
  placeholder's escape hatch opens the right file.

**Phase 2 — find and time**
- `find_messages` (today `message.text()` = user + assistant prose only, `transcript.rs:2992`)
  matches the row's full searchable surface; hits carry the section so the card can expand; the
  bar states its scope while pages remain.
- Date separator rows.
- Acceptance: a string that only exists in a bash output is findable and opens the card on the
  matching output; a search whose only hit is in an unloaded page says so instead of "no results";
  a session spanning days shows one separator per day.

**Phase 3 — inspector**
- The legend line of decision 4 from the effective compaction's `tokensBefore`.
- `context_edit` notes for post-cut targets.
- Acceptance: the number matches pi's `tokensBefore`; a removed post-cut entry is marked; a pre-cut
  entry is not; the ring's sum is unchanged by the line.

Phase 1 is a prerequisite for 2 and 3.

## Rejected alternatives

- **Keep `get_messages` as the rebuild source and stash the dropped rows in memory.** Fails the
  first relaunch — the same session would look different before and after a restart, which is the
  bug — and leaves two data sources disagreeing at six rebuild sites.
- **Collapse the compacted span into one expandable row.** Turns "look back" into "guess which
  segment and expand it", and makes content depend on fold state the user must manage.
- **Dim / badge pre-compaction rows.** No product does it; it claims a distinction row-level data
  cannot support (one entry can be context-visible while its neighbour is not, thanks to
  `context_edit`), and it damages selection and search.
- **Show the summary card by default.** It is the model's memory, not the user's record; a screen
  of markdown to say what one line says.
- **Hard cap with "older history omitted".** Reproduces the complaint in a new place.
- **Keep pi-TUI parity (clear on compaction).** pi clears because its render tree *is* the
  projection. Orbit has the entry list and a virtualized scroller; there is no reason to inherit
  the constraint.

## Invariants that change (find these before editing)

- `INTENT.md` — the "Compaction and branch summaries are visible…" paragraph (marked superseded by
  D19) and D19's own wording.
- `AGENT.md:441` — "Transcript data has two inlets into the same model: `get_messages` rebuilds;
  `message_start`/`message_update`/`message_end` mutate live" — decision 1 contradicts it.
  `AGENT.md:426` (fork after compaction) and `:523` (`get_entries` users) move too.
- `transcript.rs:1474` — "a second snapshot of the same rows must not rebuild the list" assumed
  disk preview and `get_messages` agree.
- `transcript.rs:4389 disk_session_payload_rebuilds_a_transcript` — it calls the replaced
  `read_messages_payload` and its fixture has no `id`/`parentId`/`leafId`; it must grow ids + a
  leaf and a compaction fixture, or exercise the documented id-less fallback.
- `transcript.rs:4131 summaries_stay_their_own_rows_on_load` and `:4153
  assistant_after_summary_starts_a_new_row` encode the *projection* shape (`role:
  compactionSummary` between pre- and post-rows) and will keep passing while lying once the
  source is entries.
- `transcript.rs:3881` — the comment pinning "the summary stays out of the search paths" inverts
  in phase 2.
- `transcript_view/mod.rs:2907 summary_cards_render_collapsed_and_expanded` draws both states and
  asserts **nothing**; it must assert on the painted boundary text.
- `app/cold_compact_tests.rs:454` — one test, two *benign/failed* `CompactionEnd` pushes. The
  success arm (`events.rs:484`) has no test at all: add "a `CompactionEnd` with `result` appends
  one boundary row and sends no `get_messages`", plus an app-level "resume after compaction keeps
  the rows".
- `helpers.rs:1480 context_user_entry_ids` deliberately applies the compaction cut, and footer fork
  compares its length against visible user rows (`app/session.rs:1996`) with a strict equality
  (`helpers.rs:1444–1449`). Once pre-cut user rows are visible the two lists differ on every
  compacted session and footer Fork fails silently — the mapping must be cut-free, with a test
  that footer fork resolves on a compacted session.
- `sessions.rs:843 read_messages_payload` — sequential `type:"message"` collection; both the branch
  and the skipped entry types are wrong.
- Cold preview (`app/session.rs:3527`) is gated on `transcript.is_empty()`; with paging it becomes
  the first page rather than a throwaway thumbnail.

## Open risks

- **Payload size.** `get_entries { since: None }` on a huge session is one big JSON array over the
  RPC pipe, and `since` is a *forward* cursor, so a tail-first paint needs either the whole list
  once or the `.jsonl`. Measure before choosing; keep the parse off the UI thread.
- **Branch disagreement.** The `.jsonl` backfill must use the same `leafId` the live process
  reports: a parked process resumed after a fork/clone/switch can hold a different leaf, and
  `get_entries { since }` errors when the cursor id is gone (`rpc-mode.js:517–521`; the app already
  resets a dangling quota cursor, `events.rs:1865/2146`).
- **Selection across pages.** A selection spanning the page boundary must not shift silently.
- **Draft sessions.** A session file that does not exist yet (draft row) has no entries; the
  placeholder must not appear until there is a file.
