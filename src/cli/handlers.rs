#[cfg(feature = "interactive")]
use crate::parse_cli_date_for_edit;
use crate::config::theme;
use crate::parser::date::is_cli_date_clear_value;
use crate::search::Query;
use crate::storage::Changes;
use crate::{Task, TaskId, TaskManager, validate_cli_date_edit_arg};
use crate::{out, outln};
use anyhow::Result;
use colored::*;

use super::HandlerCLI;
use super::report::{self, What};
#[cfg(feature = "interactive")]
use super::editor::EditorExtras;

/// One interactive editor session, as the handlers ask for it.
#[cfg(feature = "interactive")]
struct EditorSession<'a> {
    /// `new-task`, or `task-<id>`: which draft file this session owns.
    draft_key: &'a str,
    /// How the restore prompt names it ("new task", "task 3").
    what: &'a str,
    /// What the task holds now — the buffer's baseline, and what the draft
    /// is pinned to.
    base: &'a str,
    /// What the buffer starts from when there is no draft to restore. For
    /// `rusk add -d` this differs from `base`: the seeded due date is not
    /// part of the task's identity.
    prefill: String,
    /// The due date `-d` put in front, if there was one.
    seed_date: Option<chrono::NaiveDate>,
    relative_date_base: Option<chrono::NaiveDate>,
    cursor_at_start: bool,
    allow_skip: bool,
}

impl HandlerCLI {
    /// `(19,22)` suffix for a task with dependencies; appended after the
    /// task text everywhere the task is shown. Ids are bold, parens are not;
    /// that of a done task is gray like its marker, nothing bold.
    pub(crate) fn after_suffix(task: &Task) -> Option<String> {
        if task.after.is_empty() {
            return None;
        }
        let ids = task
            .after
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        Some(if task.done {
            theme().done_marker.paint(&format!("({ids})")).to_string()
        } else {
            format!("({})", ids.bold())
        })
    }

    fn print_added_task(tm: &TaskManager, id: TaskId) -> Result<()> {
        let Some(task) = tm.find_task_by_id(id).map(|idx| &tm.tasks()[idx]) else {
            return Ok(());
        };
        let date = task.date.map(|date| Self::colored_short_date(date, task.done).to_string());
        report::print_task(What::Added, task, date.as_deref())
    }

    /// The draft slot of one task, in the directory the drafts of this
    /// database belong in, by a name that tells them from those of another.
    #[cfg(feature = "interactive")]
    fn draft_slot(key: &str, base: &str) -> Result<super::editor::draft::Slot> {
        use super::editor::draft;
        let dir = draft::dir_for(TaskManager::local_db_dir().as_deref())?;
        let db = draft::name_of(&crate::backend::Backend::resolve()?);
        Ok(draft::Slot {
            path: draft::path_for(&dir, &db, key),
            key: key.to_string(),
            base: draft::base_of(base),
            text: None,
        })
    }

    /// Offers back the draft left by an editor session that ended without
    /// storing anything, one after another if there are several. It says how
    /// old it is and what is in it, so that answering is not a guess. The one
    /// restored is the new session's from now on.
    #[cfg(feature = "interactive")]
    fn offer_draft(slot: &mut super::editor::draft::Slot, what: &str) -> Result<Option<String>> {
        for saved in super::editor::draft::read(slot) {
            let age = saved.age().map_or(String::new(), |age| format!("{age}, "));
            let prompt = format!(
                "{} {} {}{} {}",
                theme().accent.paint("Restore unsaved draft for"),
                theme().emphasis.paint(what).bold(),
                theme().notice.paint(&format!("({age}")),
                theme().notice.paint(&format!("“{}”)?", saved.preview())),
                Self::yn_hint()
            );
            let restore = Self::read_keeping_confirmation(&prompt)?;
            let offered = super::editor::draft::Slot { path: saved.path, text: Some(saved.text), ..slot.clone() };
            if restore {
                *slot = offered;
                return Ok(slot.text.clone());
            }
            super::editor::draft::remove(&offered);
        }
        Ok(None)
    }

    /// A restored draft with the due date of `rusk add -d` put in front. A
    /// draft holds text, not a due date, so the date on the command line
    /// applies to the restored text too — unless the draft already begins
    /// with a date of its own, which the user typed and which wins. Saying
    /// so beats letting the argument disappear. A draft that begins with
    /// `_`, the empty date, gets the date in its place, laid out as the
    /// editor would open it: the words after it stay text.
    #[cfg(feature = "interactive")]
    fn with_seed_date(text: String, seed: Option<chrono::NaiveDate>) -> String {
        let Some(seed) = seed else {
            return text;
        };
        match Self::extract_leading_date(&text, None) {
            (Some(own), _) => {
                crate::backend::warn_once(&format!(
                    "Warning: the restored draft already starts with a date \
                     ({}), so it is used instead of the one on the command line",
                    own.format("%d-%m-%Y")
                ));
                text
            }
            (None, body) => Self::edit_prefill(&body, Some(seed)),
        }
    }

    /// Runs the multi-line editor with draft persistence wired up: the text
    /// it ended with, and the draft slot it used — whoever stores the text
    /// removes the draft from there, and nothing is looked up again after
    /// the user has typed (review of R31).
    #[cfg(feature = "interactive")]
    fn run_editor_with_draft(
        session: EditorSession<'_>,
    ) -> Result<(String, super::editor::draft::Slot)> {
        let EditorSession {
            draft_key,
            what,
            base,
            prefill,
            seed_date,
            relative_date_base,
            cursor_at_start,
            allow_skip,
        } = session;
        let mut slot = Self::draft_slot(draft_key, base)?;
        let restored = Self::offer_draft(&mut slot, what)?
            .map(|text| Self::with_seed_date(text, seed_date));

        let extras = EditorExtras {
            draft: Some(&mut slot),
            relative_date_base,
            ..Default::default()
        };

        let text = Self::run_multi_line_editor(
            "    ",
            &prefill,
            restored.as_deref(),
            cursor_at_start,
            allow_skip,
            extras,
        )?;
        Ok((text, slot))
    }

    /// The editor keeps its draft until the text is stored, so a save that
    /// fails leaves it exactly where the next edit will look for it — unless
    /// the draft could not be written either (a read-only directory refuses
    /// both; the editor has warned about it), in which case what is there is
    /// an older draft or none. Only a draft that holds `buffer`, the text the
    /// editor saved, is promised; otherwise the report carries the text
    /// itself, the one copy left.
    #[cfg(feature = "interactive")]
    fn draft_survives_failed_save(
        error: anyhow::Error,
        slot: &super::editor::draft::Slot,
        buffer: &str,
        retry_command: &str,
    ) -> anyhow::Error {
        if slot.holds(buffer) {
            anyhow::anyhow!(
                "{error:#}. Your text was kept as a draft: run `{retry_command}` to restore it"
            )
        } else {
            anyhow::anyhow!(
                "{error:#}. Your text could not be kept as a draft either; here it is:\n{buffer}"
            )
        }
    }

    /// The same for an edit. A task that another process has changed gets its
    /// draft pinned to what it is now, or the next edit would not offer it. For
    /// one that is gone there is no next edit, and the report carries the text.
    #[cfg(feature = "interactive")]
    fn draft_survives_failed_edit(
        error: anyhow::Error,
        tm: &mut TaskManager,
        id: TaskId,
        mut slot: super::editor::draft::Slot,
        buffer: &str,
    ) -> anyhow::Error {
        use super::editor::draft;
        if let Some(changed) = error.downcast_ref::<crate::storage::TaskChanged>() {
            // What is in memory is the task as the editor was opened on it.
            let now = if changed.deleted || tm.reload().is_err() { None } else { tm.find_task_by_id(id) };
            let Some(idx) = now else {
                return anyhow::anyhow!("{error:#}. Here is your text:\n{buffer}");
            };
            let task = &tm.tasks()[idx];
            slot.base = draft::base_of(&Self::edit_prefill(&task.text, task.date));
            // If that fails, the report below carries the text.
            let _ = draft::write(&mut slot, buffer);
        }
        Self::draft_survives_failed_save(error, &slot, buffer, &format!("rusk edit {id}"))
    }

    pub fn handle_add_task(
        tm: &mut TaskManager,
        text: Vec<String>,
        date: Option<String>,
        after: Vec<crate::TaskId>,
    ) -> Result<()> {
        let id = tm.add_task_with_after(text, date, after)?;
        Self::print_added_task(tm, id)
    }

    /// Interactive TUI: no inline task text; optional `-d` pre-seeds the first line with that due date.
    #[cfg(feature = "interactive")]
    pub fn handle_add_task_interactive(
        tm: &mut TaskManager,
        date: Option<String>,
        after: Vec<crate::TaskId>,
    ) -> Result<()> {
        // Reject a bad dependency list before the editor opens, not after
        // the text has been typed.
        let after = tm.validate_after(None, &after)?;
        let seed = match date.as_deref() {
            // `_` is "no date", which is what a new task has anyway.
            Some(d) if !is_cli_date_clear_value(d) => Some(parse_cli_date_for_edit(d, None)?),
            _ => None,
        };
        // There is no task yet, so every new-task draft is pinned to the
        // same empty base: a `-d` seed must not make the draft typed
        // without one unofferable.
        let (edited, slot) = Self::run_editor_with_draft(EditorSession {
            draft_key: "new-task",
            what: "new task",
            base: "",
            prefill: seed.map_or(String::new(), |s| format!("{} ", s.format("%d-%m-%Y"))),
            seed_date: seed,
            relative_date_base: None,
            cursor_at_start: false,
            allow_skip: false,
        })?;

        if edited.trim().is_empty() {
            // Adds nothing, so there is nothing to offer the next time.
            super::editor::draft::remove(&slot);
            return Ok(());
        }

        let (parsed_date, stripped) = Self::extract_leading_date(&edited, None);
        if stripped.trim().is_empty() {
            // A date alone is quickly typed again.
            super::editor::draft::remove(&slot);
            anyhow::bail!("Task text cannot be empty");
        }

        let id = tm
            .add_task_full(stripped, parsed_date, after)
            .map_err(|e| Self::draft_survives_failed_save(e, &slot, &edited, "rusk add"))?;
        // Stored: the draft has done its job.
        super::editor::draft::remove(&slot);
        Self::print_added_task(tm, id)
    }

    /// `--done` deletes every completed task; otherwise `ids` says which
    /// ones. It is one or the other. Each deletion is confirmed on the
    /// terminal unless `yes` says it already is.
    pub fn handle_delete_tasks(tm: &mut TaskManager, ids: Vec<TaskId>, yes: bool) -> Result<()> {
        if ids.is_empty() {
            anyhow::bail!(
                "no task ids given; e.g. `rusk rm 1,2,3`, `rusk rm done` for the completed ones, or \
                 `rusk rm all` for every task"
            );
        }
        Self::delete_by_ids(tm, ids, yes)
    }

    /// `rusk rm done` / `rusk rm all`: every task of the scope, or those
    /// with a day within the bounds (`--older`, `--newer`): the day they
    /// were marked done, or the due date. A task without that day is of
    /// unknown age: bounds keep it, and the report says how many.
    pub fn handle_rm(tm: &mut TaskManager, bounds: super::Bounds, yes: bool) -> Result<()> {
        Self::delete_selected(tm, bounds, yes)
    }

    /// What the editor opens on for a task: its date as an editable prefix
    /// on the first line, then its text. Also what its draft is pinned to.
    ///
    /// The first word of the buffer is where the editor reads a date, and a
    /// `_` word right after that date (or after `_`, the empty date) marks
    /// the word after it as text (see [`extract_leading_date`]). So a text
    /// that starts with a word that reads as a date ("tomorrow call mom",
    /// "2d fix") opens as `_ tomorrow call mom` without a date and as
    /// `01-01-2027 _ tomorrow call mom` with one, and a text that starts
    /// with `_` gets the mark too. Saved as it is — or with the date typed
    /// in front, deleted or replaced by `_` — the text keeps that word
    /// instead of losing it to a due date (REVIEW №33).
    ///
    /// [`extract_leading_date`]: Self::extract_leading_date
    #[cfg(feature = "interactive")]
    fn edit_prefill(current: &str, task_date: Option<chrono::NaiveDate>) -> String {
        // Judged on the text as the editor will hold it (control characters
        // dropped): that is what it reads the date from.
        let shown = super::editor::text_ops::split_multi_line_prefill(current);
        let first = shown.first().map_or("", String::as_str);
        match (task_date, Self::leading_date_token(first, task_date)) {
            (Some(date), Some(_)) => format!("{} _ {current}", date.format("%d-%m-%Y")),
            (Some(date), None) => format!("{} {current}", date.format("%d-%m-%Y")),
            // The empty date, then the mark: a `_` right after `_` is one.
            (None, Some(None)) => format!("_ _ {current}"),
            (None, Some(Some(_))) => format!("_ {current}"),
            (None, None) => current.to_string(),
        }
    }

    /// What the editor made of a task: the date and text to store, the
    /// buffer they were read from (what its draft holds), and the draft's
    /// slot.
    #[cfg(feature = "interactive")]
    #[allow(clippy::type_complexity)]
    fn interactive_edit_text(
        current: &str,
        task_id: TaskId,
        task_date: Option<chrono::NaiveDate>,
        allow_skip: bool,
    ) -> Result<Option<(Option<chrono::NaiveDate>, String, String, super::editor::draft::Slot)>> {
        let base_prefill = Self::edit_prefill(current, task_date);
        let (edited, slot) = Self::run_editor_with_draft(EditorSession {
            draft_key: &format!("task-{task_id}"),
            what: &format!("task {task_id}"),
            base: &base_prefill,
            prefill: base_prefill.clone(),
            seed_date: None,
            relative_date_base: task_date,
            cursor_at_start: true,
            allow_skip,
        })?;
        if edited.trim().is_empty() {
            // Leaves the task as it is, so there is nothing to keep.
            super::editor::draft::remove(&slot);
            return Ok(None);
        }
        let (parsed_date, stripped) = Self::extract_leading_date(&edited, task_date);
        // If user removed all body text but kept the date, fall back to the
        // original text so the task never becomes empty on a date-only edit.
        // A text is stored without whitespace at its edges (see
        // `TaskManager::add_task_full`).
        let new_text = match stripped.trim() {
            "" => current.to_string(),
            text => text.to_string(),
        };
        // The buffer cannot hold a tab or a CR (both are normalized on the
        // way in), so a text that differs from the stored one by nothing but
        // that normalization — or by whitespace at its edges, which a text
        // stored before it was trimmed may have — is not an edit: the editor
        // showed it as unchanged and reported no changes to discard.
        let normalized_current =
            super::editor::text_ops::split_multi_line_prefill(current).join("\n");
        let new_text = if new_text != current && new_text == normalized_current.trim() {
            current.to_string()
        } else {
            new_text
        };
        Ok(Some((parsed_date, new_text, edited, slot)))
    }

    /// The first word of the first line of `text` when the editor reads it
    /// as a date: `Some(Some(date))`, or `Some(None)` for `_`, the empty date.
    #[cfg(feature = "interactive")]
    fn leading_date_token(
        text: &str,
        task_date: Option<chrono::NaiveDate>,
    ) -> Option<Option<chrono::NaiveDate>> {
        let first = text.split('\n').next().unwrap_or("");
        let token = first.split(char::is_whitespace).next().unwrap_or("");
        if token.is_empty() {
            None
        } else if is_cli_date_clear_value(token) {
            Some(None)
        } else if let Some(date) = task_date
            && token == date.format("%d-%m-%Y").to_string()
        {
            // The task's own date as the editor opened it — also one of a
            // year no longer taken as input, read from a file (review of
            // R25): saved untouched, it is kept, not turned into text.
            Some(Some(date))
        } else {
            crate::parse_cli_date_for_edit(token, task_date).ok().map(Some)
        }
    }

    /// The date at the head of an editor buffer and the text after it. The
    /// first word is the date when it reads as one (`_` is the empty date).
    /// A `_` word right after it marks the word after that as text and goes
    /// too (see [`edit_prefill`](Self::edit_prefill)).
    #[cfg(feature = "interactive")]
    fn extract_leading_date(
        edited: &str,
        task_date: Option<chrono::NaiveDate>,
    ) -> (Option<chrono::NaiveDate>, String) {
        let Some(date) = Self::leading_date_token(edited, task_date) else {
            return (None, edited.to_string());
        };
        let (first, rest) = match edited.split_once('\n') {
            Some((first, rest)) => (first, Some(rest)),
            None => (edited, None),
        };
        // `line` without its first word and one whitespace after it.
        let skip_word = |line: &str| -> (usize, usize) {
            let word = line.split(char::is_whitespace).next().unwrap_or("").len();
            let space = line[word..].chars().next().filter(|c| c.is_whitespace()).map_or(0, char::len_utf8);
            (word, word + space)
        };
        let mut first_rest = &first[skip_word(first).1..];
        let (word, next) = skip_word(first_rest);
        if &first_rest[..word] == "_" {
            first_rest = &first_rest[next..];
        }
        let text = match rest {
            // The date had the first line to itself: the text starts on
            // the next one, not with an empty line (REVIEW №32).
            Some(rest) if first_rest.is_empty() => rest.to_string(),
            Some(rest) => format!("{first_rest}\n{rest}"),
            None => first_rest.to_string(),
        };
        (date, text)
    }

    #[cfg(feature = "interactive")]
    pub fn handle_edit_tasks_interactive(tm: &mut TaskManager, ids: Vec<TaskId>) -> Result<()> {
        // Every task of several gets its line, also one left with Esc; Esc
        // on the only one ends the command without a word.
        let several = ids.len() > 1;
        let (found, not_found): (Vec<TaskId>, Vec<TaskId>) =
            ids.into_iter().partition(|&id| tm.find_task_by_id(id).is_some());
        // Said before the first editor opens: Esc or Ctrl+C in one of them
        // may end the command.
        report::print(What::NotFound, &not_found)?;

        // Whether the list in memory may be older than the last editor: only
        // a save brings it up to date.
        let mut stale = false;
        for id in found {
            if stale {
                tm.reload()?;
            }
            stale = true;
            let Some(idx) = tm.find_task_by_id(id) else {
                report::print(What::AlreadyRemoved, &[id])?;
                continue;
            };
            let current_text = tm.tasks()[idx].text.clone();
            let current_date = tm.tasks()[idx].date;

            let edited = match Self::interactive_edit_text(&current_text, id, current_date, several) {
                Err(e) if e.downcast_ref() == Some(&crate::error::AppError::SkipTask) => {
                    report::print(What::Skipped, &[id])?;
                    continue;
                }
                edited => edited?,
            };
            let mut changes = Changes::default();
            if let Some((new_date, new_text, buffer, slot)) = edited {
                changes.text = crate::storage::text_changes(&current_text, &new_text);
                changes.date = new_date != current_date;
                if changes.any() {
                    // Saved right away, against the database as it is now:
                    // the editor may have been open for minutes, and a
                    // later Esc or Ctrl+C in this batch must not take a
                    // confirmed edit with it. Success is reported only
                    // once the edit is stored.
                    let seen = (current_text.as_str(), current_date);
                    if let Err(e) = tm.edit_task_as_seen(id, seen, (&new_text, new_date)) {
                        return Err(Self::draft_survives_failed_edit(e, tm, id, slot, &buffer));
                    }
                    stale = false;
                }
                // Stored, or no different from what is: nothing unsaved is
                // left to keep.
                super::editor::draft::remove(&slot);
            }
            Self::report_edits(tm, &[(id, changes)])?;
        }
        Ok(())
    }

    /// What an edit changed, a line for each kind of change with the tasks
    /// it holds for, and a line for the tasks that were like that already.
    /// The new text, the same for all of them, stands below its line.
    fn report_edits(tm: &TaskManager, edits: &[(TaskId, Changes)]) -> Result<()> {
        let ids = |kind: fn(Changes) -> bool| -> Vec<TaskId> {
            edits.iter().filter(|(_, changes)| kind(*changes)).map(|(id, _)| *id).collect()
        };
        let rewritten: Vec<&Task> = ids(|changes| changes.text)
            .into_iter()
            .filter_map(|id| tm.find_task_by_id(id).map(|idx| &tm.tasks()[idx]))
            .collect();
        report::print_text(What::Edited, &rewritten)?;
        report::print(What::EditedDate, &ids(|changes| changes.date))?;
        report::print(What::EditedDependencies, &ids(|changes| changes.after))?;
        report::print(What::Unchanged, &ids(|changes| !changes.any()))
    }

    /// `rusk rm` asks before it deletes, on the terminal; without one there
    /// is nobody to answer (REVIEW №69). That is an error before anything
    /// is asked, and it names the way to delete without asking.
    #[cfg(feature = "interactive")]
    fn check_can_ask(command: &str) -> Result<()> {
        if Self::on_a_terminal() {
            return Ok(());
        }
        anyhow::bail!(
            "`rusk {command}` asks before it deletes, and there is no terminal to ask on; \
             pass --yes to delete without asking"
        )
    }

    /// The tasks of `tasks` the user agrees to delete, asked one by one; a
    /// line after the last question names the others. Left in the middle,
    /// nothing is deleted, so that line names all of them, those agreed to
    /// as well.
    #[cfg(feature = "interactive")]
    fn confirm_each(tasks: Vec<Task>, all: &[Task]) -> Result<Vec<Task>> {
        Self::check_can_ask("rm")?;
        let ids: Vec<TaskId> = tasks.iter().map(|task| task.id).collect();
        let mut confirmed = Vec::new();
        let mut declined = Vec::new();
        for task in tasks {
            let dependents = crate::storage::dependents_of(all, task.id);
            let prompt = Self::print_delete_question(&task, &dependents)?;
            match Self::read_confirmation(&prompt) {
                Ok(true) => confirmed.push(task),
                Ok(false) => declined.push(task.id),
                Err(e) => {
                    if Self::left_at_the_question(&e) {
                        report::print(What::CanceledDeletion, &ids)?;
                    }
                    return Err(e);
                }
            }
        }
        report::print(What::CanceledDeletion, &declined)?;
        Ok(confirmed)
    }

    /// Whether `error` is the user's Ctrl+C or Ctrl+D at a question, not a
    /// terminal that failed.
    #[cfg(feature = "interactive")]
    fn left_at_the_question(error: &anyhow::Error) -> bool {
        error.is::<crate::error::AppError>()
    }

    /// A deleted task has nothing left to restore a draft into, and its id
    /// will be handed to a new one.
    fn forget_drafts(tasks: &[Task], outcome: &crate::storage::ConfirmedDeletion) {
        #[cfg(feature = "interactive")]
        for task in tasks.iter().filter(|t| outcome.deleted.contains(&t.id)) {
            let slot = Self::draft_slot(
                &format!("task-{}", task.id),
                &Self::edit_prefill(&task.text, task.date),
            );
            // Nowhere for drafts means none to forget.
            if let Ok(slot) = slot {
                super::editor::draft::forget(&slot);
            }
        }
        #[cfg(not(feature = "interactive"))]
        let _ = (tasks, outcome);
    }

    fn delete_selected(tm: &mut TaskManager, bounds: super::Bounds, yes: bool) -> Result<()> {
        use crate::storage::Scope;
        let scope = bounds.scope;
        let selection = bounds.selection();
        let picked: Vec<Task> = tm.tasks().iter().filter(|t| selection.selects(t)).cloned().collect();
        // Of unknown age, so within no bounds: said, not deleted.
        let undated = tm.tasks().iter().filter(|t| selection.leaves_undated(t)).count();
        let noun = match scope {
            Scope::Done => "done tasks",
            Scope::All => "tasks",
        };
        let which = if selection.is_bounded() {
            format!("{noun} {}", bounds.describe())
        } else {
            noun.to_string()
        };
        if picked.is_empty() {
            outln!("{}", theme().warning.paint(&format!("No {which} to remove")))?;
            return Self::print_kept_undated(scope, undated);
        }

        #[cfg(feature = "interactive")]
        if !yes {
            Self::check_can_ask("rm")?;
            let question = if selection.is_bounded() {
                format!("Delete {which} (")
            } else {
                format!("Delete all {noun} (")
            };
            let question = report::counted(theme().accent, &question, picked.len(), ")?");
            let answer = Self::read_confirmation(&format!("{question} {}", Self::yn_hint()));
            if !matches!(answer, Ok(true)) {
                // A terminal that failed is an error, and says so itself.
                if answer.as_ref().err().is_none_or(Self::left_at_the_question) {
                    outln!("{}", report::bare(What::CanceledDeletion))?;
                }
                return answer.map(drop);
            }
        }
        // A build without a terminal UI has nothing to ask with: it deletes
        // as told.
        #[cfg(not(feature = "interactive"))]
        let _ = yes;

        // Exactly the tasks that were counted: one that another process has
        // reopened, rewritten, redated or marked done again meanwhile (while
        // the prompt was waiting) is not what the user agreed to delete.
        let outcome = tm.delete_confirmed(&picked, |shown, now| match scope {
            Scope::Done => now.done && now.done_on == shown.done_on && now.text == shown.text,
            Scope::All => now.done == shown.done && now.date == shown.date && now.text == shown.text,
        })?;
        Self::forget_drafts(&picked, &outcome);
        if !outcome.deleted.is_empty() {
            let tasks = match scope {
                Scope::Done => " done task(s)",
                Scope::All => " task(s)",
            };
            Self::print_removed(&outcome, tasks)?;
        }
        Self::print_kept_undated(scope, undated)?;
        Self::report_unconfirmed(&outcome)
    }

    /// How many `tasks` are gone, and which of the others depended on them.
    fn print_removed(outcome: &crate::storage::ConfirmedDeletion, tasks: &str) -> Result<()> {
        outln!("{}", report::counted(theme().accent, "Removed ", outcome.deleted.len(), tasks))?;
        report::print_unlinked(&outcome.unlinked, "")
    }

    /// The tasks the bounds left alone for want of the day they go by — a
    /// done task with no day on record, with `all` a task without a due
    /// date: a deletion that skips something says so, and names the way to
    /// delete them.
    fn print_kept_undated(scope: crate::storage::Scope, count: usize) -> Result<()> {
        use crate::storage::Scope;
        if count == 0 {
            return Ok(());
        }
        let which = match scope {
            Scope::Done => {
                " done task(s) with no day on record (done before rusk recorded it, or ticked off in a \
                 file by hand)"
            }
            Scope::All => " task(s) with no due date, the day the bounds of `all` go by",
        };
        let how = format!("{which}; `rusk rm {}` without --older/--newer removes them too", scope.word());
        outln!("{}", report::counted(theme().notice, "Kept ", count, &how))
    }

    /// Tasks that were to be deleted but are no longer the tasks read when
    /// the command started (and shown by the prompt). Already deleted ones
    /// are fine; changed ones were kept, and that is an error: the command
    /// did not do what was asked.
    fn report_unconfirmed(outcome: &crate::storage::ConfirmedDeletion) -> Result<()> {
        report::print(What::AlreadyRemoved, &outcome.gone)?;
        match outcome.changed.as_slice() {
            [] => Ok(()),
            [id] => anyhow::bail!(
                "task {id} was changed by another process meanwhile; \
                 it was not deleted — check `rusk list` and run the command again"
            ),
            ids => anyhow::bail!(
                "tasks {} were changed by another process meanwhile; \
                 they were not deleted — check `rusk list` and run the command again",
                ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(" ")
            ),
        }
    }

    fn delete_by_ids(tm: &mut TaskManager, ids: Vec<TaskId>, yes: bool) -> Result<()> {
        let mut not_found: Vec<TaskId> = Vec::new();
        let mut found: Vec<Task> = Vec::new();
        for id in ids {
            match tm.find_task_by_id(id) {
                Some(idx) => found.push(tm.tasks()[idx].clone()),
                None => not_found.push(id),
            }
        }

        #[cfg(feature = "interactive")]
        let found = if yes || found.is_empty() {
            found
        } else {
            match Self::confirm_each(found, tm.tasks()) {
                Ok(confirmed) => confirmed,
                Err(e) => {
                    if Self::left_at_the_question(&e) {
                        report::print(What::NotFound, &not_found)?;
                    }
                    return Err(e);
                }
            }
        };
        #[cfg(not(feature = "interactive"))]
        let _ = yes;

        let mut outcome = crate::storage::ConfirmedDeletion::default();
        if !found.is_empty() {
            // Only a task that still has the text that was shown (and
            // confirmed) is deleted.
            outcome = tm.delete_confirmed(&found, |shown, now| now.text == shown.text)?;
            Self::forget_drafts(&found, &outcome);
            if !outcome.deleted.is_empty() {
                Self::print_removed(&outcome, " task(s)")?;
            }
        }
        report::print(What::NotFound, &not_found)?;
        Self::report_unconfirmed(&outcome)
    }

    pub fn handle_mark_tasks(tm: &mut TaskManager, ids: Vec<TaskId>, priority: bool) -> Result<()> {
        let (marked, not_found) = if priority {
            tm.mark_priority_tasks(ids)?
        } else {
            tm.mark_tasks(ids)?
        };

        // What the toggle did to its flag, not where the task ended up: the
        // list shows done before priority, and "undone" for a priority taken
        // off told the wrong story (REVIEW №74).
        for (id, now_set) in marked {
            let Some(idx) = tm.find_task_by_id(id) else {
                continue;
            };
            let task = &tm.tasks()[idx];
            let what = match (priority, now_set) {
                (false, true) => What::MarkedDone,
                (false, false) => What::MarkedUndone,
                (true, true) => What::PrioritySet,
                (true, false) => What::PriorityRemoved,
            };
            report::print_task(what, task, None)?;
        }

        report::print(What::NotFound, &not_found)
    }

    pub fn handle_edit_tasks(
        tm: &mut TaskManager,
        ids: Vec<TaskId>,
        text: Option<Vec<String>>,
        date: Option<String>,
        after: Option<Vec<TaskId>>,
    ) -> Result<()> {
        if let Some(d) = &date
            && !is_cli_date_clear_value(d)
        {
            validate_cli_date_edit_arg(d)?;
        }
        let edits = tm.edit_tasks_with_after(ids, text, date, after)?;
        Self::report_edits(tm, &edits.tasks)?;
        report::print(What::NotFound, &edits.not_found)
    }

    pub fn handle_list_tasks(tasks: &[Task], compact: bool) -> Result<()> {
        let all: Vec<&Task> = tasks.iter().collect();
        Self::render_task_list(&all, compact, None)
    }

    /// `rusk list` with the tasks in the order its flags gave them (see
    /// [`crate::plugins::order`]); with `only` they are the picked ones,
    /// which may be none.
    pub fn handle_ordered_tasks(tasks: &[&Task], compact: bool, only: bool) -> Result<()> {
        if only && tasks.is_empty() {
            return outln!("{}", theme().warning.paint("No matching tasks"));
        }
        Self::render_task_list(tasks, compact, None)
    }

    /// The tasks as JSON lines: `rusk list --json` and `rusk <IDS> --json`.
    pub fn handle_tasks_as_json(tasks: &[&Task]) -> Result<()> {
        out!("{}", crate::printable::escape_json(crate::codec::ndjson::encode(tasks.iter().copied())?))
    }

    /// Case-insensitive phrase search (see [`crate::search`]): prints
    /// matching tasks in the usual list format (always full text, never
    /// compact) with matches highlighted. With `only_ids`, prints bare task
    /// IDs one per line (script-friendly).
    pub fn handle_search_tasks(tasks: &[Task], query: &str, only_ids: bool) -> Result<()> {
        let query = Query::new(query);
        let matched: Vec<&Task> = tasks
            .iter()
            // Matched against the text as it is shown (escaped), so what
            // search finds is what it can highlight.
            .filter(|t| query.matches(&crate::printable::escape(&t.text)))
            .collect();

        if only_ids {
            let ids: String = matched.iter().map(|task| format!("{}\n", task.id)).collect();
            return out!("{ids}");
        }

        if matched.is_empty() {
            return outln!("{}", theme().warning.paint("No matching tasks"));
        }

        Self::render_task_list(&matched, false, Some(&query))
    }

    /// `rusk <IDS>`: the tasks with these ids in the list's form and order
    /// (always full text, like search), then the ids no task has. With
    /// `json`, the tasks as JSON lines (the NDJSON database format) for
    /// `rusk add --json`: stdout is the data then, so the ids no task has
    /// go to stderr.
    pub fn handle_show_tasks(tasks: &[Task], ids: &[TaskId], json: bool) -> Result<()> {
        let shown: Vec<&Task> = tasks.iter().filter(|t| ids.contains(&t.id)).collect();
        let not_found: Vec<TaskId> = ids
            .iter()
            .copied()
            .filter(|&id| !shown.iter().any(|t| t.id == id))
            .collect();

        if json {
            Self::handle_tasks_as_json(&shown)?;
            if !not_found.is_empty() {
                crate::errln!("{}", report::line(What::NotFound, &not_found, None));
            }
            return Ok(());
        }

        if !shown.is_empty() {
            Self::render_task_list(&shown, false, None)?;
        }
        report::print(What::NotFound, &not_found)
    }

    /// `rusk add --json`: `copies` (what `rusk <IDS> --json` printed) added
    /// as new tasks; each is reported as `rusk add` reports one, and so is a
    /// dependency that could not come along.
    pub fn handle_add_copies(tm: &mut TaskManager, copies: &[Task]) -> Result<()> {
        let copied = tm.add_copies(copies)?;
        for &id in &copied.ids {
            Self::print_added_task(tm, id)?;
        }
        report::print_unlinked(&copied.dropped, ": not among the copied tasks")
    }

    fn render_task_list(tasks: &[&Task], compact: bool, query: Option<&Query>) -> Result<()> {
        let listing = Self::format_task_list(tasks, compact, query, Self::get_max_line_width());
        out!("{listing}")
    }

    /// `rusk list --for-completion-lines`, what the shell completion scripts
    /// read: one line per task, see [`completion_line`].
    pub fn handle_list_tasks_for_completion(tasks: &[Task]) -> Result<()> {
        let listing: String = tasks.iter().map(completion_line).collect();
        out!("{listing}")
    }

    /// `rusk list --for-completion-flags`: the flags the plugins add to
    /// `rusk list`, one per line, and `--only` when there is one it can go
    /// with.
    pub fn handle_list_flags_for_completion(flags: &crate::plugins::ListFlags) -> Result<()> {
        let mut listing: String = flags.names().map(|name| format!("--{name}\n")).collect();
        if !listing.is_empty() {
            listing.push_str("--only\n-o\n");
        }
        out!("{listing}")
    }

    /// `rusk list --for-completion`: the listing as rusk 0.7.3 printed it, for
    /// the completion scripts installed by then — a copy that an upgrade of
    /// the binary does not replace. Their parsers fit this form (a line that
    /// does not start with `<digits>\t` continues the text); fed the escaped
    /// one, they would store `\\` and `\n` in place of a backslash and a
    /// line break.
    pub fn handle_list_tasks_for_old_completion(tasks: &[Task]) -> Result<()> {
        let mut listing = String::new();
        for task in tasks {
            let text = if fits_a_command_line(&task.text) { task.text.as_str() } else { "" };
            let lines: Vec<&str> = text.lines().collect();
            if let Some(first) = lines.first() {
                listing.push_str(&format!("{}\t{}\n", task.id, first));
                for line in lines.iter().skip(1) {
                    listing.push_str(&format!("{line}\n"));
                }
            } else {
                listing.push_str(&format!("{}\t\n", task.id));
            }
        }
        out!("{listing}")
    }

    pub fn handle_restore(tm: &mut TaskManager) -> Result<()> {
        tm.restore_from_backup()?;
        #[cfg(feature = "sync")]
        if let Some(note) = tm.local_path().and_then(|db| crate::sync::note_after_restore(db, tm.tasks())) {
            outln!("{}", theme().notice.paint(&note))?;
        }
        Ok(())
    }
}

/// Whether a shell may put `text` on its command line: a NUL cannot be passed
/// as an argument at all, and DEL and the C1 controls go to the terminal as
/// they are in bash, fish and nu, which obeys them at once (security review of
/// 1.0.0). The other controls every shell shows as `^[` or the like.
fn fits_a_command_line(text: &str) -> bool {
    !text.contains(|c: char| c == '\0' || c.is_control() && c >= '\x7f')
}

/// A task as the completion scripts read it: `<id>\t<text>\n`, and the
/// line holds nothing else. In the text a backslash is `\\`, a line feed
/// `\n`, a carriage return `\r` and a tab `\t` — what `printf %b` and its
/// like in every shell decode — so no part of a text can be read as a line
/// of its own, and the first tab of a line is the one after the id. A text
/// [no command line takes](fits_a_command_line) has an empty field, and the
/// scripts offer nothing for it.
pub(crate) fn completion_line(task: &Task) -> String {
    let mut line = format!("{}\t", task.id);
    if fits_a_command_line(&task.text) {
        for c in task.text.chars() {
            match c {
                '\\' => line.push_str("\\\\"),
                '\n' => line.push_str("\\n"),
                '\r' => line.push_str("\\r"),
                '\t' => line.push_str("\\t"),
                c => line.push(c),
            }
        }
    }
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: TaskId, text: &str) -> Task {
        Task {
            id,
            text: text.to_string(),
            date: None,
            done: false,
            done_on: None,
            priority: false,
            after: Vec::new(),
        }
    }

    #[test]
    fn a_completion_line_holds_the_whole_text_on_one_line() {
        assert_eq!(completion_line(&task(3, "plain text")), "3\tplain text\n");
        assert_eq!(
            completion_line(&task(2, "two first\n1\thijack of one")),
            "2\ttwo first\\n1\\thijack of one\n"
        );
        assert_eq!(
            completion_line(&task(7, "a\\nb \\\\ c\r\nd\n")),
            "7\ta\\\\nb \\\\\\\\ c\\r\\nd\\n\n"
        );
        assert_eq!(completion_line(&task(9, "nul\0byte")), "9\t\n");
        // What a shell would hand to the terminal as it is.
        for text in ["csi\u{9b}2J", "osc\u{9d}0;title\u{9c}", "del\x7f"] {
            assert_eq!(completion_line(&task(9, text)), "9\t\n", "{text:?}");
        }
        assert_eq!(completion_line(&task(9, "esc\x1b[2J \u{a0}é")), "9\tesc\x1b[2J \u{a0}é\n");
    }

    /// A failed save says the text was kept only if the draft is there; if
    /// it could not be written either, the report carries the text.
    #[cfg(feature = "interactive")]
    #[test]
    fn a_failed_save_tells_where_the_text_is() {
        let dir = tempfile::tempdir().unwrap();
        let mut slot = crate::cli::editor::draft::Slot {
            path: dir.path().join("editor-task-1.draft"),
            key: "task-1".into(),
            base: String::new(),
            text: None,
        };
        let failed = || anyhow::anyhow!("Failed to write the database file");

        let report = |slot: &_, buffer: &str| {
            format!(
                "{:#}",
                HandlerCLI::draft_survives_failed_save(failed(), slot, buffer, "rusk edit 1")
            )
        };
        let told = report(&slot, "typed text");
        assert!(told.contains("could not be kept as a draft") && told.ends_with("\ntyped text"), "{told}");

        // A draft of an earlier session is no copy of this text.
        crate::cli::editor::draft::write(&mut slot, "OLD DRAFT").unwrap();
        let told = report(&slot, "typed text");
        assert!(told.contains("could not be kept as a draft") && told.ends_with("\ntyped text"), "{told}");

        crate::cli::editor::draft::write(&mut slot, "typed text").unwrap();
        let told = report(&slot, "typed text");
        assert!(told.contains("kept as a draft: run `rusk edit 1`"), "{told}");
        assert!(!told.contains("typed text"), "{told}");

        // Nor is one that could not be pinned to what the task is now: the next
        // edit does not offer it.
        slot.base = crate::cli::editor::draft::base_of("changed elsewhere");
        let told = report(&slot, "typed text");
        assert!(told.contains("could not be kept as a draft") && told.ends_with("\ntyped text"), "{told}");
    }

    /// REVIEW №33: a task without a date whose text starts with a word that
    /// reads as a date lost the word to the date on a save, even untouched.
    #[cfg(feature = "interactive")]
    #[test]
    fn a_date_like_first_word_stays_text_through_the_editor() {
        let date = chrono::NaiveDate::from_ymd_opt(2027, 1, 1);
        let round_trip = |text: &str, task_date| {
            let prefill = HandlerCLI::edit_prefill(text, task_date);
            assert_eq!(
                HandlerCLI::extract_leading_date(&prefill, task_date),
                (task_date, text.to_string()),
                "{prefill:?}"
            );
            prefill
        };
        for text in ["tomorrow call mom", "Tomorrow call mom", "2d fix", "11-jan-25 x", "+1w later"] {
            assert_eq!(round_trip(text, None), format!("_ {text}"));
            assert_eq!(round_trip(text, date), format!("01-01-2027 _ {text}"));
        }
        // A text that starts with `_` gets the mark after the empty date.
        assert_eq!(round_trip("_ note", None), "_ _ _ note");
        assert_eq!(round_trip("_ note", date), "01-01-2027 _ _ note");
        assert_eq!(round_trip("_", None), "_ _ _");
        assert_eq!(round_trip("call mom tomorrow", None), "call mom tomorrow");
        assert_eq!(round_trip("call mom", date), "01-01-2027 call mom");
        assert_eq!(round_trip("_note", None), "_note");
        // A date of a year no longer taken as input stays the task's date.
        let old = chrono::NaiveDate::from_ymd_opt(100, 1, 1);
        assert_eq!(round_trip("ics old year", old), "01-01-0100 ics old year");
    }

    /// Review of R24: the date typed in front of the `_`, the date deleted
    /// or replaced by `_` — the word after the mark stays text.
    #[cfg(feature = "interactive")]
    #[test]
    fn a_date_edited_around_the_mark_leaves_the_text_alone() {
        let date = chrono::NaiveDate::from_ymd_opt(2027, 1, 1);
        for (buffer, expected) in [
            ("01-01-2027 _ tomorrow call mom", (date, "tomorrow call mom")),
            ("_ tomorrow call mom", (None, "tomorrow call mom")),
            ("_ _ tomorrow call mom", (None, "tomorrow call mom")),
            ("01-01-2027 _\ntomorrow", (date, "tomorrow")),
            // Only one mark goes, and only a whole `_` word.
            ("01-01-2027 _ _ x", (date, "_ x")),
            ("01-01-2027 _x", (date, "_x")),
            ("01-01-2027 x _ y", (date, "x _ y")),
        ] {
            let (date, text) = expected;
            assert_eq!(HandlerCLI::extract_leading_date(buffer, None), (date, text.to_string()), "{buffer:?}");
        }
    }

    /// Review of R24: the check ran on the stored text, while the editor
    /// reads the date from the text it shows, control characters dropped.
    #[cfg(feature = "interactive")]
    #[test]
    fn a_date_hidden_behind_a_control_character_is_marked_too() {
        for (text, shown) in [("2\u{1b}d fix", "2d fix"), ("tomorrow\u{0} call", "tomorrow call")] {
            let prefill = HandlerCLI::edit_prefill(text, None);
            assert_eq!(prefill, format!("_ {text}"));
            let buffer = crate::cli::editor::text_ops::split_multi_line_prefill(&prefill).join("\n");
            assert_eq!(HandlerCLI::extract_leading_date(&buffer, None), (None, shown.to_string()));
        }
    }

    /// `rusk add -d` on a restored draft: the date goes in front, a date
    /// of the draft's own wins, and `_` gives its place to the date.
    #[cfg(feature = "interactive")]
    #[test]
    fn a_restored_draft_gets_the_date_of_the_command_line() {
        let seed = chrono::NaiveDate::from_ymd_opt(2027, 1, 1);
        for (draft, buffer) in [
            ("buy milk", "01-01-2027 buy milk"),
            ("_ tomorrow call", "01-01-2027 _ tomorrow call"),
            ("_ buy milk", "01-01-2027 buy milk"),
            ("_ _ _ note", "01-01-2027 _ _ note"),
            ("05-05-2027 buy milk", "05-05-2027 buy milk"),
        ] {
            let restored = HandlerCLI::with_seed_date(draft.to_string(), seed);
            assert_eq!(restored, buffer, "{draft:?}");
        }
        assert_eq!(HandlerCLI::with_seed_date("_ x".to_string(), None), "_ x");
        // What is stored is the date and the text after the mark.
        let restored = HandlerCLI::with_seed_date("_ tomorrow call".to_string(), seed);
        assert_eq!(HandlerCLI::extract_leading_date(&restored, None), (seed, "tomorrow call".to_string()));
    }

    /// REVIEW №32: a date alone on the first line left the text starting
    /// with an empty line.
    #[cfg(feature = "interactive")]
    #[test]
    fn a_date_alone_on_the_first_line_leaves_no_empty_line() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 19);
        for (buffer, text) in [
            ("19-09-2026\nbuy milk", "buy milk"),
            ("19-09-2026 \nbuy milk", "buy milk"),
            ("19-09-2026 first\nsecond", "first\nsecond"),
            ("19-09-2026 only", "only"),
        ] {
            assert_eq!(HandlerCLI::extract_leading_date(buffer, None), (date, text.to_string()));
        }
        assert_eq!(
            HandlerCLI::extract_leading_date("no date here", None),
            (None, "no date here".to_string())
        );
        assert_eq!(HandlerCLI::extract_leading_date("_\nplain", None), (None, "plain".to_string()));
    }

    /// What `printf %b` makes of the field is the text again.
    #[test]
    fn a_completion_line_decodes_to_the_text() {
        fn decode(field: &str) -> String {
            let mut out = String::new();
            let mut chars = field.chars();
            while let Some(c) = chars.next() {
                if c != '\\' {
                    out.push(c);
                    continue;
                }
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    other => panic!("unexpected escape {other:?} in {field:?}"),
                }
            }
            out
        }
        for text in ["x", "\\", "\\n", "a\\\nb", "tab\there", "\r\n\t\\", "it's \"q\" $HOME"] {
            let line = completion_line(&task(1, text));
            let field = line.strip_prefix("1\t").unwrap().strip_suffix('\n').unwrap();
            assert!(!field.contains(['\n', '\r', '\t']), "{field:?}");
            assert_eq!(decode(field), text);
        }
    }
}
