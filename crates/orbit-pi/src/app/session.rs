use super::composer_ops::CompletionIntent;
use super::helpers::*;
use super::mcp_ui::QuotaPopupTab;
use super::*;
use crate::app::helpers::{segmented_segment, SegmentPosition};
use crate::context_meter::context_ring;
use crate::quota::{is_five_hour_window, note_should_render, QuotaHeadline};
use crate::theme::tokens::{
    input, panel, popover, ButtonSize, DynamicSpacing, IconSize, Radius, StyledExt, TextSize,
};
use crate::theme::weight;
use crate::usage::tooltip::Tooltip;

/// How the task being left should be treated once its composer is saved.
enum Outgoing {
    /// An ordinary session (or an empty page that was never listed).
    /// The file, when there is one, is still `current_session_path`.
    Session,
    /// Unsent draft with composer content. `path` is set once pi has named a file.
    Kept { id: u64, path: Option<PathBuf> },
    /// The draft has a user message now.
    Promoted { id: u64, path: Option<PathBuf> },
    /// Empty unsent draft. Drop the row.
    Discarded { id: u64, path: Option<PathBuf> },
}

pub(super) fn is_draft_placeholder(path: &Path) -> bool {
    path.to_string_lossy().starts_with("orbit-draft://")
}

pub(super) fn draft_id_from_placeholder(path: &Path) -> Option<u64> {
    path.to_string_lossy()
        .strip_prefix("orbit-draft://")
        .and_then(|id| id.parse().ok())
}

/// A workspace-relative `/`-separated path for the Files toolbar. Falls back
/// to the absolute path when the file lies outside the workspace.
fn relative_display(root: &std::path::Path, path: &std::path::Path) -> String {
    path.strip_prefix(root)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().to_string())
}

/// The path mention one attached file folds into a prompt. Workspace-relative
/// when the file lives inside the workspace (short, and portable between
/// machines), absolute otherwise. Whitespace makes it a code span rather than
/// an `@` token, which would end at the first space and split the path.
fn attached_file_mention(file: &AttachedFile, cwd: Option<&Path>) -> String {
    let shown = match cwd {
        Some(cwd) => relative_display(cwd, &file.path),
        None => file.path.to_string_lossy().replace('\\', "/"),
    };
    if shown.chars().any(char::is_whitespace) {
        format!("`{shown}`")
    } else {
        format!("@{shown}")
    }
}

/// The path on one line of a folded file block, or `None` when the line is not
/// a file mention. `@path` is the mention the composer types; a backticked path
/// is how [`attached_file_mention`] writes one that contains whitespace.
fn attached_file_path(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix('@') {
        return (!rest.is_empty() && !rest.chars().any(char::is_whitespace)).then_some(rest);
    }
    let inner = line.strip_prefix('`')?.strip_suffix('`')?;
    // A backticked span is a path only when it reads like one — `` `npm test` ``
    // is prose the person typed, not an attachment.
    let path_like = inner.contains('/') || inner.contains('.');
    (!inner.is_empty() && path_like).then_some(inner)
}

/// Minimum time a manual quota refresh keeps its spinner turning, so a reply
/// that lands in a few milliseconds still reads as a deliberate refresh rather
/// than a one-frame flicker.
const QUOTA_REFRESH_MIN_SPIN: Duration = Duration::from_millis(450);

/// Ceiling for a `quota.list` reply. Past it the spinner self-clears, so a
/// bridge-only pi (no `quota.list`) can never leave the button stuck spinning.
const QUOTA_REFRESH_TIMEOUT: Duration = Duration::from_millis(4000);

/// Top-bar provider-quota popover width: room for a provider name, its plan
/// badge, and a window row.
const QUOTA_POPOVER_W: f32 = 320.;
/// Largest total height of the quota popover before its card list scrolls.
const QUOTA_POPOVER_MAX_H: f32 = 460.;

/// How much a hidden provider card is dimmed inside the popover's "Hidden"
/// group: present and readable, but visibly out of the active list.
const HIDDEN_CARD_DIM: f32 = 0.6;

impl OrbitApp {
    /// True while a run is in flight: the busy flag, a streaming transcript, or
    /// a prompt that is still waiting on its first step.
    pub(super) fn is_running(&self) -> bool {
        self.busy || self.transcript.is_streaming() || self.transcript.is_awaiting_reply()
    }

    /// Whether the active model offers a thinking level to pick. pi answers
    /// `["off"]` for a model without reasoning, and the list is empty until
    /// `get_available_thinking_levels` replies, so neither case has a choice to
    /// offer — one rule, read by the composer chip and the command palette
    /// alike, so the chip and its shortcut can never disagree about whether the
    /// picker has options.
    pub(super) fn can_choose_thinking(&self) -> bool {
        self.available_thinking_levels.len() > 1
    }

    /// The open row is still an unsent draft. Pin, archive, rename, and
    /// clone do not apply to it.
    pub(super) fn active_is_unsent_draft(&self) -> bool {
        self.current_draft_id.is_some_and(|id| {
            self.listed_drafts
                .iter()
                .any(|draft| draft.id == id && !(draft.promoted && draft.bound))
        })
    }

    pub(super) fn submit(&mut self, text: String, cx: &mut Context<Self>) {
        self.submit_as(text, theme::get(cx).ui.composer_send_mode, cx);
    }

    /// Keyboard path for explicit steering, independent of the Enter preference.
    pub(super) fn on_steer(
        &mut self,
        _: &crate::SteerRun,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.submit_composer_as(SendMode::Steer, window, cx);
    }

    pub(super) fn on_send_alternate(
        &mut self,
        _: &crate::SendAlternate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.submit_composer_as(theme::get(cx).ui.composer_send_mode.opposite(), window, cx);
    }

    fn submit_composer_as(&mut self, mode: SendMode, window: &mut Window, cx: &mut Context<Self>) {
        // Enter can be the key that confirms an IME candidate; never submit a
        // composition in flight (the platform routes it to the IME first, but
        // other backends may dispatch the action anyway).
        {
            let input = self.input.read(cx);
            if input.is_composing() || !input.focus_handle(cx).is_focused(window) {
                return;
            }
        }
        if self.commit_autocomplete_if_open(CompletionIntent::Send, cx) {
            return;
        }
        let text = self.input.read(cx).text();
        self.submit_as(text, mode, cx);
    }

    /// Fold collapsed pastes back into the prompt text. The typed text leads;
    /// each pill follows as its own block, separated so the agent never reads
    /// the paste as a continuation of the sentence above it.
    pub(super) fn fold_pasted_texts(text: &str, pasted: &[PastedText]) -> String {
        if pasted.is_empty() {
            return text.to_string();
        }
        let mut folded = text.to_string();
        for block in pasted {
            if !folded.is_empty() {
                folded.push_str("\n\n");
            }
            folded.push_str(&block.content);
        }
        folded
    }

    /// Fold queued file attachments into the prompt text. pi's `prompt`
    /// payload carries images only, so a file rides as a path the agent opens
    /// with its own tools. Each one gets its own line — an `@` token ends at
    /// the first space, so a path with whitespace is backticked as a code span
    /// instead of being cut in half.
    pub(super) fn fold_attached_files(
        text: &str,
        files: &[AttachedFile],
        cwd: Option<&Path>,
    ) -> String {
        if files.is_empty() {
            return text.to_string();
        }
        let mentions = files
            .iter()
            .map(|file| attached_file_mention(file, cwd))
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            // A file on its own is the whole prompt — no leading blank block.
            mentions
        } else {
            format!("{text}\n\n{mentions}")
        }
    }

    /// Split a sent user message back into the prose the person typed and the
    /// file mentions [`Self::fold_attached_files`] appended. The contract is
    /// the fold's own shape — a blank line, then one `@path` (or backticked
    /// path) per line — so a message that merely mentions a file mid-sentence
    /// is left exactly as typed. `None` when the tail is not that block.
    pub(crate) fn split_attached_files(text: &str) -> Option<(&str, Vec<&str>)> {
        let (body, tail) = match text.rsplit_once("\n\n") {
            Some(parts) => parts,
            // A file-only message is the whole block.
            None => ("", text),
        };
        let mut paths = Vec::new();
        for line in tail.lines() {
            paths.push(attached_file_path(line)?);
        }
        if paths.is_empty() {
            None
        } else {
            Some((body, paths))
        }
    }

    /// The image payload pi expects on `prompt` / `follow_up` / `steer`.
    fn prompt_images(attachments: &[Attachment]) -> Option<Vec<Value>> {
        if attachments.is_empty() {
            None
        } else {
            Some(
                attachments
                    .iter()
                    .map(|a| a.to_prompt_image())
                    .collect::<Vec<_>>(),
            )
        }
    }

    pub(super) fn submit_as(&mut self, text: String, mode: SendMode, cx: &mut Context<Self>) {
        // Collect any paste that raced the submit tick, then fold the long
        // pastes back in: a pill is only a compact way to *hold* text.
        self.drain_pasted_images(cx);
        self.drain_pasted_texts(cx);
        let text = Self::fold_pasted_texts(text.trim(), &self.pasted_texts);
        // Files are folded as `@path` mentions, so a message may be nothing
        // but attachments.
        let files = std::mem::take(&mut self.files);
        let text = Self::fold_attached_files(&text, &files, Some(self.task_cwd().as_path()));
        if text.trim().is_empty() {
            // Nothing to send. A file on its own would have folded into its
            // mention above, so the tray was empty too — put it back anyway,
            // so no future fold can silently swallow an attachment.
            self.files = files;
            return;
        }
        // pi's `follow_up`, `steer`, and `prompt` all carry images, so
        // attachments ride whatever we send.
        let attachments = std::mem::take(&mut self.attachments);
        let pasted_texts = std::mem::take(&mut self.pasted_texts);
        // While the agent is running, steer redirects the live turn and
        // follow-up waits for it to settle. pi emits the user message into the
        // transcript when it is actually delivered; until then the queue bar
        // above the composer mirrors it.
        let running = self.is_running();
        let (body, label) = mode.command(running, text.clone(), Self::prompt_images(&attachments));
        // A brand-new task has no process yet: this message is what starts one
        // (see `queue_prompt_for_new_process`). Its transcript is empty by
        // construction, which is what makes the optimistic append safe to
        // unwind if the spawn fails.
        if !running && self.client.is_none() && self.active_is_unsent_draft() {
            let composer = ComposerDraft {
                text,
                attachments,
                files,
                pasted_texts,
            };
            self.queue_prompt_for_new_process(body, label, composer, cx);
            return;
        }
        // The app opens on a blank task with no process, like a New Task page.
        if !running && self.is_blank_launch_task() {
            // Give the send a draft row so it has an identity: if the reader
            // leaves before the process lands, the detached spawn can be
            // re-attached to that row, or a failed spawn stashed back to it.
            self.ensure_blank_launch_draft(cx);
            let composer = ComposerDraft {
                text,
                attachments,
                files,
                pasted_texts,
            };
            self.queue_prompt_for_new_process(body, label, composer, cx);
            return;
        }
        // An existing session that has no process (opened from the sidebar, or
        // idle when its process ended): this message is what starts one.
        if !running {
            if let Some(path) = self.cold_session_path() {
                let composer = ComposerDraft {
                    text,
                    attachments,
                    files,
                    pasted_texts,
                };
                self.queue_prompt_to_resume_session(path, body, label, composer, cx);
                return;
            }
        }
        if running && self.queue_wire.should_defer_enqueue() {
            if self.client.is_none() {
                self.attachments = attachments;
                self.files = files;
                self.pasted_texts = pasted_texts;
                self.toast_warning(tr!("runtime.pi_not_running"));
                cx.notify();
                return;
            }
            self.prompt_history.borrow_mut().record(&text);
            match mode {
                SendMode::Steer => self.queue.steering.push(text.clone()),
                SendMode::FollowUp => self.queue.follow_up.push(text.clone()),
            }
            self.queue_wire.defer(DeferredEnqueue {
                body,
                label,
                mode,
                text,
            });
            self.input.update(cx, |input, cx| input.clear(cx));
            cx.notify();
            return;
        }
        let Some(id) = self.send_tracked(body, label) else {
            // Keep the prompt and attachments so nothing is lost.
            self.attachments = attachments;
            self.files = files;
            self.pasted_texts = pasted_texts;
            cx.notify();
            return;
        };
        // Sent, so the prompt joins the ↑/↓ recall log.
        self.prompt_history.borrow_mut().record(&text);
        if running {
            // Show it immediately; the next `queue_update` reconciles the list.
            match mode {
                SendMode::Steer => self.queue.steering.push(text.clone()),
                SendMode::FollowUp => self.queue.follow_up.push(text.clone()),
            }
            self.queue_wire.note_enqueue_sent(id, mode, text);
            self.input.update(cx, |input, cx| input.clear(cx));
            cx.notify();
            return;
        }
        // Not running: a normal prompt starts a new turn. The command is out;
        // the UI half is shared with the path that waits for a process.
        self.show_prompt_turn(&text, &attachments, true, cx);
        // The composer's own prompt is the only one whose `handled` answer may
        // tear down the working row (see `prompt_in_flight`).
        self.prompt_in_flight = Some(id.clone());
        self.execution.prompt_id = Some(id);
        cx.notify();
    }

    /// Put a sent (or about-to-be-sent) prompt on screen: the live "Working
    /// for…" row, the user message, the turn clock, and the composer cleared.
    ///
    /// Shared by [`Self::submit_as`] and [`Self::queue_prompt_for_new_process`]
    /// so a message that had to wait for a pi process looks exactly like one
    /// that did not.
    fn show_prompt_turn(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        clear_composer: bool,
        cx: &mut Context<Self>,
    ) {
        // Sending commits the user to a folder, so make sure it is in Orbit's
        // own sidebar list — the launch-cwd path never picked one explicitly.
        if let Some(cwd) = self
            .current_workspace
            .clone()
            .or_else(|| std::env::current_dir().ok())
        {
            self.add_workspace(cwd, cx);
        }
        let opened = self.begin_turn(cx);
        // The turn is in flight from here, not from pi's `agent_start`: the
        // composer flips to Stop, the heartbeat polls at 60 Hz, and every
        // `is_running()` gate agrees, so a slow provider (or a pi that is still
        // booting) can never look like a dropped keystroke. `agent_start`
        // re-sets the same flag, and every settle path clears it.
        self.busy = true;
        self.execution.start();
        // The live "Working for…" row goes up now, with its clock running
        // from the send.
        self.transcript.expect_reply();
        // Show the prompt immediately — pi does not echo it back in RPC mode.
        // The decoded previews ride along so the chat window shows what was
        // attached (pi echoes/snapshots carry image blocks for reloads).
        let appended = self.transcript.append_user_message(
            text,
            attachments
                .iter()
                .filter_map(|a| a.preview.clone())
                .collect(),
        );
        // The same prompt after an aborted turn is deduped onto the existing
        // user row. Drop the turn we just opened so a reload does not invent
        // an extra number for a row that was never stored.
        if opened && !appended {
            self.turns.cancel_begin();
            self.transcript.set_open_turn_start(self.turns.open_start());
            self.push_turn_records(cx);
        }
        if self.transcript.first_user_message().is_some() {
            self.mark_current_draft_sent();
        }
        // A resume replay (deliver_resume_prompt) re-puts a message that was
        // already sent; the composer may hold newer text typed since, so it is
        // not cleared there. A fresh send clears it.
        if clear_composer {
            self.input.update(cx, |input, cx| input.clear(cx));
        }
    }

    /// The first message of a brand-new task: no pi process exists yet, so the
    /// message goes up first and the process is started under it. The command
    /// is delivered by `admit_spawned_client` once pi is up.
    fn queue_prompt_for_new_process(
        &mut self,
        body: CommandBody,
        label: &str,
        composer: ComposerDraft,
        cx: &mut Context<Self>,
    ) {
        if !self.transcript.is_empty() {
            // Only a task whose transcript is empty can be unwound cleanly. A
            // second message while the first one waits for its process lands
            // here; it stays in the composer instead of being swallowed.
            self.attachments = composer.attachments;
            self.files = composer.files;
            self.pasted_texts = composer.pasted_texts;
            cx.notify();
            return;
        }
        self.prompt_history.borrow_mut().record(&composer.text);
        self.show_prompt_turn(&composer.text, &composer.attachments, true, cx);
        self.pending_prompt = Some(PendingPrompt {
            body,
            label: label.to_string(),
            composer,
            resume_path: None,
        });
        let cwd = self.task_cwd();
        self.spawn_pi_client_later(cwd, SpawnThen::Prompt, cx);
        cx.notify();
    }

    /// The open view is the page the app launches on: no session, no sidebar
    /// draft, no process, nothing said yet. Nothing was spawned for it, so the
    /// first message starts the process exactly like a New Task's.
    pub(super) fn is_blank_launch_task(&self) -> bool {
        self.client.is_none()
            && !self.spawn_pending()
            && self.pending_prompt.is_none()
            && self.current_session_path.is_none()
            && self.current_draft_id.is_none()
            && self.transcript.is_empty()
            && !self.runtime.exited
    }

    /// The open session has a file but no process: it was opened from the
    /// sidebar without one, or its idle process ended. A send resumes it.
    /// `None` while a process is up or on its way, for a draft that has never
    /// been sent (that takes the New Task path), and after a crash that left
    /// the Reconnect banner up.
    pub(super) fn cold_session_path(&self) -> Option<PathBuf> {
        if self.client.is_some()
            || self.spawn_pending()
            || self.pending_prompt.is_some()
            || self.runtime.exited
            || self.active_is_unsent_draft()
        {
            return None;
        }
        self.current_session_path.clone()
    }

    /// Whether the open session is cold: it has a file and no process, and
    /// nothing is wrong with it. The sidebar footer reads this as idle rather
    /// than offline.
    pub(super) fn is_cold_session(&self) -> bool {
        self.client.is_none()
            && !self.runtime.exited
            && self.runtime.error.is_none()
            && self.current_session_path.is_some()
    }

    /// The session's workspace folder is gone, so a process cannot be started
    /// for it: the working directory is the session's own, and a fallback
    /// directory would run the agent somewhere it was never opened (§22).
    fn cold_session_workspace_missing(&self) -> bool {
        self.sessions
            .iter()
            .find(|session| Some(&session.path) == self.current_session_path.as_ref())
            .is_some_and(|session| !session.cwd.is_dir())
    }

    /// Send on a session that has no process. The message goes up over the
    /// transcript read from disk and a process is started under it with
    /// `--session`. Once pi has loaded the file (`get_messages`), the prompt
    /// is delivered (`deliver_resume_prompt`). A failure at any step hands
    /// the text back to this session's composer.
    fn queue_prompt_to_resume_session(
        &mut self,
        path: PathBuf,
        body: CommandBody,
        label: &str,
        composer: ComposerDraft,
        cx: &mut Context<Self>,
    ) {
        // The session's folder comes from its listing. Unlisted, there is no
        // folder to run in and none is guessed (§22): the send is refused.
        // A just-sent session the scan has not listed yet is the open one, and
        // the open view's workspace is the folder it was opened in.
        let listed_cwd = self
            .sessions
            .iter()
            .find(|session| session.path == path)
            .map(|session| session.cwd.clone())
            .or_else(|| {
                (self.current_session_path.as_ref() == Some(&path))
                    .then(|| self.current_workspace.clone())
                    .flatten()
            });
        let cwd = listed_cwd.clone().unwrap_or_else(|| {
            path.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.task_cwd())
        });
        if listed_cwd.is_none() || self.cold_session_workspace_missing() {
            // Nothing is sent and nothing is re-pointed (§22): the text stays
            // in the composer and the dialog offers the Worktrees page.
            // The text already carries the folded pastes and mentions, so the
            // trays are not restored with it (that would attach them twice).
            self.input
                .update(cx, |input, cx| input.set_text(composer.text, cx));
            // Images were not folded into the text; hand them back with it.
            self.attachments = composer.attachments;
            self.worktree_dialog = Some(WorktreeDialog::Unavailable { path: cwd });
            cx.notify();
            return;
        }
        self.prompt_history.borrow_mut().record(&composer.text);
        self.show_prompt_turn(&composer.text, &composer.attachments, true, cx);
        self.pending_prompt = Some(PendingPrompt {
            body,
            label: label.to_string(),
            composer,
            resume_path: Some(path.clone()),
        });
        self.spawn_pi_client_to_resume(cwd, path, cx);
        cx.notify();
    }

    /// Compact a session that has no process. The click starts pi on the file
    /// exactly the way a send does (`--session`, then `get_messages`), and the
    /// compaction is owed until that snapshot lands
    /// ([`Self::deliver_pending_compact`]) — compacting a session pi has not
    /// loaded yet would compact nothing.
    pub(super) fn queue_compact_for_cold_session(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        // What the dialog names when the start is refused: the folder the
        // session belongs to, never the pi store directory the *file* lives
        // in — that one always exists, so naming it would explain nothing.
        let refused = self
            .sessions
            .iter()
            .find(|session| session.path == path)
            .map(|session| session.cwd.clone())
            .or_else(|| {
                (self.current_session_path.as_ref() == Some(&path))
                    .then(|| self.current_workspace.clone())
                    .flatten()
            })
            .unwrap_or_else(|| self.task_cwd());
        let Some(cwd) = self.cold_session_cwd(&path) else {
            // §22: nothing is started and no folder is guessed. The same
            // dialog a refused send shows says which folder is missing.
            self.worktree_dialog = Some(WorktreeDialog::Unavailable { path: refused });
            cx.notify();
            return;
        };
        self.pending_compact = Some(path.clone());
        self.spawn_pi_client_to_resume(cwd, path, cx);
        cx.notify();
    }

    /// The folder a cold session's process runs in: the one its listing was
    /// scanned in, else the one the open view was opened in. `None` when
    /// neither is known or the folder is gone — §22 refuses to guess one,
    /// because the agent would run somewhere it was never opened.
    ///
    /// Deliberately stricter than the send path's own inline rule
    /// ([`Self::queue_prompt_to_resume_session`]), which checks the folder of
    /// a *listed* session only and so can start pi in a directory that was
    /// deleted since. Sharing one rule would change tested send behaviour, so
    /// the divergence is recorded here instead.
    fn cold_session_cwd(&self, path: &Path) -> Option<PathBuf> {
        if self.cold_session_workspace_missing() {
            return None;
        }
        self.sessions
            .iter()
            .find(|session| session.path == *path)
            .map(|session| session.cwd.clone())
            .or_else(|| {
                (self.current_session_path.as_deref() == Some(path))
                    .then(|| self.current_workspace.clone())
                    .flatten()
            })
            .filter(|cwd| cwd.is_dir())
    }

    /// A sent message is still waiting for its process: either the spawn is
    /// on its way, or (for a resume) the process is up but has not yet
    /// attached to the session and loaded it.
    pub(super) fn prompt_awaits_process(&self) -> bool {
        self.pending_prompt
            .as_ref()
            .is_some_and(|pending| self.client.is_none() || pending.resume_path.is_some())
    }

    /// Give up on a message that has not been delivered: cancel the spawn,
    /// drop a process that was only brought up for it, and hand the text back.
    pub(super) fn cancel_waiting_prompt(&mut self, cx: &mut Context<Self>) {
        self.invalidate_pending_spawn();
        if let Some(prompt) = self.take_detached_send_here() {
            self.pending_prompt = Some(prompt);
        }
        if self.client.is_some() {
            self.drop_client();
        }
        self.unwind_pending_prompt(cx);
    }

    /// A background send for the session now on screen, if its process has
    /// not landed. Taking it means the late child is dropped when it arrives.
    pub(super) fn take_detached_send_here(&mut self) -> Option<PendingPrompt> {
        // A foreground send already waiting is the one to cancel; overwriting
        // it with a detached one would lose the newer message.
        if self.pending_prompt.is_some() {
            return None;
        }
        let path = self.current_session_path.clone();
        let draft = self.current_draft_id;
        let pos = self.detached_spawns.iter().position(|shell| {
            (path.is_some() && shell.session_path == path)
                || (draft.is_some() && shell.draft == draft)
        })?;
        self.detached_spawns.remove(pos).pending_prompt
    }

    /// A detached send whose process is still booting for this session file.
    /// Taking it re-arms the spawn as the foreground's, so the landing takes the
    /// normal adopt path instead of racing a second send on the same session.
    fn take_detached_spawn_for_path(&mut self, path: &Path) -> Option<DetachedSpawn> {
        let pos = self
            .detached_spawns
            .iter()
            .position(|shell| shell.session_path.as_deref() == Some(path))?;
        Some(self.detached_spawns.remove(pos))
    }

    /// A detached send still booting for this listed draft (a New Task whose
    /// file pi has not named yet has no session path, only a draft id).
    fn take_detached_spawn_for_draft(&mut self, id: u64) -> Option<DetachedSpawn> {
        let pos = self
            .detached_spawns
            .iter()
            .position(|shell| shell.draft == Some(id))?;
        Some(self.detached_spawns.remove(pos))
    }

    /// Put a detached send's view state back on screen and re-arm its ticket so
    /// the landing takes the normal adopt path. The caller sets up the page
    /// (session or draft) around it. Re-arming moves the ticket out of
    /// `detached_spawns`, so a second send cannot start and overwrite it.
    fn restore_detached_shell(&mut self, shell: DetachedSpawn) {
        self.transcript = shell.transcript;
        self.transcript.present_deferred();
        self.execution = shell.execution;
        self.busy = shell.busy;
        self.pending_prompt = shell.pending_prompt;
        self.startup_model_pinned = shell.startup_model_pinned;
        self.prompt_in_flight = self.execution.prompt_id.clone();
        self.turns = shell.turns;
        self.added = shell.added;
        self.removed = shell.removed;
        self.pending_spawn = Some(shell.ticket);
    }

    /// The entries reply has installed the resumed session's log, which does
    /// not hold the message being sent yet: put it back on screen and deliver
    /// it. A no-op unless a resume is waiting.
    pub(super) fn deliver_resume_prompt(&mut self, cx: &mut Context<Self>) {
        if !self
            .pending_prompt
            .as_ref()
            .is_some_and(|pending| pending.resume_path.is_some())
        {
            return;
        }
        let Some(pending) = self.pending_prompt.take() else {
            return;
        };
        self.show_prompt_turn(&pending.composer.text, &pending.composer.attachments, false, cx);
        match self.send_tracked(pending.body.clone(), &pending.label) {
            Some(id) => {
                self.prompt_in_flight = Some(id.clone());
                self.execution.prompt_id = Some(id);
            }
            None => {
                self.pending_prompt = Some(pending);
                self.unwind_pending_prompt(cx);
            }
        }
        cx.notify();
    }

    /// A Compact clicked while this session had no process: pi has now loaded
    /// the file (the entries reply landed), so the compaction it was owed can
    /// run. Called on the same reply that delivers a resumed send's prompt.
    pub(super) fn deliver_pending_compact(&mut self, cx: &mut Context<Self>) {
        let Some(owed) = self.pending_compact.clone() else {
            return;
        };
        // Only the file it was clicked on. A fork, clone, or switch that
        // landed during the boot asks for its own entries, and
        // compacting whichever session pi happens to be on would compact the
        // wrong conversation.
        if self.current_session_path != Some(owed) {
            return;
        }
        self.pending_compact = None;
        self.compact_now(cx);
    }

    /// Hand what the user staged on this session while it had no process to
    /// the process that just resumed it. Sent right behind `switch_session`,
    /// so pi has it before the first prompt (which waits for the transcript).
    ///
    /// A staged value is dropped from the store only on its success reply
    /// ([`Self::ack_staged`]); a refused one stays staged and raises the usual
    /// command banner. A staged model that the catalog no longer lists is
    /// dropped with a notice instead of being sent to be refused.
    /// Staged choices for a process that is no longer the one on screen.
    fn apply_staged_on_client(&mut self, client: &PiClient, path: &std::path::Path) {
        let Some(staged) = crate::session_staging::get(path) else {
            return;
        };
        if let Some(model) = staged.model.filter(|model| !model.is_unset()) {
            let id = model.model_id.clone().unwrap_or_default();
            let provider = model.provider.clone().unwrap_or_default();
            let known = self.available_models.is_empty()
                || self.available_models.iter().any(|entry| {
                    entry.id == id && (provider.is_empty() || entry.provider == provider)
                });
            if !known {
                crate::session_staging::clear_model(path);
            } else if let Ok((model_id, _)) = client.send(CommandBody::SetModel {
                model_id: id,
                provider,
            }) {
                let level = model.thinking.clone().filter(|level| !level.is_empty());
                self.staged_acks.push(StagedAck {
                    id: model_id,
                    path: path.to_path_buf(),
                    part: StagedPart::Model {
                        clears: level.is_none(),
                    },
                });
                if let Some(level) = level {
                    if let Ok((level_id, _)) =
                        client.send(CommandBody::SetThinkingLevel { level })
                    {
                        self.staged_acks.push(StagedAck {
                            id: level_id,
                            path: path.to_path_buf(),
                            part: StagedPart::Thinking,
                        });
                    }
                }
            }
        }
        if let Some(name) = staged.rename {
            if let Ok((rename_id, _)) = client.send(CommandBody::SetSessionName { name }) {
                self.staged_acks.push(StagedAck {
                    id: rename_id,
                    path: path.to_path_buf(),
                    part: StagedPart::Rename,
                });
            }
        }
    }

    pub(super) fn apply_staged_choices(&mut self) {
        let Some(path) = self.current_session_path.clone() else {
            return;
        };
        let Some(staged) = crate::session_staging::get(&path) else {
            return;
        };
        if let Some(model) = staged.model.filter(|model| !model.is_unset()) {
            let id = model.model_id.clone().unwrap_or_default();
            let provider = model.provider.clone().unwrap_or_default();
            let known = self.available_models.is_empty()
                || self.available_models.iter().any(|entry| {
                    entry.id == id && (provider.is_empty() || entry.provider == provider)
                });
            if !known {
                crate::session_staging::clear_model(&path);
                self.toast_warning(tr!("session.staged_model_gone", model = id));
            } else {
                self.default_model_armed = false;
                let level = model.thinking.clone().filter(|level| !level.is_empty());
                let model_id = self.send_tracked(
                    CommandBody::SetModel {
                        model_id: id,
                        provider,
                    },
                    "set_model",
                );
                if let Some(id) = model_id {
                    self.staged_acks.push(StagedAck {
                        id,
                        path: path.clone(),
                        part: StagedPart::Model {
                            clears: level.is_none(),
                        },
                    });
                }
                if let Some(level) = level {
                    let level_id =
                        self.send_tracked(CommandBody::SetThinkingLevel { level }, "set_thinking_level");
                    if let Some(id) = level_id {
                        self.staged_acks.push(StagedAck {
                            id,
                            path: path.clone(),
                            part: StagedPart::Thinking,
                        });
                    }
                }
            }
        }
        if let Some(name) = staged.rename {
            let rename_id = self.send_tracked(CommandBody::SetSessionName { name }, "set_session_name");
            if let Some(id) = rename_id {
                self.staged_acks.push(StagedAck {
                    id,
                    path,
                    part: StagedPart::Rename,
                });
            }
        }
    }

    /// A command answered successfully. When it carried a staged choice, that
    /// choice is applied for good: returns true for a rename, whose new name
    /// the session list should now read from the file.
    pub(super) fn ack_staged(&mut self, id: &str) -> bool {
        let Some(ix) = self.staged_acks.iter().position(|ack| ack.id == id) else {
            return false;
        };
        let ack = self.staged_acks.remove(ix);
        match ack.part {
            StagedPart::Model { clears: true } | StagedPart::Thinking => {
                crate::session_staging::clear_model(&ack.path)
            }
            StagedPart::Model { clears: false } => {}
            StagedPart::Rename => {
                crate::session_staging::clear_rename(&ack.path);
                return true;
            }
        }
        false
    }

    /// A command was refused. pi told the user why through the command banner,
    /// so the choice is dropped rather than retried on every later resume with
    /// the chip claiming a model that is not running. A refused model also
    /// cancels the thinking level sent behind it, which must not complete a
    /// model pi never took; a refused rename touches nothing else.
    pub(super) fn fail_staged(&mut self, id: &str) {
        let Some((path, part)) = self
            .staged_acks
            .iter()
            .find(|ack| ack.id == id)
            .map(|ack| (ack.path.clone(), ack.part))
        else {
            return;
        };
        if part == StagedPart::Rename {
            self.staged_acks.retain(|ack| ack.id != id);
            crate::session_staging::clear_rename(&path);
        } else {
            self.staged_acks
                .retain(|ack| ack.path != path || ack.part == StagedPart::Rename);
            crate::session_staging::clear_model(&path);
        }
    }
    /// Undo an optimistic prompt whose process never came up: the message
    /// never reached pi, so it leaves the transcript (which held only it), the
    /// text goes back into the composer, and the row stops claiming to be sent.
    pub(super) fn unwind_pending_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_prompt.take() else {
            return;
        };
        self.busy = false;
        self.execution = SessionExecution::default();
        self.prompt_in_flight = None;
        self.transcript.clear();
        self.reset_turns(cx);
        if let Some(id) = self.current_draft_id {
            if let Some(draft) = self.listed_drafts.iter_mut().find(|draft| draft.id == id) {
                draft.promoted = false;
                draft.sent_title = None;
            }
        }
        // The text already carries the folded pastes and `@path` mentions
        // (`submit_as` folds them in before this), so restoring those trays as
        // well would attach everything twice on the next send. Images were NOT
        // folded into the text, so they go back into the tray. Put the failed
        // text in front of whatever was typed since the send instead of
        // clobbering it (same join as `ComposerDraft::prepend_text`).
        let typed_since = self.input.read(cx).text();
        let restored = if typed_since.trim().is_empty() {
            pending.composer.text.clone()
        } else {
            format!("{}\n\n{}", pending.composer.text, typed_since)
        };
        self.input.update(cx, |input, cx| input.set_text(restored, cx));
        let mut images = pending.composer.attachments;
        images.extend(std::mem::take(&mut self.attachments));
        self.attachments = images;
        // A resumed session's transcript held everything said before this
        // message, and was just cleared with it. The file on disk has exactly
        // that — the message never reached pi — so paint it back.
        if let Some(path) = pending.resume_path {
            self.preview_session_transcript(path, cx);
        }
        cx.notify();
    }

    /// Start a new user turn. Last Turn numbers the turn here, before the
    /// user message is appended, and does not wait on a session id or a Git
    /// checkpoint. The checkpoint spawn is skipped when there is nothing to
    /// write it against.
    pub(super) fn begin_turn(&mut self, cx: &mut Context<Self>) -> bool {
        let index = self.transcript.message_count();
        if !self.turns.begin(index) {
            return false;
        }
        self.transcript.set_open_turn_start(Some(index));
        self.push_turn_records(cx);
        let Some(session) = self.session_id.clone() else {
            return true;
        };
        let turn = self.turns.count;
        let cwd = self
            .current_workspace
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        cx.spawn(async move |_this, cx| {
            let _ = cx
                .background_executor()
                .spawn(async move { checkpoint::capture_turn_start(&cwd, &session, turn) })
                .await;
        })
        .detach();
        true
    }

    /// A run settled. Last Turn updates on this call, before the optional
    /// checkpoint capture; a missing repo or a failed capture does not hide
    /// the turn's `edit` / `write` calls.
    pub(super) fn finish_turn(&mut self, cx: &mut Context<Self>) {
        let capture = self.turns.open;
        self.turns.finish();
        self.transcript.set_open_turn_start(None);
        self.push_turn_records(cx);
        // Last Turn already reloaded from the records just pushed. Git
        // sources still need a worktree refresh.
        self.sidepane
            .update(cx, |pane, cx| pane.mark_git_review_stale(cx));
        self.git_panel
            .update(cx, |panel, cx| panel.mark_review_stale(cx));
        let Some(session) = self.session_id.clone() else {
            return;
        };
        if !capture {
            return;
        }
        let turn = self.turns.count;
        let cwd = self
            .current_workspace
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        cx.spawn(async move |_this, cx| {
            let _ = cx
                .background_executor()
                .spawn(async move { checkpoint::capture_turn(&cwd, &session, turn) })
                .await;
        })
        .detach();
    }

    /// Forget the active session's turn clock and clear Last Turn's records.
    pub(super) fn reset_turns(&mut self, cx: &mut Context<Self>) {
        self.turns = crate::turn_review::TurnClock::default();
        self.transcript.set_open_turn_start(None);
        // The find hits belong to the previous session's transcript.
        self.transcript_search = None;
        self.push_turn_records(cx);
    }

    /// Push each turn's `edit` / `write` calls, and the latest turn number,
    /// to the docked Review pane. Records stay off the Git page; it only
    /// receives the turn number so its stored context does not go stale.
    /// Drop the side pane's conversation diff before the session context moves.
    /// `set_turn_context` reloads Last Turn from whatever records are still
    /// stored, so emptying them first keeps the click frame from painting the
    /// session being left.
    fn clear_review_records_for_switch(&mut self, cx: &mut Context<Self>) {
        self.sidepane.update(cx, |pane, cx| {
            pane.set_turn_records(crate::turn_review::TurnRecords::default(), cx);
        });
    }

    fn note_session_switch(&mut self) {
        self.session_generation = self.session_generation.wrapping_add(1);
    }

    /// The full scan waits for the next heartbeat, and only if the reader is
    /// still on this switch.
    fn schedule_turn_records(&mut self) {
        self.pending_turn_records = Some(self.session_generation);
    }

    pub(super) fn push_turn_records(&mut self, cx: &mut Context<Self>) {
        let len = self.transcript.message_count();
        let start = self.turns.ranges(len).last().map(|&(_, start, _)| start);
        self.transcript
            .set_review_card_scope(start, self.current_workspace.as_deref());
        let records = self.turn_records();
        let session = self.session_id.clone();
        let latest = self.turns.latest;
        self.sidepane.update(cx, |pane, cx| {
            pane.set_turn_context(session.clone(), latest, cx);
            pane.set_turn_records(records, cx);
        });
        self.git_panel.update(cx, |panel, cx| {
            panel.set_review_turn_context(session, latest, cx);
        });
    }

    fn turn_records(&self) -> crate::turn_review::TurnRecords {
        let len = self.transcript.message_count();
        let turns = self
            .turns
            .ranges(len)
            .into_iter()
            .map(|(turn, start, end)| (turn, self.transcript.recorded_calls(start, end)))
            .collect();
        crate::turn_review::TurnRecords { turns }
    }

    pub(super) fn rebuild_turn_clock(&mut self) {
        let indices = self.transcript.user_message_indices();
        self.turns.rebuild(&indices);
        self.transcript.set_open_turn_start(self.turns.open_start());
    }

    /// Forget the queued-message mirror and any in-flight wire counters —
    /// the process that owed those replies is gone or replaced.
    pub(super) fn reset_queue(&mut self) {
        self.clear_local_queue();
        self.queue_wire = QueueWire::default();
    }

    /// Forget the local pending-queue mirror without touching wire counters.
    /// The same process may still owe `clear_queue` / enqueue replies.
    pub(super) fn clear_local_queue(&mut self) {
        self.queue = PendingQueue::default();
    }

    /// Move the local pending queue into the composer and drop the mirror.
    ///
    /// Image attachments that rode the original `follow_up`/`steer` are not in
    /// [`PendingQueue`] and are not restored. Does not send RPC or focus.
    pub(super) fn take_queue_to_composer(&mut self, cx: &mut Context<Self>) -> bool {
        if self.queue.is_empty() {
            return false;
        }
        if let Some(queued) = self
            .queue
            .restore_text()
            .filter(|text| !text.trim().is_empty())
        {
            let typed = self.input.read(cx).text();
            let restored = if typed.trim().is_empty() {
                queued
            } else {
                // Something was typed while the queue sat: keep both, the queued
                // text first, because it was written first.
                format!("{queued}\n\n{typed}")
            };
            self.input
                .update(cx, |input, cx| input.set_text(restored, cx));
        }
        self.clear_local_queue();
        true
    }

    /// Ask pi to drop its pending queue. Increments `clear_in_flight` so stale
    /// `queue_update`s cannot resurrect the bar while the RPC is out. If an
    /// enqueue is still unanswered, arm a reclear for when it returns.
    pub(super) fn send_clear_queue(&mut self) {
        if self.send(CommandBody::ClearQueue, "clear_queue") {
            self.queue_wire.note_clear_sent();
        }
    }

    /// Restore queued text into the composer and tell pi to drop the queue.
    pub(super) fn unqueue_to_composer(&mut self, cx: &mut Context<Self>) -> bool {
        if self.take_queue_to_composer(cx) {
            self.queue_wire.cancel_pending();
            self.send_clear_queue();
            true
        } else {
            false
        }
    }

    /// Send deferred follow-ups/steers once a pre-clear barrier has lifted.
    pub(super) fn flush_deferred_enqueues(&mut self, cx: &mut Context<Self>) {
        if !self.is_running() {
            if !self.queue_wire.deferred.is_empty() {
                self.settle_local_queue(cx);
            }
            return;
        }
        for item in self.queue_wire.take_ready_deferred() {
            match self.send_tracked(item.body, item.label) {
                Some(id) => self.queue_wire.note_enqueue_sent(id, item.mode, item.text),
                None => {
                    remove_one_queued(&mut self.queue, item.mode, &item.text);
                    if self.input.read(cx).text().trim().is_empty() {
                        self.input
                            .update(cx, |input, cx| input.set_text(item.text, cx));
                    }
                }
            }
        }
    }

    /// A settled turn has no queued continuation unless a post-X message was
    /// held and never reached pi — restore that instead of dropping it.
    pub(super) fn settle_local_queue(&mut self, cx: &mut Context<Self>) {
        if self.queue_wire.drop_deferred() {
            self.take_queue_to_composer(cx);
        } else {
            self.clear_local_queue();
        }
    }

    /// This process moved onto a different session. Restore any unsent post-X
    /// message into the composer, drop the bar, and forget in-flight enqueues
    /// so a late reply cannot reclear or restore into the new session.
    pub(super) fn discard_inflight_queue_on_replace(&mut self, cx: &mut Context<Self>) {
        self.settle_local_queue(cx);
        self.queue_wire.in_flight.clear();
        self.queue_wire.reclear_needed = false;
    }

    /// Fold a parked session's unsent post-X text into the draft that resume
    /// (or a later cold open) restores into the composer.
    /// A background resume failed before the prompt was delivered. The text
    /// goes back to that session's draft, not onto the page now on screen.
    pub(super) fn stash_failed_send(
        &mut self,
        path: Option<&Path>,
        draft_id: Option<u64>,
        mut composer: ComposerDraft,
    ) {
        // The text already carries the folded files and pastes (`submit_as`
        // folds them in before the send). Keeping the original trays too would
        // re-fold them on the next send and duplicate the content. Images were
        // not folded into the text, so they stay.
        composer.files.clear();
        composer.pasted_texts.clear();
        // Merge into whatever the session already holds: the reader may have
        // typed (or stashed) newer work since this send left. Replacing it would
        // lose that work. The failed text goes in front; its images lead the tray.
        if let Some(path) = path {
            let draft = self.drafts.entry(path.to_path_buf()).or_default();
            draft.prepend_text(composer.text);
            let mut images = composer.attachments;
            images.extend(std::mem::take(&mut draft.attachments));
            draft.attachments = images;
            return;
        }
        if let Some(id) = draft_id {
            if let Some(row) = self.listed_drafts.iter_mut().find(|row| row.id == id) {
                row.promoted = false;
                row.sent_title = None;
                let mut draft = row.composer.take().unwrap_or_default();
                draft.prepend_text(composer.text);
                let mut images = composer.attachments;
                images.extend(std::mem::take(&mut draft.attachments));
                draft.attachments = images;
                row.composer = Some(draft);
            }
        }
    }

    pub(super) fn stash_parked_queue_restore(
        &mut self,
        path: Option<&Path>,
        draft_id: Option<u64>,
        text: String,
    ) {
        if let Some(path) = path {
            match self.drafts.entry(path.to_path_buf()) {
                std::collections::hash_map::Entry::Occupied(mut occupied) => {
                    occupied.get_mut().prepend_text(text);
                }
                std::collections::hash_map::Entry::Vacant(vacant) => {
                    vacant.insert(ComposerDraft {
                        text,
                        ..ComposerDraft::default()
                    });
                }
            }
            return;
        }
        if let Some(id) = draft_id {
            if let Some(row) = self.listed_drafts.iter_mut().find(|row| row.id == id) {
                match &mut row.composer {
                    Some(draft) => draft.prepend_text(text),
                    None => {
                        row.composer = Some(ComposerDraft {
                            text,
                            ..ComposerDraft::default()
                        });
                    }
                }
            }
        }
    }

    /// Park the active session's process so it stays warm in the background,
    /// whether it is mid-run or idle. Re-opening it resumes the same process
    /// (no Node spawn), so session switching is near-instant. Running parked
    /// sessions keep draining events. Parked processes are never evicted by
    /// count or age: pi's own `cacheWarming` keeps the provider prompt cache
    /// warm from inside the live process, and it dies only with the session,
    /// the app, or the process itself.
    ///
    /// Place a process that finished booting after the user left.
    pub(super) fn park_detached_client(&mut self, client: PiClient, shell: DetachedSpawn) {
        let resume = matches!(shell.ticket.then, SpawnThen::ResumePrompt);
        let mcp_stamp = shell.ticket.mcp_stamp;
        let sources_stamp = shell.ticket.sources_stamp;
        let path = shell.session_path.clone();
        let mut parked = ParkedSession {
            client,
            transcript: shell.transcript,
            busy: shell.busy,
            execution: shell.execution,
            interaction: ParkedInteraction {
                dialog: None,
                approval: None,
                ask: None,
                ask_tool_id: None,
                ask_questions: Vec::new(),
                ask_replay: None,
            },
            retry_detail: None,
            added: shell.added,
            removed: shell.removed,
            mcp_stamp,
            sources_stamp,
            turns: shell.turns,
            widgets: Vec::new(),
            subagents: crate::subagent_status::SubagentBoard::default(),
            subagent_scrolls: HashMap::new(),
            subagent_list_scroll: ScrollHandle::new(),
            queue: PendingQueue::default(),
            queue_wire: QueueWire::default(),
            draft: shell.draft,
            discard: shell.discard,
            startup_model_pinned: shell.startup_model_pinned,
            startup_model_expected: shell.ticket.requested_model.clone(),
            // No correction is out yet: the check runs on the first
            // `get_state` this process answers, parked or resumed.
            startup_model_fix: None,
            pending: VecDeque::new(),
            resume_prompt: None,
            pending_transcript_entries: None,
        };
        if resume {
            parked.resume_prompt = shell.pending_prompt;
            parked.pending_transcript_entries = parked
                .client
                .send(orbit_rpc::CommandBody::GetEntries { since: None })
                .ok()
                .map(|(id, _)| id);
            if let Some(path) = path.as_ref() {
                self.apply_staged_on_client(&parked.client, path);
            }
            let _ = parked.client.send(CommandBody::GetState);
            if let Some(path) = path {
                self.park(path, parked);
            } else {
                self.pending_parks.push(parked);
            }
            return;
        }
        if let Some(prompt) = shell.pending_prompt {
            match parked.client.send(prompt.body) {
                Ok((id, _)) => {
                    parked.execution.prompt_id = Some(id);
                    parked.execution.start();
                    parked.busy = true;
                    parked.transcript.expect_reply();
                }
                Err(_) => {
                    self.stash_failed_send(path.as_deref(), parked.draft, prompt.composer);
                    return;
                }
            }
        }
        let _ = parked.client.send(CommandBody::GetState);
        self.pending_parks.push(parked);
    }

    /// A send is waiting on a process that has not landed yet.
    fn pending_send_spawn(&self) -> bool {
        self.pending_spawn.as_ref().is_some_and(|ticket| {
            matches!(ticket.then, SpawnThen::Prompt | SpawnThen::ResumePrompt)
        })
    }

    /// Move a not-yet-landed send off the screen. The child keeps booting.
    /// Returns whether a send was detached.
    fn detach_send_spawn(&mut self, startup_model_pinned: bool) -> bool {
        if !self.pending_send_spawn() {
            return false;
        }
        let Some(ticket) = self.pending_spawn.take() else {
            return false;
        };
        let mut transcript = std::mem::replace(&mut self.transcript, Transcript::new());
        transcript.park_presentation();
        let session_path = self
            .current_session_path
            .clone()
            .or_else(|| ticket.session_path.clone());
        self.detached_spawns.push(DetachedSpawn {
            ticket,
            transcript,
            pending_prompt: self.pending_prompt.take(),
            execution: std::mem::take(&mut self.execution),
            busy: std::mem::take(&mut self.busy),
            draft: self.parking_draft.take(),
            discard: std::mem::take(&mut self.parking_discard),
            startup_model_pinned,
            session_path,
            turns: std::mem::take(&mut self.turns),
            added: std::mem::take(&mut self.added),
            removed: std::mem::take(&mut self.removed),
        });
        self.foreground_events.clear();
        self.replacement_in_flight = None;
        true
    }

    /// A process that has not claimed a session file yet (pi still booting, or
    /// a `new_session` reply in flight) joins the pending pool instead:
    /// leaving it active would let the incoming `adopt_client` overwrite — and
    /// kill — a live run on the next switch (issue #46).
    pub(super) fn park_active_session(&mut self) {
        // A compaction this page was owed does not travel: the process it
        // waited for is either given up below or dropped, and the click can
        // be repeated on the way back.
        let owed_compact = self.pending_compact.take();
        // Take the pin before invalidating: that call clears it, and the
        // parked process may still be waiting on `new_session`.
        let startup_model_pinned = std::mem::take(&mut self.startup_model_pinned);
        // The argv-model check rides with the process, not with the page: a
        // child that came up on a fuzzy neighbour of the pick is still put
        // right when the reader comes back to it.
        let startup_model_expected = std::mem::take(&mut self.startup_model_expected);
        // The correction pi has not answered rides with the process too: D17
        // keeps the child alive, so its reply lands on the parked drain.
        let startup_model_fix = std::mem::take(&mut self.startup_model_fix);
        let Some(client) = self.client.take() else {
            // No process yet. A *message* still booting keeps going in the
            // background — the reader is owed that send. A start that owes
            // nothing else (a cold Compact walked away from) is given up
            // instead: parking it would keep a process alive for the rest of
            // the run that nobody asked to keep, and D17 never reaps one.
            if self.pending_prompt.is_none() || !self.detach_send_spawn(startup_model_pinned) {
                self.invalidate_pending_spawn();
                self.foreground_events.clear();
            }
            return;
        };
        // A process admitted for an owed Compact that never ran is given up,
        // not parked: no message and no run justified keeping it, and D17
        // never reaps a parked child. A real pending send or any work in
        // flight keeps the process as usual.
        if owed_compact.is_some()
            && self.pending_prompt.is_none()
            && !self.busy
            && !self.transcript.is_streaming()
            && !self.retrying
            && !self.is_compacting
            && !self.execution.status().is_in_progress()
            && !self.subagents.work_in_flight()
        {
            self.invalidate_pending_spawn();
            self.drop_client();
            return;
        }
        // The live process is what we park. A different spawn still in flight
        // would otherwise be adopted onto the page we are about to show.
        self.invalidate_pending_spawn();
        // The in-flight replacement belongs to this process. Clearing it here
        // lets the next page paint; the reply is applied on the parked drain.
        self.replacement_in_flight = None;
        // The parent turn can already have settled while an async subagent is
        // still running. That must stay "busy" or a later reopen treats the
        // process as idle and drops it (killing the runner).
        let parent_busy = self.busy
            || self.transcript.is_streaming()
            || self.retrying
            || self.is_compacting
            || self.execution.status().is_in_progress();
        if parent_busy && !self.execution.status().is_in_progress() {
            self.execution.start();
        }
        let busy = parent_busy || self.subagents.work_in_flight();
        if let Some(path) = &self.current_session_path {
            self.remember_session_outcome(path.clone(), self.execution.status());
        }
        let execution = std::mem::take(&mut self.execution);
        let interaction = ParkedInteraction {
            dialog: self.dialog.take(),
            approval: self.approval.take(),
            ask: self.ask.take(),
            ask_tool_id: self.ask_tool_id.take(),
            ask_questions: std::mem::take(&mut self.ask_questions),
            ask_replay: self.ask_replay.take(),
        };
        self.dialog_focus_pending = false;
        self.approval_focus_pending = false;
        self.ask_focus_pending = false;
        self.prompt_in_flight = None;
        self.retrying = false;
        self.is_compacting = false;
        let mut transcript = std::mem::replace(&mut self.transcript, Transcript::new());
        transcript.park_presentation();
        let widgets = std::mem::take(&mut self.extension_widgets);
        let subagents = std::mem::take(&mut self.subagents);
        let subagent_scrolls = std::mem::take(&mut self.subagent_scrolls);
        let subagent_list_scroll =
            std::mem::replace(&mut self.subagent_list_scroll, ScrollHandle::new());
        let parked = ParkedSession {
            client,
            transcript,
            busy,
            execution,
            interaction,
            retry_detail: self.retry_detail.take(),
            added: self.added,
            removed: self.removed,
            mcp_stamp: self.mcp_stamp,
            sources_stamp: self.process_sources_stamp,
            widgets,
            subagents,
            subagent_scrolls,
            subagent_list_scroll,
            queue: std::mem::take(&mut self.queue),
            queue_wire: std::mem::take(&mut self.queue_wire),
            turns: std::mem::take(&mut self.turns),
            draft: self.parking_draft.take(),
            discard: std::mem::take(&mut self.parking_discard),
            startup_model_pinned,
            startup_model_expected,
            startup_model_fix,
            // Events the budget has not applied yet belong to this process.
            pending: std::mem::take(&mut self.foreground_events),
            resume_prompt: self
                .pending_prompt
                .take()
                .filter(|pending| pending.resume_path.is_some()),
            pending_transcript_entries: self.pending_transcript_entries.clone(),
        };
        match self.current_session_path.take() {
            Some(path) => {
                self.park(path, parked);
            }
            None => {
                self.pending_parks.push(parked);
            }
        }
        self.clear_subagent_folds();
    }

    /// Keep the next checkpoint ref numbered past any ref already stored.
    /// Last Turn itself comes from the conversation, so this does not write
    /// `turns.latest` and does not refresh the Review pane.
    pub(super) fn recover_latest_turn(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session_id.clone() else {
            return;
        };
        let cwd = self
            .current_workspace
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let lookup_session = session.clone();
            let latest = cx
                .background_executor()
                .spawn(async move { checkpoint::latest_turn(&cwd, &lookup_session) })
                .await;
            let _ = this.update(cx, |app, _cx| {
                if app.session_id.as_deref() != Some(session.as_str()) {
                    return;
                }
                if let Some(latest) = latest {
                    // Continue numbering after the recovered turn so new refs
                    // never clobber the persisted ones.
                    app.turns.note_checkpoint(latest);
                }
            });
        })
        .detach();
    }

    pub(super) fn on_submit(
        &mut self,
        _: &crate::Submit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The session-details rename field shares the `Composer` key context;
        // Enter there commits the name instead of reaching the main composer.
        if self
            .session_name_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            self.rename_session(cx);
            return;
        }
        // Shared Composer fields must never submit the main chat draft.
        self.submit_composer_as(theme::get(cx).ui.composer_send_mode, window, cx);
    }

    /// Tab accepts the highlighted autocomplete entry; with the menu closed
    /// it is a no-op (gpui binds no tab navigation in the Composer context).
    pub(super) fn on_autocomplete_accept(
        &mut self,
        _: &crate::AutocompleteAccept,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only the main composer owns the completion menu — picker filter
        // inputs share the `Composer` key context but must never reach it.
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        // With the menu open, Tab accepts the highlighted entry; with it
        // closed, Tab is the workbench's focus-traversal key and must not be
        // swallowed by this binding.
        if !self.commit_autocomplete_if_open(CompletionIntent::Accept, cx) {
            window.focus_next(cx);
        }
    }

    pub(super) fn on_send_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.input.read(cx).is_composing() {
            return;
        }
        if self.commit_autocomplete_if_open(CompletionIntent::Send, cx) {
            return;
        }
        // The send button is clickable with the model or thinking popup open,
        // and from the first message on those picks are locked until pi is up.
        // Close it here — where there is a window to hand focus back to the
        // composer — so a row clicked afterwards cannot be silently dropped.
        self.close_model_selector(window, cx);
        let text = self.input.read(cx).text();
        self.submit(text, cx);
    }

    pub(super) fn on_abort(
        &mut self,
        _: &crate::AbortRun,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Escape backs out of the topmost surface: the image lightbox, the
        // command palette (when focus somehow sits outside it), the
        // autocomplete menu first, then settings, popovers, then a running
        // agent.
        if self.lightbox.take().is_some() {
            cx.notify();
            return;
        }
        if self.transcript_search.is_some() {
            self.close_search(cx);
            return;
        }
        if self.command_palette.take().is_some() {
            crate::composer::focus_input(&self.input, window, cx);
            cx.notify();
            return;
        }
        if self.workspace_picker.take().is_some() {
            crate::composer::focus_input(&self.input, window, cx);
            cx.notify();
            return;
        }
        // The Worktrees dialog is a modal surface: Escape closes it before
        // anything underneath (menus, the page, a running agent).
        if self.worktree_dialog.is_some() {
            self.cancel_worktree_dialog(cx);
            return;
        }
        // A pending access-guard approval is answered first: escape denies it.
        if self.approval.is_some() {
            self.respond_to_approval(None, window, cx);
            return;
        }
        if self.autocomplete.borrow().open {
            self.autocomplete_dismissed = true;
            cx.notify();
            return;
        }
        if self.add_menu_open {
            self.close_add_menu(window, cx);
            return;
        }
        if self.access_menu_open {
            self.close_access_menu(window, cx);
            return;
        }
        if self.work_in_menu_open {
            self.close_work_in_menu(window, cx);
            return;
        }
        if self.git_open && self.git_panel.read(cx).has_modal() {
            self.git_panel
                .update(cx, |panel, cx| panel.dismiss_modal(cx));
            return;
        }
        // An issue/PR detail or new-form is a page inside the Git page: Escape
        // steps back to its list instead of leaving the whole page (and never
        // reaches the run-abort below).
        if self.git_open && self.git_panel.read(cx).has_transient_view() {
            self.git_panel
                .update(cx, |panel, cx| panel.close_transient_view(cx));
            return;
        }
        if self.git_open {
            self.close_git(cx);
            return;
        }
        if self.worktree_menu.take().is_some() || self.worktree_advanced_open {
            self.worktree_advanced_open = false;
            cx.notify();
            return;
        }
        if self.worktrees_open {
            self.close_worktrees(cx);
            return;
        }
        if self.settings_open {
            // Escape closes an open dropdown first, then leaves settings.
            if self.settings_select.take().is_some() {
                cx.notify();
                return;
            }
            self.settings_open = false;
            cx.notify();
            return;
        }
        if self.model_selector.is_some() {
            self.close_model_selector(window, cx);
            return;
        }
        if self.open_in_menu_open {
            self.open_in_menu_open = false;
            cx.notify();
            return;
        }
        if self.context_popup != ContextPopup::None {
            self.context_popup = ContextPopup::None;
            cx.notify();
            return;
        }
        // The session-details popover can hold keyboard focus (its rename
        // field), so Escape closes it before falling through to aborting a run.
        if self.session_details_open {
            self.session_details_open = false;
            crate::composer::focus_input(&self.input, window, cx);
            cx.notify();
            return;
        }
        // The dock's "+" menu, then the Review pane's source menu, close on
        // Escape before the key falls through to aborting a run.
        if self.dock_add_menu_open {
            self.dock_add_menu_open = false;
            cx.notify();
            return;
        }
        if self.sidepane.read(cx).is_source_menu_open() {
            self.sidepane
                .update(cx, |pane, cx| pane.close_source_menu(cx));
            return;
        }
        // Interactive Esc: restore any queued follow-up/steer into the
        // composer immediately, then abort the run.
        self.request_abort(cx);
        cx.notify();
    }

    /// Ask pi to stop the current run.
    ///
    /// The request is recorded, not just sent: pi answers a cancelled automatic
    /// retry with `auto_retry_end { success: false }`, and only this record tells
    /// that apart from a retry that genuinely ran out (issue #76).
    ///
    /// It is also timestamped, because asking is all this can do and asking is
    /// not cancelling. A pi whose event loop is stuck never reads the line, so
    /// waiting for `agent_settled` can mean waiting forever while Stop looks
    /// like a dead button — [`Self::check_stalled_stop`] turns a stop pi never
    /// answered into an action Orbit takes itself.
    pub(super) fn request_abort(&mut self, cx: &mut Context<Self>) {
        // A turn whose process has not started yet has nothing to abort: cancel
        // the spawn and hand the message back, the same as an abort would.
        if self.prompt_awaits_process() {
            self.cancel_waiting_prompt(cx);
            self.set_status(tr!("runtime.pi_process_stopped"));
            cx.notify();
            return;
        }
        // A second press is the user saying "now" — once it reads as a second
        // press. Stop and Esc share this path and a double-tapped Esc is common,
        // so inside the retry window the first request stands: a healthy pi is
        // busy writing the aborted turn into the session at that point, and
        // killing it there would throw that away.
        if let Some(sent_at) = self.abort_sent_at {
            if sent_at.elapsed() >= ABORT_RETRY_GRACE {
                self.force_stop_run(cx);
            } else {
                // A follow-up queued after the first abort still has to come
                // back; the early return must not swallow it. Do not send
                // `clear_queue` if this press is about to kill the process.
                self.unqueue_to_composer(cx);
            }
            return;
        }
        self.unqueue_to_composer(cx);
        // Only a request with a run behind it may claim pi's cancelled-retry
        // report: an Esc pressed on an idle composer must not swallow the
        // failure of a retry that really does run out later. The request is
        // deliberately not cleared by `AgentStart` — a prompt sent moments
        // before the Esc still starts its run after the abort is written.
        if self.is_running() {
            self.abort_requested = true;
            self.abort_sent_at = Some(Instant::now());
        }
        self.send(CommandBody::Abort, "abort");
    }

    /// Whether a stop has gone out that pi has not answered yet. The composer
    /// reads this to say it is waiting on pi, so a stop being waited on never
    /// reads as a dead button.
    pub(super) fn is_stopping(&self) -> bool {
        self.abort_sent_at.is_some()
    }

    /// Turn a stop pi never answered into a local action.
    ///
    /// Runs on the heartbeat. Every way a run can end clears the timestamp, so a
    /// turn that settles normally never reaches this.
    pub(super) fn check_stalled_stop(&mut self, cx: &mut Context<Self>) {
        let Some(sent_at) = self.abort_sent_at else {
            return;
        };
        if sent_at.elapsed() < ABORT_GRACE {
            return;
        }
        self.abort_sent_at = None;
        if !self.is_running() {
            return;
        }
        self.force_stop_run(cx);
    }

    /// End the run by taking down the process that owns it, then bring a fresh
    /// pi back on the same session.
    ///
    /// This is the difference between asking and cancelling. pi cannot honour an
    /// `abort` it never reads, so the only cancel that always lands is the one
    /// Orbit performs itself — the shape Zed gives a language server: the request
    /// is a courtesy, dropping the process is the cancel.
    ///
    /// The local side closes *first*, exactly as a dying process would close it.
    /// Waiting for the next heartbeat to notice would leave the composer on Stop
    /// over a process that is already going, and a respawn that failed would
    /// never clear it at all.
    pub(super) fn force_stop_run(&mut self, cx: &mut Context<Self>) {
        self.abort_sent_at = None;
        // Same as the first press: a start still in flight is cancelled here.
        if self.prompt_awaits_process() {
            self.cancel_waiting_prompt(cx);
            self.set_status(tr!("runtime.pi_process_stopped"));
            cx.notify();
            return;
        }
        // Nothing pi never acknowledged can still be delivered, so hand the
        // queued text back before the drop resets the queue: a stop must not eat
        // what the user typed while they waited. The first abort already ran
        // this; a second copy is not restored.
        self.take_queue_to_composer(cx);
        self.busy = false;
        self.execution.stop();
        // `abandon_reply` alone leaves a streaming row live; the process this
        // turn belonged to is going, so close the turn the way its exit does.
        self.transcript.apply_event(&Event::ProcessExited);
        self.finish_turn(cx);
        // The deferred MCP apply was waiting for a settle that will never come.
        // The process about to start reads the current configuration itself.
        self.mcp_apply_pending = false;
        self.mcp_apply_forced = false;
        self.drop_client();
        self.toast_warning(tr!("runtime.pi_unresponsive_restart"));
        // A session pi never claimed has nothing to re-attach, and a fresh
        // process would open an empty one: the honest end is to stay stopped.
        if self.current_session_path.is_none() {
            self.transcript.abandon_reply();
        } else {
            // Quietly: the toast above says what happened, and pi's own
            // "process started" line on top of it would be noise.
            self.respawn_into_session(cx);
        }
        cx.notify();
    }

    pub(super) fn on_abort_mouse(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_abort(&crate::AbortRun, window, cx);
    }

    /// Close every main-area surface and dock so the new-task page owns the
    /// window. New Task is reachable while Review, Git, Files, Usage, the
    /// Explorer, the terminal, or Settings is up; without this the fresh task
    /// opens behind a panel that still covers the chat column.
    pub(super) fn close_surfaces_for_new_task(&mut self, cx: &mut Context<Self>) {
        self.pending_session_rename = None;
        self.session_rename_ready = false;
        self.settings_open = false;
        self.provider_editor = None;
        self.provider_key_editor = None;
        if self.git_open {
            self.close_git(cx);
        }
        if self.usage_open {
            self.close_usage(cx);
        }
        if self.file_viewer.read(cx).is_open() {
            self.close_files(cx);
        }
        self.sidepane.update(cx, |pane, cx| pane.close(cx));
        self.model_selector = None;
        self.project_panel.update(cx, |panel, cx| panel.close(cx));
        self.terminal_panel.update(cx, |panel, cx| panel.close(cx));
        self.sync_terminal_active(cx);
    }

    pub(super) fn on_new_session(
        &mut self,
        _: &crate::NewSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A run in flight must not be sacrificed to start a new task. pi's
        // `new_session` replaces the session and calls `abort()` on the live
        // turn (`agent-session-runtime.teardownCurrent`), which surfaces as
        // "This operation was aborted". Park the running session instead — its
        // process keeps going in the background — and start the new task on a
        // fresh pi process. An idle session is cheap to reuse in place, but
        // only while its process is alive: a dead one (see issue #30) gets a
        // fresh process too rather than a command into the void.
        let cwd = self.task_cwd();
        self.start_listed_draft(cwd, window, cx);
    }

    /// Duplicate the open session as-is (`clone`). pi creates the copy and
    /// switches the process onto it; the `clone` response handler reloads the
    /// transcript and re-keys the session.
    pub(super) fn clone_session(&mut self, cx: &mut Context<Self>) {
        if self.active_is_unsent_draft() {
            return;
        }
        // The footer fork has already asked pi to switch. Sending clone on
        // top of that adopts whichever reply lands last.
        if self.fork_in_flight() {
            return;
        }
        // The held `(N)` title belongs to the fork, not to this full copy.
        if matches!(self.fork_pending, Some(ForkPending::Holding { .. })) {
            self.fork_pending = None;
        }
        if self.send(CommandBody::CloneSession, "clone") {
            // pi switches onto the copy the moment it handles this — before
            // Orbit drains the replies. An owed Compact still waiting on the
            // *source's* snapshot would otherwise be delivered onto the copy.
            self.pending_compact = None;
        }
        cx.notify();
    }

    /// Drop a footer fork's cut, switch, or title hold.
    ///
    /// The hold ignores every name report until `set_session_name` answers.
    /// Leaving the session or losing its process has to release that, or the
    /// session now on screen never accepts its own name.
    pub(super) fn cancel_fork_followup(&mut self) {
        if let Some(ForkPending::AwaitingPoint { command_id, .. }) = self.fork_pending.take() {
            self.fork_ignored_entries.push(command_id);
        }
    }

    /// `true` once, when `id` is a fork `get_entries` abandoned before it
    /// answered. The caller drops the reply.
    pub(super) fn take_ignored_fork_entries(&mut self, id: &str) -> bool {
        let Some(index) = self
            .fork_ignored_entries
            .iter()
            .position(|pending| pending == id)
        else {
            return false;
        };
        self.fork_ignored_entries.swap_remove(index);
        true
    }

    /// Fork the open session through assistant message `ix`. A later user
    /// prompt is the cut (`fork` drops that prompt and everything after it).
    /// The last turn has no later prompt, so it is a full `clone`. The new
    /// session is named `(N) {base}` once pi has switched onto it.
    pub(super) fn fork_from_message(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.fork_in_flight() {
            return;
        }
        if self.busy {
            self.toast_warning(tr!("transcript.fork_while_busy"));
            return;
        }
        if !self.transcript.is_assistant_message(ix) {
            return;
        }
        let flags = self.transcript.user_flags();
        let title = self.pending_fork_title();
        if let Some(user_ordinal) = next_user_ordinal(&flags, ix) {
            // The whole file still holds prompts compaction summarized away.
            // `get_entries` plus the leaf is enough to walk the branch the
            // transcript is actually showing.
            let Some(command_id) =
                self.send_tracked(CommandBody::GetEntries { since: None }, "get_entries")
            else {
                return;
            };
            self.fork_pending = Some(ForkPending::AwaitingPoint {
                command_id,
                user_ordinal,
                user_count: flags.iter().filter(|flag| **flag).count(),
                title,
            });
        } else {
            let Some(command_id) = self.send_tracked(CommandBody::CloneSession, "clone") else {
                return;
            };
            self.fork_pending = Some(ForkPending::Switching { command_id, title });
        }
        cx.notify();
    }

    /// A footer fork is waiting on pi. A second click must not start another.
    pub(super) fn fork_in_flight(&self) -> bool {
        matches!(
            self.fork_pending,
            Some(ForkPending::AwaitingPoint { .. } | ForkPending::Switching { .. })
        )
    }

    /// `(N) {base}` from the open session's title and the siblings already
    /// in this workspace. The source title is included so a fork of `(2) …`
    /// still advances even when the sidebar has not listed it yet.
    fn pending_fork_title(&self) -> String {
        let source =
            session_display_title(self.session_name.as_deref(), self.current_title.as_deref());
        let cwd = self.current_workspace.as_ref();
        let listed = self.sessions.iter().filter_map(|session| {
            let same_workspace = match cwd {
                Some(cwd) => &session.cwd == cwd,
                None => true,
            };
            same_workspace.then_some(session.title.as_str())
        });
        fork_session_title(&source, listed)
    }

    /// `true` when `id` is the footer fork's `fork` or tail `clone`.
    pub(super) fn footer_fork_switching(&self, id: &str) -> bool {
        matches!(
            &self.fork_pending,
            Some(ForkPending::Switching { command_id, .. }) if command_id == id
        )
    }

    /// Apply the fork title now that pi is on the new session, and hold it
    /// until `set_session_name` itself answers. An earlier `get_state` can
    /// still report the name copied from the source after that echo.
    pub(super) fn begin_fork_rename(&mut self, cx: &mut Context<Self>) {
        let title = match self.fork_pending.take() {
            Some(ForkPending::Switching { title, .. }) => title,
            other => {
                self.fork_pending = other;
                return;
            }
        };
        self.apply_fork_title(&title, cx);
        let Some(command_id) = self.send_tracked(
            CommandBody::SetSessionName {
                name: title.clone(),
            },
            "set_session_name",
        ) else {
            return;
        };
        self.fork_pending = Some(ForkPending::Holding { command_id, title });
    }

    /// Drop a footer-fork command that failed, matched by the id we sent.
    pub(super) fn abandon_fork_command(&mut self, command: &str, id: &str) {
        let matches = match &self.fork_pending {
            Some(ForkPending::AwaitingPoint { command_id, .. }) => {
                command == "get_entries" && command_id == id
            }
            Some(ForkPending::Switching { command_id, .. }) => {
                matches!(command, "fork" | "clone") && command_id == id
            }
            Some(ForkPending::Holding { command_id, .. }) => {
                command == "set_session_name" && command_id == id
            }
            None => false,
        };
        if matches {
            self.fork_pending = None;
        }
    }

    /// Whether a name report (`session_info_changed`, or the `session_name` a
    /// `get_state` reply carries) may paint the header right now.
    ///
    /// Two things hold it. A footer fork holds its `(N)` title until
    /// `set_session_name` answers, because pi runs that beside the
    /// `get_state` queued first and that report still carries the copied
    /// name. A replacement we sent (`new_session` / `switch_session`) holds
    /// every report until its own reply, and so does a spawn that has not
    /// landed yet: until then, whatever name arrives describes the session
    /// being left — which is how the previous task's title flickered over a
    /// New Task page before settling on `New task`.
    pub(super) fn name_report_held(&self) -> bool {
        self.fork_hold_blocks() || self.replacement_in_flight.is_some() || self.spawn_pending()
    }

    /// The fork rename has not been answered yet. Reports from pi stay
    /// ignored for the whole wait, including one that already matches.
    pub(super) fn fork_hold_blocks(&self) -> bool {
        fork_reported_name_ignored(matches!(
            self.fork_pending,
            Some(ForkPending::Holding { .. })
        ))
    }

    /// `set_session_name` for this fork answered. Keep the title on the
    /// header and the open sidebar row, then let later reports through.
    pub(super) fn complete_fork_rename(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let title = match self.fork_pending.take() {
            Some(ForkPending::Holding { command_id, title }) if command_id == id => title,
            other => {
                self.fork_pending = other;
                return false;
            }
        };
        self.apply_fork_title(&title, cx);
        true
    }

    /// Show `title` on the header and, once the new file is known, on its
    /// sidebar row. The disk scan can still be the name copied from the source.
    fn apply_fork_title(&mut self, title: &str, cx: &mut Context<Self>) {
        self.session_name = Some(title.to_string());
        self.current_title = Some(title.to_string());
        self.seed_session_name_input(cx);
        let Some(path) = self.current_session_path.clone() else {
            return;
        };
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.path == path)
        {
            session.title = title.to_string();
        }
    }

    /// This `get_entries` reply is the one a footer fork is waiting on.
    pub(super) fn fork_entries_pending(&self, id: &str) -> bool {
        matches!(
            &self.fork_pending,
            Some(ForkPending::AwaitingPoint { command_id, .. }) if command_id == id
        )
    }

    /// The cut could not be read. Drop the pending command and say so.
    pub(super) fn reject_fork_point(&mut self, command: &str, id: &str) {
        self.abandon_fork_command(command, id);
        self.toast_error(tr!("transcript.fork_no_point"));
    }

    /// Once `get_state` names the new file, write the held title onto that
    /// sidebar row. The fork reply often omits `sessionFile`, so the row
    /// does not exist yet when the rename is first applied.
    pub(super) fn stamp_held_fork_title(&mut self) {
        let Some(ForkPending::Holding { title, .. }) = &self.fork_pending else {
            return;
        };
        let title = title.clone();
        let Some(path) = self.current_session_path.clone() else {
            return;
        };
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.path == path)
        {
            session.title = title;
        }
    }

    /// `get_entries` came back for a footer fork. Send `fork` at the next
    /// visible user message, or stop when that list does not match the screen.
    pub(super) fn on_fork_entries(
        &mut self,
        id: &str,
        data: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let (user_ordinal, user_count, title) = match self.fork_pending.take() {
            Some(ForkPending::AwaitingPoint {
                command_id,
                user_ordinal,
                user_count,
                title,
            }) if command_id == id => (user_ordinal, user_count, title),
            other => {
                self.fork_pending = other;
                return;
            }
        };
        // A prompt can start while the entry list is in flight. `fork`
        // would abort that run.
        if self.is_running() {
            self.toast_warning(tr!("transcript.fork_while_busy"));
            cx.notify();
            return;
        }
        let Some(ids) = context_user_ids_from_entries(data) else {
            self.toast_error(tr!("transcript.fork_no_point"));
            cx.notify();
            return;
        };
        let Some(entry_id) = fork_entry_id(user_ordinal, user_count, &ids) else {
            self.toast_error(tr!("transcript.fork_no_point"));
            cx.notify();
            return;
        };
        let Some(command_id) = self.send_tracked(CommandBody::Fork { entry_id }, "fork") else {
            return;
        };
        // Same as clone: pi may switch before the source snapshot is drained,
        // and the owed Compact belongs to the session being left.
        self.pending_compact = None;
        self.fork_pending = Some(ForkPending::Switching { command_id, title });
        cx.notify();
    }

    /// Plus on a workspace group: start a fresh session rooted at that cwd.
    pub(super) fn on_new_session_in_workspace(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_listed_draft(cwd, window, cx);
    }

    /// Start a fresh task rooted at `cwd` on its own pi process, parking a
    /// live active session first so a running one keeps going in the
    /// background (a dead one is dropped). Shared by New Task and a
    /// workspace group's "+".
    pub(super) fn begin_new_task(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_new_task_shell(cx);
        let outgoing = self.settle_outgoing(cx);
        self.retire_outgoing(outgoing, cx);
        self.reset_for_new_task(cx);
        self.launch_fresh_draft(cwd, window, cx);
    }

    pub(super) fn task_cwd(&self) -> PathBuf {
        self.current_workspace
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// New Task from a button, shortcut, or workspace "+". An empty draft in
    /// the same workspace is focused instead of stacking a second blank row.
    ///
    /// A click here starts nothing: it lists the row and shows the page. The
    /// pi process is born with the first message (`submit_as`), because a
    /// blank row is dropped when the reader leaves it and a cold pi costs
    /// seconds — spawning on the click pays that for tasks nobody writes.
    pub(super) fn start_listed_draft(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blank_draft_in(&cwd, cx) {
            crate::composer::focus_input(&self.input, window, cx);
            cx.notify();
            return;
        }
        self.begin_new_task(cwd, window, cx);
    }

    /// `true` when the open view is already an empty draft for `cwd`.
    fn blank_draft_in(&self, cwd: &Path, cx: &Context<Self>) -> bool {
        let Some(id) = self.current_draft_id else {
            return false;
        };
        let Some(draft) = self.listed_drafts.iter().find(|draft| draft.id == id) else {
            return false;
        };
        crate::app::drafts::reuse_blank_draft(
            sessions::canonical_workspace_path(&draft.cwd)
                == sessions::canonical_workspace_path(cwd),
            true,
            draft.promoted,
            self.transcript.first_user_message().is_some(),
            self.composer_is_blank(cx),
            draft.model.as_ref().is_some_and(|model| !model.is_unset()),
        )
    }

    fn prepare_new_task_shell(&mut self, cx: &mut Context<Self>) {
        self.cancel_fork_followup();
        self.cancel_custom_surfaces(cx);
        self.close_surfaces_for_new_task(cx);
    }

    /// Drop the view-level session state a brand-new task must not inherit.
    /// The composer was already taken by [`Self::settle_outgoing`].
    fn reset_for_new_task(&mut self, cx: &mut Context<Self>) {
        self.execution = SessionExecution::default();
        self.busy = false;
        self.transcript.clear();
        self.reset_session_identity(cx);
        self.current_session_path = None;
        self.current_draft_id = None;
        self.added = 0;
        self.removed = 0;
        self.reset_turns(cx);
        self.reset_queue();
        self.workflow_pending = None;
        self.workflow_mode = WorkflowMode::default();
        // This view's process, when it arrives, is born from argv. A default
        // push armed for the session just left must not follow it.
        self.default_model_armed = false;
        self.startup_model_pinned = false;
        // Nor may a check of the process that just left: it would hold the
        // new page's chips on a model nothing here asked for.
        self.startup_model_expected = None;
        self.startup_model_fix = None;
        // A compaction the old page was owed is not this page's.
        self.pending_compact = None;
        self.model_selector = None;
        self.paint_unsent_model();
    }

    /// Forget who the open task was: pi's title, an explicit rename, the
    /// session id, and the usage reported for it. The transcript is the
    /// caller's business — a parked view keeps its own copy, and a `new_session`
    /// on a live process has to hold notices for the session pi is about to
    /// start (see [`Transcript::begin_new_session`]).
    fn reset_session_identity(&mut self, cx: &mut Context<Self>) {
        self.current_title = None;
        self.replacement_in_flight = None;
        self.pending_switch = None;
        self.reset_session_name(cx);
        self.session_id = None;
        self.context = None;
        self.session_usage = None;
    }

    /// Insert a blank sidebar draft and show it. Nothing is spawned and no
    /// command is sent: the first message starts the process (see
    /// [`Self::queue_prompt_for_new_process`]).
    fn launch_fresh_draft(&mut self, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = sessions::canonical_workspace_path(&cwd);
        self.add_workspace(cwd.clone(), cx);
        self.set_current_workspace(cwd.clone(), cx);
        self.reveal_workspace_group(&cwd);
        let id = self.alloc_draft_id();
        self.listed_drafts.push(ListedDraft {
            id,
            path: crate::app::drafts::draft_placeholder(id),
            bound: false,
            cwd,
            created: SystemTime::now(),
            composer: None,
            promoted: false,
            sent_title: None,
            model: None,
        });
        self.current_draft_id = Some(id);
        self.current_session_path = None;
        self.paint_unsent_model();
        self.apply_composer(None, cx);
        crate::composer::focus_input(&self.input, window, cx);
        cx.notify();
    }

    fn reveal_workspace_group(&mut self, cwd: &Path) {
        let label = sessions::workspace_label(cwd);
        self.collapsed_workspaces.remove(&label);
        self.expanded_workspace_groups.insert(label);
    }

    /// Save the composer and decide what the open task becomes. Does not
    /// touch the pi process — [`Self::retire_outgoing`] does that.
    fn settle_outgoing(&mut self, cx: &mut Context<Self>) -> Outgoing {
        // A brand-new task's message never reached pi, so leaving takes it
        // back and the row stays a draft. A resume of an existing session is
        // different: the transcript holds the whole history, and the process
        // is already up waiting on `switch_session` / `get_messages`. Wiping
        // it here parks an empty transcript, and the restore preview lands
        // after the page has moved on.
        let keep_resume = self.runtime_is_live()
            && self
                .pending_prompt
                .as_ref()
                .is_some_and(|pending| pending.resume_path.is_some());
        // A send whose process is still booting is kept too: leaving the page
        // detaches that spawn instead of cancelling it.
        let keep_send = keep_resume || (self.pending_prompt.is_some() && self.pending_send_spawn());
        if self.pending_prompt.is_some() && !keep_send {
            self.invalidate_pending_spawn();
            self.unwind_pending_prompt(cx);
        }
        // A birth push armed for this view must not follow the next one.
        // The pin stays until the process is parked or dropped: a parked
        // `new_session` still has to suppress the default when it answers.
        self.default_model_armed = false;
        let composer = self.take_composer(cx);
        let has_user = self.transcript.first_user_message().is_some();
        if let Some(id) = self.current_draft_id.take() {
            let bound_path = self
                .listed_drafts
                .iter()
                .find(|draft| draft.id == id)
                .and_then(|draft| {
                    draft
                        .bound
                        .then(|| draft.path.clone())
                        .filter(|path| !is_draft_placeholder(path))
                });
            let has_model = self
                .listed_drafts
                .iter()
                .find(|draft| draft.id == id)
                .is_some_and(|draft| draft.model.as_ref().is_some_and(|model| !model.is_unset()));
            let fate =
                crate::app::drafts::settle_listed_draft(has_user, composer.is_none(), has_model);
            match fate {
                crate::app::drafts::DraftFate::Discard => {
                    if crate::app::drafts::trace_enabled() {
                        eprintln!("orbit: draft {id} discarded while leaving it");
                    }
                    self.listed_drafts.retain(|draft| draft.id != id);
                    self.scrub_draft_history(id);
                    Outgoing::Discarded {
                        id,
                        path: bound_path,
                    }
                }
                crate::app::drafts::DraftFate::Keep => {
                    if let Some(draft) = self.listed_drafts.iter_mut().find(|draft| draft.id == id)
                    {
                        draft.composer = composer;
                    }
                    Outgoing::Kept {
                        id,
                        path: bound_path.clone(),
                    }
                }
                crate::app::drafts::DraftFate::Promote => {
                    let sent = self
                        .transcript
                        .first_user_message()
                        .map(|text| sessions::cap_chars(&text, 80))
                        .filter(|text| !text.trim().is_empty());
                    if let Some(draft) = self.listed_drafts.iter_mut().find(|draft| draft.id == id)
                    {
                        draft.promoted = true;
                        draft.sent_title = sent;
                        draft.composer = None;
                    }
                    if let Some(path) = &bound_path {
                        if let Some(composer) = composer {
                            self.drafts.insert(path.clone(), composer);
                        }
                    } else if let Some(draft) =
                        self.listed_drafts.iter_mut().find(|draft| draft.id == id)
                    {
                        draft.composer = composer;
                    }
                    Outgoing::Promoted {
                        id,
                        path: bound_path,
                    }
                }
            }
        } else {
            let path = self.current_session_path.clone();
            let on_disk = path
                .as_ref()
                .is_some_and(|path| self.sessions.iter().any(|session| &session.path == path));
            if !has_user && composer.is_some() && !on_disk {
                let id = self.alloc_draft_id();
                let (draft_path, bound) = match &path {
                    Some(path) => (path.clone(), true),
                    None => (crate::app::drafts::draft_placeholder(id), false),
                };
                let cwd = self.task_cwd();
                self.listed_drafts.push(ListedDraft {
                    id,
                    path: draft_path,
                    bound,
                    cwd,
                    created: SystemTime::now(),
                    composer,
                    promoted: false,
                    sent_title: None,
                    model: None,
                });
                return Outgoing::Kept { id, path };
            }
            if let Some(path) = path {
                match composer {
                    Some(composer) => {
                        self.drafts.insert(path.clone(), composer);
                    }
                    None => {
                        self.drafts.remove(&path);
                    }
                }
                Outgoing::Session
            } else {
                Outgoing::Session
            }
        }
    }

    /// Park, or drop, the process that [`Self::settle_outgoing`] just classified.
    fn retire_outgoing(&mut self, outgoing: Outgoing, cx: &mut Context<Self>) {
        let live = self.runtime_is_live();
        match outgoing {
            Outgoing::Discarded { id, path } => {
                self.scrub_draft_history(id);
                if let Some(path) = path {
                    self.cancel_open_dialog(cx);
                    self.drop_client();
                    self.lives.remove(&path);
                    self.delete_header_only_file(&path);
                    self.current_session_path = None;
                } else if live {
                    self.parking_draft = Some(id);
                    self.parking_discard = true;
                    self.park_active_session();
                } else {
                    self.cancel_open_dialog(cx);
                    self.drop_client();
                }
            }
            Outgoing::Kept { id, path } | Outgoing::Promoted { id, path }
                if live || self.pending_send_spawn() =>
            {
                // `new_session`'s reply clears `current_session_path` before
                // `get_state` adopts the file. The draft may already know the
                // path; park under that, not under pending.
                if self.current_session_path.is_none() {
                    if let Some(path) = path {
                        self.current_session_path = Some(path);
                    }
                }
                self.parking_draft = Some(id);
                self.parking_discard = false;
                self.park_active_session();
            }
            Outgoing::Session if live || self.pending_send_spawn() => {
                self.park_active_session();
            }
            _ => {
                self.cancel_open_dialog(cx);
                self.drop_client();
            }
        }
    }

    pub(super) fn draft_file_is_bound(&self) -> bool {
        self.current_draft_id.is_some_and(|id| {
            self.listed_drafts
                .iter()
                .any(|draft| draft.id == id && draft.bound && !is_draft_placeholder(&draft.path))
        })
    }

    pub(super) fn bind_draft_path(&mut self, id: u64, file: &Path) {
        if is_draft_placeholder(file) {
            return;
        }
        if let Some(draft) = self.listed_drafts.iter_mut().find(|draft| draft.id == id) {
            if !draft.bound {
                draft.path = file.to_path_buf();
                draft.bound = true;
            }
        }
    }

    /// A pending park learned its session file. Discarded drafts die here;
    /// kept ones take the real path and join `lives`.
    pub(super) fn admit_rekeyed_park(&mut self, path: PathBuf, parked: ParkedSession) {
        if parked.discard {
            if let Some(id) = parked.draft {
                if crate::app::drafts::trace_enabled() {
                    eprintln!("orbit: draft {id} discarded when its parked process was re-keyed");
                }
                self.listed_drafts.retain(|draft| draft.id != id);
                self.scrub_draft_history(id);
            }
            drop(parked);
            self.delete_header_only_file(&path);
            return;
        }
        if let Some(id) = parked.draft {
            self.bind_draft_path(id, &path);
        }
        self.park(path, parked);
        self.release_promoted_drafts_on_disk();
    }

    /// A promoted draft only holds the sidebar until the disk scan has the
    /// same file. After that the disk row is the session; leaving the draft
    /// in memory would paint it again once the file is deleted or archived.
    pub(super) fn release_promoted_drafts_on_disk(&mut self) {
        let mut index = 0;
        while index < self.listed_drafts.len() {
            let draft = &self.listed_drafts[index];
            let on_disk = draft.promoted
                && draft.bound
                && self
                    .sessions
                    .iter()
                    .any(|session| session.path == draft.path);
            if !on_disk {
                index += 1;
                continue;
            }
            let draft = self.listed_drafts.remove(index);
            if self.current_draft_id == Some(draft.id) {
                if self.current_session_path.is_none() {
                    self.current_session_path = Some(draft.path.clone());
                }
                self.current_draft_id = None;
            }
            if let Some(composer) = draft.composer {
                self.drafts.entry(draft.path).or_insert(composer);
            }
        }
    }

    pub(super) fn delete_header_only_file(&self, path: &Path) {
        if sessions::is_header_only_session(path) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn scrub_draft_history(&mut self, id: u64) {
        if self.session_history.is_empty() {
            return;
        }
        let old = self.history_index;
        let mut removed_through_old = 0usize;
        let kept = std::mem::take(&mut self.session_history);
        let mut next = Vec::with_capacity(kept.len());
        for (index, session) in kept.into_iter().enumerate() {
            if session.draft == Some(id) {
                if index <= old {
                    removed_through_old += 1;
                }
                continue;
            }
            next.push(session);
        }
        self.session_history = next;
        if self.session_history.is_empty() {
            self.history_index = 0;
        } else {
            self.history_index = old
                .saturating_sub(removed_through_old)
                .min(self.session_history.len() - 1);
        }
    }

    /// Open a sidebar draft. A warm process resumes; a reaped one is spawned
    /// again and bound to the same draft id, without `switch_session` on a
    /// file that may not exist.
    fn open_listed_draft(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.current_draft_id == Some(id) {
            return;
        }
        self.model_selector = None;
        let Some(draft) = self.listed_drafts.iter().find(|draft| draft.id == id) else {
            return;
        };
        let bound = draft.bound && !is_draft_placeholder(&draft.path);
        let path = draft.path.clone();
        let cwd = draft.cwd.clone();
        let promoted = draft.promoted;
        if !bound {
            if let Some(pos) = self
                .pending_parks
                .iter()
                .position(|parked| parked.draft == Some(id) && !parked.discard)
            {
                let parked = self.pending_parks.remove(pos);
                let outgoing = self.settle_outgoing(cx);
                self.retire_outgoing(outgoing, cx);
                self.resume_pending_draft(id, parked, cx);
                return;
            }
            if let Some(shell) = self.take_detached_spawn_for_draft(id) {
                // The draft's send is still booting in the background. Bring it
                // back onto the page so a second send cannot start and overwrite
                // it, and Stop can cancel it. A fork left in flight on the page
                // being left must not suppress this draft binding its file.
                self.cancel_fork_followup();
                let outgoing = self.settle_outgoing(cx);
                self.retire_outgoing(outgoing, cx);
                self.reattach_detached_draft(id, shell, cx);
                return;
            }
            self.reopen_draft_cold(id, cwd, cx);
            return;
        }
        if let Some(parked) = self.lives.remove(&path) {
            // The process is already warm. Restoring it here skips
            // `switch_to_session`, which would `SwitchSession` a file that
            // may still be header-only.
            let outgoing = self.settle_outgoing(cx);
            self.retire_outgoing(outgoing, cx);
            self.resume_parked_draft(id, Some(path), parked, cx);
            return;
        }
        if promoted {
            let Some(mut info) = self.draft_session_info_for(id) else {
                return;
            };
            info.draft = None;
            self.switch_to_session(info, false, cx);
            return;
        }
        self.reopen_draft_cold(id, cwd, cx);
    }

    fn resume_pending_draft(&mut self, id: u64, parked: ParkedSession, cx: &mut Context<Self>) {
        self.resume_parked_draft(id, None, parked, cx);
    }

    /// Put a parked draft process back on screen. `session_path` is set once
    /// pi has named the file; a pending park still has none.
    fn resume_parked_draft(
        &mut self,
        id: u64,
        session_path: Option<PathBuf>,
        parked: ParkedSession,
        cx: &mut Context<Self>,
    ) {
        let cwd = self
            .listed_drafts
            .iter()
            .find(|draft| draft.id == id)
            .map(|draft| draft.cwd.clone())
            .unwrap_or_else(|| self.task_cwd());
        // Paint while there is still no client: once the parked process is
        // adopted, the chips belong to it and `paint_unsent_model` no-ops.
        let startup_model_pinned = parked.startup_model_pinned;
        let startup_model_expected = parked.startup_model_expected.clone();
        let startup_model_fix = parked.startup_model_fix.clone();
        self.note_session_switch();
        self.clear_review_records_for_switch(cx);
        self.current_draft_id = Some(id);
        self.paint_unsent_model();
        let title = self
            .listed_drafts
            .iter()
            .find(|draft| draft.id == id)
            .and_then(|draft| draft.sent_title.clone());
        self.adopt_client(parked.client);
        self.foreground_events = parked.pending;
        self.pending_prompt = parked.resume_prompt;
        // The in-flight transcript request travels with the resume prompt: a
        // reply landing after this adopt must install the log (and deliver the
        // typed message), not read as a quota snapshot.
        self.pending_transcript_entries = parked.pending_transcript_entries;
        self.transcript = parked.transcript;
        self.transcript.present_deferred();
        self.turns = parked.turns;
        // The adopted transcript decides folding from this clock; a parked
        // run that settled in the background closed it already.
        self.transcript
            .set_open_turn_start(self.turns.open_start());
        self.busy = parked.busy;
        self.execution = parked.execution;
        self.prompt_in_flight = self.execution.prompt_id.clone();
        self.retrying = self.execution.retrying;
        self.is_compacting = self.execution.compacting;
        self.retry_detail = parked.retry_detail;
        self.dialog = parked.interaction.dialog;
        self.approval = parked.interaction.approval;
        self.ask = parked.interaction.ask;
        self.ask_tool_id = parked.interaction.ask_tool_id;
        self.ask_questions = parked.interaction.ask_questions;
        self.ask_replay = parked.interaction.ask_replay;
        self.dialog_focus_pending = self.dialog.is_some();
        self.approval_focus_pending = self.approval.is_some();
        self.approval_highlight = 0;
        self.ask_focus_pending = self.ask.is_some();
        self.added = parked.added;
        self.removed = parked.removed;
        self.extension_widgets = parked.widgets;
        self.subagents = parked.subagents;
        self.subagent_scrolls = parked.subagent_scrolls;
        self.subagent_list_scroll = parked.subagent_list_scroll;
        self.subagent_scroll_placed = self.subagents.scroll_epoch();
        self.subagent_list_rows = self.subagents.rows().len();
        self.clear_subagent_folds();
        self.subagents.drop_inflight();
        self.queue = parked.queue;
        self.queue_wire = parked.queue_wire;
        self.mcp_stamp = parked.mcp_stamp;
        // The catalog this process reports is the one it booted with.
        self.process_sources_stamp = parked.sources_stamp;
        // The park does not carry the previous view's title or ids.
        self.current_title = title;
        self.reset_session_name(cx);
        self.session_id = None;
        self.context = None;
        self.session_usage = None;
        self.current_session_path = session_path;
        // `adopt_client` cleared this. Put back a pin whose `new_session`
        // is still unanswered, so that reply does not push the default.
        self.startup_model_pinned = startup_model_pinned;
        // And the argv-model check, so a child that came up on a fuzzy
        // neighbour of the pick is still put right. A correction still out
        // comes back with it — the parked drain owns its reply, and only an
        // unanswered one may be waited on here.
        self.startup_model_expected = startup_model_expected;
        self.startup_model_fix = startup_model_fix;
        // The parked process is the authority for model, thinking, and the
        // session id. `get_state` does not restore the thinking ladder, which
        // the paint above may have cleared.
        self.send(CommandBody::GetState, "get_state");
        self.refresh_catalogs();
        self.refresh_context_stats();
        self.add_workspace(cwd.clone(), cx);
        self.set_current_workspace(cwd, cx);
        self.schedule_turn_records();
        self.restore_draft_composer(id, cx);
        cx.notify();
    }

    /// Put a draft's still-booting detached send back on screen. Mirrors the
    /// session reattach: the ticket is re-armed as the foreground's so the
    /// landing takes the normal adopt path and a second send cannot overwrite it.
    fn reattach_detached_draft(&mut self, id: u64, shell: DetachedSpawn, cx: &mut Context<Self>) {
        self.note_session_switch();
        self.clear_review_records_for_switch(cx);
        self.current_draft_id = Some(id);
        self.current_session_path = None;
        self.client = None;
        self.runtime = RuntimeStatus::default();
        self.replacement_in_flight = None;
        self.startup_model_reportable = false;
        self.default_model_armed = false;
        self.reset_quota_entries();
        self.extension_widgets.clear();
        self.subagents = crate::subagent_status::SubagentBoard::default();
        self.subagent_scrolls.clear();
        self.subagent_list_scroll = ScrollHandle::new();
        self.subagent_scroll_placed = 0;
        self.subagent_list_rows = 0;
        self.clear_subagent_folds();
        // A stop deadline and a session identity belonged to the page being
        // left; neither may escalate against or label the draft's booting send.
        self.abort_sent_at = None;
        self.abort_requested = false;
        self.pending_session_rename = None;
        self.session_rename_ready = false;
        self.session_id = None;
        self.current_title = self
            .listed_drafts
            .iter()
            .find(|draft| draft.id == id)
            .and_then(|draft| draft.sent_title.clone());
        self.reset_session_name(cx);
        self.context = None;
        self.session_usage = None;
        self.context_is_snapshot = false;
        self.restore_detached_shell(shell);
        self.retrying = self.execution.retrying;
        self.is_compacting = self.execution.compacting;
        self.retry_detail = None;
        let cwd = self.draft_cwd(id);
        self.show_draft_page(&cwd, cx);
        self.restore_draft_composer(id, cx);
        cx.notify();
    }

    fn reopen_draft_cold(&mut self, id: u64, cwd: PathBuf, cx: &mut Context<Self>) {
        let outgoing = self.settle_outgoing(cx);
        self.retire_outgoing(outgoing, cx);
        self.reset_for_new_task(cx);
        self.unbind_draft(id);
        self.current_draft_id = Some(id);
        // Showing a draft does not start pi: the row is the user's unsent
        // work, and the process is born with the message that sends it.
        // The model chosen on this row comes back with it.
        self.paint_unsent_model();
        self.show_draft_page(&cwd, cx);
        self.restore_draft_composer(id, cx);
        cx.notify();
    }

    /// Point the view at a draft's folder without starting a process.
    fn show_draft_page(&mut self, cwd: &Path, cx: &mut Context<Self>) {
        self.add_workspace(cwd.to_path_buf(), cx);
        self.set_current_workspace(cwd.to_path_buf(), cx);
        self.reveal_workspace_group(cwd);
    }

    /// Show the page for a draft that already owns the composer. Spawns
    /// nothing: the process is born with the first send (INTENT D18). Does not
    /// settle the outgoing task — the caller did that.
    fn boot_draft_process(&mut self, cwd: &Path, cx: &mut Context<Self>) {
        self.show_draft_page(cwd, cx);
        self.paint_unsent_model();
    }

    fn unbind_draft(&mut self, id: u64) {
        if let Some(draft) = self.listed_drafts.iter_mut().find(|draft| draft.id == id) {
            if draft.bound && !is_draft_placeholder(&draft.path) {
                let old = draft.path.clone();
                if sessions::is_header_only_session(&old) {
                    let _ = std::fs::remove_file(&old);
                }
            }
            draft.bound = false;
            draft.path = crate::app::drafts::draft_placeholder(id);
        }
    }

    /// Restart pi without losing a listed draft's composer. Settings uses
    /// this when it drops the process and would otherwise resume from disk.
    pub(super) fn resume_after_process_drop(&mut self, cx: &mut Context<Self>) {
        let outgoing = self.settle_outgoing(cx);
        match outgoing {
            Outgoing::Kept { id, .. } => {
                let cwd = self.draft_cwd(id);
                self.drop_client();
                self.reset_for_new_task(cx);
                self.unbind_draft(id);
                self.current_draft_id = Some(id);
                self.boot_draft_process(&cwd, cx);
                self.restore_draft_composer(id, cx);
                cx.notify();
            }
            Outgoing::Discarded { path, .. } => {
                self.drop_client();
                if let Some(path) = path {
                    self.lives.remove(&path);
                    self.delete_header_only_file(&path);
                }
                self.current_session_path = None;
                cx.notify();
            }
            Outgoing::Promoted { id, path: None } => {
                let cwd = self.draft_cwd(id);
                self.drop_client();
                self.reset_for_new_task(cx);
                self.unbind_draft(id);
                self.current_draft_id = Some(id);
                self.boot_draft_process(&cwd, cx);
                self.restore_draft_composer(id, cx);
                cx.notify();
            }
            Outgoing::Promoted {
                id,
                path: Some(path),
            } => self.relaunch_settled_session(Some(id), Some(path), cx),
            Outgoing::Session => {
                let path = self.current_session_path.clone();
                self.relaunch_settled_session(None, path, cx);
            }
        }
    }

    fn draft_cwd(&self, id: u64) -> PathBuf {
        self.listed_drafts
            .iter()
            .find(|draft| draft.id == id)
            .map(|draft| draft.cwd.clone())
            .unwrap_or_else(|| self.task_cwd())
    }

    /// The composer was just saved for `path`. Put it back in the input, drop
    /// the dead process, and open that session again so the second settle
    /// keeps the text instead of seeing an empty box.
    fn relaunch_settled_session(
        &mut self,
        draft_id: Option<u64>,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = path else {
            self.drop_client();
            self.current_session_path = None;
            cx.notify();
            return;
        };
        self.restore_composer_draft(Some(&path), cx);
        self.drop_client();
        let session = self
            .sessions
            .iter()
            .find(|session| session.path == path)
            .cloned()
            .or_else(|| {
                draft_id
                    .and_then(|id| self.draft_session_info_for(id))
                    .map(|mut info| {
                        info.draft = None;
                        info.path = path.clone();
                        info
                    })
            });
        if let Some(session) = session {
            self.switch_to_session(session, false, cx);
        } else {
            self.current_session_path = None;
            cx.notify();
        }
    }

    /// The first user message makes the open draft a real session. Until
    /// then, rename, pin, and clone stay off, and New will not reuse its
    /// process.
    fn mark_current_draft_sent(&mut self) {
        let Some(id) = self.current_draft_id else {
            return;
        };
        let title = self
            .transcript
            .first_user_message()
            .map(|text| sessions::cap_chars(&text, 80))
            .filter(|text| !text.trim().is_empty());
        let Some(draft) = self.listed_drafts.iter_mut().find(|draft| draft.id == id) else {
            return;
        };
        if draft.promoted {
            return;
        }
        draft.promoted = true;
        if draft.sent_title.is_none() {
            draft.sent_title = title;
        }
    }

    fn draft_session_info_for(&self, id: u64) -> Option<SessionInfo> {
        self.listed_drafts
            .iter()
            .find(|draft| draft.id == id)
            .map(|draft| self.session_info_from_draft(draft))
    }

    pub(super) fn session_info_from_draft(&self, draft: &ListedDraft) -> SessionInfo {
        let current = self.current_draft_id == Some(draft.id);
        let live = current
            .then(|| self.transcript.first_user_message())
            .flatten()
            .filter(|text| !text.trim().is_empty());
        let title_source = live.as_deref().or(draft.sent_title.as_deref());
        let title = match title_source {
            Some(text) => sessions::cap_chars(text, 80),
            None => tr!("menu.new_task"),
        };
        let first_message = title_source
            .map(|text| sessions::cap_chars(text, 110))
            .unwrap_or_default();
        SessionInfo {
            path: draft.path.clone(),
            id: format!("draft-{}", draft.id),
            cwd: draft.cwd.clone(),
            title,
            first_message,
            modified: draft.created,
            draft: if draft.promoted && draft.bound {
                None
            } else {
                Some(draft.id)
            },
        }
    }

    /// Remove a draft row, its process, and a header-only file. Missing
    /// files are not an error — the row may never have been written.
    pub(super) fn delete_listed_draft(&mut self, id: u64, cx: &mut Context<Self>) {
        if crate::app::drafts::trace_enabled() {
            eprintln!("orbit: draft {id} deleted by an explicit action");
        }
        let Some(pos) = self.listed_drafts.iter().position(|draft| draft.id == id) else {
            return;
        };
        let draft = self.listed_drafts.remove(pos);
        self.scrub_draft_history(id);
        if draft.bound && !is_draft_placeholder(&draft.path) {
            self.lives.remove(&draft.path);
            self.drafts.remove(&draft.path);
            self.awaiting_review.remove(&draft.path);
            self.session_outcomes.remove(&draft.path);
            self.delete_header_only_file(&draft.path);
        }
        let mut index = 0;
        while index < self.pending_parks.len() {
            if self.pending_parks[index].draft != Some(id) {
                index += 1;
                continue;
            }
            let mut parked = self.pending_parks.remove(index);
            if let Some(path) = Self::take_pending_draft_file(&mut parked, &self.sessions) {
                self.delete_header_only_file(&path);
            }
        }
        if self.current_draft_id == Some(id) {
            self.cancel_custom_surfaces(cx);
            self.cancel_open_dialog(cx);
            if !draft.bound {
                // The reply may already have moved into the app queue. The
                // channel is drained after that queue, so a name still in the
                // channel is the newer one. Scanning does not apply either.
                let queued = super::events::newest_session_file(&self.foreground_events);
                let buffered = self
                    .client
                    .as_mut()
                    .and_then(|client| Self::session_file_in_buffer(client));
                if let Some(path) = buffered.or(queued) {
                    self.delete_header_only_file(&path);
                }
            }
            self.drop_client();
            self.dialog = None;
            self.dialog_focus_pending = false;
            self.approval = None;
            self.approval_focus_pending = false;
            self.ask = None;
            self.ask_tool_id = None;
            self.ask_questions.clear();
            self.ask_replay = None;
            self.ask_focus_pending = false;
            self.prompt_in_flight = None;
            self.abort_sent_at = None;
            self.retrying = false;
            self.is_compacting = false;
            self.retry_detail = None;
            self.extension_widgets.clear();
            self.subagents = crate::subagent_status::SubagentBoard::default();
            self.subagent_scrolls.clear();
            self.subagent_list_scroll = ScrollHandle::new();
            self.clear_subagent_folds();
            self.reset_for_new_task(cx);
            self.apply_composer(None, cx);
        }
        cx.notify();
    }

    /// Open the OS folder picker and start (or restart) the task in the
    /// selected directory. Used from the new-task page and the status bar.
    pub(super) fn on_pick_folder_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browse_for_folder(window, cx);
    }

    /// The native folder dialog — the workspace picker's "Choose folder…" row
    /// and the status-bar chip both land here.
    ///
    /// The panel is opened *asynchronously*: GPUI holds a mutable borrow of this
    /// entity for the duration of the event handler, and the blocking
    /// `rfd::FileDialog::pick_folder` runs a nested main-thread modal loop that
    /// re-enters the app. A task queued on that loop that touches this same
    /// entity then panics with `already borrowed`. The async prompt returns
    /// immediately (a sheet, not a nested `runModal`) and resolves once the
    /// user answers, so the borrow is long gone.
    pub(super) fn browse_for_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let receiver = cx.update(|_window, app| {
                app.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(tr!("session.choose_folder").into()),
                })
            });
            let Ok(receiver) = receiver else {
                return;
            };
            let folder = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(folder) = folder else {
                return;
            };
            let _ = this.update_in(cx, |app, window, cx| {
                app.start_task_in_folder(folder, window, cx);
            });
        })
        .detach();
    }

    /// Switch the live session. With `push`, the visit is recorded in the
    /// top-bar history (forward entries are dropped, like browser history).
    ///
    /// Each session gets its own pi process, so switching never interrupts a
    /// run: the outgoing session is *parked* (its process and live transcript
    /// keep going in the background — events drain every tick), and a parked
    /// target resumes exactly where it left off, idle or not. A session with
    /// no process reloads from disk.
    pub(super) fn switch_to_session(
        &mut self,
        session: SessionInfo,
        push: bool,
        cx: &mut Context<Self>,
    ) {
        // Each session has its own process, so a `switch_session` /
        // `new_session` still in flight belongs to the one being left. The
        // click does not wait for it — and the same goes for the transcript
        // request: its reply would install the session being left.
        self.pending_session_rename = None;
        self.session_rename_ready = false;
        self.pending_transcript_entries = None;
        // Opening a session means viewing the chat: leave whichever full-page
        // surface (GitHub / Usage) was covering the main area. Without this
        // the switch happens out of sight and the page stays up, so clicking
        // a session reads as a no-op.
        if self.git_open {
            self.close_git(cx);
        }
        if self.usage_open {
            self.close_usage(cx);
        }
        // A restart drops the client and opens this same file again. A live
        // process is already showing it; a dead one has to be spawned.
        if self.current_session_path.as_ref() == Some(&session.path) && self.client.is_some() {
            return;
        }
        // A draft click can return without leaving this session: it is already
        // open, no longer listed, or its promoted file cannot be resolved.
        // Bumping the generation first would wipe Review and drop the scan
        // that was supposed to put it back.
        if let Some(id) = session.draft {
            self.open_listed_draft(id, cx);
            return;
        }
        self.note_session_switch();
        self.clear_review_records_for_switch(cx);
        self.model_selector = None;
        self.cancel_fork_followup();
        // Native dialogs and approvals stay pending with their own session.
        self.cancel_custom_surfaces(cx);
        // ── park the outgoing session (running or idle) ──
        // Its unsent composer text/attachments go with it, keyed to the file
        // or to the listed draft. An empty new-task row is dropped here.
        let outgoing = self.settle_outgoing(cx);
        self.retire_outgoing(outgoing, cx);
        self.busy = false;
        self.added = 0;
        self.removed = 0;
        self.transcript = Transcript::new();
        // No client means the clock was not parked with a process. Drop it
        // either way so the outgoing session cannot leak into the next one;
        // a warm resume puts its own clock back below.
        self.turns = crate::turn_review::TurnClock::default();
        // The queue belongs to the session we just left; the target's state
        // re-establishes it from `get_state`/`queue_update`.
        self.reset_queue();
        // Interaction state is per-session too. `park_active_session` hands it
        // to the parked process when there is one; a session with no live
        // process (or a parked one being dropped as stale) has nothing to hand
        // over, and leaving its dialog, approval, questionnaire, or retry
        // bookkeeping in place would show it on the incoming session.
        self.execution = SessionExecution::default();
        self.prompt_in_flight = None;
        // A stop belonged to the session being left; the incoming process has
        // nothing in flight for the deadline to be about.
        self.abort_sent_at = None;
        self.retrying = false;
        self.is_compacting = false;
        self.retry_detail = None;
        self.dialog = None;
        self.dialog_focus_pending = false;
        self.approval = None;
        self.approval_focus_pending = false;
        self.ask = None;
        self.ask_tool_id = None;
        self.ask_questions.clear();
        self.ask_replay = None;
        self.ask_focus_pending = false;

        // ── activate the target ──
        // A notice about the session being left must not follow the reader.
        self.clear_error_from("workspace_missing");
        // A hot process stays up for the life of this Orbit run. An MCP edit
        // after it started does not restart it, idle or not; the next process
        // this app spawns reads the new file. Quitting Orbit is what ends it.
        let taken = self.lives.remove(&session.path);
        if let Some(parked) = taken {
            // Resume a background run. The parked transcript is already up
            // to date (its events drain every tick); anything buffered in
            // the process channel streams in from the next tick on.
            let startup_model_pinned = parked.startup_model_pinned;
            let startup_model_expected = parked.startup_model_expected.clone();
            let startup_model_fix = parked.startup_model_fix.clone();
            self.adopt_client(parked.client);
            self.foreground_events = parked.pending;
            self.pending_prompt = parked.resume_prompt;
            self.pending_transcript_entries = parked.pending_transcript_entries;
            self.startup_model_pinned = startup_model_pinned;
            // The argv-model check comes back with the process, correction
            // included when pi has not answered it yet (the parked drain
            // consumes the answer while the reader is elsewhere).
            self.startup_model_expected = startup_model_expected;
            self.startup_model_fix = startup_model_fix;
            self.transcript = parked.transcript;
            self.transcript.present_deferred();
            self.turns = parked.turns;
            self.transcript
                .set_open_turn_start(self.turns.open_start());
            self.busy = parked.busy;
            self.execution = parked.execution;
            self.prompt_in_flight = self.execution.prompt_id.clone();
            self.retrying = self.execution.retrying;
            self.is_compacting = self.execution.compacting;
            self.retry_detail = parked.retry_detail;
            self.dialog = parked.interaction.dialog;
            self.approval = parked.interaction.approval;
            self.ask = parked.interaction.ask;
            self.ask_tool_id = parked.interaction.ask_tool_id;
            self.ask_questions = parked.interaction.ask_questions;
            self.ask_replay = parked.interaction.ask_replay;
            self.dialog_focus_pending = self.dialog.is_some();
            self.approval_focus_pending = self.approval.is_some();
            self.approval_highlight = 0;
            self.ask_focus_pending = self.ask.is_some();
            // Requests received while parked have no UI entity yet. Reopen
            // the saved request only when there is no existing surface.
            if self.dialog.is_none() && self.approval.is_none() && self.ask.is_none() {
                if let Some(request) = self.execution.pending_request.clone() {
                    self.handle_extension_ui_request(
                        request.id,
                        &request.method,
                        &request.value,
                        cx,
                    );
                }
            }
            self.added = parked.added;
            self.removed = parked.removed;
            self.extension_widgets = parked.widgets;
            self.subagents = parked.subagents;
            self.subagent_scrolls = parked.subagent_scrolls;
            self.subagent_list_scroll = parked.subagent_list_scroll;
            self.subagent_scroll_placed = self.subagents.scroll_epoch();
            self.subagent_list_rows = self.subagents.rows().len();
            self.clear_subagent_folds();
            // Parked sessions cancel extension UI, including the inspect
            // reply that was in flight. The restored board would otherwise
            // wait for a request id that never comes.
            self.subagents.drop_inflight();
            self.dispatch_subagent_inspects();
            // pi re-emits `queue_update` only on a change, so a warm resume
            // restores the pending bar from the drained mirror instead.
            self.queue = parked.queue;
            self.queue_wire = parked.queue_wire;
            // The catalog this process reports is the one it booted with, so
            // the cache it fills keeps that stamp and an edit to pi's model
            // files still reads as stale on the next launch.
            self.process_sources_stamp = parked.sources_stamp;
            self.send(CommandBody::GetState, "get_state");
            self.refresh_catalogs();
            self.refresh_context_stats();
            // A warm process already reported capabilities; a cheap refresh
            // keeps a long-parked session's auth/quota current.
            self.probe_auth();
        } else if let Some(shell) = self.take_detached_spawn_for_path(&session.path) {
            // This session's send is still booting in the background. Bring it
            // back onto the page instead of showing a cold session: the landing
            // takes the normal adopt path, a second send is held (the session is
            // not cold while a send waits), and Stop can cancel the prompt.
            self.extension_widgets.clear();
            self.subagents = crate::subagent_status::SubagentBoard::default();
            self.subagent_scrolls.clear();
            self.subagent_list_scroll = ScrollHandle::new();
            self.subagent_scroll_placed = 0;
            self.subagent_list_rows = 0;
            self.clear_subagent_folds();
            self.client = None;
            self.runtime = RuntimeStatus::default();
            self.replacement_in_flight = None;
            self.startup_model_reportable = false;
            self.default_model_armed = false;
            self.reset_quota_entries();
            self.restore_detached_shell(shell);
            let snapshot = crate::session_snapshot::get(&session.path);
            self.context = snapshot.as_ref().and_then(orbit_rpc::ContextUsage::from_stats);
            self.session_usage = snapshot.as_ref().and_then(orbit_rpc::SessionUsage::from_stats);
            self.context_is_snapshot = self.context.is_some() || self.session_usage.is_some();
            self.cold_summary = None;
        } else {
            // Cold session (its process was torn down): paint the stored
            // transcript from disk in the same frame so the switch never waits
            // on pi boot. `get_messages` supersedes it moments later.
            self.extension_widgets.clear();
            self.subagents = crate::subagent_status::SubagentBoard::default();
            self.subagent_scrolls.clear();
            self.subagent_list_scroll = ScrollHandle::new();
            self.subagent_scroll_placed = 0;
            self.subagent_list_rows = 0;
            self.clear_subagent_folds();
            self.execution = SessionExecution::from_status(
                self.session_outcomes
                    .get(&session.path)
                    .copied()
                    .unwrap_or_default(),
            );
            self.preview_session_transcript(session.path.clone(), cx);
            // Opening a session starts no process: the click shows what is on
            // disk, and the first message sent spawns one that resumes the
            // file (`SpawnThen::ResumePrompt`), exactly like a New Task. Reset
            // what a process adoption used to reset, so the page reads as idle
            // — not as the failure or exit of whatever ran before it.
            self.client = None;
            self.runtime = RuntimeStatus::default();
            self.replacement_in_flight = None;
            self.startup_model_reportable = false;
            self.startup_model_pinned = false;
            self.startup_model_expected = None;
            self.startup_model_fix = None;
            self.default_model_armed = false;
            // The process that was going to compact is gone.
            self.pending_compact = None;
            self.reset_quota_entries();
            // Show the numbers from its last live moment, dimmed, in place of a
            // meter that would read empty with no process to ask.
            let snapshot = crate::session_snapshot::get(&session.path);
            self.context = snapshot.as_ref().and_then(orbit_rpc::ContextUsage::from_stats);
            self.session_usage = snapshot.as_ref().and_then(orbit_rpc::SessionUsage::from_stats);
            self.context_is_snapshot = self.context.is_some() || self.session_usage.is_some();
            self.cold_summary = None;
            self.read_cold_summary(session.path.clone(), cx);
            if !session.cwd.is_dir() {
                // The session's workspace is gone (a removed worktree, a
                // deleted folder). Never run the agent in a fallback directory
                // and never re-point the session silently (§22): the page says
                // why a message cannot be sent, and the send is refused.
                self.set_error_from(
                    "workspace_missing",
                    tr!(
                        "session.workspace_missing",
                        path = session.cwd.display().to_string()
                    ),
                );
            } else {
                self.clear_error_from("workspace_missing");
            }
        }
        self.current_title = Some(session.title.clone());
        self.reset_session_name(cx);
        self.seed_session_name_input(cx);
        // Opening a session keeps its folder in Orbit's own sidebar list.
        self.add_workspace(session.cwd.clone(), cx);
        self.set_current_workspace(session.cwd.clone(), cx);
        // The scan needs the workspace that is now current, so paths normalize
        // against the session on screen. It runs on the next heartbeat, not
        // on this click.
        self.schedule_turn_records();
        self.current_session_path = Some(session.path.clone());
        // Show the model a cold session will resume on: what was staged for it,
        // else the default pi last reported. After the path is current, so the
        // staged lookup reads this session and not the one just left.
        if self.cold_session_path().is_some() {
            self.paint_unsent_model();
        }
        // The incoming session's own draft (if any) lands in the composer —
        // never the previous session's half-written text.
        self.restore_composer_draft(Some(&session.path.clone()), cx);
        if push && session.draft.is_none() && !is_draft_placeholder(&session.path) {
            self.session_history.truncate(self.history_index + 1);
            let new_entry = self
                .session_history
                .last()
                .map(|last| last.path != session.path)
                .unwrap_or(true);
            if new_entry {
                self.session_history.push(session);
            }
            self.history_index = self.session_history.len().saturating_sub(1);
        }
        cx.notify();
    }

    /// Render a session's stored messages straight from disk, off the UI
    /// thread, so reopening a cold session shows content immediately instead
    /// of waiting for pi to boot and answer `switch_session` → `get_messages`.
    /// The authoritative snapshot replaces this when it lands; a preview that
    /// is already superseded (snapshot arrived, or the user switched again) is
    /// dropped.
    /// Read what a cold session last ran on (model, level, context size) off
    /// the UI thread, then repaint the chips and, when no stored snapshot
    /// exists, the context meter.
    fn read_cold_summary(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let summary = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { sessions::cold_summary(&path) }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.current_session_path.as_ref() != Some(&path) || app.client.is_some() {
                    return;
                }
                app.cold_summary = Some((path, summary.clone()));
                app.paint_unsent_model();
                if app.context.is_none() {
                    let tokens = summary.context_tokens;
                    let window = app
                        .available_models
                        .iter()
                        .find(|m| m.id == app.model_id && (app.model_provider.is_empty() || m.provider == app.model_provider))
                        .and_then(|m| m.context_window)
                        .filter(|w| *w > 0);
                    if let (Some(tokens), Some(window)) = (tokens, window) {
                        app.context = Some(orbit_rpc::ContextUsage {
                            tokens: Some(tokens),
                            context_window: window,
                            percent: Some(tokens as f64 * 100.0 / window as f64),
                        });
                        app.context_is_snapshot = true;
                    }
                }
                app.sync_model_selector(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn preview_session_transcript(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let payload = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { sessions::read_messages_payload(&path) }
                })
                .await;
            let Some(payload) = payload else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                let still_active = app.current_session_path.as_ref() == Some(&path);
                if !still_active || !app.transcript.is_empty() {
                    return;
                }
                app.apply_messages_snapshot(&payload, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn on_open_session(&mut self, session: SessionInfo, cx: &mut Context<Self>) {
        if let Some(id) = session
            .draft
            .or_else(|| draft_id_from_placeholder(&session.path))
        {
            self.open_listed_draft(id, cx);
            return;
        }
        self.switch_to_session(session, true, cx);
    }

    pub(super) fn on_history_back(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.history_index > 0 {
            self.history_index -= 1;
            if let Some(session) = self.session_history.get(self.history_index).cloned() {
                self.switch_to_session(session, false, cx);
                return;
            }
        }
        cx.notify();
    }

    pub(super) fn on_history_forward(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.history_index + 1 < self.session_history.len() {
            self.history_index += 1;
            if let Some(session) = self.session_history.get(self.history_index).cloned() {
                self.switch_to_session(session, false, cx);
                return;
            }
        }
        cx.notify();
    }

    /// Open the top-bar session-details popover. The chip that used to own
    /// this toggle is now a row in the overflow menu, so the open is a plain
    /// action; the popover still dismisses on an outside click.
    pub(super) fn open_session_details(&mut self, cx: &mut Context<Self>) {
        self.session_details_open = true;
        // Only one top-bar popover is meaningful at a time.
        self.header_more_open = false;
        self.quota_popup_open = false;
        // Seed the rename field from the live title so the input isn't empty
        // when pi auto-titled via `session_info_changed` and hasn't echoed
        // `sessionName` yet.
        self.seed_session_name_input(cx);
        cx.notify();
    }

    /// Flip the top bar's overflow menu. Mirrors the old info chip's guard so
    /// the click that closes the menu cannot reopen it on mouse-up.
    pub(super) fn on_header_more_click(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const GESTURE: Duration = Duration::from_millis(200);
        if let Some(dismissed) = self.menu_dismissed_at.take() {
            if dismissed.elapsed() < GESTURE {
                return;
            }
        }
        self.header_more_open = !self.header_more_open;
        if self.header_more_open {
            // Only one top-bar popover is meaningful at a time.
            self.quota_popup_open = false;
            self.session_details_open = false;
            self.open_in_menu_open = false;
        }
        cx.notify();
    }

    /// Dismiss the top bar's overflow menu from a click outside it.
    pub(super) fn dismiss_header_more(&mut self, cx: &mut Context<Self>) {
        if self.header_more_open {
            self.menu_dismissed_at = Some(Instant::now());
            self.header_more_open = false;
            cx.notify();
        }
    }

    /// The rename row's **Generate title** control: a magic-wand button
    /// beside the name field that asks the bundled title extension to name
    /// the session from its conversation. It swaps to a spinner and goes
    /// inert while the command is in flight, so the wait reads as work rather
    /// than a dropped click. Hidden when the running pi did not expose the
    /// extension's command, so a stray `/generate-title` can never be sent as
    /// an ordinary user prompt.
    fn generate_title_button(&self, theme: Theme, this: Entity<OrbitApp>) -> Option<AnyElement> {
        if !self.can_generate_title() {
            return None;
        }
        let generating = self.title_generating;
        let mut button =
            icon_button_frame(div().id("sess-generate-title"), &theme, ButtonSize::Large)
                .group(BUTTON_GROUP)
                .border_1()
                .border_color(theme.border)
                .when(generating, |button| button.bg(theme.overlay))
                .when(!generating, |button| {
                    button.raised(theme.surface_elevated, &theme)
                });
        if !generating {
            button = button
                .cursor_pointer()
                .hover(|s| {
                    s.raised(theme.surface_hover, &theme)
                        .border_color(theme.border_strong)
                })
                .active(|s| s.opacity(PRESS_DIM))
                .tooltip({
                    let label = tr!("session.generate_title");
                    move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into()
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    this.update(cx, |app, cx| app.generate_session_title(cx));
                });
        }
        Some(
            button
                .child(if generating {
                    crate::app::spinner(
                        "sess-generate-title-spinner",
                        ButtonSize::Large.icon_size().px(&theme),
                        theme.accent_text,
                        theme,
                    )
                } else {
                    icon(
                        "icons/magic-wand.svg",
                        ButtonSize::Large.icon_size().px(&theme),
                        theme.text_secondary,
                    )
                    .into_any_element()
                })
                .into_any_element(),
        )
    }

    /// Whether the bundled title extension registered its command with pi.
    fn can_generate_title(&self) -> bool {
        self.slash_commands
            .iter()
            .any(|command| command.name == "generate-title")
    }

    /// Ask the bundled title extension to (re)name the open session. The
    /// message is an extension command, so pi runs it without adding a turn
    /// or transcript entry; its `setSessionName` comes back as
    /// `session_info_changed` (handled in `events.rs`).
    pub(super) fn generate_session_title(&mut self, cx: &mut Context<Self>) {
        if self.session_id.is_none() || !self.can_generate_title() {
            return;
        }
        self.title_generating = true;
        if !self.send(
            CommandBody::Prompt {
                message: "/generate-title".into(),
                images: None,
                streaming_behavior: None,
            },
            "generate_title",
        ) {
            self.title_generating = false;
        }
        cx.notify();
    }

    /// Open the Git card (Changes / History / Graph) and load it.
    pub(super) fn open_git(&mut self, cx: &mut Context<Self>) {
        self.git_open = true;
        // One main-area feature at a time.
        self.usage_open = false;
        self.worktrees_open = false;
        self.session_details_open = false;
        // Files is another main-area feature; leave it for the Git card.
        self.close_files(cx);
        // Review owns the right dock and would otherwise show beside the Git
        // page; opening Git replaces it. Opening Review closes Git in turn
        // (see `close_git_for_review`).
        self.sidepane.update(cx, |pane, cx| pane.close(cx));
        self.git_panel.update(cx, |panel, cx| panel.show(cx));
        self.sync_terminal_active(cx);
        cx.notify();
    }

    /// ⌘⇧G: open the Git page, or leave it when it is already open. The
    /// top-bar affordance lives in the overflow menu; this keeps the GitHub
    /// surface one chord away.
    pub(super) fn on_open_git(
        &mut self,
        _: &crate::OpenGit,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_open {
            self.close_git(cx);
        } else {
            self.open_git(cx);
        }
    }

    /// Close the Git page and return to the chat.
    pub(super) fn close_git(&mut self, cx: &mut Context<Self>) {
        self.git_open = false;
        self.git_panel.update(cx, |panel, cx| panel.hide(cx));
        self.sync_terminal_active(cx);
        cx.notify();
    }

    /// Leave the Git page when the Review dock takes the window. The Git page
    /// is a main-area surface and Review owns the right dock, so leaving both
    /// mounted shows them side by side; opening either replaces the other.
    pub(super) fn close_git_for_review(&mut self, cx: &mut Context<Self>) {
        if self.git_open {
            self.git_open = false;
            self.git_panel.update(cx, |panel, cx| panel.hide(cx));
            self.sync_terminal_active(cx);
            cx.notify();
        }
    }

    /// Open Review (⌘⇧R and the palette), replacing the Git page.
    pub(super) fn open_review(&mut self, cx: &mut Context<Self>) {
        self.close_git_for_review(cx);
        self.sidepane.update(cx, |pane, cx| pane.show_review(cx));
    }

    /// Open the Usage card and let it load (or refresh) the session store.
    pub(super) fn open_usage(&mut self, cx: &mut Context<Self>) {
        self.usage_open = true;
        self.git_open = false;
        self.worktrees_open = false;
        self.session_details_open = false;
        // Files is another main-area feature; leave it for the Usage card.
        self.close_files(cx);
        self.usage.update(cx, |page, cx| page.open(cx));
        self.sync_terminal_active(cx);
        cx.notify();
    }

    /// Leave the Usage page.
    pub(super) fn close_usage(&mut self, cx: &mut Context<Self>) {
        self.usage_open = false;
        self.usage.update(cx, |page, cx| page.close(cx));
        self.sync_terminal_active(cx);
        cx.notify();
    }

    /// Sidebar nav row: Usage is a destination, toggled like Settings.
    pub(super) fn on_usage_nav_click(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.usage_open {
            self.close_usage(cx);
        } else {
            self.open_usage(cx);
        }
    }

    /// Open a session the Usage page named, by pi's session id (§29). The id
    /// is resolved against the loaded session list; a session the sidebar has
    /// not picked up yet forces one reload before giving up.
    pub(super) fn open_session_by_id(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        let mut target = self.sessions.iter().find(|s| s.id == id).cloned();
        if target.is_none() {
            self.sessions = sessions::load_sessions();
            self.release_promoted_drafts_on_disk();
            target = self.sessions.iter().find(|s| s.id == id).cloned();
        }
        if let Some(session) = target {
            self.close_usage(cx);
            self.switch_to_session(session, true, cx);
            cx.notify();
        }
    }

    /// Open the session a clicked notification announced, by session-file
    /// path. The banner may outlive its session (deleted, or the list is
    /// stale); a missing target is a no-op rather than an error.
    pub(super) fn activate_session_from_notification(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.activate_window_pending = true;
        let mut target = self.sessions.iter().find(|s| s.path == path).cloned();
        if target.is_none() {
            self.sessions = sessions::load_sessions();
            self.release_promoted_drafts_on_disk();
            target = self.sessions.iter().find(|s| s.path == path).cloned();
        }
        if let Some(session) = target {
            self.switch_to_session(session, true, cx);
        }
        cx.notify();
    }

    /// Forget a previous session's display name so it cannot leak into a
    /// new or switched session before `get_state` arrives.
    pub(super) fn reset_session_name(&mut self, cx: &mut Context<Self>) {
        self.session_name = None;
        self.title_generating = false;
        self.session_name_input
            .update(cx, |input, cx| input.set_text(String::new(), cx));
    }

    /// Fill the rename field from the live title. Used when the popover
    /// opens, and when switching sessions, so the input matches the header
    /// instead of a stale (or empty) `sessionName`.
    pub(super) fn seed_session_name_input(&mut self, cx: &mut Context<Self>) {
        let text = self
            .session_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.current_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        if self.session_name_input.read(cx).text() != text {
            self.session_name_input
                .update(cx, |input, cx| input.set_text(text, cx));
        }
    }

    /// The command palette's Rename Session: open the details popover (the
    /// header's info control owns the rename field) and put the caret in it.
    pub(super) fn begin_session_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_session_rename.is_some() || self.active_is_unsent_draft() {
            return;
        }
        self.quota_popup_open = false;
        self.session_details_open = true;
        self.seed_session_name_input(cx);
        let handle = self.session_name_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// The Update button's success glyph: a green check that scales and fades
    /// in when a rename commits. Reduce motion renders it statically.
    fn rename_check(theme: Theme, cx: &App) -> AnyElement {
        let svg = gpui::svg()
            .path("icons/check.svg")
            .flex_none()
            .size(IconSize::XSmall.px(&theme))
            .text_color(theme.action_fg);
        if theme::reduce_motion(cx) {
            return svg.into_any_element();
        }
        svg.with_animation(
            "sess-rename-check",
            Animation::new(Duration::from_millis(200)).with_easing(|d| 1.0 - (1.0 - d).powi(3)),
            |svg, d| {
                let scale = 0.5 + 0.5 * d;
                svg.opacity(d)
                    .with_transformation(Transformation::scale(gpui::size(scale, scale)))
            },
        )
        .into_any_element()
    }

    /// The top-bar info popover: active session's environment + identifiers.
    pub(super) fn render_session_details_popup(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.session_details_open {
            return None;
        }
        let theme = *theme::get(cx);
        let this = cx.entity();
        let session_id = self.session_id.clone().unwrap_or_default();
        let session_file = self
            .current_session_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let workspace = self
            .current_workspace
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        let model = self.model_label.clone();
        let thinking = self.thinking_label.clone();
        // Set on a successful commit and cleared by its timer; drives the
        // button's brief success check.
        let rename_saved = self.rename_saved_at.is_some();

        // Header names the surface. The session's own title already lives in
        // the rename field below, so repeating it here only crowded the card;
        // the only line worth keeping is the no-session hint.
        let header = div()
            .px(DynamicSpacing::Base12.px(&theme))
            .py(DynamicSpacing::Base08.px(&theme))
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base02.px(&theme))
            .child(
                div()
                    .text_size(TextSize::Small.px(&theme))
                    .font_weight(weight::strong())
                    .text_color(theme.text_primary)
                    .child(tr!("session.session_details")),
            )
            .children(session_id.is_empty().then(|| {
                div()
                    .text_size(TextSize::Small.px(&theme))
                    .text_color(theme.text_muted)
                    .child(tr!("session.no_active"))
            }));

        // pi owns the name; Enter or Update commits it (`set_session_name`).
        let name_block = (!session_id.is_empty()).then(|| {
            div()
                .px(DynamicSpacing::Base12.px(&theme))
                .py(DynamicSpacing::Base08.px(&theme))
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap(input::gap(&theme))
                .child(input_label(tr!("session.name"), &theme).text_color(theme.text_muted))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(DynamicSpacing::Base08.px(&theme))
                        .child(
                            input_field_frame(div(), &theme)
                                .flex_1()
                                .min_w_0()
                                .bg(theme.background)
                                .overflow_hidden()
                                .child(self.session_name_input.clone()),
                        )
                        .children(self.generate_title_button(theme, this.clone()))
                        .child({
                            let mut button =
                                button_frame(div().id("sess-rename"), &theme, ButtonSize::Large)
                                    .border_1()
                                    .cursor_pointer()
                                    .font_weight(weight::strong())
                                    .on_mouse_up(MouseButton::Left, {
                                        let this = this.clone();
                                        move |_, _, cx| {
                                            this.update(cx, |app, cx| app.rename_session(cx));
                                        }
                                    });
                            if rename_saved {
                                // Commit succeeded: the label becomes a check
                                // that pops in, so the button confirms the
                                // rename instead of silently doing nothing.
                                button = button
                                    .raised(theme.success, &theme)
                                    .border_color(theme.success)
                                    .child(Self::rename_check(theme, cx));
                            } else {
                                button = button
                                    .raised(theme.surface_elevated, &theme)
                                    .border_color(theme.border)
                                    .text_color(theme.text_primary)
                                    .hover(|s| s.raised(theme.surface_hover, &theme))
                                    .child(tr!("session.update"));
                            }
                            button
                        }),
                )
        });

        let section_label = |label: &str| {
            div()
                .px(DynamicSpacing::Base12.px(&theme))
                .pt(DynamicSpacing::Base08.px(&theme))
                .pb(DynamicSpacing::Base04.px(&theme))
                .text_size(TextSize::Small.px(&theme))
                .font_weight(weight::strong())
                .text_color(theme.text_muted)
                .child(label.to_string())
        };

        let popup = div()
            .id("session-details-popup")
            .w(px(320.))
            .font_family(theme::ui_font_family())
            .elevation_2(&theme)
            .flex()
            .flex_col()
            .overflow_hidden()
            .occlude()
            // Clicks inside the card (the rename field, Update, copy) must
            // not bubble to the info button that toggles this popover.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out({
                let this = this.clone();
                move |_: &MouseDownEvent, _, cx: &mut App| {
                    this.update(cx, |app, cx| {
                        if app.session_details_open {
                            // Arm the click-through guard so this same click's
                            // mouse-up on the info button cannot reopen the
                            // popover it just dismissed.
                            app.menu_dismissed_at = Some(Instant::now());
                            app.session_details_open = false;
                            cx.notify();
                        }
                    });
                }
            })
            .child(header)
            .children(name_block)
            .child(section_label(&tr!("session.environment")))
            .child(
                div()
                    .id(ElementId::Name("sess-commit-push".into()))
                    .px(DynamicSpacing::Base12.px(&theme))
                    .py(DynamicSpacing::Base08.px(&theme))
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_hover))
                    .on_click({
                        let this = this.clone();
                        move |_, _window, cx| {
                            this.update(cx, |app, cx| {
                                app.open_git(cx);
                            });
                        }
                    })
                    .child(icon(
                        "icons/branch.svg",
                        IconSize::Small.px(&theme),
                        theme.text_secondary,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(TextSize::Small.px(&theme))
                            .text_color(theme.text_primary)
                            .child(tr!("session.commit_or_push")),
                    )
                    .child(icon(
                        "icons/chevron-right.svg",
                        IconSize::XSmall.px(&theme),
                        theme.text_muted,
                    )),
            )
            .child(
                div()
                    .id(ElementId::Name("sess-compare-branch".into()))
                    .px(DynamicSpacing::Base12.px(&theme))
                    .py(DynamicSpacing::Base08.px(&theme))
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_hover))
                    .on_click({
                        let this = this.clone();
                        move |_, window, cx| {
                            this.update(cx, |app, cx| {
                                app.toggle_branch_picker(window, cx);
                            });
                        }
                    })
                    .child(icon(
                        "icons/file-diff.svg",
                        IconSize::Small.px(&theme),
                        theme.text_secondary,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(TextSize::Small.px(&theme))
                            .text_color(theme.text_primary)
                            .child(tr!("session.compare_branch")),
                    )
                    .child(icon(
                        "icons/chevron-right.svg",
                        IconSize::XSmall.px(&theme),
                        theme.text_muted,
                    )),
            )
            .child(
                div()
                    .mt(DynamicSpacing::Base04.px(&theme))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(section_label(&tr!("session.details"))),
            )
            .child(self.session_detail_row(0, &tr!("session.detail_id"), &session_id, theme))
            .child(self.session_detail_row(1, &tr!("session.detail_file"), &session_file, theme))
            .child(self.session_detail_row(2, &tr!("session.detail_workspace"), &workspace, theme))
            .child(self.session_detail_row(3, &tr!("session.detail_model"), &model, theme))
            .child(self.session_detail_row(4, &tr!("session.detail_thinking"), &thinking, theme))
            .child(div().h(px(6.)));

        Some(
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .size(px(0.))
                .child(
                    anchored()
                        .position_mode(AnchoredPositionMode::Local)
                        .anchor(Anchor::TopRight)
                        .offset(point(px(0.), popover::MENU_OFFSET))
                        .snap_to_window_with_margin(popover::WINDOW_MARGIN)
                        .child(deferred(popup)),
                )
                .into_any_element(),
        )
    }

    /// The top-bar quota chip: the rolling 5-hour limit of the provider the
    /// active model is using — provider mark, window label, percentage, and
    /// a context-style ring gauge — falling back to that provider's
    /// most-constrained window or balance, then to the account that will run
    /// out first. It stays provider-independent: everything comes from the
    /// normalized [`QuotaReport`] list, so a new adapter needs no UI change.
    /// `None` (hidden) when pi lacks `quota.*` or nothing has been reported.
    pub(super) fn render_quota_chip(
        &self,
        compact: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        // The chip is the only way into the usage popover, and the popover now
        // carries the MCP status pane too. Render it when either side has
        // something to show, so an MCP-only setup is not left without the
        // control. `None` (hidden) when pi lacks `quota.*` and no MCP server
        // is configured.
        let mcp_chip = self.mcp_chip_parts(*theme::get(cx));
        if self.quota.usage_reports(&self.model_provider).is_empty() && mcp_chip.is_none() {
            return None;
        }
        let theme = *theme::get(cx);

        // A persistent glass chip rather than an invisible hit target: the
        // hairline border and ink wash read as a dedicated meter surface at
        // rest, and the hover/open state lifts it (deeper fill, stronger
        // border) instead of the chip appearing from nothing. It shares the
        // top bar's chip glass, so the meter sits in the same row as the
        // buttons without looking like one.
        let mut chip = press(header_chip(
            div()
                .id("top-quota")
                .group(BUTTON_GROUP)
                .relative()
                .h(px(HEADER_CTRL_H))
                // A Medium button's padding; the left keeps its extra 2px.
                .pl(ButtonSize::Medium.padding_x(&theme) + DynamicSpacing::Base02.px(&theme))
                .pr(ButtonSize::Medium.padding_x(&theme))
                // The quota meter is a header chip: it takes the
                // same button radius as the rest of the top-bar controls.
                .rounded(header_ctrl_radius(&theme))
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base06.px(&theme))
                .cursor_pointer(),
            &theme,
        ))
        .when(self.quota_popup_open, |s| header_lift(s, &theme))
        .on_mouse_up(MouseButton::Left, cx.listener(Self::on_quota_click))
        .children(self.render_quota_popup(cx));

        // Hairline between the account identity and the meter block: the
        // two halves of the chip answer different questions (whose usage /
        // how much is left) and deserve a visible seam.
        let divider = || div().flex_none().w(px(1.)).h(px(13.)).bg(theme.border);

        // The provider mark and name anchor every headline: the meter is
        // only truthful if the account it belongs to is named beside it.
        let provider_head = |report: &QuotaReport| {
            div()
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base06.px(&theme))
                .child(icon_dyn(
                    provider_icon(&report.provider),
                    IconSize::XSmall.px(&theme),
                    provider_mark_color(&report.provider, &theme, theme.text_muted),
                ))
                .child(
                    div()
                        .max_w(px(96.))
                        .truncate()
                        .text_size(TextSize::Small.px(&theme))
                        .font_weight(weight::strong())
                        .text_color(theme.text_secondary)
                        .child(providers::provider_display_name(&report.provider)),
                )
        };

        match self.quota.headline(&self.model_provider) {
            QuotaHeadline::Window { report, window } => {
                chip = chip.child(provider_head(report)).child(divider());
                // Drop the window label when the title bar is tight so the
                // session name still has room to truncate instead of colliding.
                if !compact {
                    chip = chip.child(
                        div()
                            .max_w(px(72.))
                            .truncate()
                            .text_size(TextSize::XSmall.px(&theme))
                            .text_color(theme.text_muted)
                            .child(if is_five_hour_window(window) {
                                "5h".to_string()
                            } else {
                                window.label.clone()
                            }),
                    );
                }
                if let Some(fraction) = window.fraction() {
                    // Tabular figures keep the number from jittering as
                    // usage ticks during a run, and the state tint (green →
                    // amber → red) makes the ring's verdict readable even
                    // without the gauge — the same pairing the composer's
                    // context meter uses.
                    let tint = quota_tint(fraction, theme);
                    chip = chip
                        .child(
                            div()
                                .font(crate::usage::view::num_font())
                                .text_size(TextSize::Small.px(&theme))
                                .font_weight(weight::strong())
                                .text_color(tint)
                                .child(format!("{}%", (fraction * 100.0).round() as i32)),
                        )
                        .child(context_ring(fraction, tint, theme.surface_elevated));
                }
            }
            // A balance-only account (DeepSeek, OpenRouter) has no window to
            // meter; the amount is the whole story.
            QuotaHeadline::Balance { report, balance } => {
                let text = if balance.currency.is_empty() {
                    quota_amount(balance.amount)
                } else {
                    format!("{} {}", quota_amount(balance.amount), balance.currency)
                };
                chip = chip.child(provider_head(report)).child(divider()).child(
                    div()
                        .font(crate::usage::view::num_font())
                        .text_size(TextSize::Small.px(&theme))
                        .font_weight(weight::strong())
                        .text_color(theme.text_primary)
                        .child(text),
                );
            }
            // Nothing metered anywhere (notes, errors): the chip keeps the
            // popover reachable. With MCP servers configured it becomes the
            // MCP status chip — the pane behind it is now the only place
            // their state is visible from the top bar.
            QuotaHeadline::Quiet => match mcp_chip {
                Some((dot, label)) => {
                    chip = chip
                        .child(icon(
                            "icons/tools/mcp.svg",
                            IconSize::Small.px(&theme),
                            theme.text_secondary,
                        ))
                        .child(div().size(px(6.)).rounded_full().bg(dot))
                        .child(
                            div()
                                .text_size(TextSize::Small.px(&theme))
                                .text_color(theme.text_secondary)
                                .child(label),
                        );
                }
                None => {
                    chip = chip
                        .child(icon(
                            "icons/spark.svg",
                            IconSize::Small.px(&theme),
                            theme.text_secondary,
                        ))
                        .child(
                            div()
                                .text_size(TextSize::Small.px(&theme))
                                .text_color(theme.text_secondary)
                                .child(tr!("session.usage")),
                        );
                }
            },
        }

        Some(chip.into_any_element())
    }

    /// The quota popover: every connected provider's windows and balances,
    /// grouped by provider and read from the normalized model. Rendered only
    /// while open; anchored under the chip.
    pub(super) fn render_quota_popup(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.quota_popup_open {
            return None;
        }
        let theme = *theme::get(cx);
        let this = cx.entity();

        let reports = self.quota.usage_reports(&self.model_provider);
        // The user's hide list only shapes the popover; Settings still shows
        // every connected provider. Split once so the header count and the
        // "Hidden" group agree, and so a hidden provider is one click back.
        let hidden = &self.hidden_quota_providers;
        let (visible, hidden_reports): (Vec<&QuotaReport>, Vec<&QuotaReport>) = reports
            .into_iter()
            .partition(|report| !hidden.contains(&report.provider));
        let count = visible.len();
        // One glyph that turns in place instead of swapping to a loader, so
        // the click never changes the control's shape. Active, it wears the
        // accent; idle, the shared hover group lifts its ink. Reduce Motion
        // keeps the spin off, but the accent still marks the active state.
        let refresh_icon = refresh_glyph(
            "quota-refresh-spin",
            ButtonSize::Medium.icon_size().px(&theme),
            self.quota_refreshing,
            theme.text_secondary,
            theme,
        );
        let refresh_button =
            icon_button_frame(div().id("quota-refresh"), &theme, ButtonSize::Medium)
                .group(BUTTON_GROUP)
                .cursor_pointer()
                .hover(|style| style.bg(theme.surface_hover))
                .active(|style| style.bg(theme.surface_active))
                .tooltip({
                    let label = tr!("common.refresh");
                    move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into()
                })
                .on_mouse_up(MouseButton::Left, cx.listener(Self::on_quota_refresh))
                .child(refresh_icon);

        // Two panes in one popover: the original provider quotas and the MCP
        // server list. A segmented control keeps the switch in the header
        // without adding a row (the body cap math below depends on this
        // header's height).
        let tab = self.quota_popup_tab;
        let mut tabs = div()
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base02.px(&theme));
        for (index, candidate) in QuotaPopupTab::ALL.into_iter().enumerate() {
            let selected = tab == candidate;
            tabs = tabs.child(
                segmented_segment(
                    div()
                        .id(ElementId::Name(
                            format!("quota-tab-{}", candidate.as_str()).into(),
                        ))
                        .debug_selector({
                            let tab = candidate.as_str().to_string();
                            move || format!("quota-tab-chip-{tab}")
                        }),
                    &theme,
                    ButtonSize::Default,
                    SegmentPosition::at(index, QuotaPopupTab::ALL.len()),
                )
                .font_weight(weight::strong())
                .cursor_pointer()
                .border_color(theme.border)
                .when(selected, |chip| {
                    chip.raised_flat(theme.surface_active)
                        .text_color(theme.text_primary)
                })
                .when(!selected, |chip| {
                    chip.raised_flat(theme.surface_elevated)
                        .text_color(theme.text_secondary)
                        .hover(|style| style.raised_flat(theme.surface_hover))
                })
                .on_mouse_up(MouseButton::Left, {
                    let this = this.clone();
                    move |_, _, cx| {
                        this.update(cx, |app, cx| app.mcp_popup_tab(candidate, cx));
                    }
                })
                .child(tr!(candidate.label_key())),
            );
        }

        let header = div()
            .flex_none()
            .px(DynamicSpacing::Base12.px(&theme))
            .py(px(10.))
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base08.px(&theme))
            .child(tabs)
            .child(div().flex_1())
            .child(match tab {
                QuotaPopupTab::Providers => div()
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .child(
                        div()
                            .text_size(TextSize::Small.px(&theme))
                            .text_color(theme.text_secondary)
                            .child(tr!("session.provider_count", count = count)),
                    )
                    .child(refresh_button)
                    .into_any_element(),
                QuotaPopupTab::Mcp => self.mcp_popup_summary(theme, this.clone(), cx),
            });

        // One card per provider, 8 px apart: the boundary between accounts
        // is what tells a glance which numbers belong together. The list is
        // the scroll region, content-sized up to the space the popover cap
        // leaves under the header. It must not lean on `flex_1`: inside the
        // deferred, anchored popover the available height is zero, where a
        // flexible child collapses and the cards get clipped instead (the
        // same reason the model picker's list carries its own `max_h`).
        // Ordinary children keep it independent of measured-layout sizing.
        let header_h = ButtonSize::Medium.height(&theme) + px(21.);
        let body_max_h = px(QUOTA_POPOVER_MAX_H) - header_h;
        let body: AnyElement = match tab {
            QuotaPopupTab::Providers => {
                let mut cards = div()
                    .id("quota-popup-body")
                    .debug_selector(|| "quota-popup-body".to_string())
                    .w_full()
                    .max_h(body_max_h)
                    .overflow_y_scroll()
                    .p(DynamicSpacing::Base08.px(&theme))
                    .flex()
                    .flex_col()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .children(visible.iter().map(|report| {
                        quota_provider_card(
                            self,
                            report,
                            theme,
                            false,
                            Some(self.quota_visibility_button(&report.provider, false, cx)),
                        )
                    }));
                if !hidden_reports.is_empty() {
                    cards = cards.child(self.quota_hidden_section(&hidden_reports, theme, cx));
                }
                if visible.is_empty() && hidden_reports.is_empty() {
                    cards = cards.child(self.quota_popup_empty(theme, this.clone()));
                }
                cards.into_any_element()
            }
            QuotaPopupTab::Mcp => self.mcp_popup_panel(theme, body_max_h, this.clone(), cx),
        };

        let popup = div()
            .debug_selector(|| "quota-popup".to_string())
            .w(px(QUOTA_POPOVER_W))
            .max_h(px(QUOTA_POPOVER_MAX_H))
            .font_family(theme::ui_font_family())
            .elevation_2(&theme)
            .flex()
            .flex_col()
            .overflow_hidden()
            .occlude()
            // Clicks inside the card (the refresh button) must not bubble to
            // the chip that toggles this popover.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out({
                let this = this.clone();
                move |_: &MouseDownEvent, _, cx: &mut App| {
                    this.update(cx, |app, cx| {
                        if app.quota_popup_open {
                            // Arm the click-through guard so this same
                            // click's mouse-up on the chip cannot
                            // immediately re-open the popover.
                            app.menu_dismissed_at = Some(Instant::now());
                            app.quota_popup_open = false;
                            cx.notify();
                        }
                    });
                }
            })
            .child(header)
            .child(body);

        Some(
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .size(px(0.))
                .child(
                    anchored()
                        .position_mode(AnchoredPositionMode::Local)
                        .anchor(Anchor::TopRight)
                        .offset(point(px(0.), popover::MENU_OFFSET))
                        .snap_to_window_with_margin(popover::WINDOW_MARGIN)
                        .child(deferred(popup)),
                )
                .into_any_element(),
        )
    }

    /// The eye toggle on a provider card in the top-bar quota popover: hides
    /// the provider from the list, or restores one from the "Hidden" group.
    /// A Compact glyph so it sits inside a card header without inflating the
    /// row. The element id varies with the state so the visible and hidden
    /// forms never collide.
    fn quota_visibility_button(
        &self,
        provider: &str,
        hidden: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = *theme::get(cx);
        let (path, label) = if hidden {
            ("icons/eye.svg", tr!("session.show_provider"))
        } else {
            ("icons/eye-off.svg", tr!("session.hide_provider"))
        };
        let id = SharedString::from(format!(
            "quota-{}-{provider}",
            if hidden { "show" } else { "hide" }
        ));
        let provider = provider.to_string();
        icon_button_frame(div().id(id), &theme, ButtonSize::Compact)
            .cursor_pointer()
            .hover(|style| style.bg(theme.surface_hover))
            .active(|style| style.opacity(PRESS_DIM))
            .tooltip({
                let label = label.clone();
                move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into()
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(
                    move |this: &mut Self,
                          _: &MouseUpEvent,
                          _: &mut Window,
                          cx: &mut Context<Self>| {
                        this.hidden_quota_providers.toggle(&provider);
                        this.hidden_quota_providers.persist();
                        cx.notify();
                    },
                ),
            )
            .child(icon(
                path,
                ButtonSize::Compact.icon_size().px(&theme),
                theme.text_muted,
            ))
            .into_any_element()
    }

    /// The Providers pane with nothing to show (no quota reports yet, or a
    /// pi without `quota.*`). Points at the other pane rather than sitting
    /// empty — the chip that opened it is the MCP status chip in that case.
    fn quota_popup_empty(&self, theme: Theme, this: Entity<OrbitApp>) -> AnyElement {
        div()
            .w_full()
            .py(DynamicSpacing::Base16.px(&theme))
            .flex()
            .flex_col()
            .items_center()
            .gap(DynamicSpacing::Base06.px(&theme))
            .child(icon(
                "icons/spark.svg",
                IconSize::Medium.px(&theme),
                theme.text_muted,
            ))
            .child(
                div()
                    .text_size(TextSize::Small.px(&theme))
                    .font_weight(weight::strong())
                    .text_color(theme.text_primary)
                    .child(tr!("session.no_provider_usage")),
            )
            .child(
                button_frame(div().id("quota-empty-mcp"), &theme, ButtonSize::Compact)
                    .debug_selector(|| "quota-empty-mcp".to_string())
                    .cursor_pointer()
                    .font_weight(weight::strong())
                    .raised(theme.action, &theme)
                    .text_color(theme.action_fg)
                    .hover(|style| style.raised(theme.action_hover, &theme))
                    .active(|style| style.raised(theme.action_pressed, &theme))
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        this.update(cx, |app, cx| {
                            app.mcp_popup_tab(QuotaPopupTab::Mcp, cx);
                        });
                    })
                    .child(tr!("session.show_mcp_servers")),
            )
            .into_any_element()
    }

    /// The folded "Hidden" group at the foot of the top-bar quota popover.
    /// Lists the providers the user removed from the list, each with a restore
    /// button, so hiding is a one-click round trip rather than a config hunt.
    /// A header row carries the count and folds the group.
    fn quota_hidden_section(
        &self,
        reports: &[&QuotaReport],
        theme: Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self.quota_hidden_open;
        let chevron = if open {
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-right.svg"
        };
        let mut group = div()
            .debug_selector(|| "quota-hidden".to_string())
            .w_full()
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base08.px(&theme))
            .child(
                div()
                    .id("quota-hidden-toggle")
                    .debug_selector(|| "quota-hidden-toggle".to_string())
                    .w_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base06.px(&theme))
                    .px(DynamicSpacing::Base04.px(&theme))
                    .py(px(2.))
                    .rounded(Radius::Medium.px(&theme))
                    .hover(|style| style.bg(theme.surface_hover))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_quota_hidden_toggle))
                    .child(icon(chevron, IconSize::XSmall.px(&theme), theme.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .text_size(TextSize::XSmall.px(&theme))
                            .font_weight(weight::strong())
                            .text_color(theme.text_muted)
                            .child(tr!("session.hidden_providers", count = reports.len())),
                    ),
            );
        if open {
            group = group.children(reports.iter().map(|report| {
                div()
                    .w_full()
                    .opacity(HIDDEN_CARD_DIM)
                    .child(quota_provider_card(
                        self,
                        report,
                        theme,
                        true,
                        Some(self.quota_visibility_button(&report.provider, true, cx)),
                    ))
            }));
        }
        group.into_any_element()
    }

    /// Re-fetch account quota on demand from the popover's refresh button.
    /// Sends `quota.list` (the patched-pi path) and drains any bridge snapshot
    /// that has already landed, so the bridge path is not gated on the slow
    /// entry poll. The spinner turns until the reply lands — held for at least
    /// [`QUOTA_REFRESH_MIN_SPIN`] — or [`QUOTA_REFRESH_TIMEOUT`] lapses.
    pub(super) fn quota_refresh(&mut self, cx: &mut Context<Self>) {
        if self.quota_refreshing {
            return;
        }
        self.quota_refreshing = true;
        self.quota_refresh_started = Some(Instant::now());
        self.refresh_quota();
        self.quota_entries_next_poll = Instant::now();
        self.poll_quota_entries();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUOTA_REFRESH_TIMEOUT).await;
            let _ = this.update(cx, |app, cx| {
                if app.quota_refreshing {
                    app.quota_refreshing = false;
                    app.quota_refresh_started = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// End a manual refresh once its spin has been visible for
    /// [`QUOTA_REFRESH_MIN_SPIN`]. A reply that beats that floor schedules the
    /// remainder instead of snapping the spinner away.
    pub(super) fn finish_quota_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.quota_refreshing {
            return;
        }
        let elapsed = self
            .quota_refresh_started
            .map(|started| started.elapsed())
            .unwrap_or(QUOTA_REFRESH_MIN_SPIN);
        if elapsed >= QUOTA_REFRESH_MIN_SPIN {
            self.quota_refreshing = false;
            self.quota_refresh_started = None;
            cx.notify();
            return;
        }
        let wait = QUOTA_REFRESH_MIN_SPIN - elapsed;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |app, cx| {
                if app.quota_refreshing {
                    app.quota_refreshing = false;
                    app.quota_refresh_started = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Click handler for the popover's refresh button.
    pub(super) fn on_quota_refresh(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The header's control is contextual: it probes MCP while the MCP
        // tab is showing, and re-reads provider quotas otherwise.
        if self.quota_popup_tab == QuotaPopupTab::Mcp {
            self.mcp_refresh(cx);
        } else {
            self.quota_refresh(cx);
        }
    }

    /// Toggle the top-bar quota popover.
    pub(super) fn on_quota_click(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A dismissal from this same click's mouse-down must not
        // immediately re-open (see `toggle_workspace_menu`).
        const GESTURE: Duration = Duration::from_millis(200);
        if let Some(dismissed) = self.menu_dismissed_at.take() {
            if dismissed.elapsed() < GESTURE {
                return;
            }
        }
        self.toggle_quota_popup(cx);
    }

    /// Open or close the top-bar usage popover. Opening picks the pane that
    /// matches the chip the user clicked: when the chip is showing the MCP
    /// status chip (nothing metered), the popover opens on the MCP pane
    /// instead of an empty provider list.
    pub(super) fn toggle_quota_popup(&mut self, cx: &mut Context<Self>) {
        self.quota_popup_open = !self.quota_popup_open;
        // The quota popover and the session-details popover share the top
        // bar; only one is meaningful at a time.
        if self.quota_popup_open {
            self.session_details_open = false;
            let theme = *theme::get(cx);
            let quiet = matches!(
                self.quota.headline(&self.model_provider),
                QuotaHeadline::Quiet
            );
            if quiet && self.mcp_chip_parts(theme).is_some() {
                self.quota_popup_tab = QuotaPopupTab::Mcp;
            }
        }
        cx.notify();
    }

    /// Fold or unfold the popover's "Hidden" provider group.
    pub(super) fn on_quota_hidden_toggle(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quota_hidden_open = !self.quota_hidden_open;
        cx.notify();
    }

    /// A read-only identifier row in the session-details popover, with a copy
    /// affordance that copies `value` to the clipboard.
    pub(super) fn session_detail_row(
        &self,
        ix: usize,
        label: &str,
        value: &str,
        theme: Theme,
    ) -> impl IntoElement + use<> {
        let label = label.to_string();
        let value = value.to_string();
        let v = value.clone();
        div()
            .px(DynamicSpacing::Base12.px(&theme))
            .py(px(7.))
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base08.px(&theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(TextSize::Small.px(&theme))
                            .text_color(theme.text_muted)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(TextSize::Small.px(&theme))
                            .text_color(theme.text_primary)
                            .truncate()
                            .child(if value.is_empty() {
                                "—".to_string()
                            } else {
                                value
                            }),
                    ),
            )
            .child(
                icon_button_frame(div().id(("sess-copy", ix)), &theme, ButtonSize::Compact)
                    .tip(tr!("common.copy"))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_hover))
                    .on_click(move |_, _window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(v.clone()));
                    })
                    .child(icon(
                        "icons/copy.svg",
                        ButtonSize::Compact.icon_size().px(&theme),
                        theme.text_muted,
                    )),
            )
    }

    pub(super) fn on_toggle_sidebar(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_sidebar(window, cx);
        cx.notify();
    }

    /// The keyboard/menu route to the sidebar toggle (cmd/ctrl-b, View ▸
    /// Toggle Sidebar). Shares [`Self::toggle_sidebar`] with the titlebar
    /// button, so both animate the same slide generation.
    pub(super) fn on_toggle_sidebar_action(
        &mut self,
        _: &crate::ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_sidebar(window, cx);
        cx.notify();
    }

    /// Flip the sessions sidebar and bump the slide generation, so the render
    /// animates the change (and every open→close→open cycle re-animates).
    /// Hiding the sidebar while it holds keyboard focus hands focus back to
    /// the composer — a clipped column must never swallow typing.
    pub(super) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = window.focused(cx) == Some(self.sidebar_focus.clone());
        self.sidebar_visible = !self.sidebar_visible;
        self.sidebar_slide_gen = self.sidebar_slide_gen.wrapping_add(1);
        if !self.sidebar_visible {
            self.sidebar_cursor = None;
            if had_focus {
                crate::composer::focus_input(&self.input, window, cx);
            }
        }
    }

    /// The top-bar change-count chip: open Review on the uncommitted diff.
    pub(super) fn on_open_uncommitted_review(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_changes_tab(true, cx);
    }

    /// Flip the bottom terminal panel (cmd-j). Focus moves into the shell on
    /// open, so the next keystroke lands there rather than in the composer.
    pub(super) fn on_toggle_terminal(
        &mut self,
        _: &crate::ToggleTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_panel
            .update(cx, |panel, cx| panel.toggle(window, cx));
        cx.notify();
    }

    /// Open another shell tab in the current workspace (⌘T in the terminal).
    pub(super) fn on_new_terminal_tab(
        &mut self,
        _: &crate::NewTerminalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_panel
            .update(cx, |panel, cx| panel.new_tab(window, cx));
        cx.notify();
    }

    /// Close the active terminal tab (⌘W in the terminal). Its shell gets
    /// SIGHUP; the panel closes when it was the last tab.
    pub(super) fn on_close_terminal_tab(
        &mut self,
        _: &crate::CloseTerminalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_panel
            .update(cx, |panel, cx| panel.close_active_tab(window, cx));
        cx.notify();
    }

    /// Cycle terminal tabs (⌘⇧[ / ⌘⇧]). Wraps at the ends and does nothing
    /// with fewer than two tabs.
    pub(super) fn on_next_terminal_tab(
        &mut self,
        _: &crate::NextTerminalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_panel
            .update(cx, |panel, cx| panel.cycle_tab(1, window, cx));
        cx.notify();
    }

    pub(super) fn on_prev_terminal_tab(
        &mut self,
        _: &crate::PrevTerminalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_panel
            .update(cx, |panel, cx| panel.cycle_tab(-1, window, cx));
        cx.notify();
    }

    /// Switch the Git page's tab (⌘1–⌘6). A no-op unless the page is open, so
    /// the shortcuts never surprise a chat session.
    pub(super) fn on_git_tab(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) {
        if self.git_open {
            self.git_panel
                .update(cx, |panel, cx| panel.set_tab(index, cx));
        }
    }

    /// Flip the left project-panel dock (⌘⇧E / Ctrl+Shift+E).
    pub(super) fn on_toggle_project_panel(
        &mut self,
        _: &crate::ToggleProjectPanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_project_panel(cx);
    }

    /// Flip the Files tab: show it, or close it when it is already on screen.
    pub(super) fn toggle_project_panel(&mut self, cx: &mut Context<Self>) {
        if self.files_docked(cx) {
            self.close_dock_tab(&right_dock::DockTab::Files, cx);
        } else {
            self.open_files_tab(cx);
        }
    }

    /// Open a workspace file in the Files surface — the project panel's open
    /// callback. One main-area page at a time, like Git and Usage. The panel
    /// passes the workspace-relative path for the toolbar label; the app must
    /// not re-read the panel here — this runs inside the panel's own listener,
    /// so the entity is already leased and `read` would abort.
    pub(super) fn open_file_in_viewer(
        &mut self,
        path: PathBuf,
        display: String,
        cx: &mut Context<Self>,
    ) {
        self.settings_open = false;
        self.git_open = false;
        self.usage_open = false;
        self.worktrees_open = false;
        // The viewer is a main-area page; a full-width dock would hide it.
        self.sidepane
            .update(cx, |pane, cx| pane.leave_full_width(cx));
        self.file_viewer
            .update(cx, |viewer, cx| viewer.show(path, display, cx));
        self.sync_terminal_active(cx);
        cx.notify();
    }

    /// Run an Explorer file operation (new file/folder, rename, delete) on the
    /// background executor, then reconcile the tree and any open Files tabs.
    /// The panel only sends workspace-relative paths; everything that touches
    /// the filesystem happens here, off the UI thread.
    pub(super) fn on_file_op(
        &mut self,
        request: crate::explorer::FileOpRequest,
        cx: &mut Context<Self>,
    ) {
        use crate::explorer::{ops, walk, FileOpRequest};

        let Some(root) = self
            .current_workspace
            .clone()
            .or_else(|| std::env::current_dir().ok())
        else {
            self.toast_error(tr!("explorer.err_no_workspace"));
            cx.notify();
            return;
        };

        match request {
            FileOpRequest::NewFile { dir, name } => {
                let parent = walk::absolute(&root, &dir);
                let display_root = root.clone();
                let create = name.clone();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { ops::create_file(&parent, &create) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        match result {
                            Ok(path) => {
                                app.clear_explorer_notice(cx);
                                app.invalidate_index(true, cx);
                                let display = relative_display(&display_root, &path);
                                app.open_file_in_viewer(path, display, cx);
                                app.toast_success(tr!("explorer.created_file", name = name));
                            }
                            Err(error) => app.explorer_op_error(&error, cx),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            FileOpRequest::NewFolder { dir, name } => {
                let parent = walk::absolute(&root, &dir);
                let create = name.clone();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { ops::create_dir(&parent, &create) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        match result {
                            Ok(_) => {
                                app.clear_explorer_notice(cx);
                                app.invalidate_index(true, cx);
                                app.toast_success(tr!("explorer.created_folder", name = name));
                            }
                            Err(error) => app.explorer_op_error(&error, cx),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            FileOpRequest::Rename { path, name } => {
                let target = walk::absolute(&root, &path);
                if self.file_viewer.read(cx).has_dirty_under(&target) {
                    self.toast_warning(tr!("explorer.err_unsaved"));
                    cx.notify();
                    return;
                }
                let display_root = root.clone();
                let old_display = path.clone();
                let rename_target = target.clone();
                let rename_name = name.clone();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { ops::rename(&rename_target, &rename_name) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        match result {
                            Ok(new_path) => {
                                let new_display = relative_display(&display_root, &new_path);
                                app.file_viewer.update(cx, |viewer, cx| {
                                    viewer.reconcile_rename(
                                        &target,
                                        &new_path,
                                        &old_display,
                                        &new_display,
                                        cx,
                                    )
                                });
                                app.clear_explorer_notice(cx);
                                app.invalidate_index(true, cx);
                                app.toast_success(tr!("explorer.renamed", name = name));
                            }
                            Err(error) => app.explorer_op_error(&error, cx),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            FileOpRequest::Delete { path, is_dir: _ } => {
                let target = walk::absolute(&root, &path);
                if self.file_viewer.read(cx).has_dirty_under(&target) {
                    self.toast_warning(tr!("explorer.err_unsaved"));
                    cx.notify();
                    return;
                }
                let name = path.rsplit('/').next().unwrap_or(path.as_str()).to_string();
                let trash_target = target.clone();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { crate::platform::trash_path(&trash_target) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        match result {
                            Ok(()) => {
                                app.file_viewer
                                    .update(cx, |viewer, cx| viewer.close_under(&target, cx));
                                app.clear_explorer_notice(cx);
                                app.invalidate_index(true, cx);
                                app.toast_success(tr!("explorer.deleted", name = name));
                            }
                            Err(error) => {
                                let message = format!("{}: {error}", tr!("explorer.err_delete"));
                                app.project_panel
                                    .update(cx, |panel, cx| panel.set_notice(Some(message), cx));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// Clear the Explorer's operation-error strip.
    fn clear_explorer_notice(&mut self, cx: &mut Context<Self>) {
        self.project_panel
            .update(cx, |panel, cx| panel.set_notice(None, cx));
    }

    /// Surface a failed create/rename in the Explorer's notice strip.
    fn explorer_op_error(&mut self, error: &crate::explorer::ops::OpError, cx: &mut Context<Self>) {
        let message = error.message();
        self.project_panel
            .update(cx, |panel, cx| panel.set_notice(Some(message), cx));
    }

    /// Leave the Files surface and return to the chat.
    pub(super) fn close_files(&mut self, cx: &mut Context<Self>) {
        self.file_viewer.update(cx, |viewer, cx| viewer.hide(cx));
        self.sync_terminal_active(cx);
        cx.notify();
    }

    /// `cmd-w` while the Files surface owns the keyboard.
    pub(super) fn on_close_files(
        &mut self,
        _: &crate::CloseFiles,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_files(cx);
    }

    /// Hands the transcript's changed-files cards a way to open the side
    /// pane's Review tab on that run's **Last Turn** git diff (the pane lives
    /// in the app, the cards don't know that). `None` opens the turn; `Some`
    /// lands on that one file (a card row). Cheap to build per frame — an
    /// `Rc` closure over the entity and the latest captured turn.
    pub(super) fn review_opener(&self, cx: &Context<Self>) -> crate::transcript_view::ReviewOpener {
        let pane = self.sidepane.clone();
        let app = cx.entity().downgrade();
        Rc::new(move |path: Option<String>, _window, cx| {
            // Opening Review replaces the Git page and the subagent dock.
            // Slice the turn from the transcript at click time so a turn that
            // is still streaming shows the tools that have already landed.
            let mut latest = None;
            let _ = app.update(cx, |app, cx| {
                app.push_turn_records(cx);
                app.close_git_for_review(cx);
                latest = app.turns.latest;
            });
            pane.update(cx, |pane, cx| pane.show_review_turn(latest, path, cx));
        })
    }

    /// Hands an assistant footer a way to fork the open session through that
    /// reply. The footer does not own the pi process.
    pub(super) fn fork_opener(&self, cx: &Context<Self>) -> crate::transcript_view::ForkOpener {
        let this = cx.weak_entity();
        Rc::new(move |ix, _window, cx| {
            let _ = this.update(cx, |app, cx| app.fork_from_message(ix, cx));
        })
    }

    /// Hands the transcript's attachment tiles a way to open the app's
    /// full-window image lightbox (the tiles don't own that surface).
    pub(super) fn image_opener(&self, cx: &Context<Self>) -> crate::transcript_view::ImageOpener {
        let this = cx.weak_entity();
        Rc::new(move |image, _window, cx| {
            this.update(cx, |app, cx| {
                app.lightbox = Some(image);
                cx.notify();
            })
            .ok();
        })
    }

    /// Whether one of the composer's anchored popovers currently owns the
    /// keyboard. See [`Self::on_composer_click`] for why this gates focus.
    pub(super) fn composer_popup_open(&self) -> bool {
        self.model_selector.is_some()
            || self.add_menu_open
            || self.access_menu_open
            || self.workflow_menu_open
    }

    pub(super) fn on_composer_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A composer-anchored popover (model/thinking picker, add menu, access
        // menu, workflow menu) rides a descendant of the composer box, so a
        // click that opens one — or a click on its search field — bubbles here
        // after the popover has grabbed focus. Pulling focus back to the
        // composer input would silently kill the popover's ↑/↓/Enter/Escape,
        // which is exactly what made the chip pickers feel dead next to the
        // command palette and branch picker. The popovers dismiss on an
        // outside mouse-down, so a click meant to close one has already cleared
        // these flags by the time the mouse-up lands.
        if self.composer_popup_open() {
            return;
        }
        crate::composer::focus_input(&self.input, window, cx);
    }

    pub(super) fn on_refresh(
        &mut self,
        _: &crate::RefreshSessions,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Sessions first: the CLI or another Orbit window may have written
        // since the list was last read.
        self.sessions = sessions::load_sessions();
        self.release_promoted_drafts_on_disk();
        self.sync_session_menu(cx);
        // Worktrees for the active repository, when their page is up.
        if self.worktrees_open {
            self.refresh_worktrees(cx);
        }
        // The Explorer tree (a cheap no-op when it was never loaded).
        self.invalidate_index(true, cx);
        // The Review pane's diff, only while it is showing.
        if self.sidepane.read(cx).is_open() {
            self.sidepane
                .update(cx, |pane, cx| pane.refresh_from_button(cx));
        }
        // Git status/branch (the panel itself no-ops when closed).
        self.git_panel.update(cx, |panel, cx| panel.refresh(cx));
        // Usage analytics when its page is open.
        if self.usage_open {
            self.usage.update(cx, |page, cx| page.refresh(cx));
        }
        // Settings-backed catalogs: MCP config/status and installed packages
        // are only meaningful while their section is on screen.
        if self.settings_open {
            match self.settings_section {
                SettingsSection::Mcp => self.mcp_refresh(cx),
                SettingsSection::Plugins => self.refresh_plugins(cx),
                _ => {}
            }
        }
        // The running agent can change under us (re-auth, model list, a
        // compaction moved the context estimate) — re-ask it directly.
        if self.client.is_some() {
            self.refresh_auth();
            self.refresh_catalogs();
            self.refresh_context_stats();
        }
        cx.notify();
    }

    /// `cmd-shift-c`: copy the newest assistant response — the keyboard
    /// mirror of the message footer's copy button. Lights the same green
    /// check in that row's footer.
    pub(super) fn on_copy_last_response(
        &mut self,
        _: &crate::CopyLastResponse,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((ix, text)) = self.transcript.last_response_text() else {
            self.toast_warning(tr!("session.no_response_to_copy"));
            cx.notify();
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.transcript.mark_copied(ix);
        self.toast_success(tr!("session.copied_latest_response"));
        cx.notify();
    }

    /// `cmd-up` / `cmd-down`: jump between user turns — the keyboard mirror
    /// of the navigation rail. Jumping is also using the rail, so it
    /// dismisses the one-time rail hint.
    pub(super) fn on_prev_turn(
        &mut self,
        _: &crate::PrevTurn,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.transcript.jump_turn(-1);
        self.transcript.dismiss_rail_hint();
        cx.notify();
    }

    pub(super) fn on_next_turn(
        &mut self,
        _: &crate::NextTurn,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.transcript.jump_turn(1);
        self.transcript.dismiss_rail_hint();
        cx.notify();
    }
}

/// Meter/accent color for a consumed fraction. Green → amber → red at the
/// same thresholds the Settings quota meters use, so the two surfaces agree.
fn quota_tint(fraction: f32, theme: Theme) -> Hsla {
    if fraction >= 0.9 {
        theme.error
    } else if fraction >= 0.75 {
        theme.warning
    } else {
        theme.success
    }
}

/// Amount text for the quota surfaces: whole amounts drop the decimals so a
/// balance reads `110 CNY`, not `110.00 CNY`.
fn quota_amount(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

/// Countdown copy for a window reset in the top-bar popover: `resets in
/// 3h 12m` is read at a glance where an absolute timestamp needs arithmetic.
/// Past a week the countdown stops helping, and a timestamp in the past is
/// stale, so both fall back to the absolute local time the Settings card
/// shows. `now_ms` is injected to keep the label a pure function.
fn quota_reset_hint(resets_at: i64, now_ms: i64) -> String {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let remaining = resets_at.saturating_sub(now_ms);
    let hint = if remaining <= 0 {
        return tr!("session.resets_at", time = format_epoch_ms(resets_at));
    } else if remaining < MINUTE {
        tr!("session.in_lt_1m")
    } else if remaining < HOUR {
        tr!("session.in_minutes", minutes = remaining / MINUTE)
    } else if remaining < DAY {
        let hours = remaining / HOUR;
        let minutes = (remaining % HOUR) / MINUTE;
        if minutes == 0 {
            tr!("session.in_hours", hours = hours)
        } else {
            tr!("session.in_hours_minutes", hours = hours, minutes = minutes)
        }
    } else if remaining < 7 * DAY {
        let days = remaining / DAY;
        let hours = (remaining % DAY) / HOUR;
        if hours == 0 {
            tr!("session.in_days", days = days)
        } else {
            tr!("session.in_days_hours", days = days, hours = hours)
        }
    } else {
        return tr!("session.resets_at", time = format_epoch_ms(resets_at));
    };
    tr!("session.resets_in", hint = hint)
}

/// One provider card in the top-bar quota popover: a raised block carrying
/// the provider's mark, plan, windows, and balances, with the meter and its
/// countdown beside every window. Provider-independent: it renders whatever
/// the normalized report carries (windows, balances, note, error) and names
/// the provider by id only, never a bespoke label. `action` is the caller's
/// hide/show toggle, dropped into the header's trailing edge.
fn quota_provider_card(
    app: &OrbitApp,
    report: &QuotaReport,
    theme: Theme,
    hidden: bool,
    action: Option<AnyElement>,
) -> AnyElement {
    let name = providers::provider_display_name(&report.provider);
    let amount = quota_amount;

    let mut header = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .child(icon_dyn(
            provider_icon(&report.provider),
            IconSize::Small.px(&theme),
            provider_mark_color(&report.provider, &theme, theme.text_muted),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(TextSize::Small.px(&theme))
                .font_weight(weight::strong())
                .text_color(theme.text_primary)
                .child(name),
        );
    if let Some(plan) = &report.plan {
        header = header.child(app.provider_badge(
            plan,
            theme.accent_text,
            theme.accent.opacity(0.12),
            theme,
        ));
    }
    if let Some(action) = action {
        header = header.child(action);
    }

    // The card fill is the ink wash rather than `surface_elevated`: the popup
    // itself already sits on that elevation, so a raised card would vanish
    // inside it. The wash steps off any surface in every palette.
    let card_selector = format!(
        "quota-card-{}-{}",
        if hidden { "hidden" } else { "visible" },
        report.provider
    );
    let mut block = div()
        .debug_selector(move || card_selector.clone())
        .w_full()
        .rounded(panel::RADIUS.px(&theme))
        .border_1()
        .border_color(theme.border)
        .bg(theme.overlay)
        .px(DynamicSpacing::Base12.px(&theme))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(DynamicSpacing::Base08.px(&theme))
        .child(header);

    for window in &report.windows {
        let value = if let Some(percent) = window.used_percent {
            tr!("session.percent_used", percent = format!("{percent:.0}"))
        } else if let (Some(used), Some(limit)) = (window.used, window.limit) {
            tr!(
                "session.used_of_limit",
                used = amount(used),
                limit = amount(limit)
            )
        } else if let Some(used) = window.used {
            match &window.unit {
                Some(unit) => tr!("session.amount_unit", amount = amount(used), unit = unit),
                None => amount(used),
            }
        } else {
            continue;
        };

        let mut row = div().w_full().flex().flex_col().gap(px(5.)).child(
            div()
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base08.px(&theme))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(TextSize::Small.px(&theme))
                        .text_color(theme.text_secondary)
                        .child(window.label.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(TextSize::Small.px(&theme))
                        .font_weight(weight::strong())
                        .text_color(theme.text_primary)
                        .child(value),
                ),
        );

        if let Some(fraction) = window.fraction() {
            row = row.child(
                div()
                    .w_full()
                    .h(px(5.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(theme.surface_secondary)
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(quota_tint(fraction, theme))
                            .w(relative(fraction)),
                    ),
            );
        }
        if let Some(resets_at) = window.resets_at {
            row = row.child(
                div()
                    .text_size(TextSize::XSmall.px(&theme))
                    .text_color(theme.text_secondary)
                    .child(quota_reset_hint(
                        resets_at,
                        chrono::Local::now().timestamp_millis(),
                    )),
            );
        }
        block = block.child(row);
    }

    for balance in &report.balances {
        let text = if balance.currency.is_empty() {
            amount(balance.amount)
        } else {
            format!("{} {}", amount(balance.amount), balance.currency)
        };
        block = block.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(DynamicSpacing::Base08.px(&theme))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(TextSize::Small.px(&theme))
                        .text_color(theme.text_secondary)
                        .child(balance.label.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(TextSize::Small.px(&theme))
                        .font_weight(weight::strong())
                        .text_color(theme.text_primary)
                        .child(text),
                ),
        );
    }

    if let Some(error) = &report.error {
        block = block.child(
            div()
                .text_size(TextSize::XSmall.px(&theme))
                .text_color(theme.error)
                .child(error.clone()),
        );
    } else if note_should_render(report) {
        if let Some(note) = &report.note {
            block = block.child(
                div()
                    .text_size(TextSize::XSmall.px(&theme))
                    .text_color(theme.text_muted)
                    .child(note.clone()),
            );
        }
    }

    block.into_any_element()
}

#[cfg(test)]
mod quota_reset_tests {
    use super::*;

    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;

    #[test]
    fn reset_hint_reads_as_a_short_countdown() {
        let now = 1_000_000_000_000;
        assert_eq!(quota_reset_hint(now + 30_000, now), "resets in <1m");
        assert_eq!(quota_reset_hint(now + 42 * MINUTE, now), "resets in 42m");
        assert_eq!(quota_reset_hint(now + 2 * HOUR, now), "resets in 2h");
        assert_eq!(
            quota_reset_hint(now + 3 * HOUR + 12 * MINUTE, now),
            "resets in 3h 12m"
        );
        assert_eq!(quota_reset_hint(now + 3 * DAY, now), "resets in 3d");
        assert_eq!(
            quota_reset_hint(now + 2 * DAY + 4 * HOUR + 5 * MINUTE, now),
            "resets in 2d 4h"
        );
    }

    #[test]
    fn reset_hint_falls_back_to_the_absolute_time() {
        let now = 1_000_000_000_000;
        // More than a week out: a countdown stops being useful.
        let far = now + 8 * DAY;
        assert_eq!(
            quota_reset_hint(far, now),
            format!("resets {}", format_epoch_ms(far))
        );
        // A stale report (reset time already passed) also stays absolute.
        let past = now - DAY;
        assert_eq!(
            quota_reset_hint(past, now),
            format!("resets {}", format_epoch_ms(past))
        );
    }
}

#[cfg(test)]
mod finish_turn_fold_tests {
    use super::super::OrbitApp;
    use gpui::{point, px, AppContext, Context, Entity, IntoElement, Render, Window};

    struct TurnFoldProbe {
        app: Entity<OrbitApp>,
    }

    impl Render for TurnFoldProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
            self.app.update(cx, |app, cx| {
                app.transcript.render(
                    None,
                    px(900.),
                    px(900.),
                    crate::agent_call_display::AgentCallDisplay::Expanded,
                    true,
                    None,
                    None,
                    None,
                    None,
                    None,
                    cx,
                )
            })
        }
    }

    /// `finish_turn` is what closes the clock. Calling
    /// `Transcript::set_open_turn_start` directly would stay green if that
    /// line were removed.
    #[gpui::test]
    fn finish_turn_folds_the_row_a_steer_kept_open(cx: &mut gpui::TestAppContext) {
        use crate::theme::ThemeKey;

        cx.update(|cx| crate::theme::install_test_theme(cx, ThemeKey::ORBIT));
        let cx = cx.add_empty_window();
        let app = cx.update(|_, cx| cx.new(|cx| OrbitApp::new(cx)));
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                assert!(app.begin_turn(cx));
                app.transcript.load_from(&serde_json::json!({
                    "messages": [
                        {"role": "user", "content": "go"},
                        {"role": "assistant", "content": [
                            {"type": "thinking", "thinking": "first thought"},
                            {"type": "toolCall", "name": "bash", "arguments": {"command": "echo one"}}
                        ]},
                        {"role": "assistant", "content": [
                            {"type": "thinking", "thinking": "closing thought"},
                            {"type": "text", "text": "the answer is ready"}
                        ]}
                    ]
                }));
                assert!(app.transcript.append_user_message("steer", Vec::new()));
            });
        });
        let paint = |cx: &mut gpui::VisualTestContext| {
            let app = app.clone();
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(900.), px(1400.)),
                |_, cx| cx.new(|_| TurnFoldProbe { app: app.clone() }).into_any_element(),
            );
        };
        paint(cx);
        paint(cx);
        // The run has finished the first step and is still on the answer, so
        // that step is already behind the line.
        assert!(cx.debug_bounds("turn-fold-1").is_some());
        assert!(cx.debug_bounds("activity-group-1-0").is_none());
        assert!(cx.debug_bounds("thought-card-1-1").is_some());
        let open_height = cx
            .debug_bounds("transcript-row-1")
            .expect("open-turn row")
            .size
            .height;
        cx.update(|_, cx| {
            app.update(cx, |app, cx| app.finish_turn(cx));
        });
        paint(cx);
        paint(cx);
        let folded_height = cx
            .debug_bounds("transcript-row-1")
            .expect("folded row")
            .size
            .height;
        assert!(
            cx.debug_bounds("thought-card-1-1").is_none(),
            "finish_turn folds the step the run was still writing"
        );
        assert!(
            folded_height < open_height,
            "finish_turn remeasures the folded row, {folded_height:?} vs {open_height:?}"
        );
        assert!(cx.debug_bounds("turn-fold-1").is_some());
        assert!(cx.debug_bounds("activity-group-1-0").is_none());
        assert!(cx.debug_bounds("assistant-step-1-1").is_some());
        let steer = cx.debug_bounds("transcript-row-2").expect("steer");
        let folded = cx.debug_bounds("transcript-row-1").expect("folded row");
        assert!(
            steer.top() - folded.bottom() <= px(1.),
            "finish_turn remeasures the folded row"
        );
    }
}
