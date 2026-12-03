use super::helpers::*;
use super::*;
use crate::theme::tokens::{
    context_menu, picker, popover, ButtonSize, DynamicSpacing, IconSize, Radius, TextSize,
};
use crate::theme::weight;

/// Why the completion gate was invoked. The gate behaves the same either way
/// for a completion that changes the text; they differ only when accepting
/// would be a no-op, which is the difference between "take this entry" and
/// "send what I typed".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompletionIntent {
    /// Tab: accept the highlighted entry even if it changes nothing.
    Accept,
    /// Enter or a Send click: never let a no-op completion eat the send.
    Send,
}

/// The three text slots of an attachment chip: what it is called, its one
/// secondary fact (size or line count), and the hover explanation.
struct ChipContent {
    name: String,
    meta: String,
    tip: SharedString,
}

impl OrbitApp {
    /// The filtered menu entries for the active trigger (empty when none).
    pub(super) fn autocomplete_entries(
        &mut self,
        trigger: &Trigger,
        cx: &mut Context<Self>,
    ) -> Vec<AcEntry> {
        match trigger.kind {
            TriggerKind::Slash => {
                mentions::filter_entries(&trigger.query, &self.slash_commands, AUTOCOMPLETE_LIMIT)
            }
            TriggerKind::At => self.at_entries(&trigger.query, cx),
        }
    }

    /// `@` file rows, ranked from the mention index built by the workspace walk.
    pub(super) fn at_entries(&mut self, query: &str, cx: &mut Context<Self>) -> Vec<AcEntry> {
        self.at_paths(query, cx)
            .into_iter()
            .map(|path| AcEntry::File { path })
            .collect()
    }

    /// The `@` hits for `query`, memoised per index generation.
    ///
    /// `sync_autocomplete` runs every frame and the popup asks again while
    /// rendering, so the same query is scored several times per keystroke; the
    /// memo is what keeps a redraw from re-scanning the whole workspace.
    fn at_paths(&mut self, query: &str, cx: &mut Context<Self>) -> Vec<String> {
        // No workspace gate: the launch page and its draft have none yet, and
        // their first message runs in the same fallback folder the index walks.
        self.ensure_mention_index(false, cx);
        let generation = self.mention_index_generation;
        if let Some((memo_generation, memo_query, hits)) = &self.mention_query_memo {
            if *memo_generation == generation && memo_query == query {
                return hits.clone();
            }
        }
        let Some(index) = self.mention_index.clone() else {
            return Vec::new();
        };
        let hits = if query.is_empty() {
            // Empty `@`: what the user touched most recently, then the
            // shallowest entries (Zed's recent-first menu).
            let mut hits: Vec<String> = Vec::new();
            for path in &self.mention_recents {
                if hits.len() >= AUTOCOMPLETE_LIMIT {
                    break;
                }
                if index.contains(path) && !hits.iter().any(|hit| hit == path) {
                    hits.push(path.clone());
                }
            }
            for path in index.query("", AUTOCOMPLETE_LIMIT) {
                if hits.len() >= AUTOCOMPLETE_LIMIT {
                    break;
                }
                if !hits.iter().any(|hit| hit == &path) {
                    hits.push(path);
                }
            }
            hits
        } else {
            index.query(query, AUTOCOMPLETE_LIMIT)
        };
        self.mention_query_memo = Some((generation, query.to_string(), hits.clone()));
        hits
    }

    /// Note the workspace-relative path the user is looking at, for the empty
    /// `@` menu's recent-first ordering. In-process only, MRU, deduped.
    pub(super) fn note_recent_file(&mut self, path: Option<&str>) {
        const RECENTS: usize = 32;
        let Some(path) = path else { return };
        if path.is_empty() || path.ends_with('/') {
            return;
        }
        if self
            .mention_recents
            .first()
            .is_some_and(|head| head == path)
        {
            return;
        }
        self.mention_recents.retain(|recent| recent != path);
        self.mention_recents.insert(0, path.to_string());
        self.mention_recents.truncate(RECENTS);
        // The empty query is served from the memo; a new recent changes it.
        self.mention_query_memo = None;
    }

    // ── per-session drafts ────────────────────────────────────────────

    /// Stash the composer's unsent state under the *current* target (the
    /// open session's file, or the listed draft on screen). An empty composer
    /// drops the draft instead of parking a blank one. Call before leaving a
    /// session for another. Leaving a pathless page that already has text
    /// registers a sidebar draft so the text is not stored where nothing
    /// lists it.
    pub(super) fn save_composer_draft(&mut self, cx: &mut Context<Self>) {
        let draft = self.take_composer(cx);
        self.store_taken_composer(draft);
    }

    /// Pull the composer into a draft value and clear the input. `None` when
    /// nothing was worth keeping. Callers that settle a leave must use this
    /// result — the attachments are already taken off the app.
    pub(super) fn take_composer(&mut self, cx: &mut Context<Self>) -> Option<ComposerDraft> {
        let draft = ComposerDraft {
            text: self.input.read(cx).text(),
            attachments: std::mem::take(&mut self.attachments),
            files: std::mem::take(&mut self.files),
            pasted_texts: std::mem::take(&mut self.pasted_texts),
        };
        self.input.update(cx, |input, cx| input.clear(cx));
        (!draft.is_empty()).then_some(draft)
    }

    /// True when the composer has no text (after trim) and no attachment.
    pub(super) fn composer_is_blank(&self, cx: &Context<Self>) -> bool {
        self.input.read(cx).text().trim().is_empty()
            && self.attachments.is_empty()
            && self.files.is_empty()
            && self.pasted_texts.is_empty()
    }

    fn store_taken_composer(&mut self, draft: Option<ComposerDraft>) {
        if let Some(id) = self.current_draft_id {
            if let Some(row) = self.listed_drafts.iter_mut().find(|row| row.id == id) {
                row.composer = draft;
            }
            return;
        }
        match self.current_session_path.clone() {
            Some(path) => match draft {
                Some(draft) => {
                    self.drafts.insert(path, draft);
                }
                None => {
                    self.drafts.remove(&path);
                }
            },
            None => {
                if let Some(draft) = draft {
                    self.keep_unlisted_composer(draft);
                }
            }
        }
    }

    /// The open view is a blank page that was never inserted as a row, and
    /// the user has typed. Give it a sidebar row so leaving does not hide
    /// the text in a slot nothing renders.
    fn keep_unlisted_composer(&mut self, draft: ComposerDraft) {
        let id = self.alloc_draft_id();
        let cwd = self.task_cwd();
        let path = self
            .current_session_path
            .clone()
            .unwrap_or_else(|| crate::app::drafts::draft_placeholder(id));
        let bound = self.current_session_path.is_some();
        self.listed_drafts.push(ListedDraft {
            id,
            path,
            bound,
            cwd,
            created: SystemTime::now(),
            composer: Some(draft),
            promoted: false,
            sent_title: None,
            model: None,
        });
        self.current_draft_id = Some(id);
    }

    pub(super) fn alloc_draft_id(&mut self) -> u64 {
        self.next_draft_id = self.next_draft_id.saturating_add(1);
        self.next_draft_id
    }

    /// Restore the draft parked for `path` (or the open listed draft), clearing
    /// the composer when there is none. Call after a session (or a fresh
    /// task) becomes active.
    pub(super) fn restore_composer_draft(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        let draft = match path {
            Some(path) => self.drafts.remove(path),
            None => self.current_draft_id.and_then(|id| {
                self.listed_drafts
                    .iter_mut()
                    .find(|row| row.id == id)
                    .and_then(|row| row.composer.take())
            }),
        };
        self.apply_composer(draft, cx);
    }

    pub(super) fn apply_composer(&mut self, draft: Option<ComposerDraft>, cx: &mut Context<Self>) {
        match draft {
            Some(draft) => {
                self.attachments = draft.attachments;
                self.files = draft.files;
                self.pasted_texts = draft.pasted_texts;
                self.input
                    .update(cx, |input, cx| input.set_text(draft.text, cx));
            }
            None => {
                self.attachments.clear();
                self.files.clear();
                self.pasted_texts.clear();
                self.input.update(cx, |input, cx| input.clear(cx));
            }
        }
        cx.notify();
    }

    pub(super) fn restore_draft_composer(&mut self, id: u64, cx: &mut Context<Self>) {
        let draft = self
            .listed_drafts
            .iter_mut()
            .find(|row| row.id == id)
            .and_then(|row| row.composer.take());
        self.apply_composer(draft, cx);
    }

    /// (Re)build the workspace index that both the Explorer tree and `@` read,
    /// when it is stale and the throttle allows.
    ///
    /// `force` is for things the user just did and expects to see now — a
    /// created file must exist in the tree it is revealed in — and skips the
    /// throttle without skipping the generation guard.
    pub(super) fn ensure_mention_index(&mut self, force: bool, cx: &mut Context<Self>) {
        // The index root is the Explorer's: the open workspace, or the process
        // directory when there is none. `@` keeps its own workspace gate, so a
        // session-less composer still shows nothing.
        let root = self
            .current_workspace
            .clone()
            .or_else(|| std::env::current_dir().ok());
        let Some(root) = root else {
            if self.mention_index.is_some()
                || self.mention_index_workspace.is_some()
                || self.workspace_index_truncated
            {
                self.mention_index = None;
                self.mention_index_workspace = None;
                self.workspace_index_truncated = false;
                self.mention_index_stale = false;
                self.mention_index_due = None;
                self.mention_query_memo = None;
                self.mention_recents.clear();
            }
            return;
        };
        if self.mention_index_workspace.as_ref() != Some(&root) {
            self.mention_index_workspace = Some(root.clone());
            self.mention_index = None;
            self.workspace_index_truncated = false;
            self.mention_query_memo = None;
            self.mention_recents.clear();
            self.mention_index_stale = true;
            self.mention_index_due = None;
        }
        if !self.mention_index_stale {
            return;
        }
        let now = Instant::now();
        if !force {
            if let Some(due) = self.mention_index_due {
                if now < due {
                    // Trailing edge: the last change of a save burst still lands.
                    self.schedule_mention_rebuild(due, cx);
                    return;
                }
            }
        }
        // Marked clean now, not when the walk lands: a change that arrives
        // during the walk must re-arm instead of being swallowed by it.
        self.mention_index_stale = false;
        self.mention_index_due = Some(now + MENTION_REBUILD_INTERVAL);
        self.mention_index_generation = self.mention_index_generation.wrapping_add(1);
        let generation = self.mention_index_generation;
        self.project_panel
            .update(cx, |panel, cx| panel.set_loading(true, cx));
        cx.spawn(async move |this, cx| {
            let built = cx
                .background_executor()
                .spawn(async move {
                    let snapshot = crate::explorer::walk::snapshot(&root);
                    let index = mentions::MentionIndex::build(&snapshot.entries);
                    // Git status is a subprocess; it must not run on the UI thread.
                    let badges = crate::git::status_rows(&root)
                        .map(|rows| {
                            rows.into_iter()
                                .map(|row| {
                                    (
                                        row.path.clone(),
                                        crate::explorer::tree::StatusBadge::from_status(&row),
                                    )
                                })
                                .collect::<HashMap<String, crate::explorer::tree::StatusBadge>>()
                        })
                        .unwrap_or_default();
                    (snapshot, index, badges)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.mention_index_generation != generation {
                    return;
                }
                let (snapshot, index, badges) = built;
                // The tree and the `@` index each keep the paths. The flat
                // snapshot is only needed to build them and to remember
                // whether the walk hit its cap.
                this.workspace_index_truncated = snapshot.truncated;
                this.mention_index = Some(Arc::new(index));
                this.mention_query_memo = None;
                this.project_panel.update(cx, |panel, cx| {
                    panel.set_index(Arc::new(snapshot), badges, cx);
                });
                // An `@` typed while the first walk ran found nothing; reopen
                // the popup now that the index is there.
                this.sync_autocomplete(cx);
                this.log_resident("index");
                // A save during the walk re-armed the flag; land it now.
                if this.mention_index_stale {
                    this.ensure_mention_index(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-run the rebuild once the throttle window closes, so the last change
    /// in a burst is not dropped on the floor.
    fn schedule_mention_rebuild(&mut self, due: Instant, cx: &mut Context<Self>) {
        if self.mention_rebuild_scheduled {
            return;
        }
        self.mention_rebuild_scheduled = true;
        let wait = due.saturating_duration_since(Instant::now());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.mention_rebuild_scheduled = false;
                this.ensure_mention_index(false, cx);
            });
        })
        .detach();
    }

    /// Something changed the workspace. `immediate` skips the throttle for
    /// changes the user is waiting on (our own file operations).
    pub(super) fn invalidate_index(&mut self, immediate: bool, cx: &mut Context<Self>) {
        self.mention_index_stale = true;
        if immediate {
            self.mention_index_due = None;
        }
        self.ensure_mention_index(immediate, cx);
    }

    /// Derive the open/closed/highlight state from the composer text.
    /// The trigger is pure text state, so this runs every frame and the
    /// menu opens/closes by itself as the user types.
    pub(super) fn sync_autocomplete(&mut self, cx: &mut Context<Self>) {
        let trigger = self.input.read(cx).active_trigger();
        let key = trigger.as_ref().map(|t| (t.kind, t.query.clone()));
        if key != self.last_ac_trigger {
            // A new (or changed) token re-arms a mouse dismissal and resets
            // the highlight.
            self.autocomplete_dismissed = false;
        }
        self.last_ac_trigger = key;
        let mut state = self.autocomplete.borrow_mut();
        if !self.autocomplete_dismissed {
            if let Some(trigger) = &trigger {
                let count = match trigger.kind {
                    TriggerKind::Slash => mentions::filter_entries(
                        &trigger.query,
                        &self.slash_commands,
                        AUTOCOMPLETE_LIMIT,
                    )
                    .len(),
                    TriggerKind::At => {
                        drop(state);
                        let count = self.at_entries(&trigger.query, cx).len();
                        state = self.autocomplete.borrow_mut();
                        count
                    }
                };
                state.count = count;
                state.open = count > 0;
                state.highlighted = state.highlighted.min(count.saturating_sub(1));
            } else {
                state.open = false;
                state.count = 0;
                state.highlighted = 0;
            }
        } else {
            state.open = false;
        }
    }

    /// Commit the highlighted entry (Enter/click): replace the trigger
    /// token with the completed `/name ` or `@path ` text.
    /// The text a completion inserts, trailing space included.
    fn entry_insert_text(entry: &AcEntry) -> String {
        match entry {
            AcEntry::Command { name, .. } => format!("/{name} "),
            AcEntry::File { path } => format!("@{path} "),
        }
    }

    pub(super) fn commit_autocomplete_if_open(
        &mut self,
        intent: CompletionIntent,
        cx: &mut Context<Self>,
    ) -> bool {
        let (open, highlighted) = {
            let state = self.autocomplete.borrow();
            (state.open, state.highlighted)
        };
        if !open {
            return false;
        }
        let Some(trigger) = self.input.read(cx).active_trigger() else {
            return false;
        };
        let entries = self.autocomplete_entries(&trigger, cx);
        let Some(entry) = entries.into_iter().nth(highlighted) else {
            return false;
        };
        // A completion that only restates the token already in the buffer
        // (plus its trailing space) is not a completion — it is the user
        // having finished the token and reaching for Send. Accepting it would
        // swallow the keystroke or click: `@src/main.rs` with the menu open
        // used to cost a second Enter, and a second click on Send.
        let token = self.input.read(cx).text()[trigger.start..trigger.end].to_string();
        let already_complete = token == Self::entry_insert_text(&entry).trim_end();
        if already_complete {
            // Tab still owns the key (it must not fall through to focus
            // traversal); Enter and Send fall through to actually send.
            return intent == CompletionIntent::Accept;
        }
        self.commit_entry(entry, cx);
        true
    }

    /// Insert `entry`'s completion over the active trigger token.
    pub(super) fn commit_entry(&mut self, entry: AcEntry, cx: &mut Context<Self>) {
        let Some(trigger) = self.input.read(cx).active_trigger() else {
            return;
        };
        let text = match &entry {
            AcEntry::Command { name, .. } => format!("/{name} "),
            AcEntry::File { path } => format!("@{path} "),
        };
        self.input.update(cx, |input, cx| {
            input.replace_range(trigger.start..trigger.end, &text, cx)
        });
        // Keep the menu closed until the trigger changes (the replaced text
        // still ends in a space, but stay explicit).
        self.autocomplete_dismissed = true;
        self.last_ac_trigger = None;
        self.autocomplete.borrow_mut().open = false;
        cx.notify();
    }

    /// Outside mouse-down dismisses the menu until the trigger changes.
    pub(super) fn on_autocomplete_outside_down(
        &mut self,
        _: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.autocomplete.borrow().open {
            return;
        }
        self.autocomplete_dismissed = true;
        // Close it here rather than waiting for the next `sync_autocomplete`
        // frame: a click that lands outside the menu (the Send button, say)
        // must not race the heartbeat, or the same click sometimes sends and
        // sometimes only accepts a completion.
        self.autocomplete.borrow_mut().open = false;
        cx.notify();
    }

    /// The autocomplete popup, anchored above the composer box (mirrors
    /// the model/thinking chip popovers). `None` while closed.
    pub(super) fn autocomplete_popup(
        &mut self,
        main_width: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let highlighted = {
            let state = self.autocomplete.borrow();
            if !state.open || state.count == 0 {
                return None;
            }
            state.highlighted
        };
        let trigger = self.input.read(cx).active_trigger()?;
        let entries = self.autocomplete_entries(&trigger, cx);
        if entries.is_empty() {
            return None;
        }
        let highlighted = highlighted.min(entries.len() - 1);
        let theme = *theme::get(cx);
        let this = cx.weak_entity();
        // Rows are one fixed height, so the list is exactly tall enough for
        // the `AUTOCOMPLETE_LIMIT` entries it ever shows.
        let row_h = picker::entry_height(&theme);
        let mut list = div()
            .id("ac-list")
            .w_full()
            .max_h(row_h * AUTOCOMPLETE_LIMIT as f32)
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for (ix, entry) in entries.iter().enumerate() {
            let selected = ix == highlighted;
            let this = this.clone();
            let entry = entry.clone();
            // Leading glyph: brand glyph for commands; for files, the
            // devicons Nerd Font glyph (falls back to the extension text
            // badge when no Nerd Font is installed).
            let nerd = nerd_font_family(cx);
            let leading: AnyElement = match &entry {
                AcEntry::Command { .. } => icon(
                    "icons/extensions.svg",
                    context_menu::ICON.px(&theme),
                    theme.text_muted,
                )
                .into_any_element(),
                AcEntry::File { path } => file_glyph(
                    path.as_str(),
                    theme.mode == ThemeMode::Dark,
                    nerd.as_ref(),
                    context_menu::ICON.px(&theme),
                    file_badge(path.as_str(), theme),
                ),
            };
            let title = match &entry {
                AcEntry::Command { name, .. } => format!("/{name}"),
                AcEntry::File { path } => path.rsplit('/').next().unwrap_or(path).to_string(),
            };
            let subtitle = match &entry {
                // Descriptions come from YAML frontmatter and can carry literal
                // newlines; gpui hard-breaks on '\n' even under nowrap, so
                // collapse to one line before the row's truncate applies.
                AcEntry::Command { description, .. } => super::helpers::one_line(description),
                // The directory part, shown dimmed after the basename.
                AcEntry::File { path } => match path.rsplit_once('/') {
                    Some((dir, _)) if !dir.is_empty() => format!("{dir}/"),
                    _ => String::new(),
                },
            };
            // Commands carry a scope badge on the right (skills, orbit,
            // custom, the project name…); files have no scope.
            let scope_badge: Option<String> = match &entry {
                AcEntry::Command { scope, .. } => Some(scope.label()),
                AcEntry::File { .. } => None,
            };
            list = list.child(
                picker_entry(
                    div().id(ElementId::NamedInteger("ac-row".into(), ix as u64)),
                    &theme,
                )
                .h(row_h)
                .overflow_hidden()
                .cursor_pointer()
                .when(selected, |row| row.bg(theme.surface_selected))
                .hover(|style| style.bg(theme.surface_hover))
                .on_click(move |_, _, cx| {
                    this.update(cx, |app, cx| app.commit_entry(entry.clone(), cx))
                        .ok();
                })
                .child(leading)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(DynamicSpacing::Base08.px(&theme))
                        // Fuzzy match first: the basename (or command
                        // name) leads, then — after a breath — the rest
                        // of the path / description in dimmed text.
                        .child(
                            div()
                                .flex_none()
                                .max_w(px(CONVERSATION_MAX_W / 2.))
                                .truncate()
                                .font_weight(weight::strong())
                                .text_color(if selected {
                                    theme.text_primary
                                } else {
                                    theme.text_secondary
                                })
                                .child(title),
                        )
                        .when(!subtitle.is_empty(), |row| {
                            row.child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .font_weight(weight::base())
                                    .text_size(picker::SECONDARY_TEXT.px(&theme))
                                    .text_color(theme.text_muted)
                                    .child(subtitle),
                            )
                        }),
                )
                .when_some(scope_badge, |row, badge| {
                    row.child(
                        div()
                            .h(px(18.))
                            .px(DynamicSpacing::Base06.px(&theme))
                            .rounded(Radius::Medium.px(&theme))
                            .flex_none()
                            .flex()
                            .items_center()
                            .bg(theme.overlay_strong)
                            .text_size(TextSize::XSmall.px(&theme))
                            .text_color(theme.text_muted)
                            .child(badge),
                    )
                }),
            );
        }
        // A truncated index says so, in a row that is deliberately not a
        // picker entry: `state.count` never includes it, so ↑/↓/Enter cannot
        // land on it.
        if self.workspace_index_truncated {
            list = list.child(
                div()
                    .id("ac-truncated")
                    .h(row_h)
                    .w_full()
                    .flex()
                    .items_center()
                    .px(DynamicSpacing::Base08.px(&theme))
                    .text_size(picker::SECONDARY_TEXT.px(&theme))
                    .text_color(theme.text_muted)
                    .child(tr!("explorer.index_truncated")),
            );
        }
        // Full width of the chat box, so long paths are never cut. It is the
        // composer column's width, not the cap: on a narrow pane the cap would
        // overhang the box instead of matching it.
        let popup = picker_surface(div(), &theme)
            .debug_selector(|| "ac-popup".to_string())
            .w(composer_column_width(main_width, &theme))
            .py(picker::list_padding_y(&theme))
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base01.px(&theme))
            .overflow_hidden()
            .occlude()
            .on_mouse_down_out(cx.listener(Self::on_autocomplete_outside_down))
            .child(list);

        Some(
            anchored()
                .position_mode(AnchoredPositionMode::Local)
                .anchor(Anchor::BottomLeft)
                .offset(point(px(0.), -popover::MENU_OFFSET))
                .snap_to_window_with_margin(popover::WINDOW_MARGIN)
                .child(deferred(popup))
                .into_any_element(),
        )
    }

    /// The attachment tray above the input: every queued image, file, and
    /// pasted-text pill in one wrapped row. A tray holding more than one chip
    /// gains a count header with a Clear action; a lone chip needs no label,
    /// and its own remove control says everything else.
    pub(super) fn attachments_row(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let total = self.attachment_slots_used();
        if total == 0 {
            return None;
        }
        let theme = *theme::get(cx);
        let mut tray = div()
            .id("attachments")
            .debug_selector(|| "attachments-row".to_string())
            .w_full()
            .flex()
            .flex_col()
            .gap(DynamicSpacing::Base08.px(&theme));

        // The header appears only once there is a tray to count: a single
        // chip is its own explanation.
        if total > 1 {
            tray = tray.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .child(
                        div()
                            .text_size(TextSize::XSmall.px(&theme))
                            .text_color(theme.text_muted)
                            .child(tr!("composer.attachments", count = total)),
                    )
                    .child(
                        button_frame(div().id("attachments-clear"), &theme, ButtonSize::Compact)
                            .debug_selector(|| "attachments-clear".to_string())
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.surface_hover))
                            .tip(tr!("composer.clear_attachments"))
                            .child(icon(
                                "icons/x.svg",
                                IconSize::XSmall.px(&theme),
                                theme.text_muted,
                            ))
                            .child(div().text_color(theme.text_muted).child(tr!("view.clear")))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    this.clear_attachments(cx);
                                }),
                            ),
                    ),
            );
        }

        let row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap(DynamicSpacing::Base06.px(&theme));

        // Pasted text leads: it is content the user meant to send, and the
        // images and files sit beside it as attachments.
        let pasted = self.pasted_texts.iter().enumerate().map(|(ix, paste)| {
            // Content, not a file: the same tile as a file chip, in the neutral
            // overlay wash, so the three chip kinds line up.
            let visual = div()
                .size(theme.ui_px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(Radius::Small.px(&theme))
                .bg(theme.overlay)
                .child(icon(
                    "icons/file.svg",
                    IconSize::Small.px(&theme),
                    theme.text_muted,
                ))
                .into_any_element();
            Self::attachment_chip(
                &theme,
                ElementId::NamedInteger("pasted-text".into(), ix as u64),
                format!("pasted-text-{ix}"),
                visual,
                ChipContent {
                    name: paste.title.clone(),
                    meta: tr!("composer.pasted_text", lines = paste.lines),
                    tip: paste.content.clone().into(),
                },
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    if ix < this.pasted_texts.len() {
                        this.pasted_texts.remove(ix);
                        cx.notify();
                    }
                }),
            )
        });

        let images = self.attachments.iter().enumerate().map(|(ix, a)| {
            // The decoded preview is the chip's visual; the file-type badge is
            // the fallback when a preview never decoded.
            let visual: AnyElement = match &a.preview {
                Some(image) => div()
                    .size(theme.ui_px(20.))
                    .flex_none()
                    .rounded(Radius::Small.px(&theme))
                    .overflow_hidden()
                    .bg(theme.overlay)
                    .child(
                        img(ImageSource::Image(image.clone()))
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    )
                    .into_any_element(),
                None => file_badge(&a.name, theme),
            };
            // A compressed image says so on hover, so the size label reads as
            // what will ship rather than what was picked.
            let tip = if a.compressed {
                tr!(
                    "composer_ops.image_compressed",
                    original = crate::attachments::human_bytes(a.original_len),
                    stored = crate::attachments::human_bytes(a.stored_len),
                )
            } else {
                a.name.clone()
            };
            Self::attachment_chip(
                &theme,
                ElementId::NamedInteger("attachment".into(), ix as u64),
                format!("attachment-{ix}"),
                visual,
                ChipContent {
                    name: a.name.clone(),
                    meta: crate::attachments::human_bytes(a.stored_len),
                    tip: tip.into(),
                },
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    if ix < this.attachments.len() {
                        this.attachments.remove(ix);
                        cx.notify();
                    }
                }),
            )
        });

        // Files last: a file is a reference the agent will open, and the path
        // in its tooltip is the one it will open.
        let files = self.files.iter().enumerate().map(|(ix, file)| {
            let visual = file_icon_tile(cx, &file.name, theme.ui_px(20.), theme);
            Self::attachment_chip(
                &theme,
                ElementId::NamedInteger("attached-file".into(), ix as u64),
                format!("attached-file-{ix}"),
                visual,
                ChipContent {
                    name: file.name.clone(),
                    meta: crate::attachments::human_bytes(file.size as usize),
                    tip: file.path.display().to_string().into(),
                },
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    if ix < this.files.len() {
                        this.files.remove(ix);
                        cx.notify();
                    }
                }),
            )
        });

        Some(
            tray.child(row.children(pasted).children(images).children(files))
                .into_any_element(),
        )
    }

    /// One chip in the attachment tray: a leading visual, the name, a
    /// secondary label, and an always-visible remove control. Images, files,
    /// and pasted-text pills differ only in those three slots, so the frame
    /// and its hover treatment live here once.
    ///
    /// The remove control is a real button on the chip's right edge rather
    /// than the whole chip: a chip big enough to read the file name is also
    /// big enough to delete by accident.
    fn attachment_chip(
        theme: &Theme,
        id: ElementId,
        debug: String,
        visual: AnyElement,
        content: ChipContent,
        remove: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let remove_debug = format!("remove-{debug}");
        button_frame(
            div().id(id).debug_selector(move || debug),
            theme,
            ButtonSize::Medium,
        )
        .border_1()
        .border_color(theme.border)
        .raised(theme.surface_elevated, theme)
        .hover(|style| style.border_color(theme.border_strong))
        .child(visual)
        .child(
            div()
                .min_w_0()
                .max_w(px(180.))
                .truncate()
                .text_color(theme.text_secondary)
                .tip(content.tip)
                .child(content.name),
        )
        .child(
            div()
                .flex_none()
                .text_size(TextSize::XSmall.px(theme))
                .text_color(theme.text_muted)
                .child(content.meta),
        )
        .child(
            button_frame(div(), theme, ButtonSize::Compact)
                .debug_selector(move || remove_debug)
                .cursor_pointer()
                .hover(|style| style.bg(theme.overlay_strong))
                .tip(tr!("composer.remove_attachment"))
                .child(icon(
                    "icons/x.svg",
                    IconSize::XSmall.px(theme),
                    theme.text_muted,
                ))
                .on_mouse_up(MouseButton::Left, remove),
        )
        .into_any_element()
    }

    /// Files dragged over the window (external OS drag — gpui mirrors them
    /// as an `ExternalPaths` drag). `on_drag_move` fires for *every* move
    /// during the drag with this element's bounds, so one handler tracks
    /// both entering and leaving the composer.
    pub(super) fn on_file_drag_move(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_open {
            return;
        }
        let hovered = event.bounds.contains(&event.event.position);
        if hovered != self.file_drag_hovered {
            self.file_drag_hovered = hovered;
            cx.notify();
        }
    }

    /// Files dropped anywhere on the window: images become image attachments
    /// (thumbnail chips above the composer), other files become file chips,
    /// and a folder or unreadable path falls back to a plain reference at the
    /// caret.
    pub(super) fn on_file_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_drag_hovered = false;
        if self.settings_open {
            cx.notify();
            return;
        }
        for path in paths.paths() {
            if self.attachment_budget_exhausted() {
                self.report_attachment_limit();
                break;
            }
            if let Some(attachment) = Attachment::from_path(path) {
                self.push_attachment(attachment, cx);
                continue;
            }
            if let Some(file) = AttachedFile::from_path(path) {
                self.push_file(file, cx);
                continue;
            }
            self.input.update(cx, |input, cx| {
                input.insert_at_caret(&format!("{} ", path.display()), cx);
            });
            crate::composer::focus_input(&self.input, window, cx);
        }
        cx.notify();
    }

    /// Add menu → "Attach image…": pick an image file and queue it.
    pub(super) fn attach_image(&mut self, cx: &mut Context<Self>) {
        if self.attachment_budget_exhausted() {
            self.report_attachment_limit();
            cx.notify();
            return;
        }
        // Opened asynchronously: a blocking `rfd::FileDialog` pumps a nested
        // main-thread modal loop while GPUI still holds this entity's mutable
        // borrow, so a queued task that updates the app aborts with
        // `already borrowed`. The async panel shows as a sheet and resolves
        // once the user answers, by which point the borrow is released.
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(tr!("composer_ops.attach_image_title"))
            .add_filter("Image", &["png", "jpg", "jpeg", "webp", "gif", "bmp"]);
        cx.spawn(async move |this, cx| {
            let Some(handle) = dialog.pick_file().await else {
                return;
            };
            let path = handle.path().to_path_buf();
            // Decode + compress off the UI thread; only the finished
            // attachment (and its preview) lands on the next update.
            let attachment = Attachment::from_path(&path);
            let _ = this.update(cx, |app, cx| {
                match attachment {
                    Some(attachment) => app.push_attachment(attachment, cx),
                    None => app.set_status(tr!("composer_ops.unsupported_image_format")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Add menu → "Attach file…": any file. Images become image attachments;
    /// any other file becomes a file chip (same rule as a file dropped on the
    /// window), and only a folder or unreadable path is referenced in the
    /// text.
    pub(super) fn attach_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attachment_budget_exhausted() {
            self.report_attachment_limit();
            cx.notify();
            return;
        }
        // See `attach_image` — never block the main thread on the native panel
        // while this entity is borrowed.
        let dialog = rfd::AsyncFileDialog::new().set_title(tr!("composer_ops.attach_file_title"));
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = dialog.pick_file().await else {
                return;
            };
            let path = handle.path().to_path_buf();
            // Decode + compress off the UI thread; only the finished
            // attachment (and its preview) lands on the next update.
            let attachment = Attachment::from_path(&path);
            let file = AttachedFile::from_path(&path);
            let _ = this.update_in(cx, |app, window, cx| {
                if let Some(attachment) = attachment {
                    app.push_attachment(attachment, cx);
                } else if let Some(file) = file {
                    app.push_file(file, cx);
                } else {
                    app.input.update(cx, |input, cx| {
                        input.insert_at_caret(&format!("{} ", path.display()), cx);
                    });
                    crate::composer::focus_input(&app.input, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Mouse-up on the composer's "+" button: toggle the add menu, with the
    /// same click-through guard as the model/thinking chips.
    pub(super) fn on_add_trigger_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const GESTURE: Duration = Duration::from_millis(200);
        if let Some(dismissed) = self.menu_dismissed_at.take() {
            if dismissed.elapsed() < GESTURE {
                return;
            }
        }
        self.toggle_add_menu(window, cx);
    }

    pub(super) fn toggle_add_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_menu_open {
            self.close_add_menu(window, cx);
            return;
        }
        // Mutually exclusive with the other composer popovers.
        self.model_selector = None;
        self.context_popup = ContextPopup::None;
        self.access_menu_open = false;
        self.workflow_menu_open = false;
        self.work_in_menu_open = false;
        self.autocomplete_dismissed = true;
        self.autocomplete.borrow_mut().open = false;
        self.add_menu_open = true;
        self.add_menu_highlight = 0;
        // Focus the menu so ↑/↓/Enter/Escape dispatch to it.
        window.focus(&self.add_menu_focus, cx);
        cx.notify();
    }

    /// Close the add menu and hand focus back to the composer input.
    pub(super) fn close_add_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_menu_open {
            self.add_menu_open = false;
            self.add_menu_highlight = 0;
            crate::composer::focus_input(&self.input, window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_add_menu_next(
        &mut self,
        _: &crate::AddMenuNext,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_menu_highlight = (self.add_menu_highlight + 1) % ADD_MENU_ITEMS.len();
        cx.notify();
    }

    pub(super) fn on_add_menu_prev(
        &mut self,
        _: &crate::AddMenuPrev,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_menu_highlight =
            (self.add_menu_highlight + ADD_MENU_ITEMS.len() - 1) % ADD_MENU_ITEMS.len();
        cx.notify();
    }

    pub(super) fn on_add_menu_confirm(
        &mut self,
        _: &crate::AddMenuConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_add_menu_item(self.add_menu_highlight, window, cx);
    }

    pub(super) fn on_add_menu_close(
        &mut self,
        _: &crate::AddMenuClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_add_menu(window, cx);
    }

    /// Execute add-menu row `ix` (see [`ADD_MENU_ITEMS`]), then close.
    pub(super) fn run_add_menu_item(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_menu_open = false;
        self.add_menu_highlight = 0;
        match ix {
            0 => self.attach_image(cx),
            1 => self.attach_file(window, cx),
            // Insert `@` at the caret — the file-mention autocomplete opens
            // on its own from the text trigger.
            _ => self
                .input
                .update(cx, |input, cx| input.insert_at_caret("@", cx)),
        }
        crate::composer::focus_input(&self.input, window, cx);
        cx.notify();
    }

    /// Mouse-up on a chip that opens the given picker. If that picker was
    /// just dismissed by this click's mouse-down (outside-click dismissal),
    /// swallow the toggle so it stays closed.
    pub(super) fn on_chip_trigger_click(
        &mut self,
        kind: PickerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const GESTURE: Duration = Duration::from_millis(200);
        if let Some(dismissed) = self.menu_dismissed_at.take() {
            if dismissed.elapsed() < GESTURE {
                return;
            }
        }
        self.toggle_picker(kind, window, cx);
    }

    pub(super) fn on_model_trigger_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_chip_trigger_click(PickerKind::Model, window, cx);
    }

    pub(super) fn on_thinking_trigger_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_chip_trigger_click(PickerKind::Thinking, window, cx);
    }

    pub(super) fn set_model(&mut self, id: String, provider: String, cx: &mut Context<Self>) {
        // A manual choice supersedes the session-birth default push. The push
        // itself sends `SetModel` directly so it doesn't disarm itself.
        self.default_model_armed = false;
        // It supersedes the argv request too, and for the same reason: this
        // command is the reader's own, sent after it, so pi ends up on this
        // model. Leaving the request armed would hold the chips on the model
        // the *argv* asked for — over an explicit pick — until this process
        // dies, with no way back (see `reconcile_startup_model`).
        self.startup_model_expected = None;
        self.startup_model_fix = None;
        self.ensure_blank_launch_draft(cx);
        // A new task has no process yet. Remember the choice on the row and
        // show it; the first message starts pi with these args.
        if self.model_choice_is_local() {
            self.stage_draft_model(id, provider, cx);
            return;
        }
        // A session opened without a process has the same problem and a file
        // of its own to resume: stage the choice for the first send.
        if let Some(path) = self.cold_session_path() {
            self.stage_cold_model(&path, Some((id, provider)), None, cx);
            return;
        }
        // A process that has not taken a message yet can still be restarted
        // from the row. Remember the choice there as well as telling pi.
        if self.live_unsent_draft() {
            self.stage_draft_model(id.clone(), provider.clone(), cx);
        }
        self.send(
            CommandBody::SetModel {
                model_id: id,
                provider,
            },
            "set_model",
        );
        cx.notify();
    }

    pub(super) fn set_thinking_level(&mut self, level: String, cx: &mut Context<Self>) {
        // A manual level choice likewise supersedes the pending default.
        self.default_model_armed = false;
        // A level needs a model to ride on; without one nothing would be kept.
        if !self.model_id.is_empty() {
            self.ensure_blank_launch_draft(cx);
        }
        if self.model_choice_is_local() {
            self.stage_draft_thinking(level, cx);
            return;
        }
        if let Some(path) = self.cold_session_path() {
            self.stage_cold_model(&path, None, Some(level), cx);
            return;
        }
        if self.live_unsent_draft() {
            self.stage_draft_thinking(level.clone(), cx);
        }
        self.send(
            CommandBody::SetThinkingLevel { level },
            "set_thinking_level",
        );
        cx.notify();
    }

    /// The page the app launches on has no row to hold a choice, and no process
    /// to tell. Give it an empty draft row so the pick has somewhere to live and
    /// the first send starts pi with it.
    pub(super) fn ensure_blank_launch_draft(&mut self, cx: &mut Context<Self>) {
        if !self.is_blank_launch_task() {
            return;
        }
        let id = self.alloc_draft_id();
        let cwd = self.task_cwd();
        // The sidebar groups by workspace; a row in an unlisted folder is
        // invisible.
        self.add_workspace(cwd.clone(), cx);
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
    }

    /// The composer can change model and thinking before pi exists. Sending
    /// would only report that nothing is running. A draft that already has a
    /// user message is a real session, even while its process is still down.
    fn model_choice_is_local(&self) -> bool {
        self.client.is_none() && !self.spawn_pending() && self.draft_awaits_first_process()
    }

    /// The open row has not been sent yet, and a process is already up.
    fn live_unsent_draft(&self) -> bool {
        self.client.is_some() && self.draft_awaits_first_process()
    }

    /// The open view is a listed draft that has not been promoted and has no
    /// user message. A sent draft that merely lost its process is not this.
    pub(super) fn draft_awaits_first_process(&self) -> bool {
        self.transcript.is_empty()
            && self.current_draft_id.is_some_and(|id| {
                self.listed_drafts
                    .iter()
                    .any(|draft| draft.id == id && !draft.promoted)
            })
    }

    /// The model stored on the open draft, when it actually names one.
    pub(super) fn current_draft_model(&self) -> Option<crate::session_defaults::SessionDefault> {
        let id = self.current_draft_id?;
        self.listed_drafts
            .iter()
            .find(|draft| draft.id == id)
            .and_then(|draft| draft.model.clone())
            .filter(|model| !model.is_unset())
    }

    /// Remember a model picked on a draft. A thinking level already chosen
    /// (or the session default's) rides along when the new model supports it.
    fn stage_draft_model(&mut self, id: String, provider: String, cx: &mut Context<Self>) {
        if id.is_empty() {
            return;
        }
        let provider = (!provider.is_empty()).then_some(provider);
        let supported = self
            .available_models
            .iter()
            .find(|model| {
                model.id == id && provider.as_deref().is_none_or(|name| model.provider == name)
            })
            .map(|model| model.thinking_levels.clone());
        let prior = self
            .current_draft_model()
            .or_else(|| (!self.session_default.is_unset()).then(|| self.session_default.clone()))
            .unwrap_or_else(|| self.reported_model.clone());
        let thinking = prior.thinking.filter(|level| {
                !level.is_empty()
                    && supported.as_ref().is_none_or(|levels| {
                        levels.is_empty()
                            || (levels.len() > 1
                                && levels.iter().any(|candidate| candidate == level))
                    })
            });
        self.store_draft_model(
            crate::session_defaults::SessionDefault {
                provider,
                model_id: Some(id),
                thinking,
            },
            cx,
        );
    }

    /// Remember a thinking level picked on a draft. The model is the one
    /// already chosen, or the session default the chip is showing. A level
    /// with no model, or one the catalog entry does not offer, is not stored:
    /// it would keep an empty row and start pi with no `--model`.
    fn stage_draft_thinking(&mut self, level: String, cx: &mut Context<Self>) {
        let mut choice = self
            .current_draft_model()
            .unwrap_or_else(|| self.session_default.clone());
        if choice.model_id.as_deref().is_none_or(str::is_empty) {
            if self.model_id.is_empty() {
                return;
            }
            choice.model_id = Some(self.model_id.clone());
            if !self.model_provider.is_empty() {
                choice.provider = Some(self.model_provider.clone());
            }
        }
        if !self.thinking_level_fits(&choice, &level) {
            return;
        }
        choice.thinking = Some(level);
        self.store_draft_model(choice, cx);
    }

    /// Whether `level` can ride on `choice`. An unknown catalog entry is
    /// allowed and left for pi to clamp. A known entry with no real choice,
    /// or a level it does not list, is refused.
    pub(super) fn thinking_level_fits(
        &self,
        choice: &crate::session_defaults::SessionDefault,
        level: &str,
    ) -> bool {
        if level.is_empty() {
            return false;
        }
        let Some(id) = choice.model_id.as_deref().filter(|id| !id.is_empty()) else {
            return false;
        };
        let provider = choice
            .provider
            .as_deref()
            .filter(|provider| !provider.is_empty());
        let Some(entry) = self.available_models.iter().find(|model| {
            model.id == id && provider.is_none_or(|provider| model.provider == provider)
        }) else {
            return true;
        };
        entry.thinking_levels.len() > 1
            && entry.thinking_levels.iter().any(|candidate| candidate == level)
    }

    /// The model a cold session will resume on: what the user staged, else
    /// nothing (the session file's own model applies).
    pub(super) fn staged_model_for_current(&self) -> Option<crate::session_defaults::SessionDefault> {
        let path = self.cold_session_path()?;
        crate::session_staging::get(&path)?
            .model
            .filter(|model| !model.is_unset())
    }

    /// Stage a model and/or thinking level picked on a cold session, show it
    /// on the chips at once, and keep it for the process the first send starts.
    /// Either part may be absent: picking a model keeps a still-valid level,
    /// picking a level keeps the staged (or shown) model.
    fn stage_cold_model(
        &mut self,
        path: &std::path::Path,
        model: Option<(String, String)>,
        thinking: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut choice = crate::session_staging::get(path)
            .and_then(|staging| staging.model)
            .unwrap_or_default();
        if let Some((id, provider)) = model {
            if id.is_empty() {
                return;
            }
            let changed = choice.model_id.as_deref() != Some(id.as_str());
            choice.provider = (!provider.is_empty()).then_some(provider);
            choice.model_id = Some(id);
            if changed {
                // A level belongs to its model; keep it only if the new one
                // still offers it.
                if let Some(level) = choice.thinking.clone() {
                    if !self.thinking_level_fits(&choice, &level) {
                        choice.thinking = None;
                    }
                }
            }
        }
        if let Some(level) = thinking {
            if choice.model_id.as_deref().is_none_or(str::is_empty) {
                // No staged model yet: the level rides on the one shown.
                if self.model_id.is_empty() {
                    return;
                }
                choice.model_id = Some(self.model_id.clone());
                if !self.model_provider.is_empty() {
                    choice.provider = Some(self.model_provider.clone());
                }
            }
            if !self.thinking_level_fits(&choice, &level) {
                return;
            }
            choice.thinking = Some(level);
        }
        crate::session_staging::set_model(path, choice.clone());
        self.apply_model_choice_to_chips(&choice);
        self.sync_model_selector(cx);
        cx.notify();
    }
    /// Write the choice onto the open row and onto the chips.
    fn store_draft_model(
        &mut self,
        choice: crate::session_defaults::SessionDefault,
        cx: &mut Context<Self>,
    ) {
        self.apply_model_choice_to_chips(&choice);
        if let Some(id) = self.current_draft_id {
            if let Some(draft) = self.listed_drafts.iter_mut().find(|draft| draft.id == id) {
                draft.model = Some(choice);
            }
        }
        self.sync_model_selector(cx);
        cx.notify();
    }

    /// Show the model a draft will start on. With no explicit choice that is
    /// the session default, so the chip matches the process the first message
    /// will launch. A live process is the authority and is left alone.
    pub(super) fn paint_unsent_model(&mut self) {
        if self.client.is_some() || self.spawn_pending() {
            return;
        }
        let mut choice = self
            .current_draft_model()
            .or_else(|| self.staged_model_for_current())
            // A cold session resumes on what it last ran on, not on the
            // default a new task would get.
            .or_else(|| {
                let path = self.cold_session_path()?;
                let (summary_path, summary) = self.cold_summary.as_ref()?;
                (*summary_path == path).then(|| summary.choice.clone()).flatten()
            })
            .unwrap_or_else(|| self.session_default.clone());
        // No draft choice and no configured default: keep the name pi last
        // reported. Clearing it to "…" hides the model the first message
        // will start on.
        let from_report = choice.is_unset() && !self.reported_model.is_unset();
        if from_report {
            choice = self.reported_model.clone();
        }
        self.apply_model_choice_to_chips(&choice);
        if from_report && self.model_label == self.model_id && !self.reported_model_label.is_empty()
        {
            self.model_label = self.reported_model_label.clone();
        }
        if from_report
            && self.available_thinking_levels.is_empty()
            && !self.reported_thinking_levels.is_empty()
        {
            let level = choice.thinking.clone();
            self.available_thinking_levels = self.reported_thinking_levels.clone();
            self.thinking_label = level
                .filter(|level| self.reported_thinking_levels.iter().any(|candidate| candidate == level))
                .filter(|_| self.reported_thinking_levels.len() > 1)
                .unwrap_or_else(|| "…".into());
        }
    }

    /// Remember pi's startup model from a `get_state` body. Ignored unless
    /// this process was started with no `--model` and has not switched since.
    /// Fields come from the payload, not the chips: a reply that omits the
    /// model must not record a name painted for a draft.
    pub(super) fn remember_reported_model(&mut self, data: &serde_json::Value) {
        if !self.startup_model_reportable {
            return;
        }
        if self.apply_reported_model(data) {
            crate::catalog_cache::store_state(data);
        }
    }

    /// Record the model a get_state body names as pi's own default, whether
    /// it came from a live process or from the cache. Returns whether it named one.
    pub(super) fn apply_reported_model(&mut self, data: &serde_json::Value) -> bool {
        let Some(model) = data.get("model").filter(|model| model.is_object()) else {
            return false;
        };
        let Some(id) = model
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return false;
        };
        let name = model
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|name| !name.is_empty() && *name != "…")
            .unwrap_or(id);
        let thinking = data
            .get("thinkingLevel")
            .and_then(serde_json::Value::as_str)
            .filter(|level| !level.is_empty() && *level != "…")
            .map(str::to_string);
        self.reported_model = crate::session_defaults::SessionDefault {
            provider: model
                .get("provider")
                .and_then(serde_json::Value::as_str)
                .filter(|provider| !provider.is_empty())
                .map(str::to_string),
            model_id: Some(id.to_string()),
            thinking,
        };
        self.reported_model_label = name.to_string();
        self.reported_thinking_levels = crate::app::catalog_thinking_levels(model);
        if self.model_label.is_empty() || self.model_label == "…" {
            self.model_label = name.to_string();
        }
        true
    }

    /// Point the composer chips at `choice`. An unset model clears them, so a
    /// new task does not keep advertising the session that was just left.
    fn apply_model_choice_to_chips(&mut self, choice: &crate::session_defaults::SessionDefault) {
        let Some(id) = choice.model_id.as_deref().filter(|id| !id.is_empty()) else {
            self.model_id.clear();
            self.model_provider.clear();
            self.model_label = "…".into();
            self.thinking_label = "…".into();
            self.available_thinking_levels.clear();
            return;
        };
        let provider = choice
            .provider
            .as_deref()
            .filter(|provider| !provider.is_empty());
        let entry = self.available_models.iter().find(|model| {
            model.id == id && provider.is_none_or(|provider| model.provider == provider)
        });
        let levels = entry
            .map(|model| model.thinking_levels.clone())
            .unwrap_or_default();
        self.model_provider = entry
            .map(|model| model.provider.clone())
            .or_else(|| choice.provider.clone())
            .unwrap_or_default();
        self.model_label = entry
            .map(|model| model.name.clone())
            .unwrap_or_else(|| id.to_string());
        self.model_id = id.to_string();
        self.thinking_label = choice
            .thinking
            .clone()
            .filter(|level| levels.is_empty() || levels.iter().any(|candidate| candidate == level))
            .unwrap_or_else(|| "…".into());
        self.available_thinking_levels = levels;
    }

    // ── access mode (the guard extension's policy) ──────────────────────

    /// Mouse-up on the access chip. Swallows the toggle if the menu was just
    /// dismissed by this click's mouse-down (outside-click dismissal).
    pub(super) fn on_access_trigger_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const GESTURE: Duration = Duration::from_millis(200);
        if let Some(dismissed) = self.menu_dismissed_at.take() {
            if dismissed.elapsed() < GESTURE {
                return;
            }
        }
        self.toggle_access_menu(window, cx);
    }

    pub(super) fn toggle_access_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access_menu_open {
            self.close_access_menu(window, cx);
            return;
        }
        // Mutually exclusive with the other composer popovers.
        self.model_selector = None;
        self.context_popup = ContextPopup::None;
        self.add_menu_open = false;
        self.work_in_menu_open = false;
        self.autocomplete_dismissed = true;
        self.autocomplete.borrow_mut().open = false;
        self.access_menu_open = true;
        self.workflow_menu_open = false;
        self.access_menu_highlight = AccessMode::ALL
            .iter()
            .position(|mode| *mode == self.access_mode)
            .unwrap_or(0);
        // Focus the menu so ↑/↓/Enter/Escape dispatch to it.
        window.focus(&self.access_menu_focus, cx);
        cx.notify();
    }

    /// Close the access menu and hand focus back to the composer input.
    pub(super) fn close_access_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access_menu_open {
            self.access_menu_open = false;
            crate::composer::focus_input(&self.input, window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_access_menu_next(
        &mut self,
        _: &crate::AccessMenuNext,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.access_menu_highlight = (self.access_menu_highlight + 1) % AccessMode::ALL.len();
        cx.notify();
    }

    pub(super) fn on_access_menu_prev(
        &mut self,
        _: &crate::AccessMenuPrev,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.access_menu_highlight =
            (self.access_menu_highlight + AccessMode::ALL.len() - 1) % AccessMode::ALL.len();
        cx.notify();
    }

    pub(super) fn on_access_menu_confirm(
        &mut self,
        _: &crate::AccessMenuConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_access_menu_item(self.access_menu_highlight, window, cx);
    }

    pub(super) fn on_access_menu_close(
        &mut self,
        _: &crate::AccessMenuClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_access_menu(window, cx);
    }

    /// Select access mode `ix` (see [`AccessMode::ALL`]) and close the menu.
    pub(super) fn run_access_menu_item(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mode) = AccessMode::ALL.get(ix).copied() {
            self.set_access_mode(mode, cx);
        }
        self.close_access_menu(window, cx);
    }

    /// Apply an access mode: persist it (the guard extension reads the file
    /// on every tool call, so this re-arms live sessions) and report it. When
    /// the guard extension could not be installed the mode has no effect, and
    /// the status line says so rather than implying it took.
    pub(super) fn set_access_mode(&mut self, mode: AccessMode, cx: &mut Context<Self>) {
        self.access_mode = mode;
        mode.persist();
        if self.extensions.guard().is_none() {
            self.toast_warning(tr!("access.mode_set_unavailable", mode = mode.label()));
        } else {
            self.set_status(tr!("access.mode_set", mode = mode.label()));
        }
        cx.notify();
    }

    // ── workflow mode (per session; the workflow extension's policy) ────

    /// Mouse-up on the workflow chip. Swallows the toggle if the menu was
    /// just dismissed by this click's mouse-down (outside-click dismissal).
    pub(super) fn on_workflow_trigger_click(
        &mut self,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const GESTURE: Duration = Duration::from_millis(200);
        if let Some(dismissed) = self.menu_dismissed_at.take() {
            if dismissed.elapsed() < GESTURE {
                return;
            }
        }
        self.toggle_workflow_menu(window, cx);
    }

    pub(super) fn toggle_workflow_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workflow_menu_open {
            self.close_workflow_menu(window, cx);
            return;
        }
        // Mutually exclusive with the other composer popovers.
        self.model_selector = None;
        self.context_popup = ContextPopup::None;
        self.access_menu_open = false;
        self.add_menu_open = false;
        self.work_in_menu_open = false;
        self.autocomplete_dismissed = true;
        self.autocomplete.borrow_mut().open = false;
        self.workflow_menu_open = true;
        self.workflow_menu_highlight = WorkflowMode::ALL
            .iter()
            .position(|mode| *mode == self.workflow_mode)
            .unwrap_or(0);
        window.focus(&self.workflow_menu_focus, cx);
        cx.notify();
    }

    /// Close the workflow menu and hand focus back to the composer input.
    pub(super) fn close_workflow_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workflow_menu_open {
            self.workflow_menu_open = false;
            crate::composer::focus_input(&self.input, window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_workflow_menu_next(
        &mut self,
        _: &crate::WorkflowMenuNext,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow_menu_highlight = (self.workflow_menu_highlight + 1) % WorkflowMode::ALL.len();
        cx.notify();
    }

    pub(super) fn on_workflow_menu_prev(
        &mut self,
        _: &crate::WorkflowMenuPrev,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow_menu_highlight =
            (self.workflow_menu_highlight + WorkflowMode::ALL.len() - 1) % WorkflowMode::ALL.len();
        cx.notify();
    }

    pub(super) fn on_workflow_menu_confirm(
        &mut self,
        _: &crate::WorkflowMenuConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_workflow_menu_item(self.workflow_menu_highlight, window, cx);
    }

    pub(super) fn on_workflow_menu_close(
        &mut self,
        _: &crate::WorkflowMenuClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_workflow_menu(window, cx);
    }

    /// Select workflow mode `ix` (see [`WorkflowMode::ALL`]) and close the menu.
    pub(super) fn run_workflow_menu_item(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mode) = WorkflowMode::ALL.get(ix).copied() {
            self.set_workflow_mode(mode, cx);
        }
        self.close_workflow_menu(window, cx);
    }

    /// Apply a workflow mode for the active session: persist it to the
    /// per-session store (the extension reads it fresh on every hook, so this
    /// re-arms a live session) and report it. Before a session exists the
    /// choice is held as pending and applied when the id arrives.
    pub(super) fn set_workflow_mode(&mut self, mode: WorkflowMode, cx: &mut Context<Self>) {
        self.workflow_mode = mode;
        match self.session_id.clone() {
            Some(id) => crate::workflow::persist_for(&id, mode),
            None => self.workflow_pending = Some(mode),
        }
        if self.extensions.workflow().is_none() {
            self.toast_warning(tr!("workflow.mode_set_unavailable", mode = mode.label()));
        } else {
            self.set_status(tr!("workflow.mode_set", mode = mode.label()));
        }
        cx.notify();
    }

    /// Drop workflow-store entries for sessions that no longer exist, keeping
    /// the active session (which may be an unlisted draft). Called whenever
    /// the session list reloads, so the store cannot grow without bound.
    pub(super) fn prune_workflow_store(&self) {
        let mut known: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        if let Some(id) = &self.session_id {
            known.push(id.clone());
        }
        // Never prune from an empty set: a watcher firing before the session
        // list loads (or a store read failure) must not wipe every entry.
        if known.is_empty() {
            return;
        }
        crate::workflow::prune(&known);
    }
}
