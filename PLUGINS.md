# Plugins

A plugin adds to rusk what not everybody needs. There are two kinds: built in,
and programs of your own.

| | Built in | A program on `PATH` |
|---|---|---|
| A command, `rusk <name>` | — | `rusk-<name>` |
| A flag of the list that puts tasks first, `rusk list --<name>` | `keywords` | `rusk-list-<name>` |
| A color for the first word of a task | `keywords` | — |

There is nothing to register and no directory for plugins: a program that is
there is a plugin, and it runs when you type its name. `rusk --help` lists
those there are with their paths, `rusk list --help` the flags.

- [`keywords`](#keywords)
- [A command: `rusk-<name>`](#a-command-rusk-name)
- [A flag of the list: `rusk-list-<name>`](#a-flag-of-the-list-rusk-list-name)
- [Names and search](#names-and-search)
- [Windows](#windows)
- [Good to know](#good-to-know)
- [What is no plugin](#what-is-no-plugin)

## `keywords`

Built in. A task whose text starts with one of the words of `keywords`
(`TEMP INFO FIXME WIP PLAN TODO` unless the config says otherwise) has that
word painted in the list, and is put first by the flag of that word:

```bash
rusk list --todo        # the tasks that start with TODO first, then the others
rusk list --todo -o     # only those
```

- What counts as a match, which keywords have a flag, and how to change the
  list and the color: [CONFIG.md](CONFIG.md#keywords).
- `keywords =` with no value in the config turns it off.
- It is a Cargo feature of the same name, on by default:
  `cargo build --no-default-features --features …` leaves it out.

## A command: `rusk-<name>`

`rusk-<name>` is the command `rusk <name>`, as in git and cargo. A shell
script `rusk-today` that shows what was done today (it needs
[jq](https://jqlang.org)):

```sh
#!/bin/sh
ids=$("$RUSK" --json | jq --arg day "$(date +%Y-%m-%d)" 'select(.done_on == $day) | .id' | paste -sd, -)
[ -z "$ids" ] || "$RUSK" "$ids"
```

Put it in a directory of your `PATH`, make it executable (`chmod +x`), and run
`rusk today`.

- The name has to be the first word after `rusk`. Everything after it goes to
  the program as it is, `--help` too: `rusk today --help` is the program's own
  help, and `rusk help today` is the same.
- rusk is replaced by the program: its output, its questions and its exit code
  are the command's.
- `RUSK` in the environment is the path of the rusk that was called. With
  `"$RUSK"` the program reads and changes the same tasks: `"$RUSK" --json`
  prints all of them as JSON lines, `"$RUSK" 3 --json` one, `"$RUSK" add …`
  and the other commands change them.
- Let rusk show the tasks, as above. A text may hold control characters: rusk
  escapes them, `jq -r .text` sends them to the terminal.
- `NO_COLOR=1` is set when you turned colors off, in the config too.

## A flag of the list: `rusk-list-<name>`

`rusk-list-<name>` is the flag `rusk list --<name>`. It is given the tasks and
answers with the ids of those that come first. `rusk-list-due`, the open tasks
with a due date, the nearest first:

```python
#!/usr/bin/env python3
import json, sys

tasks = [json.loads(line) for line in sys.stdin.buffer]
due = [task for task in tasks if task["date"] and not task["done"]]
for task in sorted(due, key=lambda task: task["date"]):
    print(task["id"])
```

```bash
rusk list --due             # these first, then the others
rusk list --due -o          # only these
rusk list --todo --due -c   # with the flag of a keyword, and any view
```

The protocol:

- **Standard input**: all tasks, done ones too, in the order of the list, one
  JSON object per line, exactly as `rusk list --json` prints them. `id`,
  `text`, `date` (`YYYY-MM-DD` or `null`), `done` and `priority` are always
  there; `done_on` (the day a task was done) and `after` (the ids it depends
  on) only when there is something to say. The program need not read them.
- **Standard output**: ids, one per line, in the order to list them. Blank
  lines, repeated ids and ids no task has are ignored. Anything else is an
  error, and so is more than 1 MiB.
- **Standard error** is yours: messages, a menu.
- **Exit code**: 0. Any other is an error and nothing is listed. No output with
  0 means that there is nothing to put first. Mind a last command like `grep`
  or `test`, which ends with 1 when it finds nothing: end the script with
  `exit 0`, or with `grep … || true`.
- `RUSK` and `NO_COLOR` are set as for a command. What the program changes
  with `"$RUSK"` is in the list: the tasks are read again after it.
- There is no time limit. `Ctrl+C` ends both.

Of several flags the first on the command line comes first; a task is listed
once, where the first of them puts it.

## Names and search

- A name is ASCII letters, digits, `-` and `_`, and starts with a letter. The
  file has nothing after it: `rusk-today`, not `rusk-today.sh`. A command
  cannot be called `list-…`.
- rusk's own commands, their aliases and the flags of `rusk list` win, then the
  keywords, then programs: a `rusk-add` is never run, nor a `rusk-Add`.
  `rusk --help` leaves such programs out.
- The directories of `PATH` are searched in order, the first match wins. A
  relative entry, the current directory among them, is not searched: what
  `rusk today` runs does not depend on where you are.
- rusk looks for a program only when you name one it does not know itself, and
  reads whole directories only for the help and for tab completion.
- Tab completes the flags of `rusk list`, of keywords and of programs, in all
  [seven shells](completions/README.md#what-is-completed); not the names of
  commands. For that no program is started.

## Windows

- Programs are `.com`, `.exe`, `.bat` and `.cmd`, in the order `PATHEXT` gives
  them. A script without such an ending, of Git Bash or of Python, needs a
  `.cmd` beside it. `rusk-list-due.cmd` for a `rusk-list-due.py`:

  ```bat
  @python "%~dp0rusk-list-due.py" %*
  ```

- Some arguments cannot be passed to a batch file safely. rusk says so instead
  of running it.
- Windows looks for a program in the current directory first. For what a plugin
  calls rusk turns that off (`NoDefaultCurrentDirectoryInExePath`), or a
  `python.exe` in the directory you are in would run instead of yours.
- rusk waits for a command and ends with its exit code. `Ctrl+C` is the
  program's to answer.

## Good to know

- Start every script with `#!` and its interpreter. Without it a command may
  still run, a flag of the list does not.
- The default database, `.rusk/tasks.json`, is relative to the current
  directory. Call `"$RUSK"` before you `cd`, or it works with the tasks of
  another directory.
- rusk's config is rusk's: a setting of your plugin there gets a warning about
  an unused variable. Keep it in a file or a variable of your own.
- A list program may call `"$RUSK"`, but not `"$RUSK" list` with its own flag:
  nothing stops that circle.
- A program has the rights you have, as anything you run from `PATH`.
- Programs are the Cargo feature `plugins`, on by default. A build without it
  looks for none.

## What is no plugin

The web page, sync, the file formats but JSON and CSV, the storage backends and
the editor are Cargo features, not plugins: a build can do without them, and
each works on the inside of rusk: the database, its locks, the terminal.
Through a list of ids they would be slower and no smaller. There are no hooks
that run on a change either: they would run programs nobody named.
