//! `rusk last`: when the database changed last, and what that save made of
//! its tasks, told by the `.backup` the save kept. In the words of the
//! commands ([`What`]), which is what the user has seen them say.

use anyhow::Result;
use std::collections::{BTreeMap, HashMap};

use super::HandlerCLI;
use super::report::{self, What};
use crate::backend::{Backend, PreviousState, ago, local_time};
use crate::config::theme;
use crate::model::{Task, TaskId};
use crate::printable::escape;
use crate::storage::Changes;
use crate::{out, outln};

/// So many changed tasks are told one by one, with their texts; more of them
/// by what became of them, with their ids.
const ONE_BY_ONE: usize = 5;

/// What became of one task.
#[derive(Debug)]
struct Difference<'a> {
    /// As it is now; one that is gone, as it was.
    task: &'a Task,
    /// In the order they are told; one at least.
    what: Vec<What>,
}

/// What became of the tasks from `before` to `now`, in the order it is told:
/// by the first thing that is said of a task, then by id. A task is known by
/// its id, wherever it stands in the list.
fn differences<'a>(before: &'a [Task], now: &'a [Task]) -> Vec<Difference<'a>> {
    let by_id = |tasks: &'a [Task]| tasks.iter().map(|task| (task.id, task)).collect::<HashMap<_, _>>();
    let (was, is) = (by_id(before), by_id(now));
    let removed = before
        .iter()
        .filter(|task| !is.contains_key(&task.id))
        .map(|task| Difference { task, what: vec![What::Removed] });
    let others = now.iter().filter_map(|task| {
        let what = match was.get(&task.id) {
            None => vec![What::Added],
            Some(old) => changes(old, task),
        };
        (!what.is_empty()).then_some(Difference { task, what })
    });
    let mut all: Vec<Difference> = removed.chain(others).collect();
    all.sort_by_key(|difference| (difference.what[0], difference.task.id));
    all
}

/// What the way from `old` to `new`, two states of one task, is called.
fn changes(old: &Task, new: &Task) -> Vec<What> {
    let Changes { text, date, after } = Changes::between(old, new);
    let done = match (old.done, new.done) {
        (true, false) => Some(What::MarkedUndone),
        (false, true) => Some(What::MarkedDone),
        // Undone and done again, or another day given by hand.
        (true, true) if old.done_on != new.done_on => Some(What::MarkedDone),
        _ => None,
    };
    let priority = match (old.priority, new.priority) {
        (false, true) => Some(What::PrioritySet),
        (true, false) => Some(What::PriorityRemoved),
        _ => None,
    };
    [
        text.then_some(What::Edited),
        date.then_some(What::EditedDate),
        after.then_some(What::EditedDependencies),
        done,
        priority,
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl HandlerCLI {
    /// `rusk last`. It reads and changes nothing, so a database that is not
    /// there yet stays that way.
    pub fn handle_last() -> Result<()> {
        let backend = Backend::resolve()?;
        let theme = theme();
        let Some(last) = backend.last_save()? else {
            let line = format!("No database yet: {}", backend.describe());
            return outln!("{}", theme.warning.paint(&escape(&line)));
        };

        let age = last.at.and_then(ago).map(|age| format!(" {}", theme.notice.paint(&format!("({age})"))));
        outln!(
            "{} {}{}",
            theme.info.paint("Last change:"),
            last.at.map_or("unknown".to_string(), local_time),
            age.unwrap_or_default()
        )?;

        let (tasks, saved, same_save) = match &last.before {
            PreviousState::NoBackup => {
                return outln!("{}", theme.notice.paint("No backup to compare with"));
            }
            PreviousState::Unreadable(cause) => {
                let line = format!("The backup cannot be read: {cause}");
                return outln!("{}", theme.notice.paint(&escape(&line)));
            }
            PreviousState::Backup { tasks, saved, same_save } => (tasks, saved, *same_save),
        };
        let of = saved.map_or(String::new(), |time| format!(" of {}", local_time(time)));
        let differences = differences(tasks, &last.tasks);
        if differences.is_empty() {
            return outln!("{}", theme.notice.paint(&format!("Nothing differs from the backup{of}")));
        }
        if !same_save {
            outln!("{}", theme.info.paint(&format!("Since the backup{of}:")))?;
        }
        if differences.len() <= ONE_BY_ONE {
            differences.iter().try_for_each(Self::print_difference)
        } else {
            Self::print_by_kind(&differences)
        }
    }

    /// A line for each thing that became of the task, and its text once.
    fn print_difference(difference: &Difference) -> Result<()> {
        let Difference { task, what } = difference;
        for &what in what {
            let none = || theme().notice.paint("none").to_string();
            let date = || task.date.map(|date| Self::colored_short_date(date, task.done).to_string());
            let note = match what {
                What::Added => date(),
                What::EditedDate => Some(date().unwrap_or_else(none)),
                What::EditedDependencies if task.after.is_empty() => Some(none()),
                What::EditedDependencies => Some(report::id_list(&task.after)),
                _ => None,
            };
            outln!("{}", report::line(what, &[task.id], note.as_deref()))?;
        }
        out!("{}", report::text_below(task, !what.contains(&What::EditedDependencies)))
    }

    /// A line for each thing that became of any task, with the ids.
    fn print_by_kind(differences: &[Difference]) -> Result<()> {
        let mut kinds: BTreeMap<What, Vec<TaskId>> = BTreeMap::new();
        for difference in differences {
            for &what in &difference.what {
                kinds.entry(what).or_default().push(difference.task.id);
            }
        }
        for (what, mut ids) in kinds {
            ids.sort_unstable();
            outln!("{}", report::short_line(what, &ids))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use std::slice::from_ref;

    fn task(id: TaskId) -> Task {
        Task {
            id,
            text: format!("task {id}"),
            date: None,
            done: false,
            done_on: None,
            priority: false,
            after: Vec::new(),
        }
    }

    fn day(day: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(2026, 12, day)
    }

    /// What is told of the way from `before` to `now`, as ids and words.
    fn told(before: &[Task], now: &[Task]) -> Vec<(TaskId, Vec<What>)> {
        differences(before, now).into_iter().map(|d| (d.task.id, d.what)).collect()
    }

    #[test]
    fn equal_lists_differ_in_nothing() {
        assert_eq!(told(&[], &[]), []);
        let tasks = [task(1), Task { done: true, done_on: day(3), after: vec![1], ..task(2) }];
        assert_eq!(told(&tasks, &tasks), []);
        // Another order of the tasks or of the dependencies, blanks around a
        // text: rusk calls none of them a change.
        let old = [task(1), task(2), Task { after: vec![1, 2], ..task(3) }];
        let new = [Task { after: vec![2, 1], ..task(3) }, Task { text: " task 2\n".into(), ..task(2) }, task(1)];
        assert_eq!(told(&old, &new), []);
        // The day of a task that is not done means nothing.
        assert_eq!(told(&[Task { done_on: day(3), ..task(1) }], &[task(1)]), []);
    }

    #[test]
    fn every_change_of_a_task_has_its_word() {
        let done = |on| Task { done: true, done_on: on, ..task(1) };
        for (old, new, what) in [
            (task(1), Task { text: "other".into(), ..task(1) }, What::Edited),
            (task(1), Task { date: day(1), ..task(1) }, What::EditedDate),
            (Task { date: day(1), ..task(1) }, task(1), What::EditedDate),
            (task(1), Task { after: vec![2], ..task(1) }, What::EditedDependencies),
            (Task { after: vec![2], ..task(1) }, task(1), What::EditedDependencies),
            (task(1), done(day(1)), What::MarkedDone),
            (done(day(1)), done(day(2)), What::MarkedDone),
            (done(None), done(day(2)), What::MarkedDone),
            (done(day(1)), task(1), What::MarkedUndone),
            (task(1), Task { priority: true, ..task(1) }, What::PrioritySet),
            (Task { priority: true, ..task(1) }, task(1), What::PriorityRemoved),
        ] {
            assert_eq!(told(from_ref(&old), from_ref(&new)), [(1, vec![what])], "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn everything_that_changed_in_a_task_is_told() {
        let new = Task {
            text: "other".into(),
            date: day(1),
            done: true,
            done_on: day(2),
            priority: true,
            after: vec![2],
            ..task(1)
        };
        let all = [
            What::Edited,
            What::EditedDate,
            What::EditedDependencies,
            What::MarkedDone,
            What::PrioritySet,
        ];
        assert_eq!(told(&[task(1)], &[new]), [(1, all.to_vec())]);
    }

    /// Added first, then removed, then what was changed, by id each; the
    /// text of a removed task is the one it had.
    #[test]
    fn differences_come_by_kind_and_then_by_id() {
        let before = [task(9), task(3), task(2), task(4), task(1)];
        let now = [
            task(12),
            Task { priority: true, ..task(1) },
            Task { date: day(1), priority: true, ..task(4) },
            Task { text: "other".into(), ..task(9) },
            task(10),
        ];
        assert_eq!(
            told(&before, &now),
            [
                (10, vec![What::Added]),
                (12, vec![What::Added]),
                (2, vec![What::Removed]),
                (3, vec![What::Removed]),
                (9, vec![What::Edited]),
                (4, vec![What::EditedDate, What::PrioritySet]),
                (1, vec![What::PrioritySet]),
            ]
        );
        assert_eq!(differences(&before, &now)[2].task, &before[2]);
    }
}
