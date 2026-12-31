//! What a command says of the tasks it changed, and of those it did not:
//! one line, `<What>: <ids>`, with the ids in bold and nothing else, and the
//! task's text below it where the text is the news.

use anyhow::Result;
use colored::*;

use super::HandlerCLI;
use crate::config::{ColorValue, theme};
use crate::model::{Task, TaskId};
use crate::{out, outln};

/// What a report says of its tasks: one vocabulary for every command. The
/// variants stand in the order in which `rusk last` tells them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum What {
    Added,
    /// Gone. `rusk rm` counts them ([`counted`]) and does not name them.
    Removed,
    Edited,
    EditedDate,
    EditedDependencies,
    Unchanged,
    /// Left alone with Esc, one of several tasks to edit.
    #[cfg(feature = "interactive")]
    Skipped,
    MarkedDone,
    MarkedUndone,
    PrioritySet,
    PriorityRemoved,
    /// The question before a deletion.
    #[cfg(feature = "interactive")]
    Delete,
    #[cfg(feature = "interactive")]
    CanceledDeletion,
    AlreadyRemoved,
    NotFound,
}

impl What {
    fn words(self) -> (&'static str, ColorValue) {
        let theme = theme();
        match self {
            What::Added => ("Added", theme.success),
            What::Removed => ("Removed", theme.accent),
            What::Edited => ("Edited", theme.success),
            What::EditedDate => ("Edited date", theme.success),
            What::EditedDependencies => ("Edited dependencies", theme.success),
            What::Unchanged => ("Unchanged", theme.notice),
            #[cfg(feature = "interactive")]
            What::Skipped => ("Skipped", theme.warning),
            What::MarkedDone => ("Marked done", theme.success),
            What::MarkedUndone => ("Marked undone", theme.success),
            What::PrioritySet => ("Priority set", theme.success),
            What::PriorityRemoved => ("Priority removed", theme.success),
            #[cfg(feature = "interactive")]
            What::Delete => ("Delete", theme.accent),
            #[cfg(feature = "interactive")]
            What::CanceledDeletion => ("Canceled deletion", theme.notice),
            What::AlreadyRemoved => ("Already removed by another process", theme.warning),
            What::NotFound => ("Not found", theme.warning),
        }
    }
}

/// `1, 2`: ids as every message shows them, bold in the terminal's own
/// foreground, so that they stand out whatever the words around them say.
pub(crate) fn id_list(ids: &[TaskId]) -> String {
    let bold = |id: &TaskId| theme().emphasis.paint(&id.to_string()).bold().to_string();
    ids.iter().map(bold).collect::<Vec<_>>().join(", ")
}

/// `<What>: <ids>`, and ` (<note>)` after them. The note comes painted.
pub(crate) fn line(what: What, ids: &[TaskId], note: Option<&str>) -> String {
    let (label, color) = what.words();
    let note = note.map_or_else(String::new, |note| format!(" ({note})"));
    format!("{} {}{note}", color.paint(&format!("{label}:")), id_list(ids))
}

/// The [`line()`] on any number of tasks: it names so many and says how many
/// there are.
pub(crate) fn short_line(what: What, ids: &[TaskId]) -> String {
    const NAMED: usize = 20;
    match ids.get(..NAMED) {
        Some(first) if ids.len() > NAMED => {
            format!("{}{}", line(what, first, None), counted(theme().notice, " … (", ids.len(), " in all)"))
        }
        _ => line(what, ids, None),
    }
}

/// The label alone, for a report on tasks nobody named one by one.
#[cfg(feature = "interactive")]
pub(crate) fn bare(what: What) -> String {
    let (label, color) = what.words();
    color.paint(label).to_string()
}

/// Prints the [`line()`] on `ids`; on none, nothing.
pub(crate) fn print(what: What, ids: &[TaskId]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    outln!("{}", line(what, ids, None))
}

/// Prints the [`line()`] on one task and its text below, as the list shows it:
/// with its dependencies after it.
pub(crate) fn print_task(what: What, task: &Task, note: Option<&str>) -> Result<()> {
    out!("{}\n{}", line(what, &[task.id], note), text_below(task, true))
}

/// A task's text as it stands below a line on the task: as the list shows it,
/// with its dependencies after it unless the line has named them.
pub(crate) fn text_below(task: &Task, with_dependencies: bool) -> String {
    let after = HandlerCLI::after_suffix(task).filter(|_| with_dependencies).map(|s| format!(" {s}"));
    let width = HandlerCLI::get_max_line_width();
    HandlerCLI::text_block(&task.text, after.as_deref(), task.done, width)
}

/// Prints the [`line()`] on tasks that have one text now, and that text below;
/// as a done one when all of them are done.
pub(crate) fn print_text(what: What, tasks: &[&Task]) -> Result<()> {
    let Some(task) = tasks.first() else {
        return Ok(());
    };
    let ids: Vec<TaskId> = tasks.iter().map(|task| task.id).collect();
    let done = tasks.iter().all(|task| task.done);
    let text = HandlerCLI::text_block(&task.text, None, done, HandlerCLI::get_max_line_width());
    out!("{}\n{text}", line(what, &ids, None))
}

/// `before`, how many, `after`: a line about tasks that are counted, not
/// named. The number is bold like an id.
pub(crate) fn counted(color: ColorValue, before: &str, count: usize, after: &str) -> String {
    let count = theme().emphasis.paint(&count.to_string()).bold();
    format!("{}{count}{}", color.paint(before), color.paint(after))
}

/// The tasks that lost dependencies, with the ids of those: a dependency
/// list is not changed in silence. `why` ends the sentence.
pub(crate) fn print_unlinked(unlinked: &[(TaskId, Vec<TaskId>)], why: &str) -> Result<()> {
    let notice = theme().notice;
    for (id, lost) in unlinked {
        let why = if why.is_empty() { String::new() } else { notice.paint(why).to_string() };
        outln!(
            "{}{}{}{}{why}",
            notice.paint("Task "),
            id_list(&[*id]),
            notice.paint(" no longer depends on "),
            id_list(lost)
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(line: &str) -> String {
        HandlerCLI::strip_ansi_codes(line)
    }

    #[test]
    fn a_report_is_one_line_without_a_full_stop() {
        for (what, said) in [
            (What::Added, "Added: 5, 7"),
            (What::Removed, "Removed: 5, 7"),
            (What::Edited, "Edited: 5, 7"),
            (What::EditedDate, "Edited date: 5, 7"),
            (What::EditedDependencies, "Edited dependencies: 5, 7"),
            (What::Unchanged, "Unchanged: 5, 7"),
            #[cfg(feature = "interactive")]
            (What::Skipped, "Skipped: 5, 7"),
            (What::MarkedDone, "Marked done: 5, 7"),
            (What::MarkedUndone, "Marked undone: 5, 7"),
            (What::PrioritySet, "Priority set: 5, 7"),
            (What::PriorityRemoved, "Priority removed: 5, 7"),
            #[cfg(feature = "interactive")]
            (What::Delete, "Delete: 5, 7"),
            #[cfg(feature = "interactive")]
            (What::CanceledDeletion, "Canceled deletion: 5, 7"),
            (What::AlreadyRemoved, "Already removed by another process: 5, 7"),
            (What::NotFound, "Not found: 5, 7"),
        ] {
            assert_eq!(plain(&line(what, &[5, 7], None)), said);
        }
        assert_eq!(plain(&line(What::Added, &[5], Some("14-jan-27"))), "Added: 5 (14-jan-27)");
        #[cfg(feature = "interactive")]
        assert_eq!(plain(&bare(What::CanceledDeletion)), "Canceled deletion");
        assert_eq!(plain(&counted(ColorValue::Dim, "Removed ", 2, " task(s)")), "Removed 2 task(s)");
    }

    #[test]
    fn a_short_line_names_twenty_and_counts_the_rest() {
        let ids: Vec<TaskId> = (1..=21).collect();
        let twenty = "Added: 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20";
        assert_eq!(plain(&short_line(What::Added, &ids[..2])), "Added: 1, 2");
        assert_eq!(plain(&short_line(What::Added, &ids[..20])), twenty);
        assert_eq!(plain(&short_line(What::Added, &ids)), format!("{twenty} … (21 in all)"));
    }

    /// The words are in the color of what happened, the ids and the number
    /// bold in the terminal's own, the commas between them in neither.
    #[test]
    fn only_the_ids_and_the_number_are_bold() {
        let _colors = crate::cli::tests::force_colors();
        let bold = |s: &str| format!("\x1b[1m{s}\x1b[0m");
        let green = |s: &str| format!("\x1b[32m{s}\x1b[0m");
        let dim = |s: &str| format!("\x1b[2m{s}\x1b[0m");
        assert_eq!(
            line(What::MarkedDone, &[5, 7], None),
            format!("{} {}, {}", green("Marked done:"), bold("5"), bold("7"))
        );
        assert_eq!(
            counted(ColorValue::Dim, "Kept ", 2, " task(s)"),
            format!("{}{}{}", dim("Kept "), bold("2"), dim(" task(s)"))
        );
    }
}
