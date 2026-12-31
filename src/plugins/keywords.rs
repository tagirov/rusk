//! `keywords`: a task that starts with one of the words of the config's
//! `keywords` (`TODO buy milk`) has that word painted in the `keyword` color,
//! and `rusk list --todo` puts such tasks first.
//!
//! The list, its parsing and the color are the config's: they are data, and
//! a config file is read the same way by every build.

use std::ops::Range;

use anyhow::Result;

use super::{Flag, Plugin};
use crate::cli::HandlerCLI;
use crate::config::{ColorValue, config, theme};
use crate::{Task, TaskId};

pub struct Keywords;

impl Plugin for Keywords {
    fn head(&self, text: &str) -> Option<(Range<usize>, ColorValue)> {
        find(text, &config().keywords).map(|(at, _)| (at, theme().keyword))
    }

    fn flags(&self) -> Vec<Flag> {
        flags_of(&config().keywords)
    }

    fn pick(&self, flag: &str, tasks: &[Task]) -> Result<Vec<TaskId>> {
        Ok(picked(flag, tasks, &config().keywords))
    }
}

/// The one of `keywords` that `text` (as it is shown, see
/// [`crate::printable`]) starts with, and where it stands: the first word of
/// the first line, in that case only (`todo` and `TEMPO` are no keywords).
/// Punctuation after it does not count, `TODO: buy milk` is a TODO, unless
/// the list has the word with it.
pub fn find<'a>(text: &str, keywords: &'a [String]) -> Option<(Range<usize>, &'a str)> {
    let line = text.split('\n').next().unwrap_or("");
    let start = line.len() - line.trim_start().len();
    let word = line[start..].split(char::is_whitespace).next().unwrap_or("");
    [word, HandlerCLI::trim_trailing_punctuation(word)]
        .into_iter()
        .filter(|word| !word.is_empty())
        .find_map(|word| {
            let keyword = keywords.iter().find(|keyword| *keyword == word)?;
            Some((start..start + word.len(), keyword.as_str()))
        })
}

/// The flag of a keyword: `--todo` for `TODO`. It starts with a letter or a
/// digit (of any script) and holds only those, `-` and `_`, or there is none:
/// a flag is typed in a shell and offered by its completion. The punctuation
/// the word may have at its end counts here as little as it does in a task.
fn flag_name(keyword: &str) -> Option<String> {
    let name = HandlerCLI::trim_trailing_punctuation(keyword).to_lowercase();
    let fits = name.starts_with(char::is_alphanumeric)
        && name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_');
    fits.then_some(name)
}

/// The flags of `keywords`, in their order. Those that differ in case only
/// (`BUG bug`) share one.
fn flags_of(keywords: &[String]) -> Vec<Flag> {
    let mut words: Vec<(String, Vec<&str>)> = Vec::new();
    for keyword in keywords {
        let Some(name) = flag_name(keyword) else { continue };
        match words.iter_mut().find(|(known, _)| *known == name) {
            Some((_, words)) if words.contains(&keyword.as_str()) => {}
            Some((_, words)) => words.push(keyword),
            None => words.push((name, vec![keyword])),
        }
    }
    words
        .into_iter()
        .map(|(name, words)| Flag { name, help: format!("The tasks that start with {} first", words.join(" or ")) })
        .collect()
}

/// The tasks that start with a keyword of `flag`, in the list's order.
fn picked(flag: &str, tasks: &[Task], keywords: &[String]) -> Vec<TaskId> {
    let starts_with_it = |task: &&Task| {
        // Looked at as it is shown: what is painted is what is picked.
        find(&crate::printable::escape(&task.text), keywords)
            .is_some_and(|(_, keyword)| flag_name(keyword).as_deref() == Some(flag))
    };
    tasks.iter().filter(starts_with_it).map(|task| task.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(keywords: &[&str]) -> Vec<String> {
        keywords.iter().map(|k| k.to_string()).collect()
    }

    fn found<'a>(text: &'a str, keywords: &[&str]) -> Option<&'a str> {
        find(text, &list(keywords)).map(|(at, keyword)| {
            assert_eq!(&text[at.clone()], keyword);
            &text[at]
        })
    }

    #[test]
    fn a_keyword_is_the_first_word_of_the_first_line() {
        let list = ["TODO", "WIP", "СРОЧНО"];
        for (text, keyword) in [
            ("TODO buy milk", Some("TODO")),
            ("TODO", Some("TODO")),
            ("TODO\nbuy milk", Some("TODO")),
            ("  TODO buy milk", Some("TODO")),
            ("СРОЧНО позвонить", Some("СРОЧНО")),
            ("buy TODO milk", None),
            ("buy milk\nTODO", None),
            ("\nTODO", None),
            ("todo buy milk", None),
            ("TODOS", None),
            ("TODO-list", None),
            ("", None),
            (" ", None),
        ] {
            assert_eq!(found(text, &list), keyword, "{text:?}");
        }
        assert_eq!(found("TODO", &[]), None);
        assert_eq!(found("", &[""]), None);
    }

    #[test]
    fn punctuation_after_a_keyword_does_not_count() {
        for text in ["TODO: buy milk", "TODO:", "TODO...", "TODO!? now", "TODO： 牛乳"] {
            assert_eq!(found(text, &["TODO"]), Some("TODO"), "{text:?}");
        }
        for text in ["TODO:buy", "(TODO) buy", ":TODO", "..."] {
            assert_eq!(found(text, &["TODO"]), None, "{text:?}");
        }
        // The list may name a word with it.
        assert_eq!(found("TODO: buy milk", &["TODO:"]), Some("TODO:"));
        assert_eq!(found("TODO: buy milk", &["TODO", "TODO:"]), Some("TODO:"));
        assert_eq!(found("TODO buy milk", &["TODO:"]), None);
        assert_eq!(found("!!! now", &["!!!"]), Some("!!!"));
    }

    #[test]
    fn a_keyword_has_its_lower_case_as_a_flag() {
        for (keyword, flag) in [
            ("TODO", Some("todo")),
            ("todo", Some("todo")),
            ("FOR-LATER_2", Some("for-later_2")),
            ("2DO", Some("2do")),
            ("СРОЧНО", Some("срочно")),
            ("緊急", Some("緊急")),
            ("TODO:", Some("todo")),
            ("-X", None),
            ("_X", None),
            // Its lower case is an `i` and a combining dot.
            ("İ", None),
            ("!!!", None),
            ("A/B", None),
            ("A=B", None),
            ("$(date)", None),
            ("`date`", None),
            ("A\\B", None),
            ("", None),
        ] {
            assert_eq!(flag_name(keyword).as_deref(), flag, "{keyword:?}");
        }
    }

    #[test]
    fn keywords_that_differ_in_case_share_a_flag() {
        let flags = flags_of(&list(&["BUG", "TODO", "bug", "BUG", "!!!"]));
        assert_eq!(flags.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["bug", "todo"]);
        assert_eq!(flags[0].help, "The tasks that start with BUG or bug first");
        assert_eq!(flags[1].help, "The tasks that start with TODO first");
    }

    #[test]
    fn a_flag_picks_the_tasks_that_start_with_its_keywords() {
        // The CR of the last one is shown, as `\r`: its text starts with that.
        let texts =
            ["TODO a", "b TODO", "BUG c", "TODO: d", "bug e", "todo f", "TODO\x07 g", "\r\nTODO h", "\rTODO i"];
        let tasks: Vec<Task> = texts
            .iter()
            .zip(1..)
            .map(|(text, id)| Task {
                id,
                text: text.to_string(),
                date: None,
                done: id == 1,
                done_on: None,
                priority: false,
                after: Vec::new(),
            })
            .collect();
        let keywords = list(&["TODO", "BUG", "bug"]);
        assert_eq!(picked("todo", &tasks, &keywords), [1, 4]);
        assert_eq!(picked("bug", &tasks, &keywords), [3, 5]);
        assert_eq!(picked("wip", &tasks, &keywords), Vec::<TaskId>::new());
        assert_eq!(picked("todo", &tasks, &list(&["TODO", "TODO:"])), [1, 4]);
    }
}
