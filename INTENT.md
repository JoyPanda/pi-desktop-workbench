# INTENT.md — Decisions, rationale, and plan

This file captures **why** Orbit was rebuilt as a native app and the decisions that shape it.
It is the source of truth for architecture choices; when AGENT.md or README.md conflict with
a decision recorded here, this file wins. Update it when a decision changes (and say why).

**Maintenance contract:** every shipped feature updates the *Implementation status* below — and
adds or revises a `D#` decision when the architecture changed. A feature is not done until this
file describes it. `CHANGELOG.md` records what shipped; this file records why, and the
architecture that follows from it.

## Vision

Orbit is a **100% Rust, GPU-rendered desktop workbench for the pi coding agent** —
the same architecture as Waku, scoped to pi only — with **every current feature preserved**:

- no browser, no webview, no Node.js daemon anywhere in the app
- UI rendered by GPUI (the framework Zed is built on) on Metal
- the pi CLI (`pi --mode rpc`) as the only agent runtime, spoken to over stdio JSONL
- same sessions as the terminal (`~/.pi/agent/sessions/`), pi's own catalog, thinking levels, and persistence

## Decisions

### D1 — Transport: pi CLI RPC over stdio (replaces the Node daemon + SSE)
**Choice:** spawn `pi --mode rpc` as a child process per open session; JSONL commands on stdin,
JSONL events on stdout. Retire `agent/` (pi-coding-agent SDK daemon) and the SSE surface.

**Rationale (verified against the official RPC spec, `packages/coding-agent/docs/rpc.md`):**
- streaming text/thinking, tool calls, model catalog (`get_available_models`), thinking levels
  (`get_available_thinking_levels`), prompt-with-images, steer/abort/clear_queue, session ops
  (switch/new/fork/clone/rename/get_tree/get_entries), slash commands (`get_commands`)
- user interaction via the extension UI sub-protocol (`extension_ui_request`/`extension_ui_response`:
  `select`/`confirm`/`input`/`editor` dialogs) — covers question prompts and approval UI
- providers CRUD and scoped models are file-based (`~/.pi/…` config), readable/writable from Rust
- removes Node as a runtime, the bundled `pi-sse.mjs` sidecar, and localhost port management

**Residual risk:** per-tool *permission* requests in RPC mode are unverified (pi's permission
system is TUI/launch-flag territory; Waku sidesteps with `--approve`). **Resolved:** pi core has no
per-tool permission surface in RPC mode and no sandbox, but an extension's `tool_call` hook can
block/confirm and `ctx.ui.select` *does* surface over RPC as `extension_ui_request`. Orbit ships
`contrib/orbit-guard-extension/` for its Supervised / Auto-accept edits / Full access modes rather
than faking a pi-native mode. `--approve` is project trust (a separate concern). The Node daemon is
removed and is not a fallback.

### D2 — Mermaid diagrams
**Choice (revised):** a **native GPUI renderer for a Mermaid subset** — option (c) below — shipped
for `flowchart`/`graph` (TD/TB, BT, LR, RL; common node shapes; chained and labelled edges;
`subgraph` groups drawn as titled frames).
Everything outside the subset keeps the code-block fallback. Fences are still parsed as ordinary
code blocks, so the transcript's block model, copy path, and fold state are unchanged; the
renderer upgrades a fence to a diagram at paint time and offers the source behind a disclosure.
The original "code-block fallback only" choice and the two alternatives it weighed:
(a) graphviz DOT for flowchart/sequence and (b) a hidden native WKWebView used solely as a
**rasterizer** are both **rejected**: (b) reopens the no-webview rule for one feature, and (a)
trades a large dependency plus a translation step for diagrams whose source the agent already
wrote in Mermaid.
**Reason:** no good native Rust Mermaid exists, so the renderer is ours; a full custom renderer is
2–3 weeks and still won't cover gantt/pie — which is why the subset is explicit and the fallback is
the default for anything outside it. **Never present a diagram that isn't rendered:** a fence the
parser does not fully understand (another diagram type, an unparsable statement) falls back to the
copyable source rather than drawing a partial graph. Layout is
cached by source + interface font and needs no JS, no webview, and no network.
**Cost of the subset:** sequence, class, state, gantt, pie, ER, and journey are not drawn yet; each
is its own parser + layout in `src/mermaid/`.

### D3 — Rollout: full commit to GPUI (supersedes the original staged plan)
**Choice (revised):** the web stack (React/Vite/Tauri/Node daemon) was **removed from the repo** and the GPUI app is the only app. The original plan kept both apps alive until chat parity; that was superseded when the web stack was deleted at the user's direction.
**Consequence:** with no fallback UI, the GPUI app is the product, and the parity contract below was the build-forward backlog rather than a switch-over checklist. P3/P4 have since landed (see Implementation status); the deleted web app remains recoverable from git history if a reference implementation is ever needed.

### D4 — GPUI pinned to crates.io, not tracking main
**Choice:** `gpui = { version = "0.2.2", features = ["runtime_shaders"] }` — upgrades are
deliberate and scheduled, never `git main`.
**Reason:** pre-1.0 API with frequent breaking changes; reproducibility for users and CI.
**Note:** `runtime_shaders` compiles Metal shaders at app start via the GPU driver, because this
machine lacks the Xcode MetalToolchain (`metal` CLI). For release builds, consider installing
the Metal toolchain and precompiling shaders (drop the feature) to shave startup time.

### D5 — Platform: macOS first-class, Windows/Linux shipped best-effort
**Choice (revised):** macOS is the first-class target — signed + notarized `.app`/DMG, native
window chrome and menu bar, desktop notifications. Windows (`scripts/bundle-windows.ps1` → Inno
Setup installer / bare `.exe`) and Linux (`scripts/bundle-linux.sh` → `.deb` / `.tar.gz`) build
from the same codebase and ship via `.github/workflows/release.yml`; they are best-effort
(`continue-on-error`) until those platforms are validated.
**Reason:** the app was written cross-platform from the start (`secondary` modifiers, its own
window chrome on Windows, no macOS-only assumptions in shared code), so once the macOS app
shipped the earlier "out of scope" framing no longer held. The dev machine is macOS, which is
why its backend (Metal + font-kit) got first attention.
**Open platform gaps:** notifications and the alert sound are macOS-only stubs; Windows/Linux
native polish and signing remain.

### D6 — Reference, don't vendor
Waku's gpui is a fork (`waku-webview` branch) — **their code is pattern reference, not
copy-paste** for our pinned 0.2.2. Reuse the *designs*: stream veil, one-StyledText-per-block
markdown, highlight-as-paint, coalesced ≤8.3 Hz commits, per-session process management.

### D7 — Provider OAuth is an RPC capability, not client logic
**Choice:** provider authentication is a first-class `auth.*` RPC namespace. Orbit defines the
wire contract (`crates/orbit-rpc/docs/auth-rpc.md`), reduces the events into non-sensitive UI
state (`crates/orbit-pi/src/auth.rs`), and opens authorization URLs with the OS. The **pi**
process implements the server side by reusing its existing provider auth/OAuth implementations
and its `~/.pi/agent/auth.json` credential store. Orbit never implements a provider OAuth flow,
never reads token material, and never persists tokens.

**Rationale:** credential storage and refresh already live in pi; duplicating them in Rust
would fork the source of truth and risk token leakage into GPUI state. Login session ids,
structured error codes, cancellation, timeout, and restart recovery make the async flow
deterministic on the client.

**Compatibility:** a pi build without `auth.*` replies "Unknown command", which Orbit treats as
*unsupported* and falls back to the existing file/Terminal login path. Existing provider
functionality is preserved; nothing is faked.

**Interim server side:** stock pi has no `auth.*` handlers, so `contrib/pi-auth-rpc/apply.mjs`
injects them into an installed pi by wrapping `ModelRuntime.login`/`logout`/`listCredentials`
(reusing pi's OAuth and `auth.json`). It writes a `.orbit-orig` backup and reverts with
`--revert`; re-run it after `pi update`. Upstreaming the handlers is the durable fix.

### D8 — Workflow modes: per-session scope via a `tool_call`/`before_agent_start` extension
**Choice:** a session is scoped **Plan**, **Build**, or **Ask**. Orbit persists the
mode per pi session id in `~/.orbit-pi/workflow.json` (a map), and the bundled
`contrib/orbit-workflow-extension/` reads it fresh on every hook. Plan and Ask drop
the write tools with `pi.setActiveTools`, gate `bash` to a read-only allowlist on
`tool_call`, and inject hidden guidance on `before_agent_start`; Build is the neutral
default. The mode is also written into the session as an `orbit:workflow` entry so
it survives resume and branch.

**Rationale:** pi exposes no RPC command for active tools or the system prompt, so
extension hooks are the only honest mechanism — the same call D1 made for access
modes. Per-session (not global like `access.json`) because scope is a property of
the task, and any number of parked sessions run at once (D17). Reading the store fresh on every
hook re-arms a live session with no restart.

**Residual:** this is a guard, not a sandbox (pi ships none).

### D9 — Localization: `en.yml` is the only hand-edited locale
**Choice:** all user-facing copy goes through the crate-root `tr!` / `tr_cow!` macros
(`crates/orbit-pi/src/i18n.rs`). `locales/en.yml` is the source of truth; the other nine locale
files are generated from the `scripts/i18n_glossary*.py` tables by `scripts/gen_locales.py`, and
`cargo test -p orbit-pi i18n` guards completeness. Ships English, 简体中文, 日本語, 한국어,
Español, Français, Deutsch, Português do Brasil, Русский, Italiano — plus `System`, which walks
the OS preferred-language list and picks the first shipped language.
**Rationale:** ten hand-maintained locale files drift; generated files with an English fallback
and a completeness test keep them honest without blocking releases. Long-lived fields resolve
placeholders from keys at paint time, so a language change is live (including the native menu
bar) without rebuilding them. **Consequence:** new copy adds an `en.yml` key and a glossary
entry — hard-coded English in a render path is a bug.

### D10 — Provider quota: a bundled extension bridge over pi's own credentials
**Choice:** account usage (quota / balance / spend) is read by the bundled
`contrib/orbit-quota-extension/`, loaded with `pi --extension` like the access/workflow guards.
It fetches through pi's own authenticated `ctx.modelRegistry`, appends normalized `orbit:quota`
custom session entries **only when the snapshot changes** (never in LLM context), and the app
polls `get_entries` with a per-session `since` cursor; `crates/orbit-pi/src/quota.rs` reduces
them to non-secret UI state, and `crates/orbit-rpc/docs/quota-rpc.md` is the optional
`quota.list` server contract for a patched pi. Only normalized percentages / counts / resets /
amounts cross the boundary — never a token, key, or account id.
**Rationale:** the same reasoning as D7 — credential storage and refresh already live in pi, so
a Rust re-implementation would fork the source of truth and risk leaking secrets into GPUI
state. The extension path needs no pi patch and degrades to `unsupported` per provider (Gemini,
for example, has no account-quota API). **Residual:** coverage is per-provider and rate-limited;
a report is cached 60 s, and a provider without a verified adapter reports `unsupported` rather
than an invented number.

### D11 — Design tokens: Zed's sizing vocabulary, resolved through Orbit's theme
**Choice:** `crates/orbit-pi/src/theme/tokens.rs` is a one-to-one port of Zed's `ui` crate sizing
tokens: `DynamicSpacing` (Base00–Base48 × three densities), `TextSize` / `HeadlineSize` /
`BufferLineHeight`, `IconSize`, `ButtonSize`, `ListItemSpacing`, the rounded scale, `ElevationIndex`
(Zed's exact shadow stacks) with the `elevation_1/2/3` `StyledExt` helpers, `AnimationDuration`,
and the per-component metrics (list item, list, popover, context menu, modal, tooltip, input
field, scrollbar). Names and numbers follow Zed's source so any value is checkable against it.
Zed's rem (its UI font size, 16px by default) maps onto Orbit's 14px-authored UI font like
`Theme::ui_px`, so every token equals Zed's default pixel value at Orbit's defaults and scales
with the UI font size setting. Zed's Compact / Default / Comfortable densities are anchored at
Spacing Density 80 / 100 / 120 % (exact at the anchors, interpolated between). Colors stay
Orbit's semantic palette — Zed's token set is sizing, elevation, and motion only.
**Rationale:** the UI audit found no shared sizing layer: ~1,200 per-call-site px literals, 17
distinct text sizes, 12 radii, and chrome heights that did not follow the UI font size. Zed is
the canonical GPUI design system, and porting its tokens (rather than inventing a scale) gives
every surface one vocabulary with a proven precedent. **Consequence:** new chrome sizes through
`tokens` instead of literals; surfaces migrate one at a time. Context menus (sidebar session /
workspace, Explorer, Git sync / branch / file), the tooltip, and the extension dialog are on
the tokens, as are the floating modals (provider usage / API-key / provider editor, the update
dialog, and the custom-UI card) via `elevation_3` and the `modal` metrics; the legacy heavier
`popover_shadow` is gone. Sidebar session / workspace rows use Zed's list-item radius and the
`TextSize` / `DynamicSpacing` scales, as do the transcript's message rows, user bubbles, tool /
question card shells, error strips, the usage footer, and the settings section / group / row
chrome and keycap chips. The sidebar's New Task / Search / Usage controls share one
`button_frame(ButtonSize::Large)`. The ad-hoc `Theme::space` (density-only) helper is gone: every spacing
site now resolves through `DynamicSpacing`, so chrome tracks the UI font size as well as
density. UI type is on the `TextSize` scale across every surface (471 of 517 `.text_size` sites);
what remains is sub-10px badge glyphs, 17px+ display headings, and editor / code text. Corner
radii are on the `Radius` scale: gpui's fixed `rounded_sm/md/lg/xl` helpers and every on-scale
`rounded(px(N))` are gone (only 23 off-scale bespoke radii remain). One-shot transitions use
`AnimationDuration`; the looping affordances (spinner, shimmer, streaming pulses) and feedback
timers keep their own cadences, which the three-value scale does not cover. The settings page is
on the token scales throughout — its side nav, headers, sections, rows, toolbars, selects, cards,
and modals read `DynamicSpacing` / `TextSize` / `Radius` / `ButtonSize`, and it has no `ui_px` or
gpui spacing utility left; only bespoke geometry remains (avatar / dot / toggle sizes, fixed
panel and modal widths). The Usage page and its `chart` / `heatmap` / `table` / `filters` /
`tooltip` modules are likewise on the token scales for spacing, type, and radius; only their
chart / table geometry is bespoke. The page itself is one continuous read — Daily activity
(the trailing-year calendar), Summary, Usage over time, Breakdown, Records — with each
section's selector inside its card rather than a page-level Simple | Details switch. Every single-line input box in the app routes through
`input_field_frame` (or the `input::*` metrics directly, in the extension dialog) — the main
composer, the file editor, and the inline tree rename are the deliberate exceptions, and each is
its own component rather than an `InputField`. Every search box in the app shares one look — the
picker search row (`picker_search_frame`): the command palette, all pickers, the Explorer /
Sidepane filters, the settings / Git / Usage searches, and the transcript find bar. The Git
panel's tab strip and branch row are on the tokens too (one shared `tab_bar` for Changes /
History / Graph / Issues / Pulls). The 2026-10 spacing sweep finished the holdout chrome: the
top-level view (sidebar / onboarding / popovers), the transcript's row chrome, the session
strip, the Sidepane review rows, diff view, the context meter, the Explorer panel and viewer,
the update dialog, the Skills page, the custom-UI surfaces, the Git panel widgets, and the
dialogs — every on-scale `p/px/py/pl/pr/pt/pb/m*/gap(px(N))` site in the app now resolves through
`DynamicSpacing`. What stays px on purpose: 1–2px optical nudges (dot / badge insets), the
legacy 6–10px rhythm values with no token equivalent (10/14/18/22 — folded into the scale or
retired by design, pending), and bespoke geometry (widths, heights, icon and dot sizes).
The palette set is twelve: ten Classic palettes plus the opt-in Operational pair. The blue design
holds **Orbit Azure** / **Orbit Azure Light** and is the appearance default, while **Orbit** /
**Orbit Light** carry the original ember identity. **Operational** / **Operational Light** are
selected by the Design-system control, not by a Classic palette choice. Primary
buttons fill from a role separate from the identity accent — `action` / `action_hover` /
`action_pressed` with `action_fg` ink — because the ember palettes key their buttons to a light
neutral with dark ink while Azure keys them to its accent; `accent` / `accent_hover` /
`accent_pressed` stay the identity hue for selection washes, focus, tints, and accent text
(see DESIGN.md, *The Primary-Action Role*).

### D12 — Default session model: Orbit-owned config, applied at spawn and session birth
**Choice:** one optional default model (`provider` + `modelId`) and thinking level for new
sessions, persisted to Orbit's own `~/.orbit-pi/session-defaults.json`. An empty slot means
pi's own startup default is left alone. The choice is applied through both paths a session
can be born on: `--provider` / `--model` / `--thinking` flags at process spawn
(`BundledExtensions::spawn`), which cover the first session, and `set_model` /
`set_thinking_level` RPC for every later `new_session` inside a live process.
`switch_session` and `clone` deliberately do not override a resumed session. Settings →
Agent exposes the model plus a thinking-level select whose options are derived from the
catalog entry exactly like pi's `getSupportedThinkingLevels` (`reasoning` +
`thinkingLevelMap`); a model or level pi's catalog does not support is skipped, and a
malformed file loads as no default. Per-mode defaults were deliberately dropped: mode is a
per-session scope (D8), not a reason for a different startup model, and the composer chip
already changes model/thinking per session.
**Rationale:** one pi process hosts many sessions and a `new_session` re-applies the
spawn-time CLI flags to each one, but those flags are frozen at spawn: a default
changed while the process is live would only reach a new session through the RPC
path, and RPC alone would leave the first session on pi's global default. Orbit owns
the file for the same reason themes do (D9):
`~/.pi/agent/settings.json` is global to the machine, is rewritten by pi itself, and
writing it would silently change terminal `pi` sessions. Deriving the thinking ladder from
the catalog keeps the settings control honest for the selected model instead of showing
the live session's levels; fail-soft keeps a stale id or level from poisoning a session.
**Consequence:** new sessions only — a resumed session keeps the model and thinking level
recorded in its file, and a manual composer choice wins until the next new session.
The spawn flags are a *request*, not a fact: pi resolves `--model` as a pattern (an exact id
first, then a fuzzy match), so an id its registry no longer lists exactly — a renamed model,
or a catalog cached before an edit to pi's model files — boots a neighbour instead. The first
`get_state` is therefore checked against what the argv asked for
(`OrbitApp::reconcile_startup_model`): the chips stay on the request while one exact
`set_model` (the RPC matches provider *and* id) puts the process right, and a refusal
releases the chips, names the model pi does not have, and re-reads the catalog so the picker
drops it. Only the correction's own reply ends the hold — pi lands the switch before writing
the reply, so a matching report that arrives first must not consume the request. A manual
model pick supersedes the whole request; a manual *level* pick supersedes only the argv level
(the accepted correction still lands, but never resends a level the reader replaced). The
check rides with the process through a park: pi may answer while the session is backgrounded,
the parked drain consumes that reply and re-asks the argv level on the same child, and resume
never asks twice. A request with no provider has nothing exact to ask for and stands as pi
resolved it. Painting pi's answer without that check is what read as "the model changed by itself".
On a New Task the message is handed over before the first `get_state`, so in the mismatch case the
*first turn* is generated by the model pi resolved and the switch lands under it; correcting
before the prompt would cost every first send a round trip to protect a case that only a stale
catalog produces.

### D13 — Command registry is the source of truth for keys, palette, and help
**Choice:** app commands live in one static table (`crates/orbit-pi/src/commands.rs`): id,
category, title/detail i18n keys, icon, palette/help flags, and the advertised chord.
`BINDINGS` rows name the chord, key context, and command, and `key_bindings()` turns them
into the typed gpui bindings that `bind_keys` installs first. The command palette builds
its rows from the registry; Settings → Shortcuts renders the same table; both label
chords through `platform::shortcuts::label`, which formats canonical chords
(`secondary-n`) per platform. Text-entry conventions and modal keymaps stay literal in
`bind_keys` — they are conventions, not commands. Tests reject duplicate
(chord, context) pairs, missing specs, missing keymap rows, and chords that do not parse.
**Rationale:** the previous layout had four sources for one shortcut (the keymap literal,
hand-typed glyph constants, palette items, and the settings reference) which had already
drifted: `cmd-` bindings never fired on Windows/Linux, and `secondary-period` advertised
a chord gpui never matches (the key is `.`). One table makes drift impossible at
test time and is the only way “discoverable keyboard-first” stays true as commands are
added.
**Consequence:** a new app command is added once — spec, `BINDINGS` row, and a `CommandId`
run arm — and appears in the palette, the shortcut reference, and the keymap together.
Context actions (the review tree, Git tabs) are registry commands too, but never palette
rows.

### D14 — Git worktrees are workspaces, not a parallel filesystem
**Choice:** a Git worktree is modeled by a dedicated `WorktreeManager`
(`crates/orbit-pi/src/worktree.rs`, with the optional setup script in
`worktree_setup.rs`) and driven only through the `git worktree` porcelain; the UI
(`app/worktrees.rs`) consumes that abstraction. Opening a worktree sets
`current_workspace` and adds it to the project list like any other folder — the
Explorer, terminal, Git page, Review, MCP scope, file watcher, and agent read that one
path, so no second filesystem abstraction exists. Worktree **name**, **branch**, and
**path** stay separate identities; renames move only the directory.
**Rationale:** sessions already persist an absolute `cwd`, and every consumer already
reads the active workspace path. A separate worktree-specific layer would duplicate
that plumbing and create a second source of truth for “where the agent runs”. The
porcelain requirement (never editing `.git/worktrees` or `.git/config` by hand) keeps
Orbit compatible with Git's own metadata format across versions.
**Consequence:** new workspace-scoped features get worktree support for free by honoring
`current_workspace`; worktree lifecycle/UI changes stay in `worktree.rs` / `app/worktrees.rs`.
A missing worktree surfaces a notice rather than silently re-pointing a session at the
main repository.

### D15 — Design systems are an opt-in theme layer, not a fork
**Choice:** `DesignSystem` (`Classic` / `Operational`) is persisted beside the existing
Light/Dark/System preference and the remembered Classic palettes. `AppearancePrefs::resolve`
selects a `ThemeId` from the chosen system; every component continues to read the same
`Theme` semantic roles and token resolvers. Operational supplies its own palette, a
separate `surface_selected` row wash, a fixed tighter radius ramp, 11px captions, and flatter
elevation. Classic keeps the existing palettes, geometry, and shadow stack.
**Rationale:** a second widget tree or parallel CSS-like layer would duplicate every surface
and drift. A design-system-aware layer behind the existing semantic tokens gives the new
visual language app-wide reach while leaving the current design pixel-identical.
**Consequence:** new visual rules go through `Theme` / `theme/tokens.rs` and must branch on
`DesignSystem` only when Classic's values must remain unchanged. New palettes join
`ThemeId::ALL` and the palette-invariant tests; the Appearance Theme dropdown filters the
catalog with `themes_for_system`, and the Design-system control is the normal way to switch.

### D16 — A session's pi process is born with its first message, not with its view
**Choice:** clicking New Task (or a project's `+`) lists the sidebar row and shows the page, and
starts nothing. The first message that is sent on that row starts the process
(`queue_prompt_for_new_process` → `spawn_pi_client_later(SpawnThen::Prompt)` → the message is
delivered on adopt). The message goes on screen immediately, with the live "Working for…" row,
so the wait for pi is visible instead of being a dead Enter. A spawn that fails, or a Stop in
that window, hands the text back to the composer and removes the optimistic message.
**Rationale:** a blank row is dropped when the reader leaves it (`drafts::settle_listed_draft`),
so spawning on the click paid a cold pi — the RPC patch check, the PATH scan, node's boot — for
tasks nobody wrote. It also made the click's frame the trigger for a session replacement
(`new_session`), which is a pi-internal teardown window nothing on screen was waiting for.
**Consequence:** the New Task page can be shown with no process at all. The model/thinking chips
keep the last reported catalog (the two catalog fields survive a process drop) and refresh on
the first spawn; auth/quota/MCP read as not connected rather than as a stale fact. Reuse of a
warm process for a *new* task is gone: an idle session is parked when the row is created, and a
task that gets sent always gets its own process, so no replacement command is sent on that path.
The Settings credential/catalog restarts still spawn eagerly and still send `new_session`
(`SpawnThen::NewSession`) because they exist to reload pi itself.

### D17 — Parked pi processes are never reaped by count or age

**Choice:** a session left running or idle is parked with its process (`park_active_session` →
`lives`). The pool has no cap and no idle TTL. A parked process leaves only when its session is
deleted, the user stops it, the process exits, or Orbit itself quits. An MCP edit does not
restart a process that is already up, idle or mid-run; the next spawn reads the new file. The
Settings "Apply" and "Reconnect" actions still restart the process on screen, because the user
asked that session to load the new file.
**Rationale:** pi's `cacheWarming` (default `"idle"`, global setting) keeps the provider prompt
cache warm from inside the live process for up to 30 minutes between runs. A 5-minute TTL cut
that off, and a cap of six made ordinary switching evict sessions and drop the per-session state
that rides on the process. Sessions in daily use are few; the cost of an unbounded pool is
memory, not correctness.
**Consequence:** each idle parked session can spend tokens refreshing its cache for up to 30
minutes after its last run (pi only does it when the refresh is expected to pay for itself).
Watch for unbounded node processes if parallel use grows. Supersedes the "up to six parked
sessions, 300 s idle TTL" pool.

### D18 — pi is spawned only by a send, or by a Compact that needs one

**Choice:** the only things that start a pi process are a send — the first send of a New
Task (`SpawnThen::Prompt`) or the first send on a session opened without a process
(`SpawnThen::ResumePrompt`: spawn with `--session <file>`, `get_messages`, then the prompt) — and a
Compact on a session that has no process (below). Launching
the app, clicking a session, clicking New Task, Settings credential/catalog reloads and a process
exit all start nothing. A session without a process ("cold") shows its disk preview and its
draft; a warm parked process is still resumed instantly. Auto-restart is gone: an idle exit goes
cold silently, an exit mid-run raises the banner with Reconnect. Settings → Reload/Start stays an
eager entry point. Auxiliary processes (MCP probe, auth/quota probes, fork/clone) are outside
this rule.
**Compact** on a cold session is the one action that is a message's equal in intent, so it starts
a process too. It cannot be staged — a compaction is a run, not a setting — so the click resumes
the file the way a send does and the compaction stays *owed* until `get_messages` says pi has
loaded the transcript (`pending_compact` → `deliver_pending_compact`); compacting earlier would
compact an empty session. The debt names its session file, so a switch that lands during the
boot cannot deliver it onto another conversation — and a clone or fork cancels it the moment it
is *queued*, because pi switches onto the copy before Orbit drains the replies. It belongs to
the page: leaving it, or a start that fails or never loads the session, drops it — leaving gives
the start up (before or after admission) rather than parking a process nothing will ever reap —
and the button offers Compact again. pi's two "nothing to do" refusals (no summarizable prefix
outside the keep-recent window; already compacted) are matched exactly and shown as a notice on
both the `compaction_end` event and the failed response, never as a red banner.
**Rationale:** a click on a session you only want to read must not pay a Node spawn, and the
same rule for New Task and old sessions is easier to hold in your head. Together with D17 the
process pool is "exactly the sessions you have sent in — or compacted — in this run of the app".
**Consequence:** a cold session has no process to tell, so its choices are *staged*
(`session_staging.rs`, `~/.orbit-pi/session-staging.json`): the model, thinking level and a new
name are shown at once and sent to the process the first send starts, when that
process is up and before the prompt. A staged value is dropped only on pi's success reply;
a refusal drops it and shows the command banner; a model the catalog no longer lists is dropped
with a notice. The model catalog and `/` commands come from `catalog_cache.rs`
(`~/.orbit-pi/catalog-cache.json`), shown at launch and refreshed by a short-lived auxiliary pi
when older than six hours, missing for the workspace, or *different from pi's model file*: the
cache carries a stamp of `~/.pi/agent/models.json` only — `models-store.json` and `settings.json`
are rewritten by pi for preference commands Orbit itself sends, so stamping them would probe on
every launch; other model sources stay bounded by the TTL. An edit (or deletion — the stamp is
an identity, not an ordering) makes the cache stale at once, and opening the model picker with
no process running probes again in the background. A catalog a **running** pi reports is stored under that process's own
boot stamp, not under the files as they are now: pi reads them once at start and
`get_available_models` answers from that snapshot, so a process older than the edit cannot
vouch for the new content (and there is no RPC that reloads it). The context ring and usage totals show the session's last live numbers (`session_snapshot.rs`,
`~/.orbit-pi/session-snapshots.json`), dimmed, until a live reply replaces them. Still unavailable
without a process: the subagent board and queue, and auth/quota (the Providers page reads as not connected
until the first send). If the session's folder is gone, the send is refused with the Worktrees
dialog and an error banner is shown on open. Quitting or removing a project with a run in flight
asks first; deleting a session already confirms and stops its parked process. Supersedes the
"launch session still spawns in place" and eager Settings-restart wording in D16.
or removing a project with a run in flight asks first; deleting a session already confirms and
stops its parked process. Supersedes the "launch session still spawns in place" and eager
Settings-restart wording in D16.

### D19 — The transcript is an append-only log; compaction is a model-side mutation

**Choice:** the transcript is built from session entries projected along the branch
(`leafId → parentId`) with **no** `firstKeptEntryId` cut, so everything that ever happened stays
there. `get_entries` (already spoken for fork points and quota snapshots) feeds a live session and
the `.jsonl` feeds a cold one and backfills pages; `get_messages` is demoted from "the rebuild
source" to "never a rebuild source". A compaction appends **one boundary line** —
`Compacted <N> entries · <tokens> tokens ▸ summary` (<duration> only when client-measured live,
never on reload) — inserted at the row carrying `firstKeptEntryId` (its semantic position, not the
`compaction` entry's file position, which sits after the kept span). `N` counts **entries**, not
messages and not turns: one autonomous run can be 396 assistant messages under a single prompt,
and the real session behind this decision reads 866 entries / 834 messages / 12 rows. Every
rebuild site (`runtime.rs:407`, `session.rs:1318`, `events.rs:1693/1760/2151`, `app.rs:437`)
installs the entries payload, and `deliver_resume_prompt` / `deliver_pending_compact` re-point at
that reply. Pre-compaction rows keep their ordinary rendering: no dimming, no badges,
no collapse-by-default. The trust signal lives in the context-ring breakdown as a "summarized
earlier" legend line (the currently effective compaction's `tokensBefore`, outside the ring's
sum), not in the log. `context_edit`
entries never remove rows. Full spec, phases and rejected alternatives:
`docs/plans/transcript-full-history.md`.

**Rationale:** pi never deletes the entry — one `compaction` line is appended and the file is
rewritten only to create, migrate or fork it — so dropping rows in the UI hides data the user
still owns. Rebuilding from `get_messages` also gives the app two disagreeing data sources: a cold
session previews from disk (history present, no boundary card) and then appears to shrink when the
projection lands. Every comparable product keeps its visible transcript append-only and the
mutation of the model's context invisible (Codex appends `• Context compacted` and never clears;
Cursor: "the visible chat transcript doesn't change"; Claude Code keeps scrollback), and none
dims past rows — dimming a log lies about what happened, and row-level dimming cannot even be
truthful next to `context_edit`. The goal is traceability ("look back and find what happened"), a
different question from "what does the model still remember"; the latter is an inspector's job.

**Consequence:** the compaction summary becomes expandable under a one-line boundary rather than a
card (it is the model's memory of the span, not the user's record). Find must reach tool arguments
and tool output, and a hit inside a collapsed card expands it. History is paged from the tail with
an explicit "earlier history" row rather than truncated; that row doubles as the escape hatch
(reveal the `.jsonl`, copy its path, export markdown), because an omission must never be silent.
Supersedes the "successful `compaction_end` re-reads `get_messages` so the live chat adopts pi's
compacted projection" wording in the implementation status below. Live rows keep coming from the
`message_*` events; `get_messages` survives only as pi's own answer to "what does the model see
right now", which is the inspector's question, not the transcript's.

### D20 — A UI font style is a base weight, not a global override

**Choice:** Settings → Appearance → Type & density has one control, **UI font style**
(`Regular` / `Thin` / `Light` / `Bold`, weights 400/100/300/700), persisted in
`~/.orbit-pi/fonts.json` beside the families and inherited from the window root
(`app/view.rs`), so it reaches every surface that states no weight of its own. Text that does
state one reads it through `theme::weight`, which derives it from the same preference:
`base` (body), `medium` = `max(base, 500)` (chips), `strong` = `max(base + 100, 600)` (labels,
buttons, menu rows — the sites that were literal `SEMIBOLD`), `heavy` = `max(strong + 100, 700)`
(markdown bold, terminal SGR bold). The composer is the one exception: its typed text is floored at
`Regular`, because it is read while it is written. Code, diff, and terminal surfaces keep their
pinned `NORMAL` and ride the code font, untouched.

**Rationale:** the app already had a base weight — 400 on the root, 600 at every control — and one
setting must not fight the other. Codex desktop is the reference and the cautionary tale in one:
it paints a single inherited `body { font-weight }` (445, until a release dropped it to 400 and the
resulting thin, washed-out UI filled an accessibility thread) under fixed emphasis tokens, and its
later per-surface weight selectors are reported to do nothing at all for faces that ship no such
weight. So: derive emphasis from the base instead of pinning it (at `Bold` the labels climb rather
than render lighter than body text), and never claim a weight the selected face does not have.
Bundled IBM Plex Sans gained Thin/Light/Bold so the four options are visibly different out of the
box — the platform matches the *nearest* weight and never synthesizes one (the same rule that made
a `MEDIUM` chip request fall back to Regular), so without those faces three of the four rows would
be dead. `strong`/`heavy` land on exactly the shipped weights at `Regular`, so a user who never
opens the setting sees one change and no others: markdown bold in prose paints the Bold face it
always asked for (`heavy` = 700), where before that request fell through to SemiBold — the only
weight the bundle used to carry between Regular and nothing. The four enumerated code planes pin
`weight::code()` instead of inheriting, because a mono container that pinned no weight would now
paint diff rows and file viewers bold while the code runs beside them stayed regular.

**Consequence:** a user-installed family with no Thin/Light face falls back to its nearest weight
for those two rows; the row label still reads Thin/Light, and the picker's description says so.
`assets::tests::the_bundled_ui_family_carries_every_ui_font_style` fails if a face is dropped from
the bundle, because that failure is otherwise invisible (no compile error, no panic, no change on
screen). Bold flattening the hierarchy (body 700, emphasis 800 → nearest face 700) is a documented
limit of the faces, not a bug: at `Bold`, weight stops carrying hierarchy and color and size do.

## The feature parity contract

Everything below must behave identically in the GPUI app (against the pi CLI) as it does in the
legacy app today:

1. Chat sessions — prompt composer, model selection, thinking-effort, steer/cancel/abort, streaming
2. Sessions grouped by project, persistent, reopenable, cross-workspace
3. Model catalog from pi's own list; thinking levels per model
4. Tool activity (bash, edit, todo, plan, search, mcp, thinking, question) + approval dialogs
5. Git diff panel + file-change blocks
6. Workbench pages — usage (activity calendar + KPI board + trend chart + breakdowns +
   record tables), skills, plugins, models, providers
   (CRUD + OAuth/quota), settings; Explorer + Files editor, integrated terminal, Git/GitHub,
   and the in-app updater with Version History
7. Markdown — GFM, syntax-highlighted code, copy-able code blocks, image lightbox
8. Theming — dark/light palettes, accent, font, density, reduce-motion. Persisted to **Orbit's own store** (`~/.orbit-pi/{theme,ui.json,fonts.json}`), not pi's settings: theme/UI state is Orbit's, and writing it into pi's config would fork pi's own source of truth. (Revised from "persisted to pi's settings".)
9. Attachments — images for prompts, compressed at ingest (1400 px longest edge, 512 KiB base64, JPEG quality 75; alpha images become lossless WebP) so a large screenshot never rides the session history at full size; non-image files ride as `@path` mentions the agent opens with its tools, held as chips in one tray beside the images and pastes
10. macOS native expectations — traffic lights, a native menu bar (Orbit/File/Edit/View, rebuilt
    on language change), native dialogs, keyboard operability. Orbit's actions are also exposed
    as keyboard/mouse surfaces (⌘P palette, shortcuts), not only through menus.

### Implementation status (living)

New Task inserts a sidebar row immediately. An empty composer drops that row
on leave; text, an image, a file, or a long paste keeps it for the rest of the
process. The first sent message promotes the row so a later empty composer
does not remove it. These rows are not restored after a restart, and a
header-only session file is still omitted from the disk scan.

The click itself starts nothing (D16): the row, its `New Task` title, and a focused composer
are the whole cost. The first message sent on that row starts the pi process off the UI thread
(`queue_prompt_for_new_process` → `spawn_pi_client_later` → `admit_spawned_client`), and the
message is delivered when the process is up. Until then it is already on screen with the live
"Working for…" row, so a cold spawn reads as work in progress rather than a dead Enter; a spawn
that fails or is stopped hands the text back to the composer and takes the optimistic message
with it. A spawn carries a ticket (generation + the MCP config the child was actually handed),
and a result whose view moved on — another task, a session opened from the sidebar, Runtime →
Stop — is dropped, dropping the `PiClient` and killing the child, instead of adopted.

A replacement in flight is a gate, not just a token: while a `new_session` / `switch_session` is
unanswered, no second replacement goes to the same process (pi tears the outgoing session down
before it applies the incoming one, and a command in that window makes an extension's
`session_shutdown` see a ctx pi already invalidated), and a click that arrives meanwhile is run
when pi answers instead of being dropped. The same flag holds every name report
(`OrbitApp::name_report_held`) until the reply, so a `get_state` answer or a title extension
still describing the session being replaced cannot paint its title over the new one.
Reopening a draft row is lazy too — showing an unsent task must not spawn anything — while the
Settings credential/catalog restarts still spawn eagerly, since reloading pi is their whole
point. Runtime → Start/Restart, the session-switch paths, and the launch session still spawn in
place, because their caller sends a command the moment the client exists.

Appearance's interface-font picker includes bundled Onest in Regular, Medium,
SemiBold, and Bold weights; it works offline without an OS font installation.
The default interface face and saved font preferences remain unchanged.

Appearance → Type & density carries one **UI font style** control (Regular / Thin /
Light / Bold, D20). It is the weight interface text inherits: chrome, sidebar, settings,
the conversation's prose, tool output, and thinking all follow it, while emphasis
(labels, buttons, menu rows) stays a step above it so the hierarchy never inverts.
Code blocks, inline code, diffs, and the terminal pin their weights (`weight::code()`) instead of
inheriting, and the composer's typed text never goes below Regular. The default is Regular, which
is the typography the app shipped with — with one deliberate exception: markdown bold in prose now
paints the Bold face it always requested (it previously fell through to SemiBold, the only
in-between weight the bundle carried), so bold reads as bold instead of as a label. The bundled
IBM Plex Sans carries Thin, Light, Regular, SemiBold, and Bold; a user-installed family without a
requested weight paints its nearest face instead.

Done: streaming transcript + virtualization; markdown + highlighting; composer with steering, follow-ups, cancel, autocomplete, attachments; extension dialogs; diff/Review + Git page + GitHub issues/PRs (where `gh` is available); sessions (list/switch/new/delete/clone/cross-workspace) over an Orbit-owned project list (only folders the user added; removing one never touches pi) whose groups sort by activity, added date, name, or session count, with a **warm process pool** (never reaped, D17) so re-opening a session you sent in is a resume, not a Node spawn; Git worktrees as first-class workspaces (`worktree.rs` + the Worktrees page: discovery, create from a new/existing branch, open/rename/move/lock/remove/prune/repair, configurable `.wt` root, optional async setup script with `ORBIT_ROOT_PATH`/`ORBIT_WORKTREE_PATH`, sessions rooted in and restored to the worktree — D14); Explorer project panel + editable Files surface; integrated terminal (⌘J); usage, skills, plugins, models, providers, settings pages; transcript find; image lightbox; theming (dark/light/system, ten Classic palettes plus an opt-in Operational pair) + reduce-motion; localization (ten locales + System, D9); in-app signed updater + Version History; notifications; open-in-editor; signed/notarizable macOS packaging + best-effort Windows/Linux bundles (D5); CI; access modes (a guard, not a sandbox), workflow modes (Plan/Build/Ask per D8), and the auto-title / quota extension bridges (D10); Zed design tokens (D11) with context menus, the tooltip, the extension dialog, the floating modal cards (provider usage / API-key / editor, update dialog, custom UI), the sidebar session / workspace rows, the transcript's message / card chrome, the settings section / group / row chrome, UI type on `TextSize` across every surface, corner radii on `Radius`, and one-shot motion on `AnimationDuration` migrated onto them.

Attached images are compressed when they are queued (`attachments.rs`): the
longest edge is capped at 1400 px (never upscaled), opaque images are re-encoded
as JPEG with quality stepping down to keep the base64 payload within 512 KiB, and
images with transparency become lossless WebP. Images already under both caps pass
through untouched, and animated GIFs pass through so their frames survive. The
composer chip and bug-report screenshots both read the compressed bytes, and the
status line reports the before/after size when an image shrank.

The composer holds every queued item in one attachment tray (`attachments_row` in
`app/composer_ops.rs`): images, non-image files, and collapsed long pastes are the
same chip — a leading 20px slot (image thumbnail, or the file type's devicons mark drawn
bare, with no tinted square behind it, and centred by the glyph's ink because icon artwork
is not centred in its font cell; the type's short label on a tinted square fills the slot
when no Nerd Font is available), the name, one secondary fact (size or line count), and an
always-visible remove button — and a tray of two or more grows a
count header with a **Clear** action. Files do not ride the wire as bytes, because
pi's `prompt` payload carries text and images only; they fold into the prompt text on
send as `@path` mentions (`fold_attached_files` in `app/session.rs`), workspace-relative
when possible and backticked when the path contains whitespace, so the agent opens
them with its own tools. The sent user message reads that block back out of its own
text (`split_attached_files`) and renders it as the same chips under the bubble, which
is why a reloaded session shows the same thing as the live send — the presentation is
derived from the message, not from local-only metadata. All three kinds share the
eight-item `MAX_ATTACHMENTS` budget, which the composer's send button, the drain paths,
and the pickers all read through one predicate.

Session metadata is cached per file (`sessions.rs`) keyed on the file's
`(mtime, length)`, so a turn settle or watcher reload re-reads only the session
files that actually grew instead of rescanning the whole store; a reload that
changed nothing is skipped. The transcript's tok/s readout is labeled `avg`
because it averages output tokens over the whole request (prefill plus decode).
The navigation rail's user-turn index is likewise cached in `Transcript` and
rebuilt only when the message list changes, and debug builds log one local
`[orbit:perf]` line per settle (window, cache, prompt, output, duration, rate).

Transcript Markdown parses use a 64-entry LRU with an 8 MiB estimated retained
data budget; oversized bodies bypass retention without evicting hot bodies.
`ORBIT_SCROLL_TIMING=1` enables release-capable list elapsed-time diagnostics (layout /
prepaint, paint preparation, row construction and parse-cache activity). These
measure the real platform text path but exclude GPU execution and presentation;
samples are handed off through a bounded nonblocking queue to a background
writer, with P50/P95/P99, maximum elapsed time and dropped-sample counts. Partial
batches flush after one second idle; output errors stop the diagnostic worker.
Batch counters track samples above 8.3/16.7 ms. Samples above 16.7 ms also emit
paired stage timings and monotonic start timestamps, with an approximate wall
clock anchor for trace alignment. Durations include descheduling within the
measured calls; they are not thread CPU time or whole-frame latency.
See `docs/transcript-scroll-performance.md`. Cross-frame text layout retention
and block-level virtualization remain follow-up work.

The sidebar row keeps the title, the optional first-message summary, the
age/status slot, and pin/archive indicators. Grouped mode still names the
workspace once in the project header. Workspace, branch, divergence, path, and
provider/model are on the row's hover card, not on the row. Tinted project
marks and count badges establish hierarchy, semantic status washes distinguish
outcomes, and primary-ink titles lead secondary previews.
The selected row keeps its theme selection fill with a subtle accent outline;
the keyboard cursor adds a full focus outline even when that row is selected.
Hovering a session opens one card pinned to that row's top-right, after the
same delay as other tooltips. Leaving the row dismisses it, and so do scrolling
the list, clicking the row, or opening a sidebar menu. The card shows the
full title, wrapping inside the tooltip width, then the workspace and branch,
the path, and any providers. The open shortcut is its own last line, and only
for the first nine sessions. Spacing and mark geometry
follow the existing theme tokens, and the list remains virtualized with the
same session data and action handlers.
The sidebar view menu's **Show** submenu toggles Updated and Summary. Updated
is on by default and shows the relative time in the status slot. An unread
finished turn stays the eye alone and does not show that time. Summary is off
by default and adds the first-message line
under the title; the title is always drawn. The choice persists as a `show`
array of `updated` and `summary` in `workspaces.json`. A missing key keeps the
default, and an empty array turns both fields off. Toggling never edits session
content. When Summary is on, the message line shows the whole prompt — pi
titles a session from that message, so the two can start alike, but the title
is capped at 80 characters while a row shows about thirty, so trimming the
message to a "remainder" hid the end of the ask instead of de-duplicating it.
Branch metadata is a
per-project cache (`OrbitApp::sidebar_branches`), filled off-thread by
`git branch --show-current` + `rev-list --left-right` at launch and whenever the
project list or the current checkout changes, so the hover card never spawns
git; a project that is not a repository, or is on a detached HEAD, omits the
branch on that card, and `↑n`/`↓n` appear only for non-zero counts
(`divergence_labels`). Row actions are the right-click context menu's job — the
session row carries no hover-revealed `…`, which is why the title owns the full
line width and why the keyboard/palette delete path anchors its confirmation to
the row itself.

Session rows show execution status independently of read/unread state. The same
`SessionExecution` reducer consumes the foreground and parked sessions' real pi
events: Running, Waiting for approval/input, Retrying, Compacting, Completed,
Failed, Stopped, Disconnected, or Idle when no outcome is known. Only
`agent_settled` completes a run; `agent_end` may still lead to retries or queued
work. **A stop the user asked for is the one local exception**: `abort` is only a
request, and a pi whose event loop is stuck never reads it, so an unanswered stop
is given a grace period and then escalated in Orbit — the turn is closed and the
process replaced, instead of Stop being a dead button. The request stays a
request (pi's own settle still wins the race); it just cannot hang forever.
The RPC parser preserves the settle's `aborted` bit, including stops before
an assistant message exists. Outcomes survive reading, switching, and warm-process
reaping for this app launch (`session_outcomes`); historical and externally written
sessions carry no status label until observed, rather than guessing from old files. Tool errors alone do not fail the session.

Native approval/dialog/questionnaire surfaces park with their session, including
partially entered answers, and background requests wait instead of being denied.
Opening the session restores its surface; waiting sessions remain busy and visible
under collapsed project groups. Custom terminal surfaces still cancel on departure.

Session rows lead with a list marker in the sidebar's icon column: a muted dot, or the
accent spinner while `status_lane` is Progress (Running, Retrying, Compacting). That
spinner is the only animated glyph, and it is not repeated in the trailing badge. Every
other execution state still spends one trailing glyph (`status_lane_icon`,
`status_lane_ink`): amber lock for an approval gate or chat glyph
for a question, green check for a read result, green eye for an unread one, red cross
for a failure or a dead process, mute stop for an aborted run, and no trailing glyph
for Idle / Unknown. Only the spinner animates. The row does not spell the state;
the glyph's shape and its tooltip do, including which in-progress kind the leading
spinner is. With Updated on, the relative time sits in that trailing slot, except
on an unread finished turn, which stays the eye alone.

A turn that settles while the user is not reading it leaves a separate unread mark on
its row (`OrbitApp::awaiting_review`) — a green eye, or a red cross
with a small corner dot when the turn failed. The execution glyph underneath
distinguishes Completed from Failed and remains after the mark is spent, so reading a
result costs the mark, not the outcome. Only the mark clears when the session is
genuinely in front of the user — `transcript_in_front` (window frontmost, and no
full-page surface covering the chat area: Files, Git, Usage, Worktrees, or a
full-width Review pane, the same rule the renderer uses to hide the chat column),
checked once on the heartbeat rather than from a hook on each path that can bring a
session into view. That single rule is what keeps the distinction honest: selecting a
row in a background window does not spend the mark, and a settle behind a full-page
surface or another app still leaves one. Marks are memory-only — a cold start does
not guess what was read elsewhere — and a marked row joins the open, running, and
pinned rows in staying visible under a collapsed project group, so the result cannot
scroll out of reach before it is seen.

Every icon-only button carries the app's native tooltip — a localized label, usually
with its shortcut appended (the send / stop button set the register) — across the top
bar, sidebar, transcript copy / diff controls, composer add button, window caption
buttons, Explorer, Review pane, Git, Usage, terminal, settings, and the picker / dialog
controls, so no glyph is a guess.

The Git page's **Issues** and **Pull requests** tabs gained a **Generate** action: the
**New issue** and **New pull request** forms take optional free-form notes, then draft a
title and Markdown body with the same one-shot, tool-free `pi -p` call the commit-message
button uses (`issue_message.rs`), falling back to a local heuristic built from the branch's
commits and changed files when pi is unavailable. The forms also read the repository's own
templates (`gh_templates.rs`): a lone issue/PR template applies automatically, several are
chosen from a **Template** picker, the body is prefilled with the template's skeleton (YAML
issue forms are flattened to Markdown), the template's title prefix and labels are applied,
and the generator is told to fill the template faithfully. Those tabs were also tightened
for scanning — labels collapse to `+N`, every row ends in a fixed relative-time column, and
the PR list drops its duplicated state pill — and the PR detail now shares the issue
detail's reading-column + metadata-rail layout (review, checks, changes, branches,
timeline).

The commit bar's **Generate** button has its own model picker (`commit_model.rs` +
the chip beside Generate). Commit messages are a short, cheap task, so they do not
have to run on the session model; the chip opens a searchable catalog with each
provider's mark, and its first row always restores **Active session model**. The pick
persists to `~/.orbit-pi/commit-model.json` (Orbit-owned, like the auto-title slot) and
the commit prompt is then sized from the picked model's own context window, so a small
local model gets a smaller diff budget instead of an overflowing prompt. The provider
and model id are passed straight to the one-shot `pi -p` call, so a custom provider
that pi resolves through an extension still works even when its catalog entry has not
arrived; issue/PR drafts keep using the session model.

The in-app bug report (Settings → Report a bug) picks an issue type (bug /
feature / other, which sets the GitHub label and the generated section
headings), takes free-form context at the top, and drafts the issue title and
description from it with the app's active model — the same one-shot, tool-free
`pi -p` call the Git page's generator uses (`issue_message.rs`), with a
kind-aware prompt that returns a heading-free description so the form supplies
the section headings; when pi is unavailable the draft falls back to the notes
themselves. Screenshots are supported too: they upload with
`gh issue create --attach` when `gh` is signed in (Orbit writes them to a temp
directory first), and a `gh` missing that flag or a signed-out `gh` degrades to
GitHub's prefilled web form with the images saved for the user to drag in.
Filing goes to `imrj05/orbit` with the machine's build details attached — Orbit
version, app ID (`dev.orbit.pi`), OS and architecture, install kind, pi CLI
version, and the signed-in `gh` account — through `gh issue create --repo` when
the CLI is installed and authenticated, falling back to GitHub's new-issue page
with the title, body, and label prefilled. `gh` keeps ownership of the token:
Orbit still never stores one (`bug_report.rs`).

Settings → Privacy pairs session retention with a **Temporary files** section.
Orbit groups its scratch files under `<system temp>/orbit-pi/` — bug-report
screenshots, update downloads, and login helpers — and the section lists that
folder's contents plus older `orbit-*` entries left directly in the temp root,
showing each file's size and age, with **Open folder** and **Clean up now**.
Cleanup skips entries a live Orbit process may still be using — the current
process's own update staging and `.command` files, plus any embedded pid that
is still alive on Unix — and reports removed, skipped, and failed counts as one
toast (`temp_files.rs`, `temp_ui.rs`).

A second **AI scratch files** group covers pi's own `pi-*` temp entries written
directly into the temp root: shell output logs, codemode images, MCP output,
and share/editor working files. Its cleanup removes only entries last modified
more than an hour ago, so a live run keeps its logs and image paths. The two
groups have independent cleanup actions and neither touches pi's session store
or anything in the workspace.

Queued follow-ups and steers show in the bar above the composer. The header X
restores that text into the input without aborting the run; each row copies.
Composer sending is configurable in Settings → Agent → Behavior: Enter queues a follow-up
by default or steers the running task, with Alt/Option+Enter selecting the opposite mode.
The explicit ⌘⇧Enter / Ctrl+Shift+Enter steering shortcut stays fixed. The choice is a
live, global Orbit UI preference (`composer_send_mode` in `~/.orbit-pi/ui.json`), not a
pi setting; it affects future sends only, never an existing queue. Idle sends remain
normal prompts. Compact Send/Steer/Queue hints sit on the right side of the composer
footer, immediately left of the context-window indicator, without a newline hint.
These persistent hints, button tooltips, and the Shortcuts reference track the
preference, with dedicated chat-only shortcut context to protect other fields.
Non-blocking optional model questions remain outside this change.

Compaction and branch summaries are visible in the transcript: pi's
`compactionSummary` / `branchSummary` context messages now render as boundary
cards ("Compaction — Compacted from N tokens", click to expand the summary
markdown) instead of being filtered out, and a successful `compaction_end`
re-reads `get_messages` so the live chat adopts pi's compacted projection
(summary + kept entries) instead of holding the pre-compaction history until
the session is reopened. **Superseded by D19 (phase 1 shipped, phases 2–3 open):**
the transcript is now built from branch-projected entries — `get_entries` on
every resume/switch/adopt (the reply is recognised by command id, since the
quota poll and the footer fork ask for the same command), the `.jsonl` for the
cold preview — so a compaction inserts its boundary row *before* the kept span
(`firstKeptEntryId`) and the summarized rows stay; `get_messages` rebuilds
nothing any more, and the compaction event no longer re-reads it. Mid-list
inserts splice the scroller and shift every row-indexed fold/tool/hover key
instead of clearing them. Still open (D19's consequences, not shipped): the
one-line boundary with the summary behind a click, paging from the tail with its
"earlier history" row and escape hatch, find over tool arguments/output, date
separators, and the inspector's "summarized earlier" line. See
`docs/plans/transcript-full-history.md`.

Extension notices are visible in the transcript: a pi `custom` message with
`display: true` (a plugin's injected plan summary, say) renders as a notice card
(`SummaryRow.notice = Some(customType)`), as does an extension `notify`. The
`notify` toast follows the In-app toasts switch; with it off, only the feed
row remains. Notice rows are live rows only for `notify` (pi
stores no `notify`; a reload drops it) and persistent for `custom` messages.
`display: false` context is never shown. A `notify` that arrives before any
conversation row is held and lands just ahead of the first message, so an empty
session keeps the new-task page. A notice never lands directly after an assistant
row (it would split a streaming run and trail the end-of-task card): it waits and
lands just ahead of the next prompt; a reload applies the same rule, and a session
reused in place for a new task drops its held notices. Notices are skipped by the prompt/echo dedupe
(`last_turn_message`), and a custom message's start/end pair lands once. Short
text (≤3 lines, ≤240 chars) shows in full; longer text collapses behind the same
per-row disclosure the boundary cards use.

Agent call details — an activity group or a tool card the reader has not opened
themselves — default to following the run: open while the turn streams, closed
once it settles. Settings → Agent → Agent call details can pin them always
expanded or always collapsed instead. The mode is a global Orbit UI preference
(`~/.orbit-pi/agent-calls.json`, `agent_call_display.rs`), not a pi setting; an
explicit per-group or per-call toggle always wins, so the setting only moves the
default and never fights the reader.

Expand thinking — Settings → Behavior, stored in
`~/.orbit-pi/thinking-display.json` (`thinking_display.rs`) — defaults off.
With it off, a step that is still reasoning is one muted line reading
Thinking, its elapsed time, and a preview of its newest line; the reader
opens it for the full body. Turning the setting on makes the card open while
the step streams. When that step ends the card collapses to one line; an
explicit open or close survives the end of the step. How Cursor and Codex
render the same thing — and where this deliberately differs — is archived in
`docs/reasoning-display-notes.md`. A finished turn folds everything it did
behind one line at the top of the row — every tool group and every step's
reasoning, in step order — and the line names what it hides: Worked for 5m
19s when a tool group is behind it, Thought for 12s when only reasoning is.
A turn still running folds
the same way one step behind: the work of every step it has moved past is
behind the line, and only the step it is writing stays in the timeline, so a
long turn never stacks finished thoughts above the answer it is writing.
Prose stays outside in its own order, so a row is one fold line plus what it
said. The fold is decided by the turn, not by the next prompt: a run that
ends collapses at once, even when nothing follows it yet, and a steer inside
a running turn folds the row it split off as soon as the run moves on to the
next row. A row that only spoke draws no fold line. The fold line wears the
collapsed Thought row's shape — muted body ink, chevron on hover, the same
inset — so the two read as one thing. Opening it puts every thought and tool
group back in place, and that choice lasts for this loaded transcript; a
reload clears it.

The sessions sidebar reads as three levels, not one: the "Projects" section
label in muted 12px, a project group header in the accent's hue at body-ink
brightness — or in the project's own mark tint, when the user picked one — and
session titles a step below at secondary. Before this a header and the rows
under it shared the same ink at the same size, so a long list of projects and
sessions was a wall of identically colored lines. Project names keep the body
ink's lightness and vary only in hue and saturation (`workspace_mark::label_ink`,
`name_ink`): that is what keeps a tinted name above the AA floor in every
palette, since several curated tints are fill/glyph colors too dark to read as
text. A tint the palette collapsed onto body ink falls back to the default hue.

The keyboard layer is command-registry driven (`commands.rs`, D13): every app
command declares its chord once, and the command palette, Settings →
Shortcuts, and tooltips all render from that table. The palette gained session
rename/pin/clone/delete, model and thinking pickers (⌘⇧M / ⌘⇧T), Review
(⌘⇧R), and the shortcut reference (⌘/). Session management is number- and
cycle-addressable: ⌘1…⌘9 open the Nth session in the sidebar's visible order
and Ctrl+Tab / Ctrl+Shift+Tab cycle sessions (the Git page tabs moved to
⌘⌥1…⌘⌥6 to free the numbers). Hover hints come from the same registry
(`commands::tooltip`), so the model/thinking chips, New Task, Search/Usage
rows, top-bar toggles, and Git tabs name their chord on hover — and a session
row shows its ⌘1…⌘9 slot. The Review pane is fully keyboard navigable —
Tab / Shift-Tab traverse the workbench's focus stops (composer, sidebar,
review tree, terminal, Explorer), the tree takes arrows and Enter, and
`n`/`p` jump changed files, `[`/`]` hunks, `e`/`c` expand or collapse every
file, Escape returns to the chat; the composer's autocomplete and the terminal
keep Tab for themselves. `secondary` chords replaced the macOS-only `cmd-`
bindings (Editor clipboard/undo/save, Files close, Git tabs), so Windows and
Linux get the same shortcuts, and the dead ⌘. abort chord was fixed (gpui's key
name is `.`, not `period`).

Open: migrating the remaining surfaces (the settings page's toolbars / cards / controls, transcript inner content, the modal bodies' inner text, the remaining sub-10px / 17px+ type, and off-scale radii) onto the D11 tokens; drawn scrollbars (gpui 0.2.2 draws none); conversation **rewind** (fork from an assistant reply ships; rewind does not); on-device scroll-perf measurement; stream veil + an explicit ≤8.3 Hz streaming commit pipeline; screen-reader labeling (gpui 0.2.2 exposes no accessibility tree); richer per-tool renderers (bash/thinking are dedicated, the rest generic).

## Non-goals (explicitly out of scope)

- Any web technology in the UI — no webview surfaces as UI, no React, no HTML/CSS
- Multi-provider support à la Waku (pi only; Oh My Pi *may* come later as a second RPC flavor)
- Always-latest GPUI (the app is pinned, D4)
- Fabricating permission modes, diagrams, or perf claims the protocol/renderer can't deliver

## Phases — outcome (the original plan, kept for the record)

The staged plan below is history: P0–P4 shipped and P5/P6 are partial. The GPUI app is the only
app (D3), so this is a status board rather than a forward schedule. `cargo run -p orbit-pi` is
the product; the per-item detail lives in AGENT.md.

| Phase | Deliverable | Status |
|---|---|---|
| P0 | Transport + workspace + process spawner + RPC client + first live round-trip | ✅ Shipped |
| P1 | Shell, theme, fonts, sidebar sessions | ✅ Shipped |
| P2 | Data layer: serde models, sessions/catalog/workbench clients | ✅ Shipped |
| P3 | Core chat: transcript, streaming, markdown, composer, tools, diff | ✅ Shipped (stream veil + explicit ≤8.3 Hz pipeline open) |
| P4 | Workbench pages + settings persistence | ✅ Shipped (plus Explorer/Files, terminal, Git/GitHub, localization, updater) |
| P5 | Mermaid + a11y | ◐ Native flowchart rendering + code-block fallback for the rest + reduce-motion shipped; other diagram types, app-wide focus rings, screen-reader labeling open |
| P6 | Tests, perf harness, packaging/notarization, CI | ◐ Unit/live tests, 10k perf test, signed `.app`/DMG, CI shipped; on-device scroll benchmark + streaming edge coverage open |

Open backlog (detail in AGENT.md): conversation rewind, on-device scroll-perf measurement,
stream veil, explicit streaming commit pipeline, app-wide focus rings, screen-reader labeling, richer
per-tool renderers, Windows/Linux native polish.

## Top risks (with mitigations)

1. **P3 scope** — *resolved:* was the dominant estimate (25–40 days); it shipped by keeping the
   Waku pattern map (AGENT.md), one-StyledText-per-block markdown from day one, and tool
   renderers by spec.
2. **Tool approval protocol gap (D1 residual)** — resolved: pi exposes no native per-tool permission in RPC mode, so Orbit enforces access modes through a bundled `tool_call` extension that prompts via `ctx.ui.select` (Allow once / Always allow this tool / Deny), rendered natively as an inline bar.
3. **Composer editor** — *resolved:* the multi-line `ComposerInput` (`EntityInputHandler`) has
   shipped, wrapping, auto-growing, and scrolling. Reuse it for new text controls rather than
   introducing another editor abstraction.
4. **Mermaid coverage** — a native renderer covers flowcharts only; every other diagram type
   keeps the honest code-block fallback (D2), so no fence ever draws a partial graph.
5. **GPUI churn** — pinned 0.2.2 (D4); upgrade = its own task with the registry source as docs.
6. **Velocity** — Rust UI iteration is 3–5× slower than React hot-reload; the estimates assume
   this, not hope.
