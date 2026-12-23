use chrono::Local;
use fern_core::{ChecklistItem, Id, Kind, Task};
use gpui::MouseButton;
use ui::prelude::*;

use crate::i18n::{self, Strings};
use crate::task_rows;
use crate::text_input::{Changed, Mode, TextInput};

use super::{ChecklistRow, FocusTarget, OpenSubtaskContextMenu, OpenTask, StickyPaletteTokens, TaskDetail, sticky_checkbox};

// The detail pane has its own chronological presentation; never reorder the
// stored children or the main task tree.
fn sort_detail_subtasks(subtasks: &mut [Task]) {
    let open_key = |task: &Task| {
        let date = task.effective_end_date().or(task.deadline);
        let time = task.end_time.or(if task.due_date == date { task.due_time } else { None });
        (date.is_none(), date, time)
    };
    // The closed rows display the original scheduled date, not completion time.
    // Sort that same date; only undated rows fall back to their actual closure.
    let closed_key = |task: &Task, closed_at: i64| {
        let (_, date, time) = open_key(task);
        if date.is_some() {
            (date, time, closed_at)
        } else {
            let completion = chrono::DateTime::from_timestamp_millis(closed_at)
                .map(|value| value.with_timezone(&Local));
            (completion.as_ref().map(|value| value.date_naive()),
             completion.as_ref().map(|value| value.time()), closed_at)
        }
    };
    subtasks.sort_by(|left, right| {
        match (left.completed_at.or(left.wont_do_at), right.completed_at.or(right.wont_do_at)) {
            (None, None) => open_key(left).cmp(&open_key(right)),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(left_at), Some(right_at)) => closed_key(right, right_at).cmp(&closed_key(left, left_at)),
        }
    });
}

impl TaskDetail {
    pub(super) fn sync_subtasks(&mut self) {
        self.session.subtasks = match self.task_id() {
            Some(id) => self.session.store.subtasks(id).unwrap_or_default(),
            None => Vec::new(),
        };
        sort_detail_subtasks(&mut self.session.subtasks);
        let parent_id = self.session.task.as_ref().and_then(|task| task.parent_id);
        self.session.parent = parent_id.and_then(|id| self.session.store.task(id).ok().flatten());
        self.session.task_depth = self
            .task_id()
            .and_then(|id| self.session.store.task_depth(id).ok())
            .unwrap_or(0);
    }

    pub(super) fn can_add_subtask(&self) -> bool {
        !self.is_read_only()
            && self
                .session
                .task
                .as_ref()
                .is_some_and(|task| task.kind != Kind::Note && !task.is_deleted())
    }

    pub(super) fn can_link_parent(&self) -> bool {
        !self.is_read_only()
            && self
                .session
                .task
                .as_ref()
                .is_some_and(|task| task.kind != Kind::Note && !task.is_deleted())
    }

    pub(super) fn reload_current_task(&mut self) {
        if let Some(id) = self.task_id()
            && let Ok(Some(fresh)) = self.session.store.task(id)
        {
            self.session.task = Some(fresh);
        }
        self.sync_subtasks();
    }

    pub(super) fn unlink_current_parent(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.save(cx, |store, id| store.unlink_parent(id));
        self.reload_current_task();
        cx.notify();
    }

    pub(super) fn link_current_parent(&mut self, parent: Id, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.save(cx, |store, id| store.link_parent(id, parent));
        self.reload_current_task();
        cx.notify();
    }

    fn unlink_subtask(&mut self, subtask_id: Id, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.save(cx, |store, _| store.unlink_parent(subtask_id));
        self.sync_subtasks();
        cx.notify();
    }

    fn toggle_subtask(&mut self, id: Id, completed: bool, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let label = if completed {
            self.session.store.task(id).ok().flatten()
                .map(|task| i18n::t(cx).undo_completed.replace("{title}", &task.title))
                .unwrap_or_else(|| i18n::t(cx).batch_complete.to_owned())
        } else {
            i18n::t(cx).batch_reopen.to_owned()
        };
        self.save_undoable(label, cx, |store, _| {
            if completed {
                let Some(task) = store.task(id)? else { return Ok(None) };
                if task.is_completed() || task.is_deleted() { return Ok(None); }
                crate::undo::complete(store, &task).map(Some)
            } else {
                crate::undo::task_states(store, &[id], || store.set_completed(id, false))
            }
        });
        if completed {
            desktop_common::sound::play_complete(cx);
        }
        self.reload_current_task();
        cx.notify();
    }

    /// Reloads checklist items, keeping the inputs of items that still exist so that the caret
    /// does not jump while the user types.
    pub(super) fn sync_checklist(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.task_id() else {
            self.checklist.clear();
            return;
        };
        let items = self.session.draft.as_ref().map_or_else(
            || self.session.store.checklist(task).unwrap_or_default(),
            |draft| draft.checklist.clone(),
        );
        let sticky_tokens = self.sticky_tokens();
        let mut old: Vec<ChecklistRow> = std::mem::take(&mut self.checklist);
        for item in items {
            let row = match old.iter().position(|row| row.item.id == item.id) {
                Some(index) => {
                    let mut row = old.swap_remove(index);
                    if row.item.title != item.title && row.input.read(cx).text() != item.title {
                        row.input.update(cx, |input, cx| input.set_text(item.title.clone(), cx));
                    }
                    if row.item.completed != item.completed
                        && let Some(t) = sticky_tokens
                    {
                        let ink = if item.completed { t.muted } else { t.ink };
                        row.input.update(cx, |input, cx| input.set_ink_override(Some(ink), Some(t.muted), Some(t.ink), cx));
                    }
                    row.item = item;
                    row
                }
                None => self.checklist_row(item, cx),
            };
            self.checklist.push(row);
        }
        cx.notify();
    }

    fn checklist_row(&mut self, item: ChecklistItem, cx: &mut Context<Self>) -> ChecklistRow {
        let id = item.id;
        let title = item.title.clone();
        let completed = item.completed;
        let read_only = self.is_read_only();
        let sticky_tokens = self.sticky_tokens();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(Mode::Wrapped, "", cx).without_cancel();
            input.set_text(title, cx);
            input.set_read_only(read_only, cx);
            if let Some(t) = sticky_tokens {
                let ink = if completed { t.muted } else { t.ink };
                input.set_ink_override(Some(ink), Some(t.muted), Some(t.ink), cx);
            }
            input
        });
        let subscriptions = [
            cx.subscribe(&input, move |this, input, _: &Changed, cx| {
                if this.is_read_only() {
                    return;
                }
                let text = input.read(cx).text().to_owned();
                if this.edit_draft(cx, |_, draft| {
                    if let Some(item) = draft.checklist.iter_mut().find(|item| item.id == id) {
                        item.title = text.clone();
                    }
                }) {
                    return;
                }
                this.save(cx, |store, _| store.set_checklist_item_title(id, &text));
            }),
            self.editor_window.checklist(&input, id, cx),
        ];
        ChecklistRow {
            item,
            input,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn toggle_checklist_item(&mut self, id: Id, completed: bool, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        if !self.edit_draft(cx, |_, draft| {
            if let Some(item) = draft.checklist.iter_mut().find(|item| item.id == id) {
                item.completed = completed;
            }
        }) {
            let label = if completed { i18n::t(cx).batch_complete } else { i18n::t(cx).batch_reopen }.to_owned();
            self.save_undoable(label, cx, |store, _| crate::undo::checklist_states(store, &[id],
                || store.set_checklist_item_completed(id, completed)));
        }
        if completed {
            desktop_common::sound::play_complete(cx);
        }
        self.sync_checklist(cx);
    }

    fn delete_checklist_item(&mut self, id: Id, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        if !self.edit_draft(cx, |_, draft| draft.checklist.retain(|item| item.id != id)) {
            self.save_undoable(i18n::t(cx).delete.to_owned(), cx, |store, _|
                crate::undo::checklist_states(store, &[id], || store.delete_checklist_item(id)));
        }
        self.sync_checklist(cx);
    }

    fn mutate_completed_checklist(
        &mut self,
        cx: &mut Context<Self>,
        edit_draft: impl FnOnce(&mut Vec<ChecklistItem>),
        apply_store: impl FnOnce(&fern_core::Store, Vec<Id>) -> anyhow::Result<()>,
    ) {
        if self.is_read_only() {
            return;
        }
        let done_ids: Vec<Id> = self.checklist.iter().filter(|r| r.item.completed).map(|r| r.item.id).collect();
        if done_ids.is_empty() {
            return;
        }
        if !self.edit_draft(cx, |_, draft| edit_draft(&mut draft.checklist)) {
            self.save_undoable(i18n::t(cx).batch_reopen.to_owned(), cx, move |store, _|
                crate::undo::checklist_states(store, &done_ids, || apply_store(store, done_ids.clone())));
        }
        self.sync_checklist(cx);
    }

    fn uncheck_all_checklist_items(&mut self, cx: &mut Context<Self>) {
        self.mutate_completed_checklist(
            cx,
            |items| {
                for item in items {
                    item.completed = false;
                }
            },
            |store, done_ids| {
                for id in done_ids {
                    store.set_checklist_item_completed(id, false)?;
                }
                Ok(())
            },
        );
    }

    fn clear_completed_checklist_items(&mut self, cx: &mut Context<Self>) {
        self.mutate_completed_checklist(
            cx,
            |items| items.retain(|item| !item.completed),
            |store, done_ids| {
                for id in done_ids {
                    store.delete_checklist_item(id)?;
                }
                Ok(())
            },
        );
    }

    pub(super) fn start_checklist(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.show_checklist = true;
        self.editor_window.pending_focus = Some(FocusTarget::NewItem);
        cx.notify();
    }

    fn render_progress_bar(
        done: usize,
        total: usize,
        theme: &theme::Theme,
        sticky: Option<StickyPaletteTokens>,
    ) -> AnyElement {
        let ratio = if total == 0 { 0.0 } else { (done as f32 / total as f32).clamp(0.0, 1.0) };
        h_flex()
            .gap_2()
            .pb_1()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .h(px(3.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(sticky.map_or(theme.colors().border_variant, |t| t.border))
                    .child(div().h_full().w(gpui::relative(ratio)).rounded_full().bg(sticky.map_or(theme.colors().accent, |t| t.accent))),
            )
            .child(
                Label::new(format!("{done}/{total}"))
                    .size(LabelSize::XSmall)
                    .color(sticky.map_or(Color::Muted, |t| Color::Custom(t.muted))),
            )
            .into_any_element()
    }

    pub(super) fn render_checklist(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let strings = i18n::t(cx);
        let theme = cx.theme().clone();
        let sticky = self.sticky_tokens();
        let read_only = self.is_read_only();
        let total = self.checklist.len();
        let done_count = self.checklist.iter().filter(|r| r.item.completed).count();
        let muted_text = sticky.map_or(theme.colors().text_muted, |t| t.muted);
        let delete_hover = sticky.map_or(theme.status().error, |t| t.error);
        v_flex()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(total > 0, |el| {
                el.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().flex_1().min_w_0().child(Self::render_progress_bar(done_count, total, &theme, sticky)))
                        .when(done_count > 0 && !read_only, |bar| {
                            bar.child(
                                IconButton::new("checklist-uncheck-all", IconName::RotateCcw)
                                    .size(px(22.))
                                    .icon_size(IconSize::XSmall)
                                    .icon_color(sticky.map_or(Color::Muted, |t| Color::Custom(t.muted)))
                                    .when_some(sticky, |b, t| b.hover_color(t.surface))
                                    .tooltip(Tooltip::text(strings.checklist_uncheck_all))
                                    .on_click(cx.listener(|this, _, _, cx| this.uncheck_all_checklist_items(cx))),
                            )
                            .child(
                                IconButton::new("checklist-clear-completed", IconName::BrushCleaning)
                                    .size(px(22.))
                                    .icon_size(IconSize::XSmall)
                                    .icon_color(sticky.map_or(Color::Muted, |t| Color::Custom(t.muted)))
                                    .when_some(sticky, |b, t| b.hover_color(t.surface))
                                    .tooltip(Tooltip::text(strings.checklist_clear_completed))
                                    .on_click(cx.listener(|this, _, _, cx| this.clear_completed_checklist_items(cx))),
                            )
                        }),
                )
            })
            .when(!read_only, |el| {
                el.child(
                    h_flex()
                        .debug_selector(|| "task-detail-add-checklist-item".to_string())
                        .min_h(px(30.))
                        .gap_2()
                        .child(Icon::new(IconName::Plus).size(IconSize::Small).when_some(sticky, |i, t| i.color(t.muted)))
                        .child(div().flex_1().child(self.new_item.clone())),
                )
            })
            // Preserve the saved checklist order inside each group. This is
            // presentation only, not a change to the user's persisted ordering.
            .children(self.checklist.iter().filter(|row| !row.item.completed)
                .chain(self.checklist.iter().filter(|row| row.item.completed)).map(|row| {
                let id = row.item.id;
                let done = row.item.completed;
                let row_group = SharedString::from(format!("checklist-item-{id}"));
                let checkbox_id = SharedString::from(format!("item-checkbox-{id}"));
                let checkbox = if let Some(t) = sticky {
                    sticky_checkbox(checkbox_id, done, false, false, None, t)
                        .when(!read_only, |cb| {
                            cb.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_checklist_item(id, !done, cx)
                            }))
                        })
                        .into_any_element()
                } else {
                    Checkbox::new(checkbox_id)
                        .size(px(14.))
                        .toggle_state(done)
                        .when(!read_only, |cb| {
                            cb.on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_checklist_item(id, !done, cx)
                            }))
                        })
                        .into_any_element()
                };
                h_flex()
                    .id(SharedString::from(format!("item-{id}")))
                    .debug_selector(move || format!("checklist-item-{id}"))
                    .group(row_group.clone())
                    .min_h(px(30.))
                    .items_start()
                    .gap_2()
                    .py_1()
                    .child(div().mt(px(3.)).child(checkbox))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(done, |el| el.text_color(muted_text).line_through())
                            .child(row.input.clone()),
                    )
                    .when(!read_only, |el| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("item-delete-{id}")))
                                .flex_none()
                                .px_1()
                                .text_color(muted_text)
                                .opacity(if crate::touch::active() { 1. } else { 0. })
                                .group_hover(row_group, |s| s.opacity(1.))
                                .hover(move |s| s.text_color(delete_hover))
                                .cursor_pointer()
                                .tooltip(Tooltip::text(strings.delete))
                                .child("✕")
                                .on_click(cx.listener(move |this, _, _, cx| this.delete_checklist_item(id, cx))),
                        )
                    })
            }))
    }

    pub(super) fn render_subtasks(&self, strings: &'static Strings, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sticky = self.sticky_tokens();
        let can_add = self.can_add_subtask();
        let can_edit = !self.is_read_only();
        let can_menu = can_edit && self.subtask_context_menu;
        let total = self.session.subtasks.len();
        let done_count = self.session.subtasks.iter().filter(|s| s.is_completed()).count();
        let today = Local::now().date_naive();
        let countdown_dates = self.session.preferences.countdown_dates;
        v_flex()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(total > 0, |el| el.child(Self::render_progress_bar(done_count, total, &theme, sticky)))
            .when(can_add, |el| {
                el.child(
                    h_flex()
                        .debug_selector(|| "task-detail-add-subtask".to_string())
                        .min_h(px(30.))
                        .px_2()
                        .gap_2()
                        .child(Icon::new(IconName::Plus).size(IconSize::Small).when_some(sticky, |i, t| i.color(t.muted)))
                        .child(div().flex_1().child(self.subtask_input.clone())),
                )
            })
            .children(self.session.subtasks.iter().map(|subtask| {
                let id = subtask.id;
                let done = subtask.is_completed();
                let group_name = SharedString::from(format!("subtask-row-{id}"));
                let deadline_badge = task_rows::deadline_badge_with(subtask, today, countdown_dates, done, strings);
                let merge_same_day = subtask.due_date.is_some()
                    && subtask.due_date == subtask.deadline
                    && subtask.end_date.is_none_or(|e| Some(e) == subtask.due_date)
                    && subtask.due_time.is_none();
                let due = (!merge_same_day)
                    .then(|| task_rows::task_row_due_label(subtask, today, strings, countdown_dates, cx))
                    .flatten();
                let due_tone = task_rows::overdue_due_tone(subtask, today);
                let checkbox_id = SharedString::from(format!("subtask-checkbox-{id}"));
                let checkbox = if let Some(t) = sticky {
                    sticky_checkbox(
                        checkbox_id,
                        done,
                        subtask.is_wont_do(),
                        subtask.is_in_progress(),
                        t.priority_color(subtask.priority),
                        t,
                    )
                    .when(can_edit, |cb| {
                        cb.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_subtask(id, !done, cx);
                        }))
                    })
                    .into_any_element()
                } else {
                    Checkbox::new(checkbox_id)
                        .size(px(14.))
                        .toggle_state(done)
                        .in_progress(subtask.is_in_progress())
                        .dismissed(subtask.is_wont_do())
                        .tint(task_rows::priority_color(subtask.priority, &theme))
                        .when(can_edit, |cb| {
                            cb.on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_subtask(id, !done, cx);
                            }))
                        })
                        .into_any_element()
                };
                div()
                    .debug_selector(move || format!("subtask-row-{id}"))
                    .group(group_name.clone())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(can_menu, |el| {
                        el.on_mouse_down(MouseButton::Right, cx.listener(move |_, event: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(OpenSubtaskContextMenu(id, event.position));
                        }))
                    })
                    .child(
                        ListItem::new(SharedString::from(format!("subtask-{id}")))
                        .height(px(30.))
                        .when_some(sticky, |item, t| item.hover_color(t.surface))
                        .start_slot(checkbox)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .when(done, |el| el.line_through())
                                .child(
                                    Label::new(if subtask.title.is_empty() {
                                        SharedString::new_static(strings.untitled)
                                    } else {
                                        subtask.title.clone().into()
                                    })
                                    .color(if done {
                                        sticky.map_or(Color::Muted, |t| Color::Custom(t.muted))
                                    } else {
                                        sticky.map_or(Color::Default, |t| Color::Custom(t.ink))
                                    })
                                    .truncate(),
                                ),
                        )
                        .end_slot(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .when_some(due, |el, (label, overdue)| {
                                    el.child(
                                        Label::new(label)
                                            .size(LabelSize::XSmall)
                                            .color(if overdue && !done {
                                                match due_tone {
                                                    task_rows::DeadlineTone::Warning => {
                                                        sticky.map_or(Color::Warning, |t| Color::Custom(t.accent))
                                                    }
                                                    _ => sticky.map_or(Color::Error, |t| Color::Custom(t.error)),
                                                }
                                            } else {
                                                sticky.map_or(Color::Muted, |t| Color::Custom(t.muted))
                                            }),
                                    )
                                })
                                .when_some(deadline_badge, |el, (label, tone, _warning)| {
                                    let color = match tone {
                                        task_rows::DeadlineTone::Error => sticky.map_or(Color::Error, |t| Color::Custom(t.error)),
                                        task_rows::DeadlineTone::Warning => {
                                            sticky.map_or(Color::Warning, |t| Color::Custom(t.accent))
                                        }
                                        task_rows::DeadlineTone::Muted => sticky.map_or(Color::Muted, |t| Color::Custom(t.muted)),
                                    };
                                    el.child(
                                        h_flex()
                                            .gap_0p5()
                                            .items_center()
                                            .child(Icon::new(IconName::Target).size(IconSize::XSmall).color(color))
                                            .child(Label::new(label).size(LabelSize::XSmall).color(color)),
                                    )
                                })
                                .when(can_menu, |el| {
                                    el.child(
                                        div()
                                            .debug_selector(move || format!("subtask-menu-{id}"))
                                            .opacity(if crate::touch::active() { 1. } else { 0. })
                                            .group_hover(group_name.clone(), |s| s.opacity(1.))
                                            .child(
                                                IconButton::new(SharedString::from(format!("subtask-menu-btn-{id}")), IconName::Ellipsis)
                                                    .size(px(22.))
                                                    .icon_size(IconSize::XSmall)
                                                    .icon_color(Color::Muted)
                                                    .on_click(cx.listener(move |_, event: &gpui::ClickEvent, _, cx| {
                                                        cx.stop_propagation();
                                                        cx.emit(OpenSubtaskContextMenu(id, event.position()));
                                                    })),
                                            ),
                                    )
                                })
                                .when(can_edit, |el| {
                                    el.child(
                                        div()
                                            .debug_selector(move || format!("subtask-unlink-{id}"))
                                            .opacity(if crate::touch::active() { 1. } else { 0. })
                                            .group_hover(group_name.clone(), |s| s.opacity(1.))
                                            .child(
                                                IconButton::new(SharedString::from(format!("subtask-unlink-btn-{id}")), IconName::X)
                                                    .size(px(22.))
                                                    .icon_size(IconSize::XSmall)
                                                    .icon_color(sticky.map_or(Color::Muted, |t| Color::Custom(t.muted)))
                                                    .when_some(sticky, |b, t| b.hover_color(t.surface))
                                                    .tooltip(Tooltip::text(strings.unlink_parent))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.unlink_subtask(id, cx);
                                                    })),
                                            ),
                                    )
                                })
                                .child(Icon::new(IconName::ChevronRight).size(IconSize::XSmall).when_some(sticky, |i, t| i.color(t.muted))),
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(OpenTask(id));
                        })),
                )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, NaiveTime, TimeZone};
    use fern_core::Store;

    #[test]
    fn custom_detail_subtasks_sort_by_original_finish_and_undated_completion() {
        let store = Store::open_in_memory().unwrap();
        let parent = store.add_task("Parent").unwrap();
        let late = store.add_subtask(parent.id, "Late").unwrap();
        let completed_latest = store.add_subtask(parent.id, "Completed latest").unwrap();
        let undated = store.add_subtask(parent.id, "Undated").unwrap();
        let ranged = store.add_subtask(parent.id, "Range").unwrap();
        let completed_oldest = store.add_subtask(parent.id, "Completed oldest").unwrap();
        let early = store.add_subtask(parent.id, "Early").unwrap();
        let hard_deadline = store.add_subtask(parent.id, "Deadline only").unwrap();
        let afternoon = store.add_subtask(parent.id, "Afternoon").unwrap();
        let completed_undated = store.add_subtask(parent.id, "Completed without date").unwrap();

        let day = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        store.set_due(late.id, Some(day(29)), None).unwrap();
        store.set_due(ranged.id, Some(day(1)), None).unwrap();
        store.set_due_end_parts(ranged.id, Some(day(27)), None).unwrap();
        store.set_due(early.id, Some(day(24)), NaiveTime::from_hms_opt(9, 0, 0)).unwrap();
        store.set_due(afternoon.id, Some(day(24)), NaiveTime::from_hms_opt(14, 0, 0)).unwrap();
        store.set_deadline(hard_deadline.id, Some(day(25))).unwrap();
        // Completion order is intentionally unlike both creation order and planned dates.
        store.set_due(completed_latest.id, Some(day(1)), None).unwrap();
        store.set_due(completed_oldest.id, Some(day(31)), None).unwrap();
        store.set_completed(completed_latest.id, true).unwrap();
        store.set_completed_at(completed_latest.id, 2000).unwrap();
        store.set_completed(completed_oldest.id, true).unwrap();
        store.set_completed_at(completed_oldest.id, 1000).unwrap();
        store.set_completed(completed_undated.id, true).unwrap();
        let completed_at = Local.with_ymd_and_hms(2026, 12, 26, 12, 0, 0).single().unwrap().timestamp_millis();
        store.set_completed_at(completed_undated.id, completed_at).unwrap();

        let ids = |tasks: &[Task]| tasks.iter().map(|task| task.id).collect::<Vec<_>>();
        let mut detail = store.subtasks(parent.id).unwrap();
        let original_order = ids(&detail);
        sort_detail_subtasks(&mut detail);
        assert_eq!(ids(&detail), [
            early.id, afternoon.id, hard_deadline.id, ranged.id, late.id, undated.id,
            completed_oldest.id, completed_undated.id, completed_latest.id,
        ]);
        assert_eq!(ids(&store.subtasks(parent.id).unwrap()), original_order);

        // A newly completed task joins the closed group by original scheduled date; reopening it restores
        // its chronological position among the open children.
        store.set_completed(early.id, true).unwrap();
        store.set_completed_at(early.id, 3000).unwrap();
        let mut detail = store.subtasks(parent.id).unwrap();
        sort_detail_subtasks(&mut detail);
        assert_eq!(ids(&detail.iter().filter(|task| task.is_completed()).cloned().collect::<Vec<_>>()),
            [completed_oldest.id, completed_undated.id, early.id, completed_latest.id]);
        store.set_completed(early.id, false).unwrap();
        let mut detail = store.subtasks(parent.id).unwrap();
        sort_detail_subtasks(&mut detail);
        assert_eq!(detail.first().unwrap().id, early.id);
    }
}
