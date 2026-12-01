//! Subagent list above the composer, and the transcript dock that shares the
//! right column with Review and Project. One of those three is open at a time.
//!
//! The list is a fixed-height strip: each leaf keeps its first-seen place and
//! a one-line preview. The dock shows one leaf. Inspect replies land in that
//! leaf's cache; the dock scrolls only the leaf it is showing.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::helpers::{icon, icon_button_frame, TipExt, BUTTON_GROUP, PRESS_DIM};
use super::OrbitApp;
use crate::subagent_status::{ListRow, MessageKind, TranscriptMessage};
use crate::theme::tokens::{conversation, panel, scrollbar, ButtonSize, DynamicSpacing};
use crate::theme::{self, Theme};
use crate::transcript_view::{
    self,
    CopiedSections,
    DOCK_MENU_IDS,
    ExpandedBlocks,
    MessageText,
    TableBreakout,
    TextScope,
    TextScopeGuard,
    TextSelection,
    TextSelectionState,
    register_text_selection,
    text_selection_menu,
};
use gpui::{
    canvas, div, fill, point, prelude::*, px, size, AnyElement, Background, Bounds, ClickEvent,
    ClipboardItem, Context, ElementId, HitboxBehavior, IntoElement, Pixels, Render,
    ScrollHandle, ScrollWheelEvent, Window,
};
use orbit_rpc::CommandBody;

const LIST_MAX_H: f32 = 160.;
const ROW_H: f32 = 28.;
const GROUP_H: f32 = 22.;

/// Estimated message stride used to turn a scroll offset back into "how many
/// messages sit below the anchor". Inspect replaces the window, so the anchor
/// is a count, not a pixel locked to text that is about to be swapped out.
/// Derived from the painted minimum — a prose line plus the row gutter — so it
/// follows the shared scale and rhythm instead of a hand-picked number. Real
/// rows are taller when they wrap or carry a card; this stays an estimate.
fn message_stride(theme: &Theme) -> Pixels {
    conversation::Role::Prose.of(theme).line_height + DynamicSpacing::Base08.px(theme) * 2.
}

/// Painted fold keys for one leaf. Content hashes live on the board.
pub(super) struct SubagentFoldUi {
    expanded: ExpandedBlocks,
    copied: CopiedSections,
    layout: Vec<(usize, usize, u64)>,
    /// Keys written on the last paint. A click is the difference from this.
    seeded: HashSet<(usize, u64, usize)>,
}

impl SubagentFoldUi {
    fn new() -> Self {
        Self {
            expanded: Rc::new(RefCell::new(HashSet::new())),
            copied: Rc::new(RefCell::new(HashMap::new())),
            layout: Vec::new(),
            seeded: HashSet::new(),
        }
    }
}

/// The dock's own text selection for the leaf on screen. The dock paints one
/// leaf at a time, so this carries the leaf it belongs to and is replaced when
/// that leaf changes — block keys and a copied message must always describe the
/// text that painted them. Dock-local by design: the main transcript keeps a
/// separate cell (D4).
pub(super) struct SubagentSelectionUi {
    leaf: String,
    state: TextSelectionState,
    /// Message text by painted index, the final answer last: what the
    /// right-click "Copy Message" resolves. Rebuilt each paint from the window
    /// on screen instead of cached, so it cannot describe an older inspect.
    copy: Rc<RefCell<Vec<String>>>,
}

impl SubagentSelectionUi {
    fn new(leaf: String) -> Self {
        Self {
            leaf,
            state: Rc::new(RefCell::new(TextSelection::new())),
            copy: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// Open this paint: the frame bump drops the previous frame's block
    /// registrations, and the copy source follows the window about to be
    /// painted.
    fn refresh(&self, messages: &[TranscriptMessage], final_output: Option<&str>) {
        self.state.borrow_mut().begin_frame();
        *self.copy.borrow_mut() = dock_copy_texts(messages, final_output);
    }

    /// One message's paint scope: its text blocks register with the dock's
    /// state and carry the index "Copy Message" resolves.
    fn enter(&self, message_ix: usize) -> TextScopeGuard {
        TextScopeGuard::enter(TextScope {
            state: self.state.clone(),
            message_ix,
        })
    }

    /// The lookup the shared selection protocol takes for "Copy Message".
    fn message_text(&self) -> MessageText {
        let copy = self.copy.clone();
        Rc::new(move |ix| copy.borrow().get(ix).cloned().unwrap_or_default())
    }
}

/// The dock's copy source, by painted index: each message's text, then the
/// final answer. Same indices `dock_message_rows` binds each row's scope to.
fn dock_copy_texts(messages: &[TranscriptMessage], final_output: Option<&str>) -> Vec<String> {
    let mut texts: Vec<String> = messages.iter().map(|message| message.text.clone()).collect();
    if let Some(final_output) = final_output {
        texts.push(final_output.to_string());
    }
    texts
}

/// Drag payload for the output pane's scrollbar thumb. The list thumb stays
/// paint-only. `Cell` so the drag constructor can arm it without `&mut`.
pub(super) struct SubagentThumbDrag {
    pub leaf_id: String,
    pub start_y: Cell<f32>,
    pub start_offset: Cell<f32>,
    pub armed: Cell<bool>,
}

struct SubagentDragGhost;

impl Render for SubagentDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl OrbitApp {
    /// Place the open transcript from its anchor when a new inspect arrived
    /// or the reader switched leaves. A wheel that only moves within the
    /// current window does not come through here, so it is not pulled back.
    ///
    /// Following is re-armed every frame. `scroll_to_bottom` is a one-shot
    /// flag, and the first layout of this pane often still has a zero
    /// viewport, so a pin that ran only when the epoch changed left the
    /// reader at the top while new lines arrived underneath. An empty
    /// message list can still scroll its final answer, and a wheel there
    /// can only record `from_bottom == 0`, so that case pins on a new
    /// inspect and not on every frame.
    pub(super) fn place_subagent_scroll(&mut self, theme: &Theme) {
        self.sync_subagent_folds();
        self.sync_subagent_selection();
        let epoch = self.subagents.scroll_epoch();
        let epoch_changed = epoch != self.subagent_scroll_placed;
        if epoch_changed {
            self.subagent_scroll_placed = epoch;
        }
        if self.subagents.is_open() {
            if let Some(id) = self.subagents.pane_key().map(str::to_string) {
                let anchor = self.subagents.anchor(&id);
                let count = self.subagents.messages(&id).len();
                let handle = self
                    .subagent_scrolls
                    .entry(id)
                    .or_insert_with(ScrollHandle::new)
                    .clone();
                if anchor.following || (count == 0 && epoch_changed) {
                    handle.scroll_to_bottom();
                } else if epoch_changed {
                    let index = count.saturating_sub(anchor.from_bottom.min(count));
                    let stride = f32::from(message_stride(theme));
                    handle.set_offset(point(px(0.), px(-(index as f32 * stride))));
                }
            }
        }
        if self.subagents.list_shown() {
            let rows = self.subagents.rows().len();
            if rows != self.subagent_list_rows {
                self.subagent_list_rows = rows;
                if self.subagents.list_following() {
                    self.subagent_list_scroll.scroll_to_bottom();
                }
            }
        }
    }

    pub(super) fn clear_subagent_folds(&mut self) {
        self.subagent_folds.clear();
        self.subagent_fold_owner = None;
    }

    /// The dock's text selection belongs to the leaf on screen: a leaf switch
    /// (or a closed dock) starts a fresh state, so a drag or a copied message
    /// can never describe the leaf that just left. The same reset discipline
    /// as `clear_subagent_folds`, keyed on the painted leaf instead of the
    /// fold map.
    fn sync_subagent_selection(&mut self) {
        let leaf = if self.subagents.is_open() {
            self.subagents.pane_key().map(str::to_string)
        } else {
            None
        };
        let Some(leaf) = leaf else {
            self.subagent_selection = None;
            return;
        };
        if self
            .subagent_selection
            .as_ref()
            .is_some_and(|selection| selection.leaf == leaf)
        {
            return;
        }
        self.subagent_selection = Some(SubagentSelectionUi::new(leaf));
    }

    /// Turn the last paint's fold clicks into content hashes, then open the
    /// same blocks in the window about to be painted. A block that left the
    /// window keeps its hash.
    fn sync_subagent_folds(&mut self) {
        let pending = self.subagent_fold_owner.as_ref().and_then(|owner| {
            self.subagent_folds.get(owner).map(|ui| {
                (
                    owner.clone(),
                    ui.expanded.borrow().clone(),
                    ui.layout.clone(),
                    ui.seeded.clone(),
                )
            })
        });
        if let Some((owner, open, layout, seeded)) = pending {
            if !layout.is_empty() {
                self.subagents
                    .reconcile_code_folds(&owner, &layout, &open, &seeded);
            }
        }
        let Some(id) = self.subagents.pane_key().map(str::to_string) else {
            return;
        };
        if !self.subagents.is_open() {
            return;
        }
        let sites = subagent_code_sites(&self.subagents, &id);
        let hashes: Vec<u64> = sites
            .iter()
            .filter(|(_, _, hash)| self.subagents.code_expanded(&id, *hash))
            .map(|(_, _, hash)| *hash)
            .collect();
        let ui = self
            .subagent_folds
            .entry(id.clone())
            .or_insert_with(SubagentFoldUi::new);
        let mut open = HashSet::new();
        for &(message_ix, block_ix, hash) in &sites {
            if hashes.contains(&hash) {
                open.insert((message_ix, crate::subagent_status::FOLD_SALT, block_ix));
            }
        }
        *ui.expanded.borrow_mut() = open.clone();
        ui.seeded = open;
        ui.layout = sites;
        self.subagent_fold_owner = Some(id);
    }

    pub(super) fn after_subagent_board(&mut self, cx: &mut Context<Self>) {
        self.dispatch_subagent_inspects();
        cx.notify();
    }

    fn inspect_available(&self) -> bool {
        self.slash_commands
            .iter()
            .any(|command| command.name == "subagents-inspect-rpc")
    }

    /// Ask pi for each leaf whose snapshot moved. This is an extension
    /// command: it is not the composer's prompt, so it does not arm
    /// "Working for…". One leaf has at most one request in flight.
    pub(super) fn dispatch_subagent_inspects(&mut self) {
        if !self.inspect_available() {
            return;
        }
        let due = self.subagents.due();
        for item in due {
            let request_id = self.subagents.alloc_request_id();
            let message = item.command(&request_id);
            if self.send(
                CommandBody::Prompt {
                    message,
                    images: None,
                    streaming_behavior: None,
                },
                "subagent_inspect",
            ) {
                self.subagents
                    .note_inflight(&item.leaf_id, &request_id, item.lines);
            }
        }
    }

    /// A click on a subagent row: show its tab, or close the tab when it is
    /// already on screen.
    fn open_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        let tab = super::right_dock::DockTab::Subagent(id.to_string());
        if self.dock_visible() && self.right_dock.is_active(&tab) {
            self.close_dock_tab(&tab, cx);
        } else {
            self.open_subagent_tab(id, cx);
        }
    }

    fn copy_subagent(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.subagents.pane_key() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(self.subagents.copy_text(id)));
    }

    pub(super) fn subagent_list(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.subagents.list_shown() {
            return None;
        }
        let theme = *theme::get(cx);
        let rows = self.subagents.rows();
        let mut column = div()
            .id("subagent-list")
            .w_full()
            .max_h(px(LIST_MAX_H))
            .overflow_y_scroll()
            .track_scroll(&self.subagent_list_scroll)
            .on_scroll_wheel(cx.listener(Self::on_subagent_list_wheel))
            .flex()
            .flex_col()
            .py(DynamicSpacing::Base04.px(&theme));
        for row in rows {
            column = column.child(self.subagent_row(row, theme, cx));
        }
        Some(
            div()
                .relative()
                .w_full()
                .flex_none()
                .mb(DynamicSpacing::Base08.px(&theme))
                .rounded(panel::RADIUS.px(&theme))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .overflow_hidden()
                .child(column)
                .child(overlay_thumb(
                    &self.subagent_list_scroll,
                    theme.text_muted.opacity(scrollbar::THUMB_OPACITY),
                ))
                .into_any_element(),
        )
    }

    fn subagent_row(&self, row: ListRow, theme: Theme, cx: &Context<Self>) -> AnyElement {
        match row {
            ListRow::Group(label) => div()
                .w_full()
                .h(px(GROUP_H))
                .flex_none()
                .px(DynamicSpacing::Base08.px(&theme))
                .flex()
                .items_end()
                .child(
                    dock_role(conversation::Role::Aside, &theme)
                        .min_w_0()
                        .truncate()
                        .text_color(theme.text_muted)
                        .child(label),
                )
                .into_any_element(),
            ListRow::Omitted(count) => div()
                .w_full()
                .h(px(ROW_H))
                .flex_none()
                .px(DynamicSpacing::Base08.px(&theme))
                .flex()
                .items_center()
                .child(
                    dock_role(conversation::Role::Aside, &theme)
                        .truncate()
                        .text_color(theme.text_muted)
                        .child(tr!("subagent.omitted", count = count)),
                )
                .into_any_element(),
            ListRow::Agent(id) => {
                let open = self.dock_visible()
                    && self
                        .right_dock
                        .is_active(&super::right_dock::DockTab::Subagent(id.clone()));
                let label = self.subagents.display_label(&id);
                let preview = self.subagents.preview(&id);
                let mark = self.subagents.state(&id).and_then(end_mark);
                let row_id = id.clone();
                div()
                    .id(ElementId::Name(format!("subagent-row-{id}").into()))
                    .w_full()
                    .h(px(ROW_H))
                    .flex_none()
                    .px(DynamicSpacing::Base08.px(&theme))
                    .flex()
                    .items_center()
                    .gap(DynamicSpacing::Base08.px(&theme))
                    .overflow_hidden()
                    .rounded(panel::RADIUS.px(&theme))
                    .cursor_pointer()
                    .bg(if open {
                        theme.surface_hover
                    } else {
                        theme.surface
                    })
                    .hover(|style| style.bg(theme.surface_hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_subagent(&row_id, cx);
                    }))
                    .child(
                        dock_role(conversation::Role::BodyStrong, &theme)
                            .flex_none()
                            .max_w(px(180.))
                            .min_w_0()
                            .truncate()
                            .text_color(theme.text_primary)
                            .child(label),
                    )
                    .child(
                        dock_role(conversation::Role::Aside, &theme)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.text_muted)
                            .child(preview),
                    )
                    .children(mark.map(|key| {
                        dock_role(conversation::Role::Aside, &theme)
                            .flex_none()
                            .text_color(if key == "subagent.failed" {
                                theme.error
                            } else {
                                theme.text_muted
                            })
                            .child(tr!(key))
                    }))
                    .into_any_element()
            }
        }
    }

    pub(super) fn subagent_pane(&self, dock_width: Pixels, cx: &Context<Self>) -> AnyElement {
        let theme = *theme::get(cx);
        let leaf = self.subagents.viewed();
        let id = leaf.map(|leaf| leaf.id.clone()).unwrap_or_default();
        let label = self.subagents.display_label(&id);
        let state = leaf.map(|leaf| leaf.state.clone()).unwrap_or_default();
        let mark = end_mark(&state);
        let stale = self.subagents.stale(&id);
        let error_code = self.subagents.error_code(&id).map(str::to_string);
        let handle = self
            .subagent_scrolls
            .get(&id)
            .cloned()
            .unwrap_or_else(ScrollHandle::new);
        // The tab body of the right dock: the dock owns the width, the resize
        // handle, and the left hairline. Occlude the whole shell, header
        // included. A wheel over a code fence or the title would otherwise
        // keep bubbling to the conversation list painted behind the dock.
        div()
            .id("subagent-pane")
            .debug_selector(|| "subagent-pane".to_string())
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .occlude()
            .on_scroll_wheel(cx.listener(|_, _: &ScrollWheelEvent, _, cx| {
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(theme.background)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(self.subagent_header(
                        &label,
                        mark,
                        stale,
                        error_code.as_deref(),
                        !self.subagents.anchor(&id).following,
                        theme,
                        cx,
                    ))
                    .child(self.subagent_body(&id, &handle, dock_width, theme, cx)),
            )
            .into_any_element()
    }

    fn subagent_header(
        &self,
        label: &str,
        mark: Option<&'static str>,
        stale: bool,
        error_code: Option<&str>,
        show_goto_end: bool,
        theme: Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .h(px(40.))
            .flex_none()
            .px(DynamicSpacing::Base08.px(&theme))
            .flex()
            .items_center()
            .gap(DynamicSpacing::Base08.px(&theme))
            .border_b_1()
            .border_color(theme.border)
            .child(
                dock_role(conversation::Role::BodyStrong, &theme)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.text_primary)
                    .child(label.to_string()),
            )
            .children(mark.map(|key| {
                dock_role(conversation::Role::Aside, &theme)
                    .flex_none()
                    .text_color(if key == "subagent.failed" {
                        theme.error
                    } else {
                        theme.text_muted
                    })
                    .child(tr!(key))
            }))
            .children(stale.then(|| {
                dock_role(conversation::Role::Aside, &theme)
                    .flex_none()
                    .max_w(px(120.))
                    .truncate()
                    .text_color(theme.text_muted)
                    .child(
                        error_code
                            .map(str::to_string)
                            .unwrap_or_else(|| tr!("subagent.stale")),
                    )
            }))
            .children(show_goto_end.then(|| {
                icon_button_frame(div().id("subagent-goto-end"), &theme, ButtonSize::Default)
                    .group(BUTTON_GROUP)
                    .tip(tr!("subagent.goto_end"))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.surface_hover))
                    .active(|style| style.opacity(PRESS_DIM))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.jump_subagent_to_end(cx);
                    }))
                    .child(icon(
                        "icons/arrow-down.svg",
                        ButtonSize::Default.icon_size().px(&theme),
                        theme.text_muted,
                    ))
            }))
            .child(
                icon_button_frame(div().id("subagent-copy"), &theme, ButtonSize::Default)
                    .group(BUTTON_GROUP)
                    .tip(tr!("subagent.copy"))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.surface_hover))
                    .active(|style| style.opacity(PRESS_DIM))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.copy_subagent(cx)))
                    .child(icon(
                        "icons/copy.svg",
                        ButtonSize::Default.icon_size().px(&theme),
                        theme.text_muted,
                    )),
            )
            .into_any_element()
    }

    fn subagent_body(
        &self,
        id: &str,
        handle: &ScrollHandle,
        dock_width: Pixels,
        theme: Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (expanded, copied) = self
            .subagent_folds
            .get(id)
            .map(|ui| (ui.expanded.clone(), ui.copied.clone()))
            .unwrap_or_else(|| {
                (
                    Rc::new(RefCell::new(HashSet::new())),
                    Rc::new(RefCell::new(HashMap::new())),
                )
            });
        let messages = self.subagents.messages(id);
        let final_output = self.subagents.final_output(id);
        if messages.is_empty() && final_output.is_none() && !self.inspect_available() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .p(DynamicSpacing::Base16.px(&theme))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    dock_role(conversation::Role::Aside, &theme)
                        .text_color(theme.text_muted)
                        .text_center()
                        .child(tr!("subagent.unavailable")),
                )
                .into_any_element();
        }
        let truncated = self.subagents.truncated(id);
        // The dock's selection cell, when it is this leaf's: an `Rc` cell, so a
        // paint can register blocks through `&self`.
        let selection = self
            .subagent_selection
            .as_ref()
            .filter(|selection| selection.leaf == id);
        // See `wheel_before_probe`: the offset before this event, not a
        // guess rebuilt from `window.line_height()`.
        let wheel_before = Rc::new(Cell::new(px(0.)));
        let body = div()
            .id(ElementId::Name(format!("subagent-body-{id}").into()))
            .debug_selector(|| "subagent-body".to_string())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(handle)
            .occlude()
            .on_scroll_wheel({
                let wheel_before = wheel_before.clone();
                cx.listener(move |this, _: &ScrollWheelEvent, _, cx| {
                    this.on_subagent_wheel(&wheel_before, cx);
                })
            })
            .flex()
            .flex_col()
            .child(transcript_view::wheel_before_probe(handle, &wheel_before))
            .children(dock_message_rows(
                messages,
                final_output,
                truncated,
                theme,
                expanded,
                copied,
                selection,
                transcript_view::table_breakout_for(dock_width, &theme),
            ));
        let mut shell = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body);
        // Before the thumb strip and the menu, so a press on the strip still
        // starts a thumb drag instead of a selection, and the menu paints over
        // both.
        if let Some(selection) = selection {
            shell = shell.child(dock_selection_layer(selection));
        }
        shell = shell
            .child(overlay_thumb(
                handle,
                theme.text_muted.opacity(scrollbar::THUMB_OPACITY),
            ))
            .child(self.subagent_thumb_hit(id, handle));
        if let Some(selection) = selection {
            if let Some(menu) = selection.state.borrow().menu.clone() {
                shell = shell.child(text_selection_menu(
                    &menu,
                    selection.state.clone(),
                    theme,
                    DOCK_MENU_IDS,
                ));
            }
        }
        shell.into_any_element()
    }

    fn jump_subagent_to_end(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.subagents.pane_key().map(str::to_string) else {
            return;
        };
        self.subagents.note_follow(&id, true, 0);
        self.subagents.set_at_top(&id, false);
        if let Some(handle) = self.subagent_scrolls.get(&id) {
            handle.scroll_to_bottom();
        }
        cx.notify();
    }

    /// A press on the thumb starts a drag. The strip is narrower than the
    /// body's right padding at every density, so it never covers the text.
    /// Wheels fall through to the body's listener. A listener
    /// here would run before the body's built-in scroll and apply the same
    /// wheel a second time.
    fn subagent_thumb_hit(&self, id: &str, handle: &ScrollHandle) -> AnyElement {
        let handle = handle.clone();
        let leaf_id = id.to_string();
        div()
            .id("subagent-thumb-hit")
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(scrollbar::THUMB_WIDTH + scrollbar::THUMB_INSET)
            .on_drag(
                SubagentThumbDrag {
                    leaf_id,
                    start_y: Cell::new(0.),
                    start_offset: Cell::new(0.),
                    armed: Cell::new(false),
                },
                move |drag, _, window, cx| {
                    // `on_drag` reports a point relative to the hit box. The
                    // move events later are window coordinates, so both ends
                    // of the drag use the pointer's window position.
                    let position = window.mouse_position();
                    let bounds = handle.bounds();
                    let armed = thumb_contains(
                        f32::from(bounds.origin.y),
                        f32::from(bounds.size.height),
                        f32::from(handle.max_offset().y),
                        f32::from(handle.offset().y),
                        f32::from(position.y),
                    );
                    drag.armed.set(armed);
                    if armed {
                        drag.start_y.set(f32::from(position.y));
                        drag.start_offset.set(f32::from(handle.offset().y));
                    }
                    cx.new(|_| SubagentDragGhost)
                },
            )
            .into_any_element()
    }

    pub(super) fn drag_subagent_thumb(
        &mut self,
        leaf_id: &str,
        armed: bool,
        start_y: f32,
        start_offset: f32,
        y: Pixels,
        cx: &mut Context<Self>,
    ) {
        if !armed {
            return;
        }
        let Some(handle) = self.subagent_scrolls.get(leaf_id).cloned() else {
            return;
        };
        let viewport = f32::from(handle.bounds().size.height);
        let max = f32::from(handle.max_offset().y);
        let Some(offset_y) = dragged_offset(start_offset, f32::from(y) - start_y, viewport, max)
        else {
            return;
        };
        let next = px(offset_y);
        if next != handle.offset().y {
            handle.set_offset(point(handle.offset().x, next));
        }
        self.note_subagent_offset(leaf_id, next, px(max), *theme::get(cx));
        cx.notify();
    }

    /// Stick to the newest line at the bottom. Anywhere above that, remember
    /// how many messages sit below the reader so a later inspect does not
    /// pull them back.
    fn note_subagent_offset(&mut self, id: &str, offset_y: Pixels, max: Pixels, theme: Theme) {
        let at_bottom = max <= px(1.) || offset_y <= -max + px(1.);
        if at_bottom {
            self.subagents.note_follow(id, true, 0);
            self.subagents.set_at_top(id, false);
            return;
        }
        let count = self.subagents.messages(id).len();
        let stride = f32::from(message_stride(&theme));
        let from_top = ((-f32::from(offset_y)) / stride).round().max(0.) as usize;
        let from_bottom = count.saturating_sub(from_top.min(count));
        self.subagents.note_follow(id, false, from_bottom);
        let at_top = offset_y >= px(-1.);
        self.subagents.set_at_top(id, at_top);
        if at_top {
            self.dispatch_subagent_inspects();
        }
    }

    fn on_subagent_list_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(following) = follow_after(&self.subagent_list_scroll, event, window.line_height())
        else {
            return;
        };
        self.subagents.set_list_following(following);
        cx.notify();
    }

    fn on_subagent_wheel(&mut self, before: &Cell<Pixels>, cx: &mut Context<Self>) {
        // End the event here. Nested horizontal scrollers (code fences,
        // tables) are painted in front of this body and do not stop a
        // vertical notch, and the conversation list is painted before the
        // dock, so its handler runs later in the bubble. The leftover used
        // to be handed to the conversation — a habit from when this
        // pane replaced the transcript in the same slot.
        cx.stop_propagation();
        let Some(id) = self.subagents.pane_key().map(str::to_string) else {
            return;
        };
        let Some(handle) = self.subagent_scrolls.get(&id).cloned() else {
            return;
        };
        let offset = handle.offset();
        let max = handle.max_offset().y;
        let previous = before.get();
        // The pane clamps the event the platform already applied, so a notch at
        // either edge stops here. Nothing about this wheel belongs to the
        // message list.
        let Some((clamped, _residual)) =
            transcript_view::split_wheel_since_snapshot(previous, offset.y, max)
        else {
            return;
        };
        let delta_y = offset.y - previous;
        let following = max <= px(0.) || clamped <= -max;
        let was_following = self.subagents.anchor(&id).following;
        if following {
            self.subagents.note_follow(&id, true, 0);
            self.subagents.set_at_top(&id, false);
        } else if delta_y > px(0.) || !was_following {
            let count = self.subagents.messages(&id).len();
            let stride = f32::from(message_stride(theme::get(cx)));
            let from_top = ((-f32::from(clamped)) / stride).round().max(0.) as usize;
            let from_bottom = count.saturating_sub(from_top.min(count));
            self.subagents.note_follow(&id, false, from_bottom);
            let at_top = clamped >= px(-1.);
            self.subagents.set_at_top(&id, at_top);
            if at_top {
                self.dispatch_subagent_inspects();
            }
        }
        if clamped != offset.y {
            handle.set_offset(point(offset.x, clamped));
        }
        cx.notify();
    }
}

/// A dock text leaf carrying one conversation role — size, line height and
/// weight all read from the shared table, so the pane never picks its own.
fn dock_role(role: conversation::Role, theme: &Theme) -> gpui::Div {
    role.of(theme).apply(div())
}

fn end_mark(state: &str) -> Option<&'static str> {
    match state {
        "complete" => Some("subagent.done"),
        "failed" | "rejected" => Some("subagent.failed"),
        "stopped" => Some("subagent.stopped"),
        _ => None,
    }
}

fn subagent_code_sites(
    board: &crate::subagent_status::SubagentBoard,
    id: &str,
) -> Vec<(usize, usize, u64)> {
    let messages = board.messages(id);
    let mut sites = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.kind == MessageKind::Text {
            sites.extend(transcript_view::markdown_code_sites(&message.text, index));
        }
    }
    if let Some(final_output) = board.final_output(id) {
        sites.extend(transcript_view::markdown_code_sites(
            final_output,
            messages.len(),
        ));
    }
    sites
}

/// One leaf's painted rows: its messages (markdown text, tool cards) and its
/// final answer. Each row is bracketed by the dock's own text scope, so its
/// text leaves register with the dock's selection state and a drag can run
/// from prose into a tool card. The scroll shell, the wheel and the thumb stay
/// with the pane (D4).
#[allow(clippy::too_many_arguments)]
fn dock_message_rows(
    messages: &[TranscriptMessage],
    final_output: Option<&str>,
    truncated: bool,
    theme: Theme,
    expanded: ExpandedBlocks,
    copied: CopiedSections,
    selection: Option<&SubagentSelectionUi>,
    table_breakout: TableBreakout,
) -> Vec<AnyElement> {
    if let Some(selection) = selection {
        selection.refresh(messages, final_output);
    }
    let mut rows: Vec<AnyElement> = Vec::new();
    if truncated {
        rows.push(
            dock_role(conversation::Role::Aside, &theme)
                .w_full()
                .text_color(theme.text_muted)
                .child(tr!("subagent.truncated"))
                .into_any_element(),
        );
    }
    for (index, message) in messages.iter().enumerate() {
        let _scope = selection.map(|selection| selection.enter(index));
        rows.push(subagent_message(
            messages,
            index,
            message,
            theme,
            expanded.clone(),
            copied.clone(),
            table_breakout,
        ));
    }
    if let Some(final_output) = final_output {
        // The final answer paints at the index `dock_copy_texts` gives it, so
        // "Copy Message" over its text returns that answer.
        let _scope = selection.map(|selection| selection.enter(messages.len()));
        rows.push(
            div()
                .w_full()
                .mt(DynamicSpacing::Base08.px(&theme))
                .pt(DynamicSpacing::Base08.px(&theme))
                .border_t_1()
                .border_color(conversation::hairline(&theme))
                .child(transcript_view::render_subagent_markdown(
                    final_output,
                    messages.len(),
                    theme,
                    expanded,
                    copied,
                    Some(table_breakout),
                ))
                .into_any_element(),
        );
    }
    let last = rows.len().saturating_sub(1);
    rows.into_iter()
        .enumerate()
        .map(|(ix, row)| dock_row_frame(row, ix == 0, ix == last, table_breakout, theme))
        .collect()
}

/// The transcript's row rhythm on the dock's rows: the same horizontal measure
/// and section gap, plus the wider open at the first row and close at the
/// last. The measure is the breakout's column, so a full-width dock keeps
/// prose and tables on one reading column instead of stretching the prose.
fn dock_row_frame(
    row: AnyElement,
    first: bool,
    last: bool,
    breakout: TableBreakout,
    theme: Theme,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(DynamicSpacing::Base20.px(&theme))
        .py(DynamicSpacing::Base08.px(&theme))
        .when(first, |row| row.pt(DynamicSpacing::Base24.px(&theme)))
        .when(last, |row| row.pb(DynamicSpacing::Base24.px(&theme)))
        .child(
            div()
                .w(breakout.column_width)
                .flex_none()
                .min_w_0()
                .child(row),
        )
        .into_any_element()
}

/// The dock's drag-select, link and right-click handlers, on a transparent
/// canvas over the body: the protocol the transcript panel installs, bound to
/// the dock's own state and copy source.
fn dock_selection_layer(selection: &SubagentSelectionUi) -> AnyElement {
    let state = selection.state.clone();
    let message_text = selection.message_text();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            register_text_selection(
                state.clone(),
                message_text.clone(),
                bounds,
                hitbox,
                window,
            );
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

fn subagent_message(
    messages: &[TranscriptMessage],
    index: usize,
    message: &TranscriptMessage,
    theme: Theme,
    expanded: ExpandedBlocks,
    copied: CopiedSections,
    table_breakout: TableBreakout,
) -> AnyElement {
    match message.kind {
        MessageKind::Text => transcript_view::render_subagent_markdown(
            &message.text,
            index,
            theme,
            expanded,
            copied,
            Some(table_breakout),
        )
        .into_any_element(),
        MessageKind::ToolCall => {
            let pending = tool_call_pending(messages, index);
            let name = message
                .name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_default();
            transcript_view::render_dock_tool_card(
                &name,
                &message.text,
                pending,
                message.is_error,
                (index, 0),
                theme,
            )
        }
        MessageKind::ToolResult => transcript_view::render_dock_tool_output(
            &message.text,
            message.is_error,
            (index, 0),
            theme,
        ),
    }
}

fn tool_call_pending(messages: &[TranscriptMessage], index: usize) -> bool {
    let name = messages[index].name.as_deref();
    !messages[index + 1..]
        .iter()
        .any(|message| message.kind == MessageKind::ToolResult && message.name.as_deref() == name)
}

/// `Some(true)` once the wheel reaches the bottom, `Some(false)` when the
/// reader wheels upward, `None` when a downward wheel has not arrived yet.
fn follow_after(handle: &ScrollHandle, event: &ScrollWheelEvent, line: Pixels) -> Option<bool> {
    let raw = event.delta.pixel_delta(line);
    let delta_y = if raw.y != px(0.) { raw.y } else { raw.x };
    if delta_y == px(0.) {
        return None;
    }
    let offset = handle.offset();
    let max = handle.max_offset().y;
    let previous = offset.y - delta_y;
    let clamped = (previous + delta_y).clamp(-max, px(0.));
    if max <= px(0.) || clamped <= -max {
        Some(true)
    } else if delta_y > px(0.) {
        Some(false)
    } else {
        None
    }
}

/// Where the overlay thumb sits in a viewport. `offset_y` is GPUI's scroll
/// offset: 0 at the top, negative toward the bottom. `None` when the content
/// fits or the viewport is shorter than the minimum thumb.
fn thumb_rect(viewport: f32, max_scroll: f32, offset_y: f32) -> Option<(f32, f32)> {
    let min_thumb = f32::from(scrollbar::MIN_THUMB_LENGTH);
    if max_scroll <= 1. || viewport <= min_thumb {
        return None;
    }
    let content = viewport + max_scroll;
    let height = ((viewport * viewport) / content)
        .max(min_thumb)
        .min(viewport);
    let travel = (viewport - height).max(0.);
    let scrolled = (-offset_y).clamp(0., max_scroll);
    let top = scrolled / max_scroll * travel;
    Some((top, height))
}

/// `pointer_y` is in the window. The thumb's hit box is a few pixels taller
/// than the painted mark so a drag can start on its edge.
fn thumb_contains(
    viewport_origin_y: f32,
    viewport: f32,
    max_scroll: f32,
    offset_y: f32,
    pointer_y: f32,
) -> bool {
    let Some((top, height)) = thumb_rect(viewport, max_scroll, offset_y) else {
        return false;
    };
    let y = pointer_y - viewport_origin_y;
    y >= top - 4. && y <= top + height + 4.
}

/// New scroll offset after dragging the thumb by `dy` pixels. The offset is
/// 0 at the top and `-max_scroll` at the bottom.
fn dragged_offset(start_offset: f32, dy: f32, viewport: f32, max_scroll: f32) -> Option<f32> {
    let (_, height) = thumb_rect(viewport, max_scroll, start_offset)?;
    let travel = (viewport - height).max(1.);
    let scrolled = ((-start_offset) + dy / travel * max_scroll).clamp(0., max_scroll);
    Some(-scrolled)
}

/// Paint-only thumb, the same mark the terminal uses. It is not a hit target:
/// the wheel still scrolls the view underneath.
fn overlay_thumb(handle: &ScrollHandle, color: gpui::Hsla) -> AnyElement {
    let handle = handle.clone();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let Some((top, height)) = thumb_rect(
                f32::from(bounds.size.height),
                f32::from(handle.max_offset().y),
                f32::from(handle.offset().y),
            ) else {
                return;
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        bounds.origin.x + bounds.size.width
                            - scrollbar::THUMB_WIDTH
                            - scrollbar::THUMB_INSET,
                        bounds.origin.y + px(top),
                    ),
                    size(scrollbar::THUMB_WIDTH, px(height)),
                ),
                Background::from(color),
            ));
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;

    use super::{
        SubagentSelectionUi,
        dock_message_rows,
        dock_selection_layer,
        dragged_offset,
        thumb_contains,
        thumb_rect,
    };
    use crate::subagent_status::{MessageKind, TranscriptMessage};
    use crate::theme;
    use crate::theme::tokens::{conversation, scrollbar, DynamicSpacing};
    use crate::transcript_view::{TextSelection, TextSelectionState};
    use gpui::{Context, MouseButton, Render, Window, div, point, prelude::*, px, size};

    #[test]
    fn a_dock_tool_snapshot_carries_only_the_text_level_facts() {
        let tool = crate::transcript_view::dock_tool_snapshot("bash", true);
        assert_eq!(tool.name, "bash");
        assert!(tool.failed);
        // The dock has no args/output JSON, no diff counts, no facts: the
        // shared chrome must never invent a detail from absent data.
        assert!(tool.args.is_none());
        assert!(tool.output.is_none());
        assert_eq!(tool.added, 0);
        assert_eq!(tool.removed, 0);
        assert_eq!(tool.facts, crate::transcript::ToolFacts::default());
        let settled = crate::transcript_view::dock_tool_snapshot("read", false);
        assert!(!settled.failed);
    }

    #[test]
    fn a_thumb_appears_only_when_the_content_overflows() {
        assert!(thumb_rect(160., 0., 0.).is_none());
        assert!(thumb_rect(10., 40., 0.).is_none());
        assert!(thumb_rect(160., 80., 0.).is_some());
        // The gate is the shared minimum thumb length.
        assert!(thumb_rect(25., 40., 0.).is_none());
        assert!(thumb_rect(26., 40., 0.).is_some());
    }

    #[test]
    fn a_long_list_keeps_a_thumb_the_reader_can_grab() {
        let (_, height) = thumb_rect(200., 10_000., 0.).unwrap();
        assert!((height - f32::from(scrollbar::MIN_THUMB_LENGTH)).abs() < 0.01);
    }

    #[test]
    fn the_thumb_rests_at_the_top_and_ends_flush_with_the_bottom() {
        let (top, height) = thumb_rect(200., 100., 0.).unwrap();
        assert_eq!(top, 0.);
        assert!((height - (200. * 200. / 300.)).abs() < 0.01);
        let (top, height) = thumb_rect(200., 100., -100.).unwrap();
        assert!((top + height - 200.).abs() < 0.01);
    }

    #[test]
    fn dragging_the_thumb_the_length_of_its_travel_reaches_the_bottom() {
        let viewport = 200.;
        let max_scroll = 100.;
        let (_, height) = thumb_rect(viewport, max_scroll, 0.).unwrap();
        let travel = viewport - height;
        let end = dragged_offset(0., travel, viewport, max_scroll).unwrap();
        assert!((end + max_scroll).abs() < 0.01);
        let back = dragged_offset(end, -travel, viewport, max_scroll).unwrap();
        assert!(back.abs() < 0.01);
        assert!(!thumb_contains(10., viewport, 0., 0., 40.));
    }

    /// The dock paints its own selection state: markdown, tool-card text and
    /// the final answer all register there (D4 — never the transcript's), a
    /// drag across them copies their text, and "Copy Message" resolves the
    /// dock's own `TranscriptMessage` window.
    #[gpui::test]
    fn the_dock_selects_and_copies_its_own_text(cx: &mut gpui::TestAppContext) {
        struct DockProbe {
            messages: Vec<TranscriptMessage>,
            final_output: Option<String>,
            selection: SubagentSelectionUi,
        }

        impl Render for DockProbe {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = *theme::get(cx);
                div()
                    .relative()
                    .w_full()
                    .h_full()
                    .flex()
                    .flex_col()
                    .children(dock_message_rows(
                        &self.messages,
                        self.final_output.as_deref(),
                        false,
                        theme,
                        Rc::new(RefCell::new(HashSet::new())),
                        Rc::new(RefCell::new(HashMap::new())),
                        Some(&self.selection),
                        crate::transcript_view::table_breakout_for(px(700.), &theme),
                    ))
                    .child(dock_selection_layer(&self.selection))
            }
        }

        let cx = cx.add_empty_window();
        cx.update(|_, cx| theme::install_test_theme(cx, theme::ThemeKey::ORBIT));
        let messages = vec![
            TranscriptMessage {
                role: "assistant".into(),
                kind: MessageKind::Text,
                text: "Reading the parser next.".into(),
                name: None,
                is_error: false,
            },
            TranscriptMessage {
                role: "assistant".into(),
                kind: MessageKind::ToolCall,
                text: "cargo test -p orbit-pi".into(),
                name: Some("bash".into()),
                is_error: false,
            },
            TranscriptMessage {
                role: "tool".into(),
                kind: MessageKind::ToolResult,
                text: "running 42 tests".into(),
                name: Some("bash".into()),
                is_error: false,
            },
        ];
        let final_output = "done: 42 passed";
        // The transcript's cell, to prove the dock never paints into it.
        let transcript: TextSelectionState = Rc::new(RefCell::new(TextSelection::new()));
        let selection = SubagentSelectionUi::new("leaf-1".to_string());
        let state = selection.state.clone();
        let view = cx.update(|_, cx| {
            cx.new(|_| DockProbe {
                messages,
                final_output: Some(final_output.to_string()),
                selection,
            })
        });
        let paint = |cx: &mut gpui::VisualTestContext| {
            let view = view.clone();
            cx.draw(
                point(px(0.), px(0.)),
                size(px(700.), px(900.)),
                move |_, _| view.clone().into_any_element(),
            );
        };
        // The dock reads at the transcript's scale: one prose line is the
        // canonical `Role::Prose` line box, not the old 12/18 pane scale.
        let prose_line =
            cx.update(|_, cx| f32::from(conversation::Role::Prose.of(theme::get(cx)).line_height));
        paint(cx);

        let blocks = state.borrow();
        let texts: Vec<String> = blocks
            .blocks
            .iter()
            .map(|block| block.text.to_string())
            .collect();
        assert!(
            texts.iter().any(|text| text.contains("Reading the parser next.")),
            "dock markdown is selectable: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "cargo test -p orbit-pi"),
            "the tool card's body is selectable: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "running 42 tests"),
            "the tool result is selectable: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("done: 42 passed")),
            "the final answer is selectable: {texts:?}"
        );
        assert!(
            transcript.borrow().blocks.is_empty(),
            "the dock registers nothing with the transcript's selection state"
        );
        let prose = blocks
            .blocks
            .iter()
            .find(|block| block.text.contains("Reading the parser next."))
            .map(|block| block.bounds)
            .unwrap();
        assert!(
            (f32::from(prose.size.height) - prose_line).abs() < 0.5,
            "dock prose is one canonical line box ({prose_line}px), got {}",
            f32::from(prose.size.height)
        );
        // The row's measure is the breakout column: 700px minus the row's own
        // `Base20` padding on both sides. A drift off that token fails here.
        let pad =
            f32::from(DynamicSpacing::Base20.px(&theme::Theme::for_id(theme::ThemeKey::ORBIT)));
        assert!(
            (f32::from(prose.left()) - pad).abs() < 0.5,
            "dock prose starts at the row's padding ({pad}px), got {}",
            f32::from(prose.left())
        );
        assert!(
            (f32::from(prose.size.width) - (700. - pad * 2.)).abs() < 0.5,
            "dock prose fills the breakout column ({}px), got {}",
            700. - pad * 2.,
            f32::from(prose.size.width)
        );
        let result = blocks
            .blocks
            .iter()
            .find(|block| block.text.as_ref() == "running 42 tests")
            .map(|block| block.bounds)
            .unwrap();
        let answer = blocks
            .blocks
            .iter()
            .find(|block| block.text.contains("done: 42 passed"))
            .map(|block| block.bounds)
            .unwrap();
        drop(blocks);

        // One drag from the markdown into the tool result: dock text copies
        // across blocks, the way the transcript's does.
        let start = point(prose.left() + px(2.), prose.top() + px(6.));
        let end = point(result.right(), result.top() + px(6.));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        paint(cx);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
        paint(cx);
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(
            state.borrow().selected_text().as_deref(),
            Some("Reading the parser next.\ncargo test -p orbit-pi\nrunning 42 tests"),
            "a drag across dock rows copies them in visual order"
        );

        // "Copy Message" resolves the dock's message window, not the
        // transcript's: the result row and then the final answer. Each press
        // gets a paint first — the handlers live on the painted frame, and the
        // previous release already refreshed the window.
        let over_result = point(result.left() + px(2.), result.top() + px(6.));
        paint(cx);
        cx.simulate_mouse_down(over_result, MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(over_result, MouseButton::Right, gpui::Modifiers::none());
        let menu = state.borrow().menu.clone().expect("right-click opens the dock menu");
        assert_eq!(menu.message_text, "running 42 tests");

        let over_answer = point(answer.left() + px(2.), answer.top() + px(6.));
        paint(cx);
        cx.simulate_mouse_down(over_answer, MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(over_answer, MouseButton::Right, gpui::Modifiers::none());
        let menu = state.borrow().menu.clone().expect("the menu follows the press");
        assert_eq!(menu.message_text, final_output);
        assert!(
            transcript.borrow().menu.is_none(),
            "the transcript's menu is untouched by a dock right-click"
        );
    }
}
