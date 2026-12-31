//! `keywords`: a task that starts with one of the words of the config's
//! `keywords` (`TODO buy milk`) has that word painted in the `keyword` color.
//!
//! The list, its parsing and the color are the config's: they are data, and
//! a config file is read the same way by every build.

use std::ops::Range;

use super::Plugin;
use crate::cli::HandlerCLI;
use crate::config::{ColorValue, config, theme};

pub struct Keywords;

impl Plugin for Keywords {
    fn head(&self, text: &str) -> Option<(Range<usize>, ColorValue)> {
        find(text, &config().keywords).map(|(at, _)| (at, theme().keyword))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(text: &'a str, keywords: &[&str]) -> Option<&'a str> {
        let keywords: Vec<String> = keywords.iter().map(|k| k.to_string()).collect();
        find(text, &keywords).map(|(at, keyword)| {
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
}
