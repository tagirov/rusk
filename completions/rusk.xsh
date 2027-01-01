# Xonsh completion script for rusk
#
# Installation:
#   1. Automatic (recommended):
#      rusk completions install xonsh
#
#   2. Manual:
#      Generate script using rusk command:
#      mkdir -p ~/.config/xonsh/rc.d
#      rusk completions show xonsh > ~/.config/xonsh/rc.d/rusk.xsh
#      (when XDG_CONFIG_HOME is set: $XDG_CONFIG_HOME/xonsh/rc.d/rusk.xsh)
#
#   xonsh reads the files of rc.d by itself when it starts. In a session that
#   runs already: source ~/.config/xonsh/rc.d/rusk.xsh
#
# What is defined here lands among the user's own names: all of it starts
# with `_rusk`, and modules are imported where they are used. In a .xsh file
# an operand of `and`, `or` or `not` whose name xonsh does not know, as the
# variable of a comprehension, is run as a command: there are none of these.

# ============================================================================
# The words
# ============================================================================

# The commands with their aliases, and what `rusk help` takes.
_RUSK_COMMANDS = (
    "add a edit e mark m rm list l last search s restore r gen g serve sync completions c help"
).split()
_RUSK_HELP_TOPICS = "add edit mark rm list last search restore gen serve sync completions".split()

# What `rusk completions install` and `show` take.
_RUSK_SHELLS = "bash zsh fish nu powershell elvish xonsh".split()

_RUSK_HELP_FLAGS = ["-h", "--help"]
_RUSK_DATE_FLAGS = ["-d", "--date"]
_RUSK_AFTER_FLAGS = ["-a", "--after"]

# What the list of candidates says next to a word.
_RUSK_ABOUT = {
    word: about
    for words, about in {
        "add a": "Add a new task",
        "edit e": "Edit tasks by id(s)",
        "mark m": "Mark tasks as done/undone",
        "rm": "Delete tasks",
        "list l": "List all tasks",
        "last": "Show the last change of the database",
        "search s": "Search tasks by text",
        "restore r": "Restore from backup",
        "gen g": "Generate a read-only HTML page",
        "serve": "Serve the web UI",
        "sync": "Synchronize with a remote",
        "completions c": "Install shell completions",
        "help": "Print help for a command",
        "-h --help": "Show help",
        "-V --version": "Show version",
        "--json": "Tasks as JSON lines",
        "-d --date": "Set task date",
        "-a --after": "Depend on tasks",
        "-p --priority": "Toggle priority",
        "-c --compact": "One line per task",
        "--no-compact": "Full view for this run",
        "--only": "Only the tasks these flags pick",
        "--id": "Print only the ids",
        "done": "The completed tasks",
        "all": "Every task, open or done",
        "--older": "Completed this long ago or earlier",
        "--newer": "Completed this long ago or later",
        "-y --yes": "Delete without asking",
        "-o --output": "Output file path",
        "--host": "Bind address",
        "--port": "Port",
        "push": "Upload local tasks to the remote",
        "pull": "Replace the local database with the remote tasks",
        "--force": "Overwrite changes on the other side",
        "install": "Install completions for a shell",
        "show": "Show completion script",
    }.items()
    for word in words.split()
}

# ============================================================================
# What rusk says
# ============================================================================


def _rusk_program(env):
    """The path of rusk, or None. Not by shutil.which(), nor by its bare name:
    on Windows both take a rusk.exe of the current directory first."""
    import os

    endings = env.get("PATHEXT", ".EXE").split(os.pathsep) if os.name == "nt" else [""]
    for directory in env.get("PATH", "").split(os.pathsep):
        for ending in endings:
            path = os.path.join(directory, "rusk" + ending)
            if os.path.isabs(directory) and os.path.isfile(path) and os.access(path, os.X_OK):
                return path
    return None


def _rusk_output(args, assigned):
    """What `rusk <args>` prints, as a list of lines, with the variables of
    `assigned` set; nothing of a rusk that is not there."""
    import subprocess
    from xonsh.built_ins import XSH

    env = {**XSH.env.detype(), **assigned}
    program = _rusk_program(env)
    if program is None:
        return []
    try:
        output = subprocess.run(
            [program, *args],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        ).stdout
    except OSError:
        return []
    # Not splitlines(): it splits at characters a text may hold.
    return output.decode("utf-8", "replace").split("\n")


def _rusk_task_text(task_id, assigned):
    """The text of a task from `rusk list --for-completion-lines`, or None.

    Each task is one line, `<id><TAB><text>`, with a backslash, a line feed,
    a carriage return and a tab escaped in the text as \\\\, \\n, \\r and \\t.
    """
    import re

    escapes = {"n": "\n", "r": "\r", "t": "\t"}
    for line in _rusk_output(["list", "--for-completion-lines"], assigned):
        listed_id, _, text = line.partition("\t")
        if listed_id == task_id:
            return re.sub(r"\\(.)", lambda m: escapes.get(m[1], m[1]), text)
    return None


def _rusk_quote(text):
    """`text` for the command line, where it has to come back as it is.

    Plain words stay bare, but for `and` and `or`, which are operators of
    xonsh, and `async`, which it swaps with a number after it. Else a string:
    xonsh expands `$NAME` and `~` in one, unless it is raw. What a raw string
    cannot hold goes through Python, as `@('...')`.
    """
    import re

    def is_plain(word):
        # Digits, a name as Python knows them, or a name after digits: xonsh
        # cannot read the letters and digits outside of these (`²`).
        name = word.lstrip("0123456789")
        return name.isidentifier() if name else word != ""

    words = text.split(" ")
    if all(is_plain(word) for word in words) and not {"and", "or", "async"} & set(words):
        return text
    if not re.search(r"[$~\\]", text):
        return repr(text)
    if text.isprintable() and not text.endswith("\\"):
        for quote in "'\"":
            if quote not in text:
                return f"r{quote}{text}{quote}"
    return f"@({text!r})"


# ============================================================================
# The completer
# ============================================================================


def _rusk_read_args(args):
    """What the finished arguments of `add` and `edit` hold: the words that
    are no flags (the task text, the ids), the flags not given yet of
    -d/--date and -a/--after (each can be given once, also as `--date=X` or
    `-dX`), and whether the last one still waits for its value."""
    words, waits = [], False
    unused = {"d": _RUSK_DATE_FLAGS, "a": _RUSK_AFTER_FLAGS}
    for arg in args:
        if waits:
            waits = False
        elif arg in _RUSK_DATE_FLAGS + _RUSK_AFTER_FLAGS:
            waits = True
            unused.pop(arg.lstrip("-")[0], None)
        elif arg.startswith(("--date=", "-d")):
            unused.pop("d", None)
        elif arg.startswith(("--after=", "-a")):
            unused.pop("a", None)
        elif not arg.startswith("-"):
            words.append(arg)
    return words, [flag for flags in unused.values() for flag in flags], waits


def _rusk_has_id(words):
    """Whether an id, or a comma-separated list of them, is among `words`."""
    import re

    return any(re.fullmatch("[0-9,]+", word) for word in words)


def _rusk_list_flags(args, assigned):
    """The flags of `list` that can still be given after `args`: its own, and
    the ones rusk names, of keywords and of programs (an older rusk answers
    with an error, and names none). Not the ones among `args`, in either
    spelling; --json and the views rule each other out."""
    long = {"-c": "--compact", "-o": "--only", "-h": "--help"}
    given = set()
    for arg in args:
        # Short flags may share one dash: -co
        short = arg.startswith("-") and not arg.startswith("--")
        given.update([long.get(f"-{letter}") for letter in arg[1:]] if short else [arg])
    if given & {"--compact", "--no-compact"}:
        given.add("--json")
    elif "--json" in given:
        given.update(["--compact", "--no-compact"])
    named = _rusk_output(["list", "--for-completion-flags"], assigned)
    flags = ["-c", "--compact", "--no-compact", "--json", *filter(None, named), *_RUSK_HELP_FLAGS]
    return [flag for flag in flags if long.get(flag, flag) not in given]


def _rusk_candidates(before, cur, assigned):
    """The words that may stand where `cur` is typed, after the words
    `before` (the ones after `rusk`) and with the variables `assigned` in
    front of them; None where a file name belongs."""
    if not before:
        # The first word is a command (or a flag of rusk itself), a command
        # typed in full too: Tab ends the word, the next Tab offers what
        # follows it.
        return [*_RUSK_HELP_FLAGS, "-V", "--version", "--json"] if cur.startswith("-") else _RUSK_COMMANDS

    command, *args = before
    prev = before[-1]
    help_flags = _RUSK_HELP_FLAGS

    if "--" in args:
        # Every word after it is text.
        return []

    if command in ("add", "a"):
        words, unused, waits = _rusk_read_args(args)
        if waits or "--json" in args:
            return help_flags
        if words:
            return unused + help_flags
        # --json takes the tasks from standard input: nothing else goes with it
        return help_flags if args else ["--json", *help_flags]

    if command in ("edit", "e"):
        words, unused, waits = _rusk_read_args(args)
        return unused + help_flags if _rusk_has_id(words) and not waits else help_flags

    if command in ("mark", "m"):
        return ["-p", "--priority", *help_flags]

    if command == "rm":
        # Ids (never offered) or a word, `done` or `all`; `--older`/`--newer`
        # go with a word and take a free value, `--yes` goes with both. The
        # words are offered until one of them, or an id, is on the line.
        if prev in ("--older", "--newer"):
            return []
        ages, yes = ["--older", "--newer"], ["-y", "--yes", *help_flags]
        if "done" in args or "all" in args:
            return ages + yes
        return yes if _rusk_has_id(args) else ["done", "all", *ages, *yes]

    if command in ("list", "l"):
        return _rusk_list_flags(args, assigned) if cur[:1] in ("", "-") else []

    if command in ("search", "s"):
        return ["--id", *help_flags]

    if command in ("last", "restore", "r"):
        return help_flags

    if command in ("gen", "g"):
        return None if prev in ("-o", "--output") else ["-o", "--output", *help_flags]

    if command == "serve":
        # --host and --port take a free value
        return [] if prev in ("--host", "--port") else ["--host", "--port", *help_flags]

    if command == "sync":
        directions = ["push", "pull"]
        return ["--force", *help_flags] if set(args) & set(directions) else directions + help_flags

    if command in ("completions", "c"):
        actions = ["install", "show"]
        if not set(args) & set(actions):
            return actions + help_flags
        # The shells not on the line yet, for `install` and `show` alike
        return [shell for shell in _RUSK_SHELLS if shell not in args] + help_flags

    if command == "help":
        # `rusk help <command> [<subcommand>]`, nothing more
        subcommands = {"sync": ["push", "pull"], "completions": ["install", "show"]}
        return _RUSK_HELP_TOPICS if not args else subcommands.get(args[0], []) if len(args) == 1 else []

    if command == "--json" or command[:1] in tuple("0123456789"):
        # Task ids in place of the command, never offered, and --json with them
        return help_flags if "--json" in before else ["--json", *help_flags]

    return []


def _rusk_value(word):
    """What `word` is as the value of a variable, in `$RUSK_DB='x.json' rusk`:
    a string, without escapes unless it is raw, or a bare word. None for what
    is for xonsh to work out (`p'...'`, `f'...'`, `@(...)`, `$(...)`)."""
    import re
    from xonsh.tools import expand_path

    string = re.fullmatch(r"(r?)(['\"])(.*)\2", word, re.DOTALL)
    raw, special, text = string.groups() if string else ("", "'\"`(){}[]*?", word)
    if string and not raw:
        special += "\\"
    if set(special) & set(text):
        return None
    return text if raw else expand_path(text)


def _rusk_complete(context):
    """Completion for the command `rusk`"""
    import re
    from xonsh.built_ins import XSH
    from xonsh.completers.tools import RichCompletion

    command = context.command
    if command is None:
        return None
    given = command.args[: command.arg_index]
    # Variables for this one command: `$RUSK_DB='x.json' rusk edit 1`
    assigned = {}
    while given:
        name, equals, word = given[0].value.partition("=")
        if not equals or not re.fullmatch(r"\$\w+", name):
            break
        value = _rusk_value(word)
        if value is None:
            # What is offered could be of another database.
            return None
        assigned[name[1:]] = value
        given = given[1:]
    if not given or given[0].raw_value != "rusk":
        return None
    if given[-1].is_io_redir:
        # A file name after `>`: xonsh's own completers know those.
        return None
    before, cur = [arg.value for arg in given[1:]], command.prefix

    candidates = _rusk_candidates(before, cur, assigned)
    if candidates is None:
        return None
    if command.opening_quote:
        # Text, in quotes that are the user's to close.
        raise StopIteration

    if len(before) == 1 and before[0] in ("edit", "e") and re.fullmatch("[0-9]+", cur):
        # `rusk edit <id><TAB>`: the id with the text of the task after it. A
        # text that starts with `-` would be read as options: after `--` rusk
        # takes it as text.
        # An alias called rusk may pick another database: then no text, as it
        # has to be the one that the line changes.
        text = None if "rusk" in XSH.aliases else _rusk_task_text(cur, assigned)
        if text:
            dashes = "-- " if text.startswith("-") else ""
            shown = "".join(c if c.isprintable() else " " for c in text)
            return {
                RichCompletion(f"{cur} {dashes}{_rusk_quote(text)}", display=f"{cur} {shown}", append_space=True)
            }

    about, other = _RUSK_ABOUT, ""
    if before and before[0] in ("list", "l"):
        about, other = {**about, "-o": about["--only"]}, "Put the tasks it picks first"
    # Flags once a `-` is typed, words of the command once something else is.
    offered = {
        RichCompletion(word, description=about.get(word, other), append_space=True)
        for word in candidates
        if word.startswith(cur)
    }
    if not offered:
        # The end of it: the completers after this one would offer file names,
        # and rusk takes none here.
        raise StopIteration
    return offered


def _rusk_register():
    """Puts the completer in front of the ones that know nothing of rusk (its
    bash completion, file names)."""
    from xonsh.built_ins import XSH
    from xonsh.completers.completer import add_one_completer

    _rusk_complete.contextual = True
    XSH.completers.pop("rusk", None)
    add_one_completer("rusk", _rusk_complete, "start")


# rc.d is read for scripts too, which complete nothing.
if __xonsh__.env.get("XONSH_INTERACTIVE"):
    _rusk_register()
