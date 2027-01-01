use anyhow::{Context, Result};
use colored::*;
use crossterm::{
    event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};

use super::HandlerCLI;
use super::events::{self, Came};
use super::formatter::TEXT_BLOCK_MARGIN;
use super::report::{self, What};
use crate::config::theme;
use crate::model::{Task, TaskId};
use crate::{out, outln};

/// A key typed as itself: no modifier but the Shift that picks its case.
/// A question's `y` is that `y`: Ctrl+Y (the editor's redo) or Alt+Y is no
/// answer (REVIEW section 4).
pub(crate) fn is_bare(modifiers: KeyModifiers) -> bool {
    modifiers.difference(KeyModifiers::SHIFT).is_empty()
}

impl HandlerCLI {
    /// Shared "[y/N]: " tail for confirmation prompts: dimmed (in the
    /// `hint` color) so the accent-colored question stays the visual focus.
    pub(crate) fn yn_hint() -> String {
        format!("{} ", theme().hint.paint("[y/N]:").dimmed())
    }

    /// Whether there is a terminal to talk to: the question on standard
    /// output, the keys from standard input. Every interactive part of
    /// rusk — the editor, the delete prompt — needs both: with either
    /// redirected there is nobody to answer, or the answer comes from
    /// somewhere else than the keys typed (REVIEW №69).
    pub fn on_a_terminal() -> bool {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }

    /// `TERM=dumb`: a terminal that shows escape sequences instead of
    /// obeying them (Emacs' `M-x shell`, some CI). A question of one line
    /// works there; the full-screen editor does not (REVIEW section 4). A
    /// Windows console does not go by `TERM` (review of R30).
    pub fn terminal_is_dumb() -> bool {
        cfg!(unix) && std::env::var_os("TERM").is_some_and(|term| term == "dumb")
    }

    /// Puts `prompt` on the screen and reads one key: `y` is yes, Ctrl+C
    /// aborts, Ctrl+D cancels, anything else is no. For a question whose
    /// "yes" throws something away (`rusk rm`): the `y` itself, not Ctrl+Y
    /// or Alt+Y (REVIEW section 4).
    pub(crate) fn read_confirmation(prompt: &str) -> Result<bool> {
        Self::ask(prompt, is_bare)
    }

    /// [`read_confirmation`](Self::read_confirmation) for a question whose
    /// "no" is the one that throws something away ("Restore unsaved
    /// draft?"): any `y` is yes, Ctrl+Y and Alt+Y too (review of R30).
    pub(crate) fn read_keeping_confirmation(prompt: &str) -> Result<bool> {
        Self::ask(prompt, |_| true)
    }

    /// The question and its key, echoed as the answer it was taken for;
    /// `yes` says which modifiers a `y` may come with. Raw mode is on only
    /// while the key is read, and off again whatever the read gives.
    fn ask(prompt: &str, yes: fn(KeyModifiers) -> bool) -> Result<bool> {
        out!("{prompt}")?;
        enable_raw_mode().context("Failed to enable raw mode")?;
        let key = Self::read_key();
        disable_raw_mode().ok();
        match key? {
            (KeyCode::Char('y' | 'Y'), modifiers) if yes(modifiers) => {
                outln!("y")?;
                Ok(true)
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                outln!()?;
                Err(crate::error::AppError::UserAbort.into())
            }
            (KeyCode::Char('d'), KeyModifiers::CONTROL) => {
                outln!()?;
                Err(crate::error::AppError::UserCancel.into())
            }
            _ => {
                outln!("n")?;
                Ok(false)
            }
        }
    }

    /// The next key pressed. Releases (which Windows reports too, the Enter
    /// that started rusk among them) are no answer.
    fn read_key() -> Result<(KeyCode, KeyModifiers)> {
        loop {
            match events::next(std::time::Duration::from_secs(600))? {
                Came::Event(Event::Key(KeyEvent {
                    code,
                    modifiers,
                    kind: KeyEventKind::Press,
                    ..
                })) => return Ok((code, modifiers)),
                Came::Event(_) | Came::Nothing => {}
                Came::HangUp => anyhow::bail!("the terminal is gone, and the question was not answered"),
            }
        }
    }

    /// Prints the question whether to delete `task`, but for the end of it,
    /// which is returned: the prompt the answer is read after. `dependents`
    /// are the tasks that depend on this one: the question names them, since
    /// the deletion takes it off their lists.
    pub(crate) fn print_delete_question(task: &Task, dependents: &[TaskId]) -> Result<String> {
        let max_line_width = Self::get_max_line_width();
        let width = Self::text_block_width(max_line_width);
        let prompt = format!(" {}", Self::yn_hint());
        let prompt_width = Self::display_width(&prompt);
        let indent = " ".repeat(TEXT_BLOCK_MARGIN);

        outln!("{}", report::line(What::Delete, &[task.id], depended_on(dependents).as_deref()))?;
        let mut rows = Self::text_block_rows(&task.text, task.done, width);
        let last = rows.pop().unwrap_or_default();
        for row in rows {
            outln!("{indent}{row}")?;
        }
        // The answer is read right after the text, or, where that leaves no
        // room for it, at the right edge of a line of its own.
        if Self::display_width(&last) + prompt_width <= width {
            out!("{indent}{last}{prompt}")?;
            return Ok(String::new());
        }
        outln!("{indent}{last}")?;
        let lead = max_line_width.saturating_sub(prompt_width).saturating_sub(TEXT_BLOCK_MARGIN);
        Ok(format!("{}{prompt}", " ".repeat(lead)))
    }
}

/// What the delete question says of the tasks that depend on the one it
/// asks about: all of them up to a handful, then how many more (review of
/// R27: a task that 38 depend on made one line of 38 ids).
fn depended_on(dependents: &[TaskId]) -> Option<String> {
    const NAMED: usize = 5;
    let say = |before: &str, ids: &[TaskId], after: &str| {
        let color = theme().warning;
        format!("{}{}{}", color.paint(before), report::id_list(ids), color.paint(after))
    };
    match dependents {
        [] => None,
        [_] => Some(say("task ", dependents, " depends on it")),
        few if few.len() <= NAMED => Some(say("tasks ", few, " depend on it")),
        many => {
            let named = &many[..NAMED - 1];
            Some(say("tasks ", named, &format!(" and {} more depend on it", many.len() - named.len())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HandlerCLI, is_bare};
    use crossterm::event::KeyModifiers;

    /// REVIEW section 4: Ctrl+Y and Alt+Y answered yes.
    #[test]
    fn a_bare_key_has_no_modifier_but_shift() {
        assert!(is_bare(KeyModifiers::NONE));
        assert!(is_bare(KeyModifiers::SHIFT));
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT, KeyModifiers::SUPER, KeyModifiers::SHIFT | KeyModifiers::CONTROL] {
            assert!(!is_bare(modifiers), "{modifiers:?}");
        }
    }

    #[test]
    fn the_question_names_a_handful_of_dependents() {
        let depended_on = |ids: &[u32]| super::depended_on(ids).map(|note| HandlerCLI::strip_ansi_codes(&note));
        assert_eq!(depended_on(&[]), None);
        assert_eq!(depended_on(&[3]).as_deref(), Some("task 3 depends on it"));
        assert_eq!(depended_on(&[3, 5, 8, 9, 10]).as_deref(), Some("tasks 3, 5, 8, 9, 10 depend on it"));
        let many: Vec<u32> = (2..40).collect();
        assert_eq!(depended_on(&many).as_deref(), Some("tasks 2, 3, 4, 5 and 34 more depend on it"));
    }
}
