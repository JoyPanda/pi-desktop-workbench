# Plan — Migrate the UI foundation to gpui-pre 0.3.3, then adopt gpui-ai card components

**Status:** Phase 1 steps 1–6 implemented on `feat/gpui-pre-foundation` (commits
`24f0d4b`..`68d443e`, suite 1552/0/7 on macOS). **D11 stop-loss: PASSED** (owner
confirmed 2026-11-27): the scroller's `Stale`/`invalidate` machinery and
`offset_from_bottom` patch were replaced by native equivalents, the ClearType patch
and the whole `third_party/gpui` 0.2.2 tree retired; the selection stack survives by
D6's design, and the ~300-line theme/suppression bridge is Phase 2's to spend. Step 7
pending: Windows regression (D10, owner has hardware) and human review of the fork
hunks. **Phase 2 steps 1–5 recorded** (see §8.1–8.5): gpui-ai 0.8.0 joins the
graph and the tool cards' chrome is adopted; `Thinking` (§8.2) and the inline edit
diff's `CodeDiff` (§8.3) were re-evaluated and stay bespoke, each with the
version-specific blockers recorded, and `StatusBadge` (§8.4) and `TodoList` (§8.5)
turned out to have no call site left in the transcript; StreamingText and CodeBlock
are not adopted (§1).
**Owner:** TBD
**Scope:** `crates/orbit-pi` (the only crate that depends on gpui), `third_party/`,
workspace `Cargo.toml`. `crates/orbit-rpc` is untouched.
**Related:** `transcript_view.rs` (bespoke transcript, 12.7k lines), `message_scroller.rs`
(tail-follow), `diff_select.rs`, `markdown.rs`, `highlight.rs`, `main.rs` (bootstrap),
`build.rs` + `resources/windows.manifest` (Windows resources),
`third_party/gpui/UPSTREAM.md`, `zed-design-tokens.md`
**Upstream under evaluation:** <https://github.com/labcoder/gpui-ai> (gpui-ai 0.8.0, MIT;
depends on gpui-pre 0.3.3 / gpui-component 0.6.0 / gpui-base 0.6.0, all Apache-2.0)

---

## 1. Goal and motivation

The original ask was "replace our StyledText-based rendering wholesale with gpui-ai".
The driving motives are (a) maintainability of the hand-rolled transcript
(`transcript_view.rs`, 12,703 lines) and (b) visual polish.

The evaluation (two scout passes over this repo, the gpui-ai clone, and the unpacked
crates.io sources of gpui-pre 0.3.3 / gpui-component 0.6.0 / gpui-base 0.6.0) found that
**a wholesale replacement is not on offer**:

- gpui-ai's components are thin `RenderOnce` shells; their substance is
  gpui-component's `TextView` (markdown + highlight + selection) and gpui-pre's
  window-level selection, `FollowMode`, and accessibility tree. None of these exist in
  our vendored gpui 0.2.2, and two GPUI copies cannot coexist in one binary.
- `TextView` requires content to flow through a markdown/HTML state model
  (`gpui_base::TextViewState`). Our transcript is a heterogeneous element tree (tool
  cards, diffs, mermaid, images, changed-files). Prose and code text therefore stay
  bespoke; `StreamingText`/`CodeBlock` do not fit.
- gpui-ai lacks seven behaviors we deliberately built: mermaid rendering, inline edit
  diffs from tool args (`oldText`/`newText`), tool-output truncation caps, the
  changed-files card, "Worked for" turn folding, the wheel-gesture tail hold, and the
  thinking card's independent follow policy.

**The redefined prize** is the foundation itself: upstream list rewrite, free ClearType,
platform modernization, a net reduction of hand-rolled scroll infrastructure — plus
gpui-ai's *card chrome* (ToolCall, Thinking, ApprovalCard, StatusBadge, TodoList,
CodeDiff) as a Phase 2 polish layer.

## 2. Decisions

- **D1 — Scope: transcript only.** Explorer viewer, docked review pane, and the
  composer (input, queued prompts, model picker) stay bespoke. gpui-ai entity components
  (Chat, PromptBar, CommandSearch, …) are never adopted: application state stays owned
  by the app (gpui-ai's own README prescribes this).
- **D2 — Two phases, one branch each.** Phase 1 swaps the foundation with **zero
  behavior change** and is independently mergeable. Phase 2 adopts components one at a
  time, each behind the behavior checklist (D5). Phase 2's final scope is decided
  *after* Phase 1 lands, from measured results — not from this document's guesses.
- **D3 — Dependency form.** Pin the whole gpui-pre family to **`=0.3.3` exactly**.
  Vendor only the two crates that need patches into `third_party/` and redirect with
  `[patch.crates-io]`; everything else (gpui-pre-platform, -macos, -linux, gpui-base,
  gpui-component, gpui-kit-assets) comes from crates.io. `third_party/gpui` retires.
- **D4 — Version lock.** A gpui-pre version bump is its own project, never a routine
  `cargo update`: **0.3.14 has deleted the ClearType/subpixel code** that 0.3.3 carries.
  Semver says 0.3.3 → 0.3.x is safe; it is not. Record this in the new
  `third_party/*/UPSTREAM.md` and in Cargo.toml comments. The lock extends to the
  gpui-component family: `gpui-component`, `gpui-base`, `gpui-kit-assets`, and
  `gpui-component-macros` are all pinned `=0.6.0` — a floated macros crate resolves to
  0.6.6, whose `IntoPlot` derive no longer matches 0.6.0's `Plot` trait (found during
  step 5; the app names the three transitive crates solely to hold their versions).
- **D5 — 1:1 behavior is a hard requirement; the checklist is the merge gate.**
  Native mechanisms are preferred, but a hand-rolled behavior is only deleted when its
  checklist item passes on the new foundation. Items that fail stay as app code
  (ported). The checklist grows on the existing test suite (~95 test markers in
  `transcript_view.rs`, ~23 in `message_scroller.rs`; 363 `TestAppContext` usages).
- **D6 — Selection: hybrid, native-first where it passes.** gpui-base's selection is
  stronger at cross-row coverage and drag auto-scroll, but fails four checklist items
  out of the box (§5). Those stay hand-rolled. Do **not** fork gpui-base to close the
  gaps (rejected option: largest fork surface, contradicts the maintainability motive).
- **D7 — Wrap-first for gpui-ai, no deep forks.** Where a gpui-ai component cannot host
  one of our behaviors, that block type stays bespoke and is interleaved with gpui-ai
  components. Never fork gpui-ai to force a fit.
- **D8 — Theme bridge, not a new look.** Write our existing design tokens
  (`zed-design-tokens.md` / current `Theme`) as a gpui-component theme JSON so
  `ActiveTheme` serves the same values. Bespoke surfaces and gpui-ai components must
  share one token source; no visible color drift.
- **D9 — Windows manifest: keep ours.** The fork makes gpui-pre's `windows-manifest`
  embedding a no-op; `crates/orbit-pi/resources/windows.manifest` stays as-is
  (`longPathAware` and the legacy-OS GUIDs are real requirements for a workbench that
  opens arbitrary repos; gpui's own manifest lacks both).
- **D10 — Merge gate platforms: macOS + Windows hard, Linux best-effort.** All three
  headline risks (manifest collision, ClearType, white-frame flash) are on Windows.
  If no Windows environment is available at implementation time, downgrade this
  explicitly in the PR description as a known risk — never claim untested parity.
- **D11 — Stop-loss.** At the end of Phase 1, hand-rolled infrastructure code must be
  **net smaller** (at least one of {selection stack, scroller patches} partially
  replaced by native equivalents). If we end up carrying the same hand-written code
  *plus* a fork on a new foundation, abandon the migration and fall back to
  borrowing gpui-ai's visual design only.
- **D12 — Rollback is git-only.** Two GPUI type systems cannot coexist in one binary;
  there is no runtime fallback. Phase 1 runs on a branch and must pass the full
  checklist before merge, because merging removes the cheap escape hatch.

## 3. Patch disposition (the four local gpui commits)

| local commit | what it does | disposition on gpui-pre 0.3.3 |
|---|---|---|
| `3a6fb06` ClearType | ports Zed PR 45423 (`color_text_raster.hlsl`, subpixel variants, `SPI_GETFONTSMOOTHINGTYPE`) | **Drop.** Byte-identical upstream: `gpui-pre-windows-0.3.3/src/color_text_raster.hlsl`; `direct_write.rs:847` `DWRITE_TEXTURE_CLEARTYPE_3x1`; core `SubpixelSprite` in gpui-pre `scene.rs:730`. Gone again in 0.3.14 → D4. |
| `3a6fb06` (undocumented hunk) | vendor removed upstream's opaque-window white clear (`UPSTREAM.md:13`) | **Re-patch in fork.** `gpui-pre-windows/directx_renderer.rs:354` clears `Opaque => [1.0;4]`; migrating unpatched reintroduces the white frame flash. |
| `3e6368f` `ListScrollEvent::offset_from_bottom` | +4 lines in `list.rs`, read at `message_scroller.rs:98` for the 50px `TAIL_SLACK` | **Recompute in app** from `viewport_bounds()` / `is_scrolled_to_end()` (`list.rs:484`) and the new `ListScrollEvent::is_following_tail` (`:172-184`). No patch. |
| `2ea39b8` `ListItem::Stale` + `invalidate(range)` | keep last measured height while streaming | **Mostly upstream** as `ListItem::Unmeasured { size_hint }` + `remeasure_items(range)` (`list.rs:412`), which also preserves the reader's intra-row offset via `PendingScroll::Absolute`. Call sites `message_scroller.rs:247,288` map 1:1. Replay-test needed: upstream also moves `logical_scroll_top`; our `invalidate` did not. |
| `07c97e4` three wheel fixes | clamp `scroll_top` before wheel; stop folding accumulated deltas onto paint-time offset; report top-of-viewport row | **Re-port in fork.** Upstream `StateInner::scroll` (`list.rs:915-918`) still subtracts from the past-the-end offset for Bottom alignment; `FollowMode`/`stop_following` mitigate but do not fix. |
| `2ea39b8` window.rs test helpers | `is_dirty` / `flush_next_frame` under `cfg(test)`, used by `message_scroller.rs:1204-1205` | Keep as a tiny fork hunk or restructure the two tests. |

Selection is **not** patched into gpui today (it is all app code:
`transcript_view.rs:295-1300`, `diff_select.rs`); nothing to port in `window.rs`.

## 4. Breaking API surface (Phase 1 compile work)

Concrete, from diffing unpacked 0.3.3 sources against app call sites:

1. **Bootstrap.** `Application::new()` is gone (`main.rs:649`). Add
   `gpui-pre-platform` (rename `gpui_platform`) and call `gpui_platform::application()`;
   tests use `gpui_platform::headless()`. Platform backends moved to
   `gpui-pre-{macos,windows,linux,web}`.
2. **Feature flags move.** `font-kit, runtime_shaders, wayland, x11` (and dev-dep
   `test-support`) move from the `gpui` dependency to `gpui-pre-platform`
   (`crates/orbit-pi/Cargo.toml:30-35` and workspace `:189`).
3. **Windows manifest collision (hard blocker).** `gpui-pre-platform` enables
   `windows-manifest` unconditionally; gpui-pre `build.rs:9-22` embeds
   `resources/windows/gpui.manifest.xml` → CVT1100 duplicate resource against our
   `build.rs:185-189` embedding. Resolved by D9 (fork no-ops the embed).
4. **`HttpClient::type_name` removed.** `http.rs:31-34` won't compile; drop the method.
   `AsyncBody` unchanged.
5. **Stale pins.** `cocoa = "=0.26.0"` was pinned to match gpui 0.2.2; gpui-pre-macos is
   objc2-based. Re-verify `raw-window-handle` / `windows-sys` against gpui-pre-windows.
6. **Low risk / unchanged:** `list`/`uniform_list` constructors, `ListState` basics,
   `StyledText`/`TextRun`, `InteractiveText`, `canvas`, `Window::paint_svg`,
   `TitlebarOptions`, `AssetSource`, `TestAppContext`/`VisualTestContext`,
   `WindowOptions` (superset).
7. **rust-i18n registry audit.** gpui-component depends on `rust-i18n 4.2` and loads
   `locales/ui.yml` into the same process-global `t!` registry the app uses. Audit for
   key/locale collisions before merge.
8. **Assets multiplexing.** One `AssetSource` per app: our `assets::Assets`
   (`assets.rs:41`) must multiplex its own tree with `gpui_kit_assets::Assets` (101
   Lucide icons; keep it a regular dependency — its `build.rs` `links =` key feeds
   `IconName`'s proc macro). **NOTICE:** add Lucide/ISC attribution (gpui-kit-assets
   declares Apache-2.0 but ships ISC-licensed Lucide files, no LICENSE in the tarball).

## 5. Selection checklist vs gpui-base 0.6 (input to D5/D6)

Engine: `gpui-base/src/text_selection.rs` (3,554 lines), surfaced via
gpui-component `Root`'s `TextSelectionLayer` (`root.rs:595`).

| item (our `transcript_view.rs:295-1300`) | native | verdict |
|---|---|---|
| char/word/line granularity | yes (`points_for_multi_click:420-436`) | pass |
| 1→2→3→1 click cycling | no — 4th+ click stays line (`:1894-1913`); our `LastClick` wraps (`:396-407`) | **fail → keep app logic** |
| line = wrapped visual row | no — logical line (upstream test `:2468`) | **fail → keep app logic** |
| CJK-aware word segmentation | no — ASCII/Latin/Cyrillic/Vietnamese only (`text/selection.rs:17-30`); ours uses `unicode_segmentation` + joiners (`:825-903`) | **fail → keep app logic** |
| right-click menu (Copy Selection / Copy Message) | absent (no `MouseButton::Right` handling) | **fail → keep `TextMenu`** |
| selection across rows / non-text gaps | yes, better: `document_order` + `TextSelectionCoverage` (`:131-146,204-280`); arbitrary elements can register via `TextSelectionRun::new` (`:296`) | pass (candidate) |
| copy assembly | yes (`resolve_copy_items:497-517`, sorted, skips blanks) | pass (candidate) |
| drag auto-scroll / past-panel drag | built in (`AutoScroll:488-496`, capture-phase layer) — **collides** with our canvas capture listener (`register_text_selection:1298`); suppression hatch exists (`GlobalState::reset_text_selection_suppression:1889`) | needs design care |
| virtualized rows | participants register per frame; scrolled-out rows lose registration; our snapshot-at-drag-start (`SelectedBlock:310-315`) is immune | verify before adopting |

## 6. Phase 1 — foundation swap (zero behavior change)

Branch: `feat/gpui-pre-foundation` (suggested). Steps, roughly in order:

1. Vendor `gpui-pre` 0.3.3 and `gpui-pre-windows` 0.3.3 sources into `third_party/`,
   each with an `UPSTREAM.md` (origin: zed@5b055fa re-publish; patch list; D4 warning).
   Apply the fork hunks from §3 (wheel fixes ×3, white-clear removal, manifest no-op,
   test helpers). Wire `[patch.crates-io]`.
2. Workspace + crate Cargo.toml: `gpui = { package = "gpui-pre", version = "=0.3.3" }`,
   add `gpui_platform = { package = "gpui-pre-platform", version = "=0.3.3", features =
   [...] }`, add gpui-component `=0.6.0` (needed for Phase 2 theming/Root; may land in
   step 5 instead). Remove `third_party/gpui` and its workspace exclude.
3. Fix the compile surface (§4): bootstrap, features, `HttpClient`, pins.
4. Port `message_scroller.rs`: `invalidate` → `remeasure_items` (replay-test the
   `logical_scroll_top` difference), `offset_from_bottom` → recomputation. Port
   `SelectableText`/`TextSelection` unchanged (they sit on stable APIs).
5. Theme bridge (D8): tokens → gpui-component theme JSON; wrap the top-level view in
   `gpui_component::Root`; `gpui_ai::init(cx)` only when Phase 2 starts.
6. Asset multiplexer + NOTICE + rust-i18n audit.
7. Port and green the full test suite; run the behavior checklist (§7) on macOS +
   Windows (D10); measure the stop-loss (D11): diff of hand-rolled infra LOC before /
   after. Record the numbers in the PR.

**Merge gate:** tests green + checklist pass on both hard platforms + D11 satisfied.

## 7. Behavior checklist skeleton (grows into tests)

Selection: word/line/char grains · CJK word join · 1-2-3-click wrap · visual-line
selection · drag across rows and past panel edge · drag auto-scroll · right-click menu
(Copy Selection / Copy Message) · copy assembly order and blank-row skipping ·
selection survives streaming splices.
Scrolling: tail-follow while streaming · scrolled-up reader undisturbed by growth
(both prior regressions `07c97e4`, `2ea39b8`) · trackpad flick still streams (wheel
tail hold) · thinking card independent follow · jump-to-latest + unread dot · fold
earlier work only after the next prompt (`ffb8657`) · queued prompts return to input
(`ffb8657` neighborhood, composer regression).
Rendering: prose spans/links/autolink arrow marks · tables (`fit_columns`) · alerts ·
task lists · images · mermaid fences → diagrams · syntax colors measure-stable on
streaming code · tool cards (truncation caps, collapsed previews, inline edit diff,
error strip) · changed-files card.
Platform: Windows ClearType subpixel rendering · no white frame flash on opaque
windows · per-monitor-v2 DPI crispness · `longPathAware` honored.

## 8. Phase 2 — gpui-ai card chrome (scope re-decided after Phase 1)

Candidate set (all stateless `RenderOnce`): **ToolCall/ToolGroup, Thinking,
ApprovalCard, StatusBadge, TodoList, CodeDiff** (feed it a unified patch generated
from `oldText`/`newText`). Default-excluded: StreamingText, CodeBlock (TextView model
mismatch, §1), all entity components (D1).

Rules: one component per commit-sized step; each step gated by the checklist items it
touches; wrap-first, no deep forks (D7); the seven reverse-gap behaviors survive as
bespoke blocks interleaved with adopted components. If a component cannot pass its
items, it is not adopted — the checklist outranks the component set.

### 8.1 Phase 2 step 1 — the tool cards (implemented)

`gpui-ai = "=0.8.0"` and `gpui_ai::init(cx)` join the foundation; the family stayed
locked (its `^0.3.3`/`^0.6.0`/`^0.6.0` requirements resolve to the exact pins already
in the lockfile, which gained one package). gpui-component's `highlight_theme` is now
built from the app's `syn_*` ramp — the debt Phase 1 left — with a parity test.

What each checklist item earned:

| item | outcome | why |
|---|---|---|
| per-tool glyph, verb, status | **adopted** (`ToolCall`'s icon/name slot + `ProgressState`) | the component's vocabulary replaced the tinted badge, spinner, check and cross |
| group fold (title, count, chevron, disclosure) | **adopted** (`ToolGroup`, typed `Toggled` → `ExpandedActivities`) | its children are arbitrary elements, so the cards stay app-rendered |
| tool output rendering (selectable, copyable) | **bespoke** | `ToolCall` renders a body through gpui-component's `TextView`, whose text is selectable only through the native layer the shell suppresses (D6); a test drags over tool output and copies it |
| truncation caps, collapsed previews, copy buttons, inline edit diff, error strip | **bespoke** | drawn app-side before the component is fed anything; the inline diff moves to `CodeDiff` in a later step |
| preview column (command with syntax color, file devicon, fetch link) | **bespoke** | the component's `summary` is one plain line; it has no slot for app elements |
| disclosure ownership | **app** | `ToolCall` gets `open(false)` and no handler, so the whole card still toggles; `ToolGroup` owns its own header toggle |

Consequences to know before the next component: the adopted chrome carries
gpui-component's fixed type ramp (14/20) rather than the app's scaled type, and its
`IconName` glyphs resolve through the asset multiplexer, so our artwork wins the 28
shared names. Step 2 took `Thinking` and came back empty-handed (§8.2); step 3 took
`CodeDiff` for the inline edit diff and did the same (§8.3).

### 8.2 Phase 2 step 2 — the thinking card (re-evaluated, stays bespoke)

`Thinking` was the next candidate because step 1 showed gpui-ai's chrome can be
adopted without its body. Here it cannot: the card's header *is* the component's
policy. Every chrome item this step set out to take — label, live clock, disclosure,
progress state — is derived inside `Thinking` from `ProgressState` plus a
`Duration`, and the component offers no caller text slot for any of it
(`gpui-ai-0.8.0/src/thinking.rs:301-310`). D5 is a hard gate and the losses below
are information, not polish, so the whole card stays bespoke — D7's pre-authorized
outcome, and §8's rule that the checklist outranks the component set. No code
changed for this step.

The references are the 0.8.0 sources as published (the clone and the registry copy
are identical), `src/thinking.rs` unless stated.

| item | outcome | why |
|---|---|---|
| card label and elapsed text | **bespoke** | the title is built from `ProgressState` + `thought_for` (`:305-310`): English `"Thinking…"`, `"Thinking stopped"`, `"Thought for {:.0}s"`, `"Thoughts"`. The app's label is `tr!("transcript.thinking"`/`"transcript.thought")` plus `tr!("transcript.for_duration")` in 10 locales (`transcript_view.rs:3249-3263`), and its duration goes through localized spoken units (`format_duration`, `:5554`; `spoken_unit`, `:5580`) — "5 minutes 41 seconds", "12 Sekunden lang" |
| live elapsed clock | **bespoke** | while `ProgressState::Running` the title is fixed to `"Thinking…"` and `thought_for` is ignored (`:306`), so the live clock from `format_working_elapsed` (`:5793`, fed by `step_thinking_duration`, `:3073`) has nowhere to go |
| header layout | **bespoke** | one muted `typography.sm` line with a leading chevron when interactive (`:356-368`), against the app's semibold accent label, independently truncated muted timing and trailing chevron hugging content (`transcript_view.rs:3306-3368`). Step 1 accepted a fixed type ramp; this would also drop the color/weight split |
| header/body split | **bespoke** | `toggle` and `.when(showing, body)` are one element tree inside the component (`:369-382`, `:515-533`). An empty trace would leave an empty bordered `v_flex` plus a `gap(xs)` in the card while the app's body sits outside, so disclosure and body visibility would only be loosely coupled — the opposite of `ToolGroup`, whose children are arbitrary elements |
| collapse disclosure | **bespoke** | it cannot be taken apart from the title it wraps (previous row). The app keeps `thought_body_open`/`toggle_thought` over `CollapsedThoughts` (`:3099`, `:3113`): a streaming-open body is never stored, so the card collapses when the step ends |
| progress/status vocabulary | **bespoke** | `StepStatus` belongs to structured `ThinkingStep`s (spinner `:411`, done dot `:422`); the app's reasoning is one opaque string with no steps, and `ProgressState::Failed` would add a failure state the live/settled mapping has no arm for (`thinking_is_live`, `:3091`) |
| reasoning text | **bespoke** | `prose` renders through `TextView::markdown(...).selectable(true)` (`:392-398`): selectable only through the native layer the shell suppresses app-wide (D6), and markdown would interpret reasoning the app shows verbatim in the code font through `SelectableText` (`transcript_view.rs:3370-3453`) |
| height cap | **bespoke** | `max_h(tokens.spacing.xxl * 4.0)` is 128px and lives on the *live preview* only (`:506`); a settled trace renders unbounded (`:504-512`), so long settled reasoning pushes the answer off-screen — the regression the 260px cap exists to prevent (`THINKING_MAX_HEIGHT`, `transcript_view.rs:129`, applied at `:3387`) |
| independent follow policy | **bespoke** | `LivePreview` (`:205-269`) exists only while `Running && open` (`:333`), calls the tail from scroll position against the *line height* as slack (`:276`) instead of the app's 1px epsilon (`thinking_is_at_bottom`, `:3215`), and keeps no state when collapsed, so reopening always lands on the tail (`:328-332`) — the app's `ThinkingDetached` set survives a collapse and a collapsed card must never `scroll_to_bottom` (`:3277-3290`). The state also lives in keyed window state (`:335`), which D1 puts in the app |
| wheel-gesture tail hold and residual handoff | **bespoke** | the live preview is a plain `overflow_y_scroll` with no `occlude` and no `on_scroll_wheel` hook (`:506-512`), so it cannot keep the transcript's wheel handler off, hand back leftover delta, or hold a trackpad flick on the card. The app keeps `occlude` (`:3398`), `chain_thinking_scroll` (`:3475`), `split_thinking_scroll` (`:3578`) and the `WheelGesture` hold (`:3661`, `:3755`) |

What a future version would need to offer before this card is revisited — the
blockers are version-specific and nameable, so check these first:

1. a caller-supplied title (a text slot for the label and its `Duration`);
2. an elapsed value honoured while `ProgressState::Running`, not only once settled;
3. a disclosure adoptable apart from a body the component renders itself, on
   `ToolGroup`'s arbitrary-children pattern;
4. scroll hooks on the live preview (`occlude`, `on_scroll_wheel`) or an opt-out of
   its own follow policy, so the app can chain the wheel and hold the gesture;
5. follow state passed in by the app instead of held in keyed window state;
6. a body cap that also applies to a settled trace.

Family lock (D4) is what keeps these findings reproducible: `=0.8.0` pins the title
derivation above, and a floated bump could silently change the answer either way.

Nothing here moves a platform surface: the step added no code, so the card renders
the same elements as before and the D10 Windows regression runbook still covers it
unchanged.

### 8.3 Phase 2 step 3 — the inline edit diff (CodeDiff re-evaluated, stays bespoke)

The question this step was sent to answer first was §1's semantic mismatch: our
inline diff *records* an edit the tool already applied, while `CodeDiff` is a
proposal viewer — its module docs say "agents propose edits; people review them"
(`gpui-ai-0.8.0/src/code_diff.rs:1-6`). **That risk is resolved in the component's
favour, verified against the source**: it has a genuinely static mode.
`reviewable` defaults to `false` and no handler is installed (`:500-511`);
Accept / Reject mount only for `HunkReview::Pending` when `reviewable` is set *and*
a handler exists (`:737-793`), every other arm yields nothing (`:795`); and the
header's disclosure chevron is built only when a handler exists (`:565-594`). So
`CodeDiff::new(..)` with no `on_event` paints a settled diff with no approval
affordance and no toggle — the component *can* express "already applied".

The other half of the decision rule is what fails. The chrome is **not separable
from the body**: `CodeDiff`'s fields are `id`, `style`, `decoration`, `file`,
`open`, `reviewable`, `on_event` (`:479-487`) — no children slot, unlike
`ToolGroup` — and `render` builds the header *and* one `render_hunk` per hunk of
`self.file` in one tree (`:596-683`). `open(false)` renders the header alone and
drops the body, so "component draws headers, app draws the lines inside" — step 1's
pattern — has no shape here; the only two options are "no diff" or "the component's
diff". And that diff is the `TextView` wall §8.1 and §8.2 already hit twice. The
whole inline diff therefore stays bespoke (D5 hard gate, D7's pre-authorized
outcome). No code changed for this step.

The references are the 0.8.0 sources as published (the clone and the registry copy
are identical), `src/code_diff.rs` unless stated.

| item | outcome | why |
|---|---|---|
| settled semantics (no pending approval) | **component is neutral — but not enough** | verified above: `reviewable=false` + no handler is a static viewer (`:500-511`, `:718-795`, `:565-594`). Nothing here blocks adoption; the rows below do |
| chrome/body split (step 1's pattern) | **not on offer** | no children slot and one render tree (`:479-487`, `:596-683`); `open(false)` is all-or-nothing, so the app cannot supply the rows while the component draws the frame |
| file header (path, counts, copy) | **information change** | the header shows the path, a `+N −M` pair from the parsed patch and a `Clipboard` exporting `to_unified()` (`:596-641`, `stats()` `:293-300`). The card header from step 1 already carries the devicon + path preview and the delta chip (`transcript_view.rs:4109`, `:4227-4250`, `:4257`), and that chip counts **raw** `oldText`/`newText` lines (`tool_line_stats`, `transcript.rs:857-873`) while `DiffStats` counts only what the LCS classifies as changed (`code_diff.rs:181-192`) — an edit that keeps any line would show two different `+N −M` pairs inside one card. The component also wraps itself in `.card_frame(cx)` (`:667`), a second border and radius inside the tool card |
| hunk headers between multiple edits | **information change** | `edit` carries `edits[]`, and the app joins them with a 9px hairline `Break` row (`transcript_view.rs:4886-4893`, `:5101-5108`). The component can only express that as separate hunks, each mounting a header row with a `@@`-style caption (`:798-816`) — a new line of chrome per edit where we paint a rule |
| line layout, gutters, wrapping | **behavior change** | our rows wrap (`whitespace_normal`, "the diff must stay readable at any pane width", `transcript_view.rs:5151-5159`), are `min_h(code_px(18))` at `code_px(13)`, and carry a 24px `+`/`-` gutter plus a 2px colored left edge (`:5131-5149`). The component is `whitespace_nowrap` with a per-hunk `overflow_x_scroll` beside a fixed `LINE_HEIGHT = Rems(1.5)` gutter of two number columns and a sign column (`code_diff.rs:890-903`, `:40-48`, `:834-871`). Long lines become a horizontal scrollbar instead of wrapping, the sign gutter becomes a line-number gutter, and the left edge has no counterpart |
| fold, preview and paint cap | **bespoke** | >40 rows folds to a 24-row preview with a "Show all N lines" / "Show less" toggle, and expanding paints at most 400 rows with the remainder named on the toggle row (`transcript_view.rs:154-156`, `:5006-5017`, `:5030-5093`), so one virtualized transcript row stays bounded. The component's only disclosure is `open` (`code_diff.rs:513-519`) over a body that renders every hunk, so a 5000-line `write` would paint and lay out in full — the unbounded-row regression the cap exists to prevent |
| copy payload | **bespoke** | our header button copies `edit_patch_text` — markers only, no file or `@@` headers — and a test pins it byte-for-byte (`-let a = 1;\n+let a = 2;\n`; `transcript_view.rs:4976-4994`, `:9308`). The component's `Clipboard` exports `to_unified()`, `--- a/{old}` / `+++ b/{path}` and every `@@` header included (`code_diff.rs:307-315`, `:641`), so adopting it would change the clipboard text and break that contract |
| selectable lines | **bespoke** | each row is a `SelectableText` fed by `diff_row_text` into the app's selection stack, its copy text the row including the marker (`transcript_view.rs:5183-5199`); the app's stack is what the shell keeps native selection suppressed in favour of (`main_window.rs:35`, regression test `root_native_selection_stays_inert_while_the_app_owns_selection`, `:307`). The component's body is `TextView::markdown(..).selectable(true)` (`code_diff.rs:900-902`) — the same wall §8.1 recorded for tool output and §8.2 for reasoning: under the suppression a drag over an adopted body copies nothing |
| change tints and syntax colors | **partly adoptable, mostly not** | syntax colors would actually survive: step 1 bridged the app's `syn_*` ramp into gpui-component's `highlight_theme` (`theme/component.rs:73`, test at `:323`), so the code inside a `TextView` would carry our tokens. The row treatment would not: our washes are mode-specific — body 0.18 dark / 0.12 light, gutter 0.24 / 0.15 — behind a 2px colored edge (`transcript_view.rs:5114-5149`, `:5167-5181`), against a flat `opacity(0.12)` in both modes and no edge (`code_diff.rs:821-833`). D8 is "no visible color drift"; a light-theme diff would visibly change |
| measure stability | **bespoke** | the fold toggle calls `scroller.remeasure_toggle(key.0)` so the virtualized row re-measures, and each row is a `min_h` around text that may wrap (`transcript_view.rs:5084`, `:5134`). The component's tint column and number gutter are fixed-height rows laid out *beside* the code (`code_diff.rs:818-833`), which is exactly why it cannot wrap: one wrapped line would desync the tints and the numbers from the text |

The alternative of taking only `DiffFile::from_unified` as a parser was considered and
rejected: our rows are built from the tool's own text through
`crate::turn_review::diff_line_ops` (`transcript_view.rs:4937-4974`), not from a
patch, so the parser would need a patch generated first and re-parsed to say what
`line_diff` already says — no information and no code removed.

What a future version would need to offer before this diff is revisited — every
blocker here is version-specific and nameable, so check these first:

1. a parts split for the hunk body on `ToolGroup`'s arbitrary-children pattern, so
   the app can supply its own rows while the component draws the frame (or at least
   a header-only mode that does not mean "no diff");
2. a wrapping row layout, or a per-hunk opt-out of the fixed `LINE_HEIGHT` tint and
   number columns, so wrapped lines keep their tints and gutters aligned;
3. stats the caller supplies, or none — the card's own chip must not be contradicted
   by a second pair of numbers computed differently;
4. a caller-supplied copy payload instead of `to_unified()`, so a copy affordance
   can keep its existing bytes;
5. a fold/preview/paint cap, or a body the app can truncate by row count while the
   chrome stays;
6. selectable rows that register with the app's selection stack (the §8.1/§8.2 wall,
   and the one that has blocked every component so far).

Family lock (D4) is what keeps these findings reproducible: `=0.8.0` pins the field
set, the render tree and the TextView body above, and a floated bump could silently
change the answer either way. Nothing here moves a platform surface: the step added
no code, so the inline diff renders the same elements as before and the D10 Windows
regression runbook still covers it unchanged. The next candidate from §8's set is
`ApprovalCard`; §8.4 and §8.5 then took the two small ones, `StatusBadge` and
`TodoList`, and also came back empty-handed.

### 8.4 Phase 2 step 4 — the status badge (no call site, stays unadopted)

`StatusBadge` was next because it is the one component in the set with a
caller-supplied text slot: `StatusBadge::new(id, label)` takes any label
(`gpui-ai-0.8.0/src/status.rs:205`), so the app's 10-locale `tr!` strings are never at
risk from the component *itself* — only `for_progress` (`:225`) derives the four English
lifecycle words (`progress_label`, `:158-165`, reserved at `:401`), and an i18n'd caller
simply never calls it. The tones likewise resolve through the bridged theme
(`info`/`success`/`warning`/`danger`/`muted_foreground`, `:39-47`), so D8 costs nothing
here either.

The step came back empty anyway: **the transcript has no status pill left to give it.**
Tool lifecycle — the only place this app paints a lifecycle *word* — is already the
component's own: `ToolCall` renders `StatusBadge::for_progress` internally
(`tool_call.rs:304-312`, mounted at `:364`) and §8.1 adopted that header. Everything
else that reads as a status in the transcript is a glyph slot, a quiet glyph-plus-word
with no fill, or a card header. None is the badge's shape and each would lose something
to take it. D5 is a hard gate, so this step adds no code — D7's pre-authorized outcome,
and §8's rule that the checklist outranks the component set.

The references are the 0.8.0 sources as published, `src/status.rs` unless stated.

| item | outcome | why |
|---|---|---|
| what a caller gets | **passes, and only this** | `new(id, label)` + `tone(StatusTone)` + `active(bool)` (`:205-252`): caller text, one semantic tone, and a spinner instead of the dot. That is the whole surface — no icon slot, no fill opt-out |
| tool call lifecycle, the app's one lifecycle word | **already the component's, not this step's** | `tool_card_state` maps the app's snapshot to `ProgressState` (`transcript_view.rs:4026-4033`) and the adopted identity slot paints the badge (`:4048-4077`). Re-adoption would mean a second `StatusBadge` beside the component's own |
| live working indicator (`transcript_view.rs:5719-5790`) | **bespoke** | three animated wave dots (`working_wave_dots`, `:5644`, mounted `:5780`), the sidebar's shimmer accent band (`:5759`), a semibold `Default`-size label (`:5754`, `:5787`) and an `activity · 12s · 42 tok/s` composition (`:5728-5742`). The badge is a dot-or-spinner indicator in a fixed `slot_xs` beside one label (`:317-333`): the wave, the band, the weight, the size and the `·`-joined rate are all information the reader uses to tell progress from a hang |
| stopped marker (`:5697-5717`) | **bespoke** | a quiet `icons/stop.svg` plus `tr!("transcript_view.stopped")` at semibold muted ink, no fill — it stands where the working indicator was. The badge's indicator is a dot or a spinner, never an icon (`:317-333`), so the stop glyph has no slot; and `chip_frame` always paints a tinted pill (`bg(color.opacity(0.12))`, `:87`), turning a deliberate no-fill end-of-run mark into a badge |
| truncation chip (`:4367-4386`) | **bespoke** | warn-colored `icons/tools/truncated.svg` plus an i18n'd label (`truncation_label`, `:4352-4362`); the same two losses as the row above, and the chip sits in the tool card's app-owned header row beside the app's own chips |
| tool error strip (`:4416-4445`) | **bespoke** | a full-width red-washed strip carrying the actual first error line (`error_snippet`, `:4406-4411`), not a status word in a pill |
| ask card header (`:3792-3862`) | **bespoke** | a card header: `icons/task.svg`, `tr!("transcript_view.question")`, `transcript.asked` when there are several, `transcript_view.no_answer` on a decline. Its status is prose, not a pill |
| line delta (`:6000-6020`), turn fold (`:5597-5642`), footer timestamp (`:5221-5233`), summary/notice headers (`:2319-2407`, `:2454-2540`) | **not status** | `+N/-M` text, a fold button, a time, and card headers built from an identity badge + label + detail + chevron. None carries a lifecycle tone |
| session status vocabulary (`app/session_status.rs:36-49`, painted by `app/sidebar.rs:648-679`) | **outside D1** | the app's real lifecycle vocabulary — 10 states, every label a `tr!("sidebar.status_*")` — painted as a 16px glyph in a fixed slot with a tooltip, not a labeled pill. The sidebar is not the transcript |
| subagent run mark (`app/subagent_ui.rs:783-790`, used at `:303`, `:368`) | **outside D1** | a bare `tr!("subagent.done|failed|stopped")` word at `XSmall` in the strip above the composer (D1: the composer stays bespoke) |

Two facts this step has to record even though neither is a step-4 change. First, the
adopted tool header already prints `progress_label`'s English word inside the card —
that surface is already English-only (the verb beside it comes from
`activity_action_label`, hardcoded `"Run"`/`"Read"`, `transcript_view.rs:8227-8259`), so
D5 has nothing to protect there; but a future caller in an i18n'd surface must build the
badge with `new(..)` and a `tr!` label, never with `for_progress`. Second, the badge
keeps its status swap in keyed window state (`window.use_keyed_state((id,
"status-swap"))`, `:272`) and stages a crossfade of the outgoing label: that is display
state, so D1 tolerates it, but a caller cannot drive the transition from the app
snapshot.

What a future version would need to offer before this badge finds a call site — the
blockers are version-specific and nameable, so check these first:

1. an indicator slot that takes the app's own artwork (`icons/stop.svg`,
   `icons/tools/truncated.svg`) instead of only the dot or the spinner;
2. a fill opt-out that is part of the component's vocabulary rather than a style
   override — the app's quiet markers have no background on purpose;
3. the live state's motion (or an exposed no-motion mode) if the working indicator were
   ever in scope: the shimmer band and the wave dots are the progress signal;
4. a caller that wants a pill at all. None exists in the transcript today.

Family lock (D4) is what keeps these findings reproducible: `=0.8.0` pins the four
labels, the fixed indicator, the tinted frame and the keyed swap above, and a floated
bump could silently change the answer either way. Nothing here moves a platform surface:
the step added no code, so every marker listed above renders the same elements as before
and the D10 Windows regression runbook still covers them unchanged.

### 8.5 Phase 2 step 5 — the to-do list (no call site, stays unadopted)

The last small component in §8's set. The search was for this app's todo/task-list
rendering, and the finding is blunt: **there is none in the transcript**, and the two
places a checklist does appear cannot host `TodoList`.

Where checklists exist today:

1. the `todo`/`todo_write`/`plan`/`update_plan` tools render through the generic tool
   card — a glyph (`transcript_view.rs:8181`), a verb (`:8241`) and the tool's own
   arguments and output in the app's detail sections. Nothing parses the list into rows,
   and there is no structured todo state to render: `WorkflowTodos` exists only as a
   design in `crates/orbit-pi/docs/workflow-modes-plan.md:119-135`, with no counterpart
   in `src/workflow.rs`;
2. GFM task lists inside markdown prose (`- [ ]` / `- [x]`) — `render_list_item`
   (`:6943-7003`) drawing `task_checkbox` (`:7008-7032`), inside the prose element
   stream;
3. extension `setWidget` lines above and below the composer
   (`app/view.rs:1518-1531`) — raw SGR-colored lines, and deliberately not a progress
   UI (`crates/orbit-pi/docs/workflow-modes-plan.md:73-77`). The composer is outside D1.

The references are the 0.8.0 sources as published, `src/todo_list.rs` unless stated.

| item | outcome | why |
|---|---|---|
| caller-supplied item text | **passes** | `TodoItem::new(id, label)` takes any `SharedString` (`:43-49`) and the title is a `SharedString` too (`:138-141`), so a `tr!` label reaches both. The component still adds three English strings of its own: the list's accessibility label `"{title}, {done} of {total} complete"` with its `"To-do list"` fallback (`:214-217`) and the active row's description `"In progress"` (`:275-276`) — user-facing to a screen reader, so an i18n'd caller has to accept them |
| selectable task text | **fails** | a label is plain div text (`:323-335`); `TodoItem`'s fields are private (`:35-39`) and `TodoList`'s are `id, style, decoration, title, items, on_event` (`:104-112`) — no children slot, unlike `ToolGroup`. A markdown task item's text goes through `paragraph_text` into the app's selection stack (`transcript_view.rs:6178-6213`, item at `:6993-7001`), so adopting the component would make every task item unselectable: the §8.1/§8.2/§8.3 wall in its plainest form |
| checkbox semantics | **information change** | GFM items show a 14px accent-filled box with a check glyph when done and a hairline empty box when open (`task_checkbox`, `:7008-7032`). The component shows a 12px ring pending, an info-colored spinner active and a success `CircleCheck` done (`:283-300`) — a third state the app's `ListItem.checked: Option<bool>` has no input for (`markdown.rs:208`), and a different completion mark |
| markers, nesting, done treatment | **fails** | `render_list_item` draws `1.`/`•` markers, indents by `20. + 20. * depth` and mutes a checked item to `text_secondary` while keeping it above the contrast floor (`:6952-6996`). `TodoItem` has no ordered/bullet distinction and no depth, and a done item gets `line_through()` + `muted_foreground` (`:328-334`) — struck through, which GitHub task lists are not |
| list chrome | **information change** | the component is a card: `card_frame(cx)` + `p(md)` + `gap(xs)` (`:219-226`), a title row with a mono `{done}/{total}` count (`:227-254`) and a full-width completion track (`:258-270`). A markdown task list in prose has none of that, and a card inside the prose column breaks the paragraph flow the selection runs depend on |
| state and events (D1) | **wrong owner** | `TodoListEvent::Toggled { id }` (`:76-84`) exists so a click flips an item. The app's task list is markdown the model wrote and a plan tool's list is the model's own record; neither is app state a click may rewrite. The fill transition and the arrival roster also live in keyed window state (`:189-213`) — display state the app would have to feed per item |
| the plan card that would want this component | **not built** | rendering `todo`/`plan` arguments as a checklist would be new UI on a surface that shows the generic card today (§8.1). That is a feature, not the zero-behavior-change chrome swap D5 gates |
| colors and type | **passes** | statuses resolve to the bridged theme's `info`/`success`/`muted_foreground`, and the progress fill to `primary` (`:262-300`), so D8 holds |

What a future version would need to offer before this list is adopted — every blocker
here is version-specific and nameable, so check these first:

1. a per-item element slot, or a label the app can supply as a `SelectableText`, so the
   row's text registers with the app's selection stack;
2. the marker vocabulary the app's input actually has: a caller-drawn marker, or at
   least the done/pending pair with no spinner state it cannot reach;
3. a body-only mode — no `card_frame`, no title, no count, no completion track — so it
   can sit inside a prose column or a tool card's own shell without nesting a card in a
   card;
4. ordered/bulleted markers with depth, if it is ever asked to render markdown lists;
5. caller-supplied accessibility strings for the three English ones above.

Family lock (D4) is what keeps these findings reproducible: `=0.8.0` pins the field set,
the private item fields and the card body above, and a floated bump could silently change
the answer either way. Nothing here moves a platform surface: the step added no code, so
markdown task lists, the plan tool's card and the composer's widget strip all render the
same elements as before, and the D10 Windows regression runbook still covers them
unchanged.

That closes §8's small components. What remains of the candidate set is `ApprovalCard`,
which is a later session's scope.

## 9. Risks and stop-loss

- **Stop-loss (D11):** Phase 1 must end with net less hand-rolled infrastructure.
  Expected wins: `invalidate`/`Stale` machinery and `offset_from_bottom` patch die;
  ClearType fork dies. Expected carry-overs: wheel fixes (fork), selection granularity
  (app). If the measured diff says otherwise → abandon, fall back to design-borrowing.
- **Version drift (D4):** `=0.3.3` pins; a bump re-runs this evaluation.
- **Windows regressions:** manifest collision, white clear, ClearType — all covered by
  fork hunks + D10 gate; no Windows env ⇒ explicit documented downgrade, not silence.
- **rust-i18n key collisions:** audit in Phase 1 step 6; failure mode is wrong UI
  strings, caught by review.
- **Selection capture-phase collision:** if native `TextSelectionLayer` and our canvas
  listener ever coexist, use the suppression hatch or keep our listener exclusively;
  never both uncoordinated.
- **No runtime fallback (D12):** branch discipline + full pre-merge regression.

## 10. Out of scope

Composer/PromptBar, explorer viewer, review pane rendering, gpui-base selection forks,
gpui-pre version upgrades, gpui-ai entity components, new themes/visual redesign.