//! Plugins: what rusk can do beside its own commands (see PLUGINS.md).
//!
//! The rest of rusk asks "the plugins" and does not know which there are.
//! One that is built in is a Cargo feature and a module here; the others are
//! programs on PATH ([`program`]). Both answer through [`Plugin`], but for
//! one thing: a program that is a command of its own (`rusk <name>`) gets
//! the command line before clap reads it, and nothing is asked of it.

#[cfg(feature = "keywords")]
mod keywords;
#[cfg(feature = "plugins")]
pub mod program;

use std::collections::HashMap;
use std::ffi::OsString;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use anyhow::Result;

use crate::config::ColorValue;
use crate::{Task, TaskId, TaskManager};

/// What a plugin may add. Every method has an answer for a plugin that has
/// nothing to say to it.
pub trait Plugin: Send + Sync {
    /// The word at the start of `text` (a task's, as it is shown: see
    /// [`crate::printable`]) to paint, as a byte range of it, and the color.
    fn head(&self, text: &str) -> Option<(Range<usize>, ColorValue)> {
        let _ = text;
        None
    }

    /// The flags it adds to `rusk list`.
    fn flags(&self) -> Vec<Flag> {
        Vec::new()
    }

    /// The tasks `flag` (one of [`flags`](Self::flags), by name) puts first,
    /// in that order. `tasks` are all there are, in the list's order.
    fn pick(&self, flag: &str, tasks: &[Task]) -> Result<Vec<TaskId>> {
        let _ = (flag, tasks);
        Ok(Vec::new())
    }

    /// Whether the tasks may be others once it has picked.
    fn may_change_tasks(&self) -> bool {
        false
    }
}

/// A flag of `rusk list` that a plugin answers for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flag {
    /// Without its dashes: `todo` for `--todo`.
    pub name: String,
    pub help: String,
}

/// The plugins built into this rusk.
static BUILT_IN: LazyLock<Vec<Arc<dyn Plugin>>> = LazyLock::new(|| {
    let plugins: &[Arc<dyn Plugin>] = &[
        #[cfg(feature = "keywords")]
        Arc::new(keywords::Keywords),
    ];
    plugins.to_vec()
});

/// What the plugins paint at the start of `text`: the first that has
/// something to paint there has its way.
pub fn head(text: &str) -> Option<(Range<usize>, ColorValue)> {
    BUILT_IN.iter().find_map(|plugin| plugin.head(text))
}

/// `tasks` with the picked ones first: pick by pick, each in its own order,
/// a task where it is picked first; then the others, unless `only` the picked
/// ones are asked for. An id no task has picks nothing.
pub fn order<'a>(tasks: &'a [Task], picks: &[Vec<TaskId>], only: bool) -> Vec<&'a Task> {
    let mut left: HashMap<TaskId, &Task> = tasks.iter().map(|task| (task.id, task)).collect();
    let mut ordered: Vec<&Task> = picks.iter().flatten().filter_map(|id| left.remove(id)).collect();
    if !only {
        ordered.extend(tasks.iter().filter(|task| left.contains_key(&task.id)));
    }
    ordered
}

/// A flag with the plugin that answers for it.
pub type ListFlag = (Flag, Arc<dyn Plugin>);

/// The flags the plugins add to `rusk list`.
#[derive(Default)]
pub struct ListFlags {
    flags: Vec<ListFlag>,
}

/// The name clap knows a plugin's flag by: apart from `list`'s own.
fn arg_id(flag: &Flag) -> String {
    format!("plugin:{}", flag.name)
}

impl ListFlags {
    /// Adds the flags of `plugin`. One that `list` has itself, or that a
    /// plugin before this one added, stays theirs.
    fn add(&mut self, plugin: Arc<dyn Plugin>, list: &clap::Command) {
        for flag in plugin.flags() {
            if !is_own_flag(list, &flag.name) && !self.has(&flag.name) {
                self.flags.push((flag, Arc::clone(&plugin)));
            }
        }
    }

    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(flag, _)| flag.name == name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.flags.iter().map(|(flag, _)| flag.name.as_str())
    }

    /// The command `list` with these flags. `--only` goes with them: without
    /// one the help does not offer it.
    fn extend(&self, list: clap::Command) -> clap::Command {
        let list = list.args(self.flags.iter().map(|(flag, _)| {
            clap::Arg::new(arg_id(flag))
                .long(flag.name.clone())
                .help(flag.help.clone())
                .help_heading(HELP_HEADING)
                // Given twice it counts where it stands first: an alias may
                // hold it already. Of a `SetTrue` clap knows the last place.
                .action(clap::ArgAction::Append)
                .num_args(0)
                .default_missing_value("true")
        }));
        if self.flags.is_empty() && list.get_arguments().any(|arg| arg.get_id() == "only") {
            return list.mut_arg("only", |only| only.hide(true));
        }
        list
    }

    /// The flags on the command line, in the order they were given; `list`
    /// is what clap made of the arguments of `rusk list`.
    pub fn given(&self, list: &clap::ArgMatches) -> Vec<&ListFlag> {
        let mut given: Vec<(usize, &ListFlag)> = self
            .flags
            .iter()
            .filter_map(|of_plugin| Some((list.index_of(&arg_id(&of_plugin.0))?, of_plugin)))
            .collect();
        given.sort_by_key(|(at, _)| *at);
        given.into_iter().map(|(_, of_plugin)| of_plugin).collect()
    }
}

/// What each of the flags `given` puts first, for [`order`]. Where one of them
/// may have changed the tasks, `tm` reads them again, for the next one and for
/// the list: an id in it is to be that of the task it stands by.
pub fn pick(given: &[&ListFlag], tm: &mut TaskManager) -> Result<Vec<Vec<TaskId>>> {
    let mut picks = Vec::with_capacity(given.len());
    for (flag, plugin) in given {
        picks.push(plugin.pick(&flag.name, tm.tasks())?);
        if plugin.may_change_tasks() {
            tm.reload()?;
        }
    }
    Ok(picks)
}

/// The heading of the plugins' flags in `rusk list --help`.
pub const HELP_HEADING: &str = "Plugins";

/// Whether `rusk list` has the flag `--name` itself. `help` is not among the
/// arguments before clap builds the command, `version` never is: a keyword
/// that took one of them would take the help away.
fn is_own_flag(list: &clap::Command, name: &str) -> bool {
    ["help", "version"].contains(&name) || list.get_arguments().any(|arg| arg.get_long() == Some(name))
}

/// `cmd`, rusk's command line, with what the plugins add to it: their flags
/// of `rusk list`, and in the long help what there is. `args` is the command
/// line at hand: programs are looked for only as far as it has to do with
/// them.
pub fn extend(cmd: clap::Command, args: &[OsString]) -> (clap::Command, ListFlags) {
    let mut flags = ListFlags::default();
    // What each adds, and its path.
    #[cfg_attr(not(feature = "plugins"), allow(unused_mut))]
    let mut programs: Vec<(String, String)> = Vec::new();
    if let Some(list) = cmd.find_subcommand("list") {
        for plugin in BUILT_IN.iter() {
            flags.add(Arc::clone(plugin), list);
        }
        #[cfg(feature = "plugins")]
        for program in program::wanted_by(args, &cmd, |name| is_own_flag(list, name) || flags.has(name)) {
            programs.push(program.described());
            if program.kind == program::Kind::ListFlag {
                flags.add(Arc::new(program), list);
            }
        }
    }
    #[cfg(not(feature = "plugins"))]
    let _ = args;
    let help = cmd.get_after_long_help().map(ToString::to_string).unwrap_or_default();
    let cmd = cmd
        .mut_subcommand("list", |list| flags.extend(list))
        .after_long_help(help + &long_help(&programs));
    (cmd, flags)
}

/// The part of `rusk --help` about the plugins: how a program becomes one,
/// and those there are, each of `programs` with its path.
fn long_help(programs: &[(String, String)]) -> String {
    if cfg!(not(any(feature = "keywords", feature = "plugins"))) {
        return String::new();
    }
    let mut help = String::from("\nPlugins (see PLUGINS.md):\n");
    if cfg!(feature = "plugins") {
        help.push_str(
            "  A program `rusk-<name>` on PATH is the command `rusk <name>`.\n  \
             A program `rusk-list-<name>` on PATH is the flag `rusk list --<name>`.\n",
        );
    }
    if cfg!(feature = "keywords") {
        help.push_str("  keywords (built in)\n");
    }
    let width = programs.iter().map(|(typed, _)| typed.len()).max().unwrap_or(0);
    for (typed, path) in programs {
        help.push_str(&format!("  {typed:<width$}  {path}\n"));
    }
    help
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tasks(ids: &[TaskId]) -> Vec<Task> {
        let task = |id: &TaskId| Task {
            id: *id,
            text: format!("task {id}"),
            date: None,
            done: false,
            done_on: None,
            priority: false,
            after: Vec::new(),
        };
        ids.iter().map(task).collect()
    }

    fn ordered(picks: &[&[TaskId]], only: bool) -> Vec<TaskId> {
        let tasks = tasks(&[1, 2, 5, 3, 4]);
        let picks: Vec<Vec<TaskId>> = picks.iter().map(|ids| ids.to_vec()).collect();
        order(&tasks, &picks, only).iter().map(|task| task.id).collect()
    }

    #[test]
    fn the_picked_tasks_come_first_and_the_others_keep_their_order() {
        assert_eq!(ordered(&[], false), [1, 2, 5, 3, 4]);
        assert_eq!(ordered(&[&[4, 2]], false), [4, 2, 1, 5, 3]);
        assert_eq!(ordered(&[&[]], false), [1, 2, 5, 3, 4]);
        assert_eq!(ordered(&[&[4, 2]], true), [4, 2]);
        assert_eq!(ordered(&[&[]], true), Vec::<TaskId>::new());
    }

    #[test]
    fn a_task_is_listed_once_where_it_is_picked_first() {
        assert_eq!(ordered(&[&[3, 1], &[1, 4]], false), [3, 1, 4, 2, 5]);
        assert_eq!(ordered(&[&[3, 3, 1, 3]], true), [3, 1]);
        // An id no task has.
        assert_eq!(ordered(&[&[9, 0, 5]], true), [5]);
    }

    /// Two flags, the first of them `list`'s own already.
    struct Two;

    impl Plugin for Two {
        fn flags(&self) -> Vec<Flag> {
            let flag = |name: &str| Flag { name: name.to_string(), help: format!("help of {name}") };
            ["compact", "help", "version", "even", "odd"].map(flag).to_vec()
        }

        fn pick(&self, flag: &str, tasks: &[Task]) -> Result<Vec<TaskId>> {
            let rest = if flag == "even" { 0 } else { 1 };
            Ok(tasks.iter().map(|task| task.id).filter(|id| id % 2 == rest).collect())
        }
    }

    fn list() -> clap::Command {
        clap::Command::new("list").arg(clap::Arg::new("compact").long("compact").action(clap::ArgAction::SetTrue))
    }

    fn given(line: &[&str]) -> Vec<String> {
        let mut flags = ListFlags::default();
        flags.add(Arc::new(Two), &list());
        let args = std::iter::once(&"list").chain(line);
        let matches = flags.extend(list()).try_get_matches_from(args).unwrap();
        flags.given(&matches).iter().map(|(flag, _)| flag.name.clone()).collect()
    }

    #[test]
    fn the_flags_come_in_the_order_of_the_command_line() {
        assert_eq!(given(&[]), Vec::<String>::new());
        assert_eq!(given(&["--odd", "--compact", "--even"]), ["odd", "even"]);
        assert_eq!(given(&["--even", "--odd"]), ["even", "odd"]);
        assert_eq!(given(&["--even", "--even"]), ["even"]);
        assert_eq!(given(&["--even", "--odd", "--even"]), ["even", "odd"]);
    }

    #[test]
    fn a_flag_of_the_command_itself_stays_its_own() {
        let mut flags = ListFlags::default();
        flags.add(Arc::new(Two), &list());
        // And one that is there already stays the first plugin's.
        flags.add(Arc::new(Two), &list());
        assert_eq!(flags.names().collect::<Vec<_>>(), ["even", "odd"]);
        let mut tm = TaskManager::new_empty_with_path("never-read.json".into());
        tm.tasks = tasks(&[1, 2, 3]);
        let picks = pick(&flags.given(&flags.extend(list()).get_matches_from(["list", "--odd"])), &mut tm);
        assert_eq!(picks.unwrap(), [vec![1, 3]]);
    }
}
