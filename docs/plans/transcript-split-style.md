# Plan — Split transcript_view, restyle it on gpui-ai's grammar, share the display logic

**Status:** Steps 1–3b implemented on `feat/transcript-split-style` (split: 11
commits; style pass: 11 commits on `conversation` tokens + owner alignment
`e9f9939`; dock tool cards `41980ea`; dock selection `e695690`+`23abe0d`). Suite
1564/0/7 on macOS. Outstanding: the owner's visual acceptance (D8, including the
dock wheel/selection coexistence check), the migration branch's Windows gate and
fork review (D9) — the owner runs both after this branch's code work, which is now
complete.
**Owner:** TBD
**Scope:** `crates/orbit-pi/src/transcript_view.rs` (12,898 lines), its 9 external
consumers, `theme/tokens.rs`, `app/subagent_ui.rs`. No palette change, no motion work.
**Related:** `docs/plans/gpui-pre-migration.md` (the foundation this stacks on; its
Windows gate must close before this branch merges), `transcript.rs` (owns
`TranscriptView` and the state cells), `message_scroller.rs`, `markdown.rs`,
`highlight.rs`, `app/subagent_ui.rs`, `subagent_status.rs`
**Style template:** gpui-ai 0.8.0's visual grammar (`surface.rs`, `theme.rs`,
`chip.rs`, `status.rs`, `tool_call.rs`) + gpui-base 0.6.0 `theme_tokens.rs` — values
borrowed, code not adopted (the adoption verdicts live in the migration plan §8).

---

## 1. Goal

Three complaints, one effort:

1. The transcript looks bad next to gpui-ai's gallery. The diagnosed gaps are
   typography/density and card chrome (§4), not color.
2. `transcript_view.rs` is one 12.9k-line file (~299 functions). Split it along its
   real coupling seams.
3. The subagent right dock (`app/subagent_ui.rs`, shares the right column with
   Review/Project) already consumes transcript rendering ad hoc
   (`render_subagent_markdown`, wheel helpers, `ExpandedBlocks`, `CopiedSections`).
   Formalize that seam, and let the dock render its `ToolCall`/`ToolResult` messages
   with the shared tool-card renderer instead of flat markdown.

## 2. Decisions

- **D1 — Palette stays, grammar is borrowed.** Spacing/type/card composition/status
  logic come from gpui-ai; color values stay ours (the theme bridge already serves
  them). Changing the palette would restyle the whole app, not the transcript.
- **D2 — No motion.** Disclosure springs, radius morph, shimmer/easing tokens are out
  (grill Q1 scoped the complaint to typography + card chrome). Static geometry only.
- **D3 — Mechanical split first, zero behavior change.** Then the style pass on the
  small modules. Then the subagent tool-card step. Never split and restyle in the
  same commit.
- **D4 — Share blocks, not state.** Shared: block renderers (prose/code/tool cards),
  the selection/copy registration protocol, wheel/tail helpers. Per-surface:
  scroller state, expand state, data source. The two surfaces have different data
  flows (pi session vs inspect cache); unifying scrollers would re-litigate the
  tail-follow fixes.
- **D5 — Style propagates.** A shared renderer's new style lands on both the main
  transcript and the subagent dock. No per-surface style switches.
- **D6 — Tokenize touched surfaces only.** Every surface the style pass touches moves
  its hardcoded values into `theme/tokens.rs` (including the prose rhythm
  `block_gap`). The ~590 raw `px(` sites elsewhere are NOT swept — a full sweep
  would drown the style diff.
- **D7 — Assertion rule.** Behavior assertions (selection/copy/fold/follow/events)
  never change. Geometry assertions may change with the new style, but each change
  is attributed to its style variable in the commit message.
- **D8 — Merge gate.** Tests green at every step PLUS the owner's visual acceptance
  (live run or before/after comparison). "Ugly" is the owner's call; tests only
  prove behavior survived.
- **D9 — Stacked branch.** New branch `feat/transcript-split-style` from
  `feat/gpui-pre-foundation`. The migration merges first (its Windows regression +
  fork review remain its gate); this branch rebases if the migration moves.

## 3. Step 1 — the mechanical split

### 3.1 Clusters (current line ranges; a rebase moves them)

| Cluster | Lines | Threads | Calls into |
|---|---|---|---|
| A selection core | 300-413, 805-1480 | `TextSelection`, `TextBlock`, `TextScope`, `SelectableText` | highlight only; **leaf** |
| B row dispatch / rail / summary | 1480-2545 | `RowPaint`, scroller, search, selection state | A, C, D, prose |
| C user/assistant rows + footers | 2545-2963, 5202-5596 | `RowPaint`, copied, usage, `ForkOpener` | A, D, E, prose |
| D activity group / tool cards / diff | 2963-3182, 4016-5202 | expand sets, `CopiedSections`, `AgentCallDisplay` | A, gpui-ai ToolCall/ToolGroup, syntax |
| E thinking + wheel/chaining | 3182-3790 | `ThinkingScrolls`, `CollapsedThoughts`, `ThinkingDetached`, `WheelGesture` | A, prose |
| F ask card | 3792-4016 | `Theme` only | — |
| G turn fold / working / tps | 5596-6000 | scroller, clocks | D |
| H prose/markdown + syntax + tables | 6043-7870 | `CopiedSections`, `ExpandedBlocks`, `TableBreakout`, `TypeScale`, parse cache | A, highlight, mermaid |
| I changed-files card | 7867-8167 | `expanded_files`, `ReviewOpener` | G |
| J shared leaf helpers | 79-200, 8167-8300 | none | — |

### 3.2 Target modules (~9)

`transcript/state.rs` (type aliases + `RowPaint`), `selection.rs` (A +
`register_text_selection` + menu), `rows.rs` (B, C), `tool_card.rs` (D + F),
`thinking.rs` (E, incl. the wheel gesture shared with the dock), `prose.rs` (H entry
+ `render_prose`/`render_block` + tables), `code.rs` (code block/mermaid/syntax),
`footer.rs` (G + I + usage), `nav.rs` (rail). A and J stay leaf-only.

### 3.3 Coupling constraints (why these boundaries, not others)

1. **`state.rs` first.** `RowPaint` (1480-1532) flattens 25 fields and is rebuilt per
   row (1730-1800); it carries 12 of the 14 state cells. Every boundary decision is
   "which cells does this module see". `#[allow(clippy::too_many_arguments)]` already
   marks the parameter-explosion risk.
2. **`selection.rs` is a leaf.** `SelectableText::new(state, id, text)` is threaded
   through every text leaf (2723/3445/5192/6204/7489); `TextScope`/`TextScopeGuard`
   (1105-1130) is a thread-local bracket around layout, pinning `SelectableText`
   next to `paint_link_mark`. Every other module may depend on selection; selection
   depends on none of them.
3. **Prose keeps the parse cache and the streaming veil.** `BLOCK_PARSE_CACHE`
   (6300-6325) is a process-global thread-local; `veil_split`/`veil_boundary_gap`
   read it. Prose entry + live-streaming logic land in one module.
4. **Tables stay with prose.** Table layout measures text at paint
   (`cell_line_width` 7633, `plan_table` 7693); splitting needs a measure trait —
   not worth it.
5. **`block_key` (6296) is a cross-module contract.** It packs salt+block index into
   one usize that code-fold keys and the dock's `markdown_code_sites` both decode.
   Its encoding freezes in `state.rs` with a test.

### 3.4 API preservation

30 `pub(crate)` items, 9 consumer files (`transcript.rs`, `subagent_ui.rs`,
`diff_select.rs`, `diff_view.rs`, `skills_ui.rs`, `explorer/viewer.rs`,
`git_panel/mod.rs`, `view.rs`, `session.rs`). The split re-exports every item from
its old path (`transcript_view::X` keeps resolving); consumers change zero lines.
Key shared surface: `render_markdown_document` (4 consumers beyond the transcript),
`render_subagent_markdown` + `markdown_code_sites` + wheel helpers (dock),
`byte_boundary`/`word_range_at` (diff_select), `highlight_runs` (diff_view),
opener types (session/transcript).

**Acceptance:** zero behavior change; `cargo test -p orbit-pi` green (1556 baseline);
`cargo check --all-targets` green; consumers untouched; one commit per module
extraction, Angular standard.

## 4. Step 2 — the style pass (gpui-ai grammar, our palette)

### 4.1 Gap analysis (scout-measured)

| Dimension | App today | gpui-ai grammar |
|---|---|---|
| card radius | `panel::RADIUS` 12 (Classic) / 8 (Flat) | 8 (`radius.lg`), tool card morphs 16→8 (morph NOT adopted, D2) |
| card frame | `overlay` bg + hairline + unpadded header | `surface` bg + border + `p(lg)` `gap(md)`; header `px(md) py(sm)` |
| inset panel | none (per-feature bgs, raw heights) | `p(md)` + `muted@0.45` + `rounded(md)` |
| chips | transcript `Radius::Small/Medium`, 22px tall | `rounded(full)`, `px(xs|sm) py(xxs)`, xs MEDIUM |
| type | `TextSize::px` + `BufferLineHeight` split; prose body 14/24 | roles bundle size+line+weight: xs 12/16, sm 14/20, md 16/24 SEMIBOLD, mono 13/20 |
| prose rhythm | `block_gap` hardcoded (6650-6668): h 20/8, para 14, code 12/14, list 10/14… | spacing scale 2/4/8/12/16/24/32 |
| status tones | 4-way `ProgressState` + `theme.danger` | 5-way: neutral/info/success/warning/danger |
| hairline | full-opacity border | `border.opacity(0.6)` |
| hardcode debt | 590 raw `px(` vs 109 `DynamicSpacing::` in transcript_view | token-driven |

### 4.2 Mapping table (approved)

| Item | Change |
|---|---|
| card radius 12→8 | **transcript-only token**; global `panel::RADIUS` untouched (explorer/review share it) |
| inset panel | new token (p12 / muted@0.45 / r6) for code/detail bodies |
| chips | transcript chips → full radius + gpui-ai px/py rhythm |
| type roles | bundle size+line+weight into roles; prose body aligns to the 14/24 rhythm |
| prose rhythm | `block_gap` hardcodes → token table on the 4/8/12/16 scale |
| status tones | complete the 5-way map (add warning semantics); values stay our palette |
| capsule morph + springs | NOT done (D2) |

Visual anchor: gpui-ai's ToolCall card + prose rhythm.

### 4.3 Rules

- D6: touched surfaces tokenize; untouched hardcodes stay.
- D7: behavior assertions frozen; geometry assertions update with per-change
  attribution in the commit message.
- D5: shared renderers restyle both surfaces at once.
- One commit per surface (tool cards, prose, thinking, code, tables, chips, rows),
  each naming the tokens it moved.

**Acceptance:** tests green with attributed geometry updates; owner visual
acceptance per surface (D8).

## 5. Step 3 — subagent dock tool cards

`subagent_status.rs:65-69` already carries `MessageKind::{Text, ToolCall, ToolResult}`
with `name`/`is_error`/`text`, but `subagent_ui.rs` renders everything through
`render_subagent_markdown`. Route ToolCall/ToolResult messages through the shared
tool-card renderer (`tool_card.rs`): name/status/text → ToolCall chrome + output
body, capped at what text-level data supports (no structured args, no inline edit
diff — those need data the dock does not have). Selection/copy registration uses
the shared protocol; the dock keeps its own scroller and expand state (D4).

**Acceptance:** dock tool messages render as cards with working select/copy; text
messages unchanged; tests green; owner visual acceptance.

### 5.1 Implementation note — the selection premise was wrong

Step 3 found that the dock has **no selection wiring at all**: `register_text_selection`
is called only by the main transcript (`rows.rs`), the dock never sets a `TextScope`,
and its markdown renders through the `InteractiveText` (links-only) branch. Dock text
was not selectable before this step, so the card chrome introduces no regression —
but "working select/copy" for dock tool text is NOT delivered by Step 3 and cannot be
without new infrastructure: a dock-local `TextSelectionState`, a `TextScope` bracket
around dock paint, and a registration path generalized beyond `ChatMessage`
(`register_text_selection` takes `Rc<RefCell<Vec<ChatMessage>>>` for copy assembly).
That is a separate, owner-decided chunk (it touches the selection leaf's API); until
then the dock's copy affordance is unchanged from before. The card chrome itself
landed as planned: `render_dock_tool_card` / `render_dock_tool_output` in `tool_card.rs`,
`dock_tool_snapshot` capped at name + error flag, `tool_card_identity` namespaced ids
(`dock-tool-N` vs `tool-N`), row sequence and scroll math untouched.

**Closed (Step 3b, owner approved):** the dock now has its own selection through the
shared protocol. `register_text_selection` takes a `MessageText = Rc<dyn Fn(usize) ->
String>` lookup instead of `Rc<RefCell<Vec<ChatMessage>>>` — selection.rs imports no
surface types and stays a leaf; the main call site adapts mechanically with its
selection tests byte-unchanged. `text_selection_menu` takes `TextMenuIds`
(`TRANSCRIPT_MENU_IDS` / `DOCK_MENU_IDS`) so both surfaces paint the same menu without
id collisions. Dock state is `OrbitApp::subagent_selection` (per shown leaf, reset on
leaf switch like the folds, never the transcript's cell); `dock_message_rows` brackets
each row with `TextScopeGuard` so markdown and tool-card text render as `SelectableText`;
`dock_selection_layer` mounts the handlers on a canvas over the body. Right-click offers
Copy Selection + Copy Message. Suite 1564/0/7 with a new dock-selection test. Open check
for the owner's live acceptance: the dock's custom wheel/tail behavior under the canvas
overlay (structurally the same as the transcript panel, not live-verified).

## 6. Risks

- **RowPaint extraction touches every row path** — the split's first commit is the
  riskiest; keep it purely mechanical (move + re-export), prove with the suite.
- **Thread-local couplings** (TextScope, BLOCK_PARSE_CACHE) silently span modules;
  the boundary rules in §3.3 exist to keep them inside one module each.
- **Geometry assertion churn** in the style pass can mask a real regression — D7's
  attribution rule is the defense; a geometry change without a named style variable
  is a bug, not an update.
- **Stacked-branch drift**: the migration's Windows gate may force fork fixes;
  rebase this branch, re-run the suite (D9).
- **Visual acceptance is subjective and untestable** — D8 makes the owner the gate;
  do not merge on tests alone.

## 7. Out of scope

Palette changes, motion/springs/shimmer, global `panel::RADIUS`, the 590-site
hardcode sweep, scroller/expand-state unification, structured tool args in the dock,
gpui-ai component adoption beyond what the migration plan §8.1 already landed.