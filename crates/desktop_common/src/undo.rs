//! "Undo" after completing or deleting a task: what to revert and how.

use anyhow::Result;
use chrono::NaiveDate;
use fern_core::{Horizon, Id, List, Store, Task};
use fern_core::store::{ChecklistUndoChange, TaskUndoChange};

/// A project's parent and neighboring active siblings, used to restore exact sibling order on Undo/Redo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectSlot {
    pub parent: Option<Id>,
    /// Active sibling that immediately preceded this project under `parent`.
    pub after_sibling: Option<Id>,
    /// Active sibling that immediately followed this project under `parent`.
    pub before_sibling: Option<Id>,
}

impl ProjectSlot {
    /// Captures `id`'s current parent and neighboring active siblings in `lists`.
    pub fn of(lists: &[List], id: Id) -> Option<Self> {
        let list = lists.iter().find(|l| l.id == id)?;
        let parent = list.parent_id;
        let siblings: Vec<Id> = lists
            .iter()
            .filter(|l| !l.archived && l.parent_id == parent)
            .map(|l| l.id)
            .collect();
        let pos = siblings.iter().position(|&s| s == id);
        let after_sibling = pos.and_then(|i| i.checked_sub(1)).map(|i| siblings[i]);
        let before_sibling = pos.and_then(|i| siblings.get(i + 1).copied());
        Some(Self { parent, after_sibling, before_sibling })
    }

    /// Resolves the best `(target_sibling, after)` anchor against the current `lists` snapshot.
    fn resolve_anchor(&self, lists: &[List], id: Id) -> Option<(Id, bool)> {
        let is_active_sibling = |sid: Id| {
            sid != id
                && lists
                    .iter()
                    .any(|l| l.id == sid && !l.archived && l.parent_id == self.parent)
        };
        if let Some(next) = self.before_sibling.filter(|&sid| is_active_sibling(sid)) {
            return Some((next, false));
        }
        if let Some(prev) = self.after_sibling.filter(|&sid| is_active_sibling(sid)) {
            return Some((prev, true));
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoAction {
    /// The task was completed, along with any open subtasks completed in the same cascade.
    Reopen { id: Id, states: Vec<TaskUndoChange> },
    /// A task family status changed (trash, restore, reopen or Won't Do).
    TaskStates(Vec<TaskUndoChange>),
    ChecklistStates(Vec<ChecklistUndoChange>),
    /// Multiple operations are one transaction and one Undo.
    Batch(Vec<UndoAction>),
    /// The task went to the trash.
    Restore(Id),
    /// A repeating task was completed: its completed copy goes and its dates/horizon/deadline/state come back.
    ReopenRepeat {
        id: Id,
        copy: Id,
        due: Option<NaiveDate>,
        end: Option<NaiveDate>,
        start: Option<NaiveDate>,
        horizon: Option<Horizon>,
        deadline: Option<NaiveDate>,
        repeat: Option<fern_core::Recurrence>,
        states: Vec<TaskUndoChange>,
        expected_before: String,
        expected_after: String,
    },
    /// A task's horizon assignment changed (e.g., rollover or drag-and-drop).
    RestoreHorizon {
        id: Id,
        before: Option<Horizon>,
        after: Option<Horizon>,
    },
    /// A task's hard deadline changed.
    RestoreDeadline {
        id: Id,
        before: Option<NaiveDate>,
        after: Option<NaiveDate>,
    },
    /// A completed task's completion timestamp changed.
    RestoreCompletedAt {
        id: Id,
        before: i64,
        after: i64,
    },
    /// A project was reparented (e.g. indented, outdented, or dragged in the tree).
    RestoreProjectParent {
        id: Id,
        before: ProjectSlot,
        after: ProjectSlot,
    },
    /// A project's description (`notes`) changed.
    RestoreProjectNotes {
        id: Id,
        before: String,
        after: String,
    },
}

impl UndoAction {
    pub fn apply(&self, store: &Store) -> Result<()> {
        match self {
            Self::Reopen { states, .. } | Self::TaskStates(states) => store.apply_task_undo(states, false),
            Self::ChecklistStates(states) => store.apply_checklist_undo(states, false),
            Self::Batch(actions) => store.task_undo_transaction(|| {
                for action in actions.iter().rev() {
                    action.apply(store)?;
                }
                Ok(())
            }),
            Self::Restore(id) => store.restore_task(*id),
            Self::ReopenRepeat { id, copy, due, end, start: _, horizon, deadline, repeat, states, expected_after, .. } => {
                store.task_undo_transaction(|| {
                anyhow::ensure!(&store.repeat_undo_guard(&[*id, *copy])? == expected_after,
                    "The repeating task or completed occurrence changed. Undo was not applied.");
                // Never delete the completed copy if the repeating parent was purged or deleted.
                let Some(parent) = store.task(*id)? else {
                    return Ok(());
                };
                if parent.is_deleted() {
                    return Ok(());
                }
                store.undo_repeat_full(*id, *copy, *due, *end, *horizon, *deadline, repeat.as_ref())?;
                store.apply_task_undo(states, false)
                })
            }
            Self::RestoreHorizon { id, before, after } => {
                let Some(task) = store.task(*id)? else {
                    return Ok(());
                };
                if task.is_deleted() {
                    return Ok(());
                }
                anyhow::ensure!(task.horizon == *after, "The task horizon changed. Undo was not applied.");
                store.set_horizon(*id, *before)
            }
            Self::RestoreDeadline { id, before, after } => {
                let Some(task) = store.task(*id)? else {
                    return Ok(());
                };
                if task.is_deleted() {
                    return Ok(());
                }
                anyhow::ensure!(task.deadline == *after, "The task deadline changed. Undo was not applied.");
                store.set_deadline(*id, *before)
            }
            Self::RestoreCompletedAt { id, before, after } => {
                let Some(task) = store.task(*id)? else {
                    return Ok(());
                };
                if task.is_deleted() || !task.is_completed() {
                    return Ok(());
                }
                anyhow::ensure!(task.completed_at == Some(*after), "The completion date changed. Undo was not applied.");
                store.set_completed_at(*id, *before)
            }
            Self::RestoreProjectParent { id, before, after } => {
                let lists = store.lists()?;
                if !lists.iter().any(|l| l.id == *id && l.parent_id == after.parent) {
                    return Ok(());
                }
                if let Some(pid) = before.parent
                    && !lists.iter().any(|l| l.id == pid)
                {
                    return Ok(());
                }
                if fern_core::ListTree::build(&lists).would_cycle(*id, before.parent) {
                    return Ok(());
                }
                let anchor = before.resolve_anchor(&lists, *id);
                store.move_list_in_tree(*id, before.parent, anchor)
            }
            Self::RestoreProjectNotes { id, before, after } => {
                if !store.lists()?.iter().any(|l| l.id == *id && &l.notes == after) {
                    return Ok(());
                }
                store.set_list_notes(*id, before)
            }
        }
    }

    /// Re-applies the original completion or deletion after an undo, returning a fresh `UndoAction`.
    pub fn redo(&self, store: &Store) -> Result<Option<Self>> {
        match self {
            Self::Reopen { states, .. } | Self::TaskStates(states) => {
                store.apply_task_undo(states, true)?;
                Ok(Some(self.clone()))
            }
            Self::ChecklistStates(states) => {
                store.apply_checklist_undo(states, true)?;
                Ok(Some(self.clone()))
            }
            Self::Batch(actions) => store.task_undo_transaction(|| {
                let mut redone = Vec::with_capacity(actions.len());
                for action in actions {
                    redone.push(action.redo(store)?.ok_or_else(|| anyhow::anyhow!("A task changed. Redo was not applied."))?);
                }
                Ok(Some(Self::Batch(redone)))
            }),
            Self::ReopenRepeat { id, copy, due, end, start, horizon, deadline, expected_before, .. } => {
                let Some(task) = store.task(*id)? else { return Ok(None) };
                if task.is_deleted() || task.is_completed() {
                    return Ok(None);
                }
                // Guard against double-advancing when the repeating task was never undone
                // or has already moved past its pre-completion dates/horizon/deadline.
                if store.task(*copy)?.is_some()
                    || task.due_date != *due
                    || task.end_date != *end
                    || task.start_date != *start
                    || task.horizon != *horizon
                    || task.deadline != *deadline
                    || &store.repeat_undo_guard(&[*id])? != expected_before
                {
                    return Ok(None);
                }
                Ok(Some(complete(store, &task)?))
            }
            Self::Restore(id) => {
                let Some(task) = store.task(*id)? else { return Ok(None) };
                if task.is_deleted() {
                    return Ok(None);
                }
                store.delete_task(*id)?;
                Ok(Some(Self::Restore(*id)))
            }
            Self::RestoreHorizon { id, before, after } => {
                let Some(task) = store.task(*id)? else { return Ok(None) };
                if task.is_deleted() || task.horizon != *before {
                    return Ok(None);
                }
                store.set_horizon(*id, *after)?;
                Ok(Some(Self::RestoreHorizon {
                    id: *id,
                    before: *before,
                    after: *after,
                }))
            }
            Self::RestoreDeadline { id, before, after } => {
                let Some(task) = store.task(*id)? else { return Ok(None) };
                if task.is_deleted() || task.deadline != *before {
                    return Ok(None);
                }
                store.set_deadline(*id, *after)?;
                Ok(Some(Self::RestoreDeadline {
                    id: *id,
                    before: *before,
                    after: *after,
                }))
            }
            Self::RestoreCompletedAt { id, before, after } => {
                let Some(task) = store.task(*id)? else { return Ok(None) };
                if task.is_deleted() || task.completed_at != Some(*before) {
                    return Ok(None);
                }
                store.set_completed_at(*id, *after)?;
                Ok(Some(Self::RestoreCompletedAt {
                    id: *id,
                    before: *before,
                    after: *after,
                }))
            }
            Self::RestoreProjectParent { id, before, after } => {
                let lists = store.lists()?;
                let Some(list) = lists.iter().find(|l| l.id == *id) else {
                    return Ok(None);
                };
                if before.parent != after.parent {
                    if list.parent_id != before.parent {
                        return Ok(None);
                    }
                } else if ProjectSlot::of(&lists, *id) != Some(*before) {
                    return Ok(None);
                }
                if let Some(pid) = after.parent
                    && !lists.iter().any(|l| l.id == pid)
                {
                    return Ok(None);
                }
                if fern_core::ListTree::build(&lists).would_cycle(*id, after.parent) {
                    return Ok(None);
                }
                let anchor = after.resolve_anchor(&lists, *id);
                store.move_list_in_tree(*id, after.parent, anchor)?;
                Ok(Some(Self::RestoreProjectParent {
                    id: *id,
                    before: *before,
                    after: *after,
                }))
            }
            Self::RestoreProjectNotes { id, before, after } => {
                let lists = store.lists()?;
                let Some(list) = lists.iter().find(|l| l.id == *id) else {
                    return Ok(None);
                };
                if list.notes != *before {
                    return Ok(None);
                }
                store.set_list_notes(*id, after)?;
                Ok(Some(Self::RestoreProjectNotes {
                    id: *id,
                    before: before.clone(),
                    after: after.clone(),
                }))
            }
        }
    }
}

/// Completes a task and returns how to undo it; `task` is its state before.
pub fn complete(store: &Store, task: &Task) -> Result<UndoAction> {
    store.task_undo_transaction(|| {
        let task = store.task(task.id)?.ok_or_else(|| anyhow::anyhow!("Task no longer exists"))?;
        let expected_before = if task.repeat.is_some() { store.repeat_undo_guard(&[task.id])? } else { String::new() };
        let ((copy, _), states) = store.capture_task_undo(&[task.id], || store.complete_with_cascaded(task.id, true))?;
        Ok(match copy {
            Some(copy) => UndoAction::ReopenRepeat {
                id: task.id,
                copy,
                due: task.due_date,
                end: task.end_date,
                start: task.start_date,
                horizon: task.horizon,
                deadline: task.deadline,
                repeat: task.repeat.clone(),
                states,
                expected_before,
                expected_after: store.repeat_undo_guard(&[task.id, copy])?,
            },
            None => UndoAction::Reopen { id: task.id, states },
        })
    })
}

/// Record only actual status changes. A no-op must not replace the previous Undo.
pub fn task_states(
    store: &Store,
    ids: &[Id],
    action: impl FnOnce() -> Result<()>,
) -> Result<Option<UndoAction>> {
    let (_, states) = store.capture_task_undo(ids, action)?;
    Ok((!states.is_empty()).then_some(UndoAction::TaskStates(states)))
}

pub fn checklist_states(
    store: &Store, ids: &[Id], action: impl FnOnce() -> Result<()>,
) -> Result<Option<UndoAction>> {
    let states = store.capture_checklist_undo(ids, action)?;
    Ok((!states.is_empty()).then_some(UndoAction::ChecklistStates(states)))
}

/// Treat a multi-selection as one logical operation, using the existing recurrence handling.
pub fn complete_many(store: &Store, ids: &[Id], completed: bool) -> Result<Option<UndoAction>> {
    if !completed {
        return task_states(store, ids, || store.batch_complete(ids, false));
    }
    store.task_undo_transaction(|| {
        let mut actions = Vec::new();
        // A selected ancestor already closes its descendants. Do not separately
        // advance a recurring child and then close its new occurrence again.
        let selected: std::collections::HashSet<_> = ids.iter().copied().collect();
        for &id in ids {
            if store.ancestors(id)?.iter().any(|parent| selected.contains(parent)) { continue; }
            let Some(task) = store.task(id)? else { continue };
            if !task.is_completed() && !task.is_deleted() {
                actions.push(complete(store, &task)?);
            }
        }
        Ok((!actions.is_empty()).then_some(UndoAction::Batch(actions)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_reverts() {
        let store = Store::open_in_memory().unwrap();
        let task = store.add_task("water the plants").unwrap();
        complete(&store, &task).unwrap().apply(&store).unwrap();
        assert!(!store.task(task.id).unwrap().unwrap().is_completed());
        store.delete_task(task.id).unwrap();
        UndoAction::Restore(task.id).apply(&store).unwrap();
        assert!(!store.task(task.id).unwrap().unwrap().is_deleted());

        let day = NaiveDate::from_ymd_opt(2026, 10, 18).unwrap();
        store.set_due(task.id, Some(day), None).unwrap();
        store.set_repeat(task.id, Some(fern_core::Recurrence::new(fern_core::Frequency::Weekly, 1)), day).unwrap();
        let before = store.task(task.id).unwrap().unwrap();
        let undo = complete(&store, &before).unwrap();
        assert!(matches!(undo, UndoAction::ReopenRepeat { .. }));
        undo.apply(&store).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().due_date, Some(day));
        assert_eq!(store.tasks().unwrap().iter().filter(|t| t.is_completed()).count(), 0);

        let redone = undo.redo(&store).unwrap().unwrap();
        assert!(matches!(redone, UndoAction::ReopenRepeat { .. }));
        assert_eq!(store.tasks().unwrap().iter().filter(|t| t.is_completed()).count(), 1);
        redone.apply(&store).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().due_date, Some(day));
    }

    #[test]
    fn undo_reopens_only_newly_cascaded_subtasks() {
        let store = Store::open_in_memory().unwrap();
        let parent = store.add_task("parent").unwrap();
        let open_child = store.add_subtask(parent.id, "open child").unwrap();
        let done_child = store.add_subtask(parent.id, "already done").unwrap();
        store.set_completed(done_child.id, true).unwrap();

        let before = store.task(parent.id).unwrap().unwrap();
        let undo = complete(&store, &before).unwrap();
        assert!(store.task(parent.id).unwrap().unwrap().is_completed());
        assert!(store.task(open_child.id).unwrap().unwrap().is_completed());
        assert!(store.task(done_child.id).unwrap().unwrap().is_completed());

        undo.apply(&store).unwrap();
        assert!(!store.task(parent.id).unwrap().unwrap().is_completed());
        assert!(!store.task(open_child.id).unwrap().unwrap().is_completed());
        assert!(store.task(done_child.id).unwrap().unwrap().is_completed());
    }

    #[test]
    fn undo_repeat_preserves_in_progress_and_snooze_and_guards_purged_parent() {
        let store = Store::open_in_memory().unwrap();
        let task = store.add_task("Standup").unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 10, 18).unwrap();
        let snooze = day.and_hms_opt(14, 30, 0).unwrap();
        store.set_due(task.id, Some(day), None).unwrap();
        store
            .set_repeat(task.id, Some(fern_core::Recurrence::new(fern_core::Frequency::Daily, 1)), day)
            .unwrap();
        store.set_in_progress(task.id, true).unwrap();
        store.snooze_task(task.id, snooze).unwrap();

        let before = store.task(task.id).unwrap().unwrap();
        assert!(before.is_in_progress());
        assert_eq!(before.snoozed_until, Some(snooze));

        let undo = complete(&store, &before).unwrap();
        let after_complete = store.task(task.id).unwrap().unwrap();
        assert!(!after_complete.is_in_progress());
        assert_eq!(after_complete.snoozed_until, None);

        // Undo restores due date, in_progress_at, and snoozed_until.
        undo.apply(&store).unwrap();
        let restored = store.task(task.id).unwrap().unwrap();
        assert_eq!(restored.due_date, Some(day));
        assert!(restored.is_in_progress());
        assert_eq!(restored.snoozed_until, Some(snooze));

        // Guard: if the repeating parent was purged, undo_repeat must NOT delete the completed copy.
        let undo2 = complete(&store, &restored).unwrap();
        let copy_id = match &undo2 {
            UndoAction::ReopenRepeat { copy, .. } => *copy,
            other => panic!("expected ReopenRepeat, got {other:?}"),
        };
        store.delete_task(task.id).unwrap();
        store.purge_task(task.id).unwrap();
        assert!(store.task(task.id).unwrap().is_none());
        assert!(undo2.apply(&store).is_err());
        assert!(
            store.task(copy_id).unwrap().is_some(),
            "completed copy must not be deleted when parent was purged"
        );
    }

    #[test]
    fn redo_does_not_double_advance_already_completed_repeating_task() {
        let store = Store::open_in_memory().unwrap();
        let task = store.add_task("Pay rent").unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 10, 18).unwrap();
        store.set_due(task.id, Some(day), None).unwrap();
        store
            .set_repeat(task.id, Some(fern_core::Recurrence::new(fern_core::Frequency::Weekly, 1)), day)
            .unwrap();
        let before = store.task(task.id).unwrap().unwrap();
        let undo = complete(&store, &before).unwrap();
        let next_due = store.task(task.id).unwrap().unwrap().due_date;
        assert!(next_due > Some(day));

        // Calling redo without undoing first must NOT advance the task a second time.
        assert!(undo.redo(&store).unwrap().is_none());
        assert_eq!(store.task(task.id).unwrap().unwrap().due_date, next_due);
        assert_eq!(store.tasks().unwrap().iter().filter(|t| t.is_completed()).count(), 1);

        // After undoing, redo succeeds once, then a second redo is a no-op.
        undo.apply(&store).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().due_date, Some(day));
        let redone = undo.redo(&store).unwrap();
        assert!(redone.is_some());
        assert_eq!(store.task(task.id).unwrap().unwrap().due_date, next_due);
        assert!(undo.redo(&store).unwrap().is_none());
        assert_eq!(store.task(task.id).unwrap().unwrap().due_date, next_due);
    }

    #[test]
    fn undo_and_redo_work_for_start_date_only_repeating_task() {
        let store = Store::open_in_memory().unwrap();
        let today = chrono::Local::now().date_naive();
        let tomorrow = today + chrono::Duration::days(1);
        let task = store
            .create_task(
                fern_core::TaskDraft {
                    title: "Things habit".into(),
                    start_date: Some(today),
                    repeat: Some(fern_core::Recurrence::new(fern_core::Frequency::Daily, 1)),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let undo = complete(&store, &task).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().start_date, Some(tomorrow));
        // Double redo before undo must be a no-op.
        assert!(undo.redo(&store).unwrap().is_none());
        // Undo restores start_date back to today.
        undo.apply(&store).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().start_date, Some(today));
        // Redo re-advances cleanly.
        let redone = undo.redo(&store).unwrap().expect("redo must re-advance");
        assert_eq!(store.task(task.id).unwrap().unwrap().start_date, Some(tomorrow));
        // Second redo is guarded by start_date mismatch even if copy were deleted.
        assert!(redone.redo(&store).unwrap().is_none());
    }

    #[test]
    fn undo_and_redo_work_for_repeating_horizon_task_and_restore_horizon() {
        let store = Store::open_in_memory().unwrap();
        let w48 = Horizon::Week { year: 2026, week: 48 };
        let w49 = Horizon::Week { year: 2026, week: 49 };
        let task = store
            .create_task(
                fern_core::TaskDraft {
                    title: "Weekly horizon habit".into(),
                    horizon: Some(w48),
                    repeat: Some(fern_core::Recurrence::new(fern_core::Frequency::Weekly, 1)),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let undo = complete(&store, &task).unwrap();
        assert!(matches!(undo, UndoAction::ReopenRepeat { horizon: Some(h), .. } if h == w48));
        assert_eq!(store.task(task.id).unwrap().unwrap().horizon, Some(w49));

        // Double redo before undo must be a no-op.
        assert!(undo.redo(&store).unwrap().is_none());

        // Undo restores horizon back to W48 and removes completed copy.
        undo.apply(&store).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().horizon, Some(w48));
        assert_eq!(store.tasks().unwrap().iter().filter(|t| t.is_completed()).count(), 0);

        // Redo advances cleanly back to W49.
        let redone = undo.redo(&store).unwrap().expect("redo must advance horizon repeat");
        assert_eq!(store.task(task.id).unwrap().unwrap().horizon, Some(w49));
        assert!(redone.redo(&store).unwrap().is_none());

        // RestoreHorizon undo/redo roundtrip.
        let m12 = Horizon::Month { year: 2026, month: 12 };
        let move_task = store.add_task("Horizon move").unwrap();
        store.set_horizon(move_task.id, Some(m12)).unwrap();
        let restore = UndoAction::RestoreHorizon {
            id: move_task.id,
            before: None,
            after: Some(m12),
        };
        restore.apply(&store).unwrap();
        assert_eq!(store.task(move_task.id).unwrap().unwrap().horizon, None);
        let redone_move = restore.redo(&store).unwrap().expect("redo must reapply horizon");
        assert_eq!(store.task(move_task.id).unwrap().unwrap().horizon, Some(m12));
        // Redo again without undo is guarded.
        assert!(redone_move.redo(&store).unwrap().is_none());
    }

    #[test]
    fn restore_deadline_and_repeat_undo_redo_preserve_deadline() {
        let store = Store::open_in_memory().unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();

        let t = store.add_task("Tax filing").unwrap();
        store.set_deadline(t.id, Some(d2)).unwrap();
        let action = UndoAction::RestoreDeadline {
            id: t.id,
            before: Some(d1),
            after: Some(d2),
        };
        action.apply(&store).unwrap();
        assert_eq!(store.task(t.id).unwrap().unwrap().deadline, Some(d1));

        let redone = action.redo(&store).unwrap().expect("redo reapplies deadline");
        assert_eq!(store.task(t.id).unwrap().unwrap().deadline, Some(d2));
        // Second redo without undo is a no-op because current deadline already matches after.
        assert!(redone.redo(&store).unwrap().is_none());

        // Repeating task completion shifts deadline and undo/redo restores it.
        let rep = store.add_task("Weekly report").unwrap();
        store.set_due(rep.id, Some(d1), None).unwrap();
        store.set_deadline(rep.id, Some(d2)).unwrap();
        store
            .set_repeat(rep.id, Some(fern_core::Recurrence::new(fern_core::Frequency::Weekly, 1)), d1)
            .unwrap();
        let before = store.task(rep.id).unwrap().unwrap();
        let undo = complete(&store, &before).unwrap();
        assert_eq!(
            store.task(rep.id).unwrap().unwrap().deadline,
            Some(d2 + chrono::Duration::days(7))
        );
        undo.apply(&store).unwrap();
        assert_eq!(store.task(rep.id).unwrap().unwrap().deadline, Some(d2));
        let redone_rep = undo.redo(&store).unwrap().expect("redo advances repeating deadline");
        assert_eq!(
            store.task(rep.id).unwrap().unwrap().deadline,
            Some(d2 + chrono::Duration::days(7))
        );
        redone_rep.apply(&store).unwrap();
        assert_eq!(store.task(rep.id).unwrap().unwrap().deadline, Some(d2));
    }

    #[test]
    fn restore_project_parent_and_notes_undo_redo_and_guards() {
        let store = Store::open_in_memory().unwrap();
        let parent = store
            .add_list(&fern_core::ListDraft { name: "Parent".into(), ..Default::default() })
            .unwrap();
        let child = store
            .add_list(&fern_core::ListDraft { name: "Child".into(), ..Default::default() })
            .unwrap();
        let before_slot = ProjectSlot::of(&store.lists().unwrap(), child.id).unwrap();
        store.set_list_parent(child.id, Some(parent.id)).unwrap();
        let after_slot = ProjectSlot::of(&store.lists().unwrap(), child.id).unwrap();

        let parent_undo = UndoAction::RestoreProjectParent {
            id: child.id,
            before: before_slot,
            after: after_slot,
        };
        // Redo without undo is a no-op because parent_id already equals after.
        assert!(parent_undo.redo(&store).unwrap().is_none());
        // Undo moves child back to root.
        parent_undo.apply(&store).unwrap();
        assert_eq!(
            store.lists().unwrap().into_iter().find(|l| l.id == child.id).unwrap().parent_id,
            None
        );
        // Redo nests child back under parent.
        let redone = parent_undo.redo(&store).unwrap().expect("redo must reparent");
        assert_eq!(
            store.lists().unwrap().into_iter().find(|l| l.id == child.id).unwrap().parent_id,
            Some(parent.id)
        );
        // Cycle guard: if parent is moved under child in the meantime, undo/redo safely no-ops.
        store.set_list_parent(child.id, None).unwrap();
        store.set_list_parent(parent.id, Some(child.id)).unwrap();
        assert!(redone.redo(&store).unwrap().is_none());
        let stale_cycle = UndoAction::RestoreProjectParent {
            id: child.id,
            before: ProjectSlot { parent: Some(parent.id), after_sibling: None, before_sibling: None },
            after: ProjectSlot { parent: None, after_sibling: None, before_sibling: None },
        };
        stale_cycle.apply(&store).unwrap();
        assert_eq!(
            store.lists().unwrap().into_iter().find(|l| l.id == child.id).unwrap().parent_id,
            None
        );

        // RestoreProjectNotes undo/redo roundtrip + deleted-list guard.
        store.set_list_notes(child.id, "New project brief").unwrap();
        let notes_undo = UndoAction::RestoreProjectNotes {
            id: child.id,
            before: String::new(),
            after: "New project brief".into(),
        };
        assert!(notes_undo.redo(&store).unwrap().is_none());
        notes_undo.apply(&store).unwrap();
        assert_eq!(
            store.lists().unwrap().into_iter().find(|l| l.id == child.id).unwrap().notes,
            ""
        );
        let redone_notes = notes_undo.redo(&store).unwrap().expect("redo must restore notes");
        assert_eq!(
            store.lists().unwrap().into_iter().find(|l| l.id == child.id).unwrap().notes,
            "New project brief"
        );
        store.delete_list(child.id).unwrap();
        redone_notes.apply(&store).unwrap();
        assert!(redone_notes.redo(&store).unwrap().is_none());
    }

    #[test]
    fn restore_project_parent_preserves_exact_sibling_order_on_undo_and_redo() {
        let store = Store::open_in_memory().unwrap();
        let add = |name: &str, parent_id: Option<Id>| {
            store
                .add_list(&fern_core::ListDraft { name: name.into(), parent_id, ..Default::default() })
                .unwrap()
        };
        let root_a = add("Root A", None);
        let root_b = add("Root B", None);
        let root_c = add("Root C", None);
        let a1 = add("A1", Some(root_a.id));
        let a2 = add("A2", Some(root_a.id));
        let a3 = add("A3", Some(root_a.id));

        let siblings_of = |parent: Option<Id>| -> Vec<Id> {
            store
                .lists()
                .unwrap()
                .into_iter()
                .filter(|l| !l.archived && l.parent_id == parent)
                .map(|l| l.id)
                .collect()
        };

        // 1. Move middle root (Root B) between A1 and A2 under Root A.
        let before = ProjectSlot::of(&store.lists().unwrap(), root_b.id).unwrap();
        store.move_list_in_tree(root_b.id, Some(root_a.id), Some((a2.id, false))).unwrap();
        let after = ProjectSlot::of(&store.lists().unwrap(), root_b.id).unwrap();
        assert_eq!(siblings_of(None), vec![root_a.id, root_c.id]);
        assert_eq!(siblings_of(Some(root_a.id)), vec![a1.id, root_b.id, a2.id, a3.id]);

        let undo = UndoAction::RestoreProjectParent { id: root_b.id, before, after };
        undo.apply(&store).unwrap();
        assert_eq!(siblings_of(None), vec![root_a.id, root_b.id, root_c.id]);
        assert_eq!(siblings_of(Some(root_a.id)), vec![a1.id, a2.id, a3.id]);

        let redone = undo.redo(&store).unwrap().expect("redo restores exact middle slot");
        assert_eq!(siblings_of(None), vec![root_a.id, root_c.id]);
        assert_eq!(siblings_of(Some(root_a.id)), vec![a1.id, root_b.id, a2.id, a3.id]);
        redone.apply(&store).unwrap();
        assert_eq!(siblings_of(None), vec![root_a.id, root_b.id, root_c.id]);

        // 2. Outdent first child (A1) to root (immediately after Root A, before Root B).
        let before_first = ProjectSlot::of(&store.lists().unwrap(), a1.id).unwrap();
        assert!(store.outdent_list(a1.id).unwrap());
        let after_first = ProjectSlot::of(&store.lists().unwrap(), a1.id).unwrap();
        assert_eq!(siblings_of(None), vec![root_a.id, a1.id, root_b.id, root_c.id]);
        assert_eq!(siblings_of(Some(root_a.id)), vec![a2.id, a3.id]);

        let undo_first = UndoAction::RestoreProjectParent {
            id: a1.id,
            before: before_first,
            after: after_first,
        };
        undo_first.apply(&store).unwrap();
        assert_eq!(siblings_of(Some(root_a.id)), vec![a1.id, a2.id, a3.id]);
        assert_eq!(siblings_of(None), vec![root_a.id, root_b.id, root_c.id]);

        let redone_first = undo_first.redo(&store).unwrap().expect("redo restores exact root slot");
        assert_eq!(siblings_of(None), vec![root_a.id, a1.id, root_b.id, root_c.id]);
        assert_eq!(siblings_of(Some(root_a.id)), vec![a2.id, a3.id]);
        redone_first.apply(&store).unwrap();
        assert_eq!(siblings_of(Some(root_a.id)), vec![a1.id, a2.id, a3.id]);

        // 3. Fallback when following sibling was deleted: still anchors right after preceding sibling.
        let before_mid = ProjectSlot::of(&store.lists().unwrap(), a2.id).unwrap();
        assert!(store.outdent_list(a2.id).unwrap());
        let after_mid = ProjectSlot::of(&store.lists().unwrap(), a2.id).unwrap();
        store.delete_list(a3.id).unwrap();
        let a4 = add("A4", Some(root_a.id));
        let undo_mid = UndoAction::RestoreProjectParent {
            id: a2.id,
            before: before_mid,
            after: after_mid,
        };
        undo_mid.apply(&store).unwrap();
        assert_eq!(siblings_of(Some(root_a.id)), vec![a1.id, a2.id, a4.id]);
    }

    #[test]
    fn restore_completed_at_undoes_and_redoes_only_while_completed() {
        let store = Store::open_in_memory().unwrap();
        let task = store.add_task("Ship release").unwrap();
        store.set_completed(task.id, true).unwrap();
        let before = store.task(task.id).unwrap().unwrap().completed_at.unwrap();
        let after = before - 86_400_000;
        store.set_completed_at(task.id, after).unwrap();

        let action = UndoAction::RestoreCompletedAt { id: task.id, before, after };
        action.apply(&store).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().completed_at, Some(before));

        let redone = action.redo(&store).unwrap().expect("redo reapplies timestamp");
        assert_eq!(store.task(task.id).unwrap().unwrap().completed_at, Some(after));

        // Reopening the task disables stale undo/redo so it cannot silently re-complete it.
        store.set_completed(task.id, false).unwrap();
        redone.apply(&store).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap().completed_at, None);
        assert!(action.redo(&store).unwrap().is_none());
    }
    #[test]
    fn custom_undo_trash_preserves_previously_deleted_children() {
        let store = Store::open_in_memory().unwrap();
        let parent = store.add_task("Parent").unwrap();
        let child = store.add_subtask(parent.id, "Keep").unwrap();
        let old = store.add_subtask(parent.id, "Already in trash").unwrap();
        store.delete_task(old.id).unwrap();
        let prior = store.task(old.id).unwrap().unwrap().deleted_at;
        let action = task_states(&store, &[parent.id], || store.delete_task(parent.id)).unwrap().unwrap();
        action.apply(&store).unwrap();
        assert!(!store.task(parent.id).unwrap().unwrap().is_deleted());
        assert!(!store.task(child.id).unwrap().unwrap().is_deleted());
        assert_eq!(store.task(old.id).unwrap().unwrap().deleted_at, prior);
        let redone = action.redo(&store).unwrap().unwrap();
        assert!(store.task(parent.id).unwrap().unwrap().is_deleted());
        redone.apply(&store).unwrap();
        assert_eq!(store.task(old.id).unwrap().unwrap().deleted_at, prior);
    }

    #[test]
    fn custom_undo_completion_restores_exact_status_and_reopens_batch_atomically() {
        let store = Store::open_in_memory().unwrap();
        let parent = store.add_task("Parent").unwrap();
        let child = store.add_subtask(parent.id, "Child").unwrap();
        let other = store.add_task("Other").unwrap();
        let done = store.add_subtask(parent.id, "Already completed").unwrap();
        store.set_completed(done.id, true).unwrap();
        store.set_in_progress(child.id, true).unwrap();
        let prior = store.task(child.id).unwrap().unwrap().in_progress_at;
        let already_done = store.task(done.id).unwrap().unwrap().completed_at;
        let action = complete_many(&store, &[parent.id, child.id, other.id], true).unwrap().unwrap();
        assert!(store.task(child.id).unwrap().unwrap().is_completed());
        assert!(store.task(other.id).unwrap().unwrap().is_completed());
        action.apply(&store).unwrap();
        assert_eq!(store.task(child.id).unwrap().unwrap().in_progress_at, prior);
        assert_eq!(store.task(done.id).unwrap().unwrap().completed_at, already_done);
        assert!(!store.task(parent.id).unwrap().unwrap().is_completed());
        assert!(!store.task(other.id).unwrap().unwrap().is_completed());
        let redone = action.redo(&store).unwrap().unwrap();
        // An external status change to the parent prevents the entire undo, including Other.
        store.set_completed(parent.id, false).unwrap();
        assert!(redone.apply(&store).is_err());
        assert!(store.task(other.id).unwrap().unwrap().is_completed());
    }

    #[test]
    fn custom_undo_repeating_batch_and_modified_occurrence() {
        let store = Store::open_in_memory().unwrap();
        let repeat = store.add_task("Repeat").unwrap();
        let normal = store.add_task("Normal").unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        store.set_due(repeat.id, Some(day), None).unwrap();
        store.set_repeat(repeat.id, Some(fern_core::Recurrence::new(fern_core::Frequency::Weekly, 1)), day).unwrap();
        let action = complete_many(&store, &[repeat.id, normal.id], true).unwrap().unwrap();
        action.apply(&store).unwrap();
        assert_eq!(store.task(repeat.id).unwrap().unwrap().due_date, Some(day));
        let redone = action.redo(&store).unwrap().unwrap();
        let copy = store.tasks().unwrap().into_iter()
            .find(|t| t.id != normal.id && t.id != repeat.id && t.is_completed()).unwrap();
        store.set_notes(copy.id, "Do not lose this edit").unwrap();
        assert!(redone.apply(&store).is_err());
        assert!(store.task(normal.id).unwrap().unwrap().is_completed());
        assert_eq!(store.task(copy.id).unwrap().unwrap().notes, "Do not lose this edit");
    }

    #[test]
    fn custom_undo_checklist_exact_delete_and_toggle() {
        let store = Store::open_in_memory().unwrap();
        let task = store.add_task("Task").unwrap();
        let a = store.add_checklist_item(task.id, "First", None).unwrap();
        let b = store.add_checklist_item(task.id, "Second", None).unwrap();
        store.set_checklist_item_completed(a.id, true).unwrap();
        let before = store.checklist(task.id).unwrap();
        let delete = checklist_states(&store, &[a.id, b.id], || {
            store.delete_checklist_item(a.id)?;
            store.delete_checklist_item(b.id)
        }).unwrap().unwrap();
        assert!(store.checklist(task.id).unwrap().is_empty());
        delete.apply(&store).unwrap();
        assert_eq!(store.checklist(task.id).unwrap(), before);
        let toggle = checklist_states(&store, &[b.id], || store.set_checklist_item_completed(b.id, true)).unwrap().unwrap();
        toggle.apply(&store).unwrap();
        assert_eq!(store.checklist(task.id).unwrap(), before);
        let redone = toggle.redo(&store).unwrap().unwrap();
        store.set_checklist_item_title(b.id, "Changed elsewhere").unwrap();
        assert!(redone.apply(&store).is_err());
    }

    #[test]
    fn custom_undo_redo_rejects_new_child_instead_of_closing_parent_over_open_child() {
        let store = Store::open_in_memory().unwrap();
        let parent = store.add_task("Parent").unwrap();
        let action = complete(&store, &parent).unwrap();
        action.apply(&store).unwrap();
        let child = store.add_subtask(parent.id, "Added after Undo").unwrap();
        assert!(action.redo(&store).is_err());
        assert!(!store.task(parent.id).unwrap().unwrap().is_completed());
        assert!(!store.task(child.id).unwrap().unwrap().is_completed());
    }

}
