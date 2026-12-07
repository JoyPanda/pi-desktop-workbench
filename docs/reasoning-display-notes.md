# Reasoning display — reference notes (Cursor, Codex) and Orbit's rules

Archived 2026-12-05. Reference only: nothing in Orbit was changed by writing this
down. Re-check the sources before quoting any of it; all three products move.

Why this exists: Orbit's reasoning card was reworked (2026-12) to default to a
single line. The decisions were argued against "how Cursor and Codex do it", and
the two products turn out to disagree with each other — and Cursor disagrees with
the popular summary of its own behavior. This file records what each one actually
does, with a confidence label, so the next discussion starts from facts.

## Orbit (current, this repo)

Sources: `crates/orbit-pi/src/transcript_view/thinking.rs`,
`crates/orbit-pi/src/thinking_display.rs`, `crates/orbit-pi/src/transcript_view/rows.rs`.

| Aspect | Rule |
| --- | --- |
| Default state | Collapsed. `expand_while_streaming` defaults to `false` (`thinking_display.rs`). |
| While reasoning | Flat one-line row: `Thinking for 12s · <newest reasoning line>`, muted ink, shimmer sweeping the whole string (static accent text under reduce-motion). No border, no fill. |
| Preview content | Last non-empty line of the raw reasoning, `#`/`**`/backticks/list bullets/rule characters stripped, 200 grapheme cap (`thinking_preview`). |
| Settled | Collapsed row reads `Thought for 12s` — no preview, no shimmer. |
| Chevron | Hidden (`opacity 0`) until the row is hovered. |
| Click | Toggles. An explicit choice is stored per `(message, step)` and beats the setting; streaming-open from the setting is never stored. |
| Open body | Bordered card, accent bold label, monospace body, max height 260 px, inner scroll, follows the newest line, detaches on scroll-up, wheel chains to the transcript at the edges. |
| Setting | Settings → Behavior → Expand thinking, persisted at `~/.orbit-pi/thinking-display.json`. On = open while streaming. |
| Lifetime | Explicit open/close survives the loaded transcript; a reload clears it. |
| Grouping | One card per finished step, plus the step being written. A finished assistant row folds everything it did — every tool group and every step's reasoning — behind one `Worked for 2m 5s` row at the top (or `Thought for 12s` when only reasoning is behind it); a running row folds the same way one step behind, so only the step it is writing stays in the timeline. Prose keeps its own order outside. The fold row is a flat collapsed row like a Thought row (muted ink, chevron on hover, same inset). |

## Cursor

Confidence: **reported** (Cursor staff answers and bug reports on forum.cursor.com,
2025-07 → 2026-09). Cursor ships fast and does not document this; treat as
behavioral observation, not a spec.

| Aspect | Rule |
| --- | --- |
| While reasoning | **Streams open.** The reasoning text is visible as it arrives. |
| Settled | Folds into one line: `Thought for Xs`. |
| Live one-line form | None — because it is open while streaming, there is no collapsed live row and no preview. |
| Setting for "always expanded" | **Does not exist** (still a tracked feature request, 2026-09). Only per-block clicking. |
| Manual expansion | Does **not** stick: the block folds again when streaming for that step ends / a new content block arrives. Reported as a bug by users ("auto collapse even manually expanded"). |
| Body layout | Expands inline at full length; no inner scrollport or height cap reported. |
| Content shown | Some models arrive with parts of the reasoning greyed out / omitted (Cursor-side summarization or redaction). |
| Chevron / hover reveal | Not established in the sources reviewed. Do not claim it. |

Sources:
- `forum.cursor.com/t/how-do-i-view-thoughts-in-expanded-mode/171250` — staff: "Thoughts stream open while the model is thinking, then fold into a 'Thought for Xs' line when that step finish…"; no setting to keep them expanded.
- `forum.cursor.com/t/the-thinking-accordion-auto-collapse-even-manually-expanded/161661` — manual expansion is undone when streaming ends / new content arrives.
- `forum.cursor.com/t/persistent-thought-bubble-expansion-controls/120800`,
  `forum.cursor.com/t/option-to-keep-thought-for-from-collapsing/111833` — same complaint, older.
- `forum.cursor.com/t/how-can-you-make-thinking-visible/147544` — reasoning partly greyed out on some models.

## Codex

Codex has four separate surfaces with different rules. Do not generalize one to
another.

### CLI TUI

Confidence: **verified** (merged PRs in `openai/codex`) plus docs mirrors.

| Aspect | Rule |
| --- | --- |
| Live display | Reasoning summaries stream into the **status row/heading**, not the transcript. The heading is rewritten from the latest usable reasoning line and is retained through tool activity (PR #43921, merged 2026-09-08). Heading replacements are animated so fast updates stay readable (PR #64202, merged 2026-11-26). |
| Raw reasoning | Hidden by default; `show_raw_agent_reasoning = true` surfaces it when the model emits it. |
| Summary detail | `model_reasoning_summary = auto | concise | detailed | none`. |
| Suppression | `hide_agent_reasoning = true` drops reasoning events from the TUI and `codex exec` output (CI logs). |
| History | `Ctrl+T` opens the transcript overlay (collapsible sections requested in #2925); earlier builds buffered reasoning until the step finished (#5339, #8204). |

### IDE extension (VS Code / Cursor / Windsurf)

Confidence: **reported** (issue bodies; snippet text partly truncated in the
sources available).

| Aspect | Rule |
| --- | --- |
| Default state | Thinking/reasoning sections **collapsed by default** from roughly 0.4.69–0.4.79 onward (issue #13436, 2026-03-04: "Codex extension now collapses the …"; users patch the webview bundle to unhide them). |
| Earlier versions | Streamed each thinking block live and left them visible (#5339 describes the extension streaming blocks the CLI buffered). |
| Regression report | Some releases render no reasoning summaries at all even when the app-server emits them (#30793). |
| "Working" fold | Older versions had a per-turn collapsible `Working` header over thinking/actions/logs; removed, and its return is still requested (#9646, discussion #9603). |

### Desktop / mobile app

Confidence: **reported** (issue #23250, 2026-05-18).

Desktop keeps reasoning/thinking **collapsed by default with click-to-expand**;
mobile expands the trace by default, which that issue asks to change.

## Where the three disagree

| Question | Orbit | Cursor | Codex CLI | Codex IDE/desktop |
| --- | --- | --- | --- | --- |
| While the model reasons | one line + preview | open, streaming | status-row heading (one line) | collapsed |
| After the step ends | `Thought for 12s` | `Thought for Xs` | heading goes away with the step | stays collapsed |
| Preview of newest line | yes | no (it is open instead) | **yes** — exactly this | no |
| User setting to stay open | yes (default off) | no | config keys, not a toggle | no |
| Manual expansion sticks | yes, until reload | no | n/a | per block |
| Body capped with inner scroll | yes, 260 px | no | n/a | unknown |
| Group fold for finished work | every tool group + every step's reasoning of a finished turn → one `Worked for` / `Thought for` row | all tool-call activity of a finished turn → `Worked for Ns` | n/a | `Working` (older builds) |

Orbit's current rules therefore match **Codex CLI** (live one-line heading built
from the newest reasoning line) plus **Codex desktop** (collapsed by default,
click to expand). They do not match Cursor, which streams open. Earlier internal
shorthand — "default collapse, like Cursor and Codex" — was wrong about Cursor.

## If this is revisited

Decisions left open on purpose, none of them acted on:

1. Streaming default: keep the one-line preview (Codex-like), or stream open and
   fold at the end (Cursor-like; flip `expand_while_streaming` back to `true`)?
2. Open body: keep the 260 px inner scrollport (bounded, answer stays put) or lay
   the reasoning out inline at full length (Cursor)?
3. Manual expansion stickiness: keep it (current) or fold back on the next step
   (Cursor, which users report as a bug)?
