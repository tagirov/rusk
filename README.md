<h1 align="center" id="rusk">rusk</h1>
<p align="center">A cross-platform terminal task/prompt manager with a minimalist interface</p>

<p align="center">
  <a href="https://github.com/tagirov/rusk/actions"><img src="https://img.shields.io/github/actions/workflow/status/tagirov/rusk/.github/workflows/rust.yml?logo=github-actions" alt="build"></a>&nbsp;
  <a href="https://github.com/tagirov/rusk/releases"><img src="https://img.shields.io/github/v/release/tagirov/rusk?logo=github" alt="release"></a>&nbsp;
  <a href="https://aur.archlinux.org/packages/rusk"><img src="https://img.shields.io/aur/version/rusk?logo=archlinux" alt="AUR Version"></a>
</p>

<p align="center">
  <img src="rusk.gif" alt="rusk demo" width="860">
</p>

<p align="center"><a href="https://rusk.tg.deno.net">Try rusk in your browser</a></p>

<br />

- One binary for Linux, macOS and Windows.
- Due dates, priorities, dependencies between tasks and a phrase search.
- An interactive multi-line editor with search, undo, clipboard and crash-safe
  drafts.
- A mobile-first web UI, a static HTML export and sync over SSH or HTTPS.
- The database is a file in the format you pick: JSON, CSV, Markdown,
  todo.txt, NDJSON, iCalendar or SQLite. Or a remote one, or a git repository.
- Atomic saves, a backup on every save and commands that can run at the same time.
- Tab completion for bash, zsh, fish, nu, PowerShell, Elvish and Xonsh.
- Plugins: a program `rusk-<name>` on `PATH` is the command `rusk <name>`.

<br />

- [Install](#install)
- [Quick start](#quick-start)
- [Usage](#usage)
  - [Due dates](#due-dates)
  - [Listing and search](#listing-and-search)
  - [Marking](#marking)
  - [Editing](#editing)
  - [Dependencies and keywords](#dependencies-and-keywords)
  - [Deleting](#deleting)
  - [Several tasks at once](#several-tasks-at-once)
  - [Interactive editor](#interactive-editor)
  - [Last change](#last-change)
  - [Plugins](#plugins)
  - [Aliases](#aliases)
- [Web UI and sync](#web-ui-and-sync)
- [Storage](#storage)
  - [Database location](#database-location)
  - [Database formats](#database-formats)
  - [Remote and git-backed databases](#remote-and-git-backed-databases)
  - [Data safety](#data-safety)
- [Configuration](#configuration)
  - [Configuration file](#configuration-file)
  - [Shell completion](#shell-completion)
  - [Colors](#colors)
  - [Scripts and pipes](#scripts-and-pipes)
- [Documentation](#documentation)

## Install

### Ready-made builds

A [release](https://github.com/tagirov/rusk/releases) comes with one file per
system. It holds the program with everything in it, SQLite databases
included, and for Linux and macOS the manual page. `SHA256SUMS` beside them
has the checksums.

| System | Intel/AMD | ARM |
|---|---|---|
| Linux, any distribution | `rusk-x86_64-unknown-linux-musl.tar.gz` | `rusk-aarch64-unknown-linux-musl.tar.gz` |
| macOS 11 or later | `rusk-x86_64-apple-darwin.tar.gz` | `rusk-aarch64-apple-darwin.tar.gz` |
| Windows | `rusk-x86_64-pc-windows-msvc.zip` | `rusk-aarch64-pc-windows-msvc.zip` |

Linux/macOS, in the directory of the downloaded file:

```bash
tar -xzf rusk-*.tar.gz rusk rusk.1
sudo mkdir -p /usr/local/bin /usr/local/share/man/man1
sudo install -m 755 rusk /usr/local/bin
sudo install -m 644 rusk.1 /usr/local/share/man/man1 # for `man rusk`
```

macOS blocks a program that a browser has downloaded. Allow this one with
`xattr -d com.apple.quarantine rusk` before you install it.

Windows: unpack `rusk.exe` into a directory that is on your `PATH`.

### Cargo (Linux, macOS, Windows)

Needs Rust 1.89 or newer (`rustup update`), like every build from source.

```bash
cargo install --git https://github.com/tagirov/rusk
```

The binary lands in `$HOME/.cargo/bin/rusk` (Windows:
`%USERPROFILE%\.cargo\bin\rusk.exe`). Make sure that directory is on your
`PATH`. For [SQLite databases](#database-formats) add
`--features backend-sqlite`, which needs a C compiler.

### Arch Linux (AUR)

```bash
yay -S rusk
```

SQLite databases, the completions for bash, zsh and fish and `man rusk` are
part of the package.

### Nix (flake)

```bash
nix run github:tagirov/rusk             # try it without installing
nix profile install github:tagirov/rusk
```

The completions for bash, zsh and fish and `man rusk` come with it.

### Termux (Android)

There is no ready-made build for Android. Build it with the Rust of
[Termux](https://termux.dev), which brings its own linker:

```bash
pkg install rust
cargo install --git https://github.com/tagirov/rusk
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.bashrc
```

- `pkg install openssh` for a database or `rusk sync` over ssh,
  `pkg install git` for `git_backend`. `curl`, which https needs, comes with
  Termux.
- What you copy in the [editor](#interactive-editor) goes to Android's
  clipboard through the terminal. `Ctrl+V` pastes what was copied in the
  editor; for Android's clipboard use the terminal's own paste.
- The row above the touch keyboard has `ESC`, `CTRL` and the arrows. Volume
  Down is `Ctrl` too (with `S` it saves), Volume Up with `E` is `Esc`, with a
  digit the function key: `F1` is the editor's help, `F3` its search.
- Every change to rusk is checked to compile for 64-bit ARM
  (`aarch64-linux-android`). It has not been tried on a device yet.

### From source

```bash
git clone https://github.com/tagirov/rusk && cd rusk
cargo build --release
```

Linux/macOS:

```bash
sudo install -m 755 ./target/release/rusk /usr/local/bin
```

Windows, in the Command Prompt:

```bat
copy .\target\release\rusk.exe "%USERPROFILE%\AppData\Local\Microsoft\WindowsApps\"
```

## Quick start

```bash
rusk add Buy groceries                  # add a task
rusk add Finish the report -d tomorrow  # with a due date
rusk                                    # list the tasks (same as `rusk list`)
rusk mark 1                             # done; run it again to undo
rusk edit 2 Finish the quarterly report # new text
rusk rm 1                               # asks for confirmation first
rusk --help                             # help; `rusk add --help` for one command
```

The tasks are in `.rusk/tasks.json` of the current directory: another
directory has a list of its own. For one list everywhere set `rusk_db` or
`RUSK_DB` (see [Database location](#database-location)).

## Usage

### Due dates

`-d` / `--date` takes a date in one of these forms:

| Form | Examples | Notes |
|---|---|---|
| Absolute | `31-12-2025`, `31/12/25`, `1.3.25` | day-month-year, with `-`, `/` or `.` between the parts. Leading zeros are optional. A two-digit year is 20xx |
| Month name | `30-apr-26`, `1-September-2027` | English, short or long |
| Words | `today`, `tomorrow` | |
| Relative | `2w`, `3q`, `10d5w` | an offset from today: `d` days, `w` weeks, `m` months, `q` quarters (3 months), `y` years. Chain segments with no spaces |
| From the task's date | `+2w` | `edit` only: an offset from the task's current due date (today if it has none) |
| Clear | `_` | removes the date of a task being edited |

A relative offset adds the months first and the days after. From the 31st, a
shorter month ends the date on its last day: `31-01 + 1m = 28-02`. Years run
from 1000 to 9999.

```bash
rusk add Tax filing -d 30-apr-26
rusk add Follow up -d 2w
rusk edit 1 -d +2w
rusk edit 1 -d _
```

In the [interactive editor](#interactive-editor) the date is the first word
of the first line.

### Listing and search

```bash
rusk                     # or `rusk list`
rusk list --compact      # one line per task; `…` marks a task that goes on
rusk list --no-compact   # full view for one run, even with `compact = true` in the config

rusk list --todo         # the tasks that start with TODO first, then the others
rusk list --todo -o      # only those (--only)
rusk list --fixme --todo # FIXME, then TODO, then the others

rusk search omega        # matches highlighted
rusk s buy milk          # the words are one phrase
rusk s --id omega        # only the ids, one per line (script-friendly)

rusk 3                   # task 3 alone; `rusk 1,2` for several
```

`rusk <ids>` says which ids no task has: `Not found: 9`.

In the list a done task is gray throughout. The id of an overdue task is red,
the id of a priority task orange; of a task that is both, red, with the `p`
still in front. The colors are theme keys (see [CONFIG.md](CONFIG.md#theme)).

Every [keyword](#dependencies-and-keywords) is such a flag, in lower case:
`TODO` is `--todo`. `rusk list --help` shows those there are.

The compact view trims trailing punctuation and never wraps. A new task that
takes the id of a deleted one is listed in that place. In a hand-edited file
with an order of its own it goes at the end.

Search is forgiving in two ways and strict in one:

- Case is ignored: `ΟΔΟΣ` finds `οδος`, `STRASSE` finds `Straße`.
- The amount of whitespace between the words is ignored. The list shows a
  run of spaces as one.
- Accents are not ignored: `cafe` does not find `café`.

### Marking

```bash
rusk mark 1              # done; run it again to undo
rusk mark 1 --priority   # priority on; run it again to remove it
```

`mark` says what it changed, a line for every task with its text below:
`Marked done: 1`, `Marked undone: 1`, `Priority set: 1`, `Priority removed: 1`.
Priority survives done/undone toggles.

### Editing

```bash
rusk edit 1 Complete the project documentation  # new text in one shot
rusk edit 1 -d 1-1-25                            # only the date
rusk edit 1 -- -x means exclude                  # text that starts with a dash
rusk edit 1 -- 42                                # text made of numbers only
```

rusk answers with what changed and the ids it changed in, and shows a new text
below:

```
$ rusk edit 1,2 buy oat milk -d +2w
Edited: 1, 2
    buy oat milk
Edited date: 1, 2
```

There is a line for each kind of change (`Edited`, `Edited date`,
`Edited dependencies`), one for the tasks that were like that already
(`Unchanged: 3`) and one for ids no task has (`Not found: 9`).

Everything after `--` is text, word for word. Before `--`, a word that starts
with a dash is an option, and `-h` prints the help. Without new text,
`rusk edit 1` opens the [interactive editor](#interactive-editor).

### Dependencies and keywords

```bash
rusk add deploy --after 19,22   # shown as `deploy (19,22)` in the list
rusk edit 1 --after 19,22       # change the list (a set: the order does not matter)
rusk edit 1 --after _           # clear it
```

A dependency is an ordering hint for agents and tooling: the task should be
done no earlier than the tasks it depends on. `rusk mark` is never blocked by
it.

A task text that starts with a keyword gets that word highlighted in the
list: `TEMP`, `INFO`, `FIXME`, `WIP`, `PLAN` or `TODO`, with punctuation after
it or without (`TODO: buy milk`). The set is configurable (`keywords` in the
config; an empty value disables it), and so is the color (the `keyword` theme
key). A done task's keyword is not highlighted. A keyword is also a flag that
puts its tasks first: [`rusk list --todo`](#listing-and-search).

```bash
rusk add TEMP debug flag until the release
rusk add PLAN the trip to the sea
```

### Deleting

```bash
rusk rm 1                          # asks for confirmation first
rusk rm 1 --yes                    # no question asked: for scripts and pipes
rusk rm done                       # all completed tasks
rusk rm done --older 7d            # completed a week ago or earlier
rusk rm done --older 30-09-2026    # completed on that day or earlier
rusk rm done --newer 1m --older 2w # a range: a month to two weeks ago
rusk rm done --newer 1-9-26 --older 30-9-26 -y
rusk rm all                        # every task, open or done
rusk rm all --older 1y             # due a year ago or earlier, done or not
```

With ids every task is asked about on its own, with `done` and `all` there is
one question for all of them; only `y` deletes. The question names the tasks
that depend on the one it is about: `Delete: 1 (task 3 depends on it)`. After
the last one rusk says what was kept (`Canceled deletion: 2, 5`), how many
tasks are gone (`Removed 1 task(s)`) and which of the others lost a dependency
(`Task 3 no longer depends on 1`). `Ctrl+D` or `Ctrl+C` at a question deletes
nothing, not even what was answered `y` before. Without a terminal to ask on
(a script, a pipe) `rusk rm` refuses instead of guessing: `--yes` is how to
delete there.

Coming from rusk 0.7.3: `rusk del` (`rusk d`) is `rusk rm`, and
`rusk del --done` is `rusk rm done`.

`rusk rm done` deletes the completed tasks; `--older` and `--newer` narrow
it down to the day they were marked done. Each takes an age or a date:
an age is written like a relative date — `7d`, `2w`, `1m`, `1q`, `1y`,
combinable (`1m2w`) — and counts back from today; a date is written as `-d`
takes one (`30-09-2026`, `30-9-26`, `30-sep-26`, `today`). `--older` keeps
to that day and earlier, `--newer` to that day and later, both together
make a range (inclusive at both ends). rusk records the day a task is
marked done (`rusk mark`, the web page; the todo.txt and iCalendar formats
keep it in their own fields, see [STORAGE.md](STORAGE.md)). A task done
before rusk recorded that day, or ticked off in a file by hand, has no day
on record: the bounds keep it and say how many they kept; `rusk rm done`
without them deletes it with the rest.

`rusk rm all` deletes every task, open or done: a clean slate. Its
`--older` and `--newer` go by the due date, the one day an open task has
(the day a done task was marked done plays no part here): `rusk rm all
--older 1y` deletes what was due a year ago or earlier, whether it got done
or not. A task without a due date has no day for the bounds to go by: it
is kept and counted, as above, and `rusk rm all` without them deletes it
with the rest.

### Several tasks at once

`mark`, `edit` and `rm` take one comma-separated list of ids: `1,2,3`
(`1, 2, 3` is read the same way).

```bash
rusk mark 1,2,3
rusk edit 1,2,3 Update status to completed
rusk rm 1,2,3
```

- Anything in the list that is not an id is an error. A repeated id counts once.
- For `mark` and `rm` a second word after the list is an error (`rusk mark 1 2`).
- For `edit` the first word that is not glued to the list by a comma starts
  the new text: `rusk edit 3 1,000 units` edits task 3 only.
- When everything after the list is numbers (`rusk edit 1,2 3 -d 2w`)
  nothing changes, and rusk says so: a text of numbers goes after `--`.

### Interactive editor

The interactive multi-line editor supports selection, the system clipboard,
undo/redo, search (`Ctrl+F`), word navigation, the mouse, crash-safe autosave
and a colored date header on the first line. The full reference is
[EDITOR.md](EDITOR.md).

```bash
rusk add            # create a task in the editor
rusk add -d 2w      # with the first line pre-filled
rusk edit 1         # edit the text and the due date on the first line
rusk edit 1,2,3     # several tasks in one session
```

### Last change

`rusk last` says when the database was last changed, and what the last save
changed:

```
$ rusk last
Last change: 31-12-2026 16:20 (5 minutes ago)
Edited: 7
Edited date: 7 (14-jan-27)
    pay the rent
```

- It compares the tasks with the `.backup` that every save keeps, and changes
  nothing. To go back to that backup, run `rusk restore`.
- Up to five changed tasks are shown with their text, more of them as lists
  of ids.
- `rusk edit 1,2,3` in the editor saves each task on its own: `rusk last`
  tells of the last one.
- It needs a database on this machine, not one over ssh or http(s).

What it says when the backup is not of the last save is in
[STORAGE.md](STORAGE.md#last-change).

### Plugins

A program of your own adds a command or a way to order the list, in any
language:

```bash
rusk today           # runs the program `rusk-today` on PATH
rusk list --due      # the tasks first that the program `rusk-list-due` names
```

`rusk --help` shows the programs it finds. The [keywords](#dependencies-and-keywords)
are a plugin that is built in. How to write one, with an example of each:
[PLUGINS.md](PLUGINS.md).

### Aliases

| Command | Alias |
|---|---|
| `add` | `a` |
| `list` | `l` |
| `mark` | `m` |
| `edit` | `e` |
| `rm` | — |
| `last` | — |
| `restore` | `r` |
| `gen` | `g` |
| `serve` | — |
| `sync` | — |
| `search` | `s` |
| `completions` | `c` |

| Flag | Short | Where |
|---|---|---|
| `--date` | `-d` | `add`, `edit` |
| `--after` | `-a` | `add`, `edit` |
| `--compact` | `-c` | `list` (`--no-compact` has no short form) |
| `--only` | `-o` | `list`, with a flag that puts tasks first (`--todo`) |
| `--json` | — | `list`, `add`, and `rusk [IDS]` |
| `--id` | — | `search` |
| `--priority` | `-p` | `mark` |
| `--yes` | `-y` | `rm` |
| `--older`, `--newer` | — | `rm done`, `rm all` |
| `--output` | `-o` | `gen` |
| `--host`, `--port` | — | `serve` |
| `--force` | — | `sync push`, `sync pull` |
| `--help` | `-h` | everywhere |
| `--version` | `-V` | `rusk -V` |

## Web UI and sync

A mobile-first web frontend, themed from your [configuration file](CONFIG.md)
and built from a single embedded template: there is no separate frontend to
install. The full guide (authentication, deployment behind Caddy or nginx,
the API, sync) is [WEB.md](WEB.md).

```bash
rusk gen -o index.html      # a self-contained read-only page with all tasks
rusk serve                  # the interactive UI at http://127.0.0.1:7272: full task editing from a phone
rusk serve --host 0.0.0.0   # requires web_token in the config
```

`rusk gen` never writes over the database or a file rusk keeps beside it.

`rusk serve` stays up whatever clients do:

- A connection may wait a minute (`web_timeout` in the config, in seconds).
  A request body or an answer has to keep moving.
- Up to 256 connections are open at once.
- A connection that waits longer is closed, with `408 Request Timeout` once
  part of a request had come.
- `web_timeout = 0` turns these limits off.

The limits keep the server up. They do not make it fair: exposed beyond
loopback or a VPN, put a reverse proxy in front (see
[WEB.md](WEB.md#rusk-serve)).

Sync works over SSH, or over HTTP(S) with a running `rusk serve`:

```bash
# in the config: sync_remote = user@vps:/srv/tasks/tasks.json
rusk sync              # fast-forward in whichever direction changed
rusk sync push         # upload local tasks
rusk sync pull --force # discard local changes in favor of the remote
```

Conflicts are detected against what each side held after the last sync, so
nothing is silently overwritten. A change made on either side right after a
sync is a change for the next one. A first sync into an empty database simply
fills it. Details in [WEB.md](WEB.md#rusk-sync).

## Storage

The short version. The full reference, including what each format stores and
how backups and concurrent writers work, is [STORAGE.md](STORAGE.md).

### Database location

By default rusk stores tasks in `./.rusk/tasks.json`, relative to the current
directory, so every project has a task list of its own:

```bash
cd ~/projects/website && rusk add Fix responsive layout
cd ~/projects/api && rusk add Add authentication endpoint
```

The `RUSK_DB` environment variable or the `rusk_db` key in the
[configuration file](CONFIG.md) point elsewhere (`RUSK_DB` wins):

```bash
export RUSK_DB="/path/to/your/db.json"    # a file
export RUSK_DB="/path/to/your/project/"   # a directory: tasks.json is created inside
```

Debug builds (`cargo run`) ignore `RUSK_DB` and use a database of their own
under the temp directory; see [STORAGE.md](STORAGE.md#debug-builds).

### Database formats

The last extension of the database file name picks the format (JSON by
default; `notes.txt.json` is JSON):

```bash
export RUSK_DB="$HOME/tasks/tasks.csv"    # or rusk_db = ~/tasks/tasks.csv in the config
```

| Extension | Format | Interop | Feature |
|---|---|---|---|
| `.json` (or anything else) | pretty JSON | the default | built-in |
| `.csv` | RFC 4180, `id,text,date,done,priority,after,done_on` schema | LibreOffice / Excel / Google Sheets | built-in |
| `.md` / `.markdown` | GitHub-style task list | GitHub, Obsidian, any editor | `fmt-markdown` |
| `.txt` | [todo.txt](http://todotxt.org) | todo.sh, Simpletask, … | `fmt-todotxt` |
| `.ndjson` / `.jsonl` | one JSON task per line | git diffs, `grep`, `jq` | `fmt-ndjson` |
| `.ics` | iCalendar VTODO | Thunderbird, Nextcloud Tasks, Apple Reminders | `fmt-ics` |
| `.db` / `.sqlite` / `.sqlite3` | SQLite | concurrent writers, SQL tooling | `backend-sqlite` |

All features except `backend-sqlite` (which bundles a C library) are enabled
by default. Distro builds can trim them (`--no-default-features --features …`).

Every format can be edited by hand or by another tool. Backups and atomic
writes work the same in each. What each format stores, and the rules every
file is held to when it is read, are in
[STORAGE.md](STORAGE.md#database-formats).

### Remote and git-backed databases

The *shape* of `rusk_db` picks the storage backend:

```bash
rusk_db = https://tasks.example.com     # the API of a running `rusk serve` (feature backend-http)
db_token = s3cret                       # its web_token, if set (or RUSK_DB_TOKEN)

rusk_db = alex@vps:/srv/tasks/tasks.md  # a file over ssh (feature backend-ssh)

git_backend = true                      # commit every save of a local file database
                                        # to a git repo in its directory (feature backend-git)
```

- **http(s)** is a thin client. There is no local copy: every command reads
  and writes through the server, and never overwrites what another client
  stored in the meantime. It needs the network and the server up. For
  offline-first use `rusk sync` instead.
- **ssh** loads and saves the remote file per command over the system `ssh`
  (keys, agent and `~/.ssh/config` apply). On flaky links prefer `rusk sync`.
- **git_backend** gives full history (`git log`, `git revert`) beyond the
  single `.backup` copy. Local file databases only. Uses the system `git`,
  2.9 or newer.

Details in [STORAGE.md](STORAGE.md#remote-and-git-backed-databases).

### Data safety

- Every save first copies the previous database to a `.backup` sibling
  (`tasks.json.backup`; `backup = false` turns this off). `rusk restore`
  brings it back, and keeps what it replaces as `.before_restore`.
  `rusk last` shows what has changed since.
- Every file is replaced atomically: temp file, fsync, rename. A crash, a
  full disk or a parallel `rusk` leaves the old content or the new one,
  never a truncated file.
- A database that cannot be read is never taken for an empty one. The
  command stops instead of saving zero tasks over your data.
- Commands running at the same time (two terminals, a cron job, `rusk serve`)
  all take effect. Saves take turns, also on a disk without file locks, and
  every change is applied to the database as it is at the moment of the save.
  A save that got stuck does not hold up the others for more than ten
  seconds, and does not overwrite theirs when it goes on.
- A command that changes nothing writes nothing.

Details in [STORAGE.md](STORAGE.md#data-safety).

## Configuration

### Configuration file

rusk creates a configuration file on first run: `~/.config/rusk/cfg` on Linux,
other platforms in [CONFIG.md](CONFIG.md). It holds the theme colors of every
element group, the default behavior and the web and sync settings. The full
reference is [CONFIG.md](CONFIG.md).

```
# variables are supported: any unknown key defines one
accent = #ffa500
priority_marker = accent

# lowercase analogs of the environment variables (env always wins)
# rusk_db = ~/tasks/tasks.json
# no_color = false

# `rusk list` in its compact view (`--no-compact` for the full one)
# compact = true

# web & sync
# web_token = your-secret
# web_timeout = 60
# sync_remote = user@vps:/srv/tasks/tasks.json
```

Colors are ANSI names (`red`, `cyan`, `bright_black`, ...), hex
(`#d75f00`) or `dim`. A broken line never prevents rusk from starting: it is
ignored, with a warning. `RUSK_CONFIG=<path>` overrides the file location; an
empty `RUSK_CONFIG` disables the config entirely.

### Shell completion

```bash
rusk completions install zsh      # or bash, fish, nu, powershell, elvish, xonsh; several at once
rusk completions show zsh         # print the script for a manual install
```

Tab completes the commands and their aliases, the flags (`--date`,
`--after`, `--older`, …), after `rusk list` those of your keywords and plugins
too (`--todo`), and, after `rusk edit <id>`, the task's own text, quoted so that
running the line stores exactly that text. After an upgrade of rusk run
`rusk completions install <shell>` again: what it installs is a copy.

In Termux `rusk completions install` works as on Linux, with the files below
`$HOME`. For bash, put the `source` line it prints into `~/.bashrc`; for zsh,
put both lines it prints into `~/.zshrc`, because Termux's own zsh files do
not run `compinit`.

Manual installation per shell, what exactly is completed and the notes on
Windows and Termux are in [completions/README.md](completions/README.md).

### Colors

```bash
export RUSK_NO_COLOR=1
```

- `RUSK_NO_COLOR` set to any non-empty value disables ANSI colors in all
  output: the task list, dialogs, errors, `--help` and argument errors.
- The standard `NO_COLOR` (see [no-color.org](https://no-color.org)) and
  `no_color = true` in the config do the same. An empty variable counts as
  not set.
- Once colors are off this way, nothing turns them back on for the run, not
  even `CLICOLOR_FORCE`, which otherwise forces colors into a pipe.
- `CLICOLOR=0` turns colors off as well, and so does `TERM=dumb` unless
  `CLICOLOR_FORCE` is set.

### Scripts and pipes

- What `rusk` prints goes to a pipe as well as to a terminal.
- A reader that stops reading (`rusk list | head -2`) ends the command quietly
  with exit code 0. Whatever the command changed is saved before anything is
  printed. An output that cannot be written (a full disk) is an error, exit
  code 1.
- Questions are asked only on a terminal (standard input and output both).
  `rusk rm` without one refuses and asks for `--yes`. The editors (`rusk add`,
  `rusk edit <id>`) need a terminal too.
- `rusk search --id` prints the matching ids only, one per line, no colors.
- `rusk <ids> --json` prints the tasks as JSON lines, one task per line;
  `rusk list --json`, or `rusk --json`, prints all of them, and nothing when
  there are none.
- `rusk add --json` adds such lines from standard input as new tasks.
  Together they copy tasks into another database:

  ```bash
  rusk 3,5 --json | RUSK_DB=~/work.json rusk add --json
  ```

  Each copy gets an id of the target database and keeps its text, due date,
  priority and done state. A dependency on a task copied along points at its
  new id; one on a task left behind is dropped, and rusk says so. The ids no
  task has go to stderr, so that stdout stays JSON. A line that is not a task
  adds nothing at all.

  To move tasks rather than copy them, remove them once the copy succeeds:

  ```bash
  rusk 3,5 --json | RUSK_DB=~/work.json rusk add --json && rusk rm 3,5 --yes
  ```

## Documentation

| File | Covers |
|---|---|
| [CONFIG.md](CONFIG.md) | the configuration file: settings, theme, variables |
| [EDITOR.md](EDITOR.md) | the interactive editor: keys, drafts, the date header |
| [WEB.md](WEB.md) | the web UI, `rusk serve`, deployment, the API, `rusk sync` |
| [PLUGINS.md](PLUGINS.md) | plugins: the keywords, programs on `PATH` as commands and as flags of `rusk list` |
| [STORAGE.md](STORAGE.md) | database location, formats, remote backends, backups, concurrent writers |
| [completions/README.md](completions/README.md) | shell completion, per shell |
| [ARCHITECTURE.md](ARCHITECTURE.md) | how the code is laid out |

`man rusk` comes with the Arch (AUR) and Nix packages and with the ready-made
builds for Linux and macOS. Its source is [man/rusk.1](man/rusk.1).

<br />

<p align="center"><a href="#rusk">Back to top</a></p>
