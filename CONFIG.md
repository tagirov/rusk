# Configuration file

rusk reads an optional configuration file at startup:

| Platform | Default path |
|---|---|
| Linux | `~/.config/rusk/cfg`, or `$XDG_CONFIG_HOME/rusk/cfg` when that is set |
| macOS | `~/Library/Application Support/rusk/cfg` |
| Windows | `%APPDATA%\rusk\cfg` |

The file is **auto-created** on first run with every setting listed at its
default, so it doubles as documentation. All of them are commented out but
`accent` and `priority_marker = accent`. It is safe to edit or delete at any
time.

- `RUSK_CONFIG=<path>` overrides the location. The file is auto-created there
  if missing (a `<tab>` in the shell creates none).
- `RUSK_CONFIG=` (empty) disables the config system entirely.
- Debug builds and test runs never touch the default config file; only an
  explicit `RUSK_CONFIG` is honored there. A release binary always reads
  it, whatever it is called and whatever is in its environment.

Problems in the file are **never fatal**. Every unparseable line produces a
yellow warning with its line number (`cfg:12: ...`) and changes nothing: the
setting keeps its built-in default, or what an earlier line set. So a broken
theme cannot lock you out of your tasks. The warnings come in the order of the
lines.

- [Syntax](#syntax)
  - [Variables](#variables)
- [Settings](#settings)
  - [Database location (`rusk_db`)](#database-location-rusk_db)
  - [`git_backend`](#git_backend)
  - [`web_timeout`](#web_timeout)
  - [`keywords`](#keywords)
- [Theme](#theme)
  - [Web mapping](#web-mapping)
- [Example](#example)

## Syntax

```
# Comments start with `#`; blank lines are ignored.
key = value              # inline comments too (`#` glued to a value, as in a hex color, is part of it)
key =                    # an empty value; the comment is a comment
title = "quoted value"   # quotes make the value literal (no variable resolution)
```

- One `key = value` per line. Keys are lowercase `a-z`, digits and `_`, and do
  not start with a digit.
- Duplicate keys: the last one wins.
- The file is UTF-8. A byte order mark in front of a key is ignored. Bytes
  that are not UTF-8 cost the line they are in, with a warning, when they
  are in its key or value; in a comment they are harmless. The rest of the
  file is read either way.

**Comments inside a value.** A `#` after whitespace starts a comment. At the
start of a value, `#` starts a comment only when whitespace or the end of the
line follows it: `key = # note` and `key = ## note` are empty values, while
`#ffa500`, `#abc` and `a#b` are values.

**Quoted values.** A quoted value runs to the next `"` and has no escapes. A
quote that is never closed, or anything but a comment after the closing one,
is an error: the line is skipped with a warning.

### Variables

Any key that is not a recognized setting defines a variable. A later bare
value that matches a variable name resolves to it:

```
my_accent = #d75f00
priority_marker = my_accent
```

- A theme key can reference another theme key: `priority_marker = accent`
  copies accent's current value.
- The bare value `default` is the built-in default. It also undoes what an
  earlier line set for the same key. A variable you name `default` takes its
  place, as any variable does for its name; `"default"` in quotes is the
  word itself.
- A variable that is never referenced produces a warning. This catches typos
  in setting names.

## Settings

Environment variables always win over config values. One set to an empty
value counts as not set, so the config value applies (`RUSK_DB_TOKEN=` does
not take away a `db_token`). `RUSK_CONFIG=` is the exception, see above.

| Key | Type | Default | Env override | Meaning |
|---|---|---|---|---|
| `rusk_db` | location | — | `RUSK_DB` | Where the database is: a local path, an http(s) URL or an ssh location. See [Database location](#database-location-rusk_db) |
| `db_token` | string | — | `RUSK_DB_TOKEN` | Bearer token when `rusk_db` is an http(s) location (the server's `web_token`) |
| `git_backend` | bool | `false` | — | Commit every save of a local file database to a git repository in the database directory. See [`git_backend`](#git_backend) |
| `no_color` | bool | `false` | `RUSK_NO_COLOR` / `NO_COLOR` | Disable ANSI colors, in `--help` and argument errors too. The config can only disable colors, never re-enable them over the environment. An empty `RUSK_NO_COLOR` / `NO_COLOR` means nothing |
| `compact` | bool | `false` | — | Compact `rusk list` view by default. `-c` still forces it per run; `--no-compact` turns it off for one run |
| `backup` | bool | `true` | — | Write a `.backup` copy next to the database on every save: locally, and on the remote for an ssh database. With `false` an existing `.backup` is neither refreshed nor removed: `rusk restore` still uses it and warns how old it is, `rusk last` counts the changes from its time |
| `web_host` | string | `127.0.0.1` | — | Bind address for `rusk serve` (see [WEB.md](WEB.md)). `localhost` binds 127.0.0.1 |
| `web_port` | u16 | `7272` | — | Port for `rusk serve` |
| `web_token` | string | — | — | Access token for `rusk serve`; required for non-loopback hosts. Printable ASCII without `;`; spaces inside are fine, spaces at the ends are not (it travels in a cookie and a header as it is) |
| `web_timeout` | u64 | `60` | — | Seconds a connection of `rusk serve` may wait; `0` turns the limits off. See [`web_timeout`](#web_timeout) |
| `sync_remote` | string | — | `RUSK_SYNC_REMOTE` | Remote for `rusk sync`: `[user@]host:/path/tasks.json` (ssh) or `https://host` (the API of a `rusk serve`), read exactly like a remote `rusk_db` |
| `sync_token` | string | — | `RUSK_SYNC_TOKEN` | Bearer token for http(s) sync remotes |
| `keywords` | list | `TEMP INFO FIXME WIP PLAN TODO` | — | Keywords highlighted when a task text starts with one. Space- or comma-separated; case-sensitive. `keywords =` with no value disables. See [`keywords`](#keywords) |

### Database location (`rusk_db`)

The value is read the same way in the config and in `RUSK_DB`. Its shape
picks the backend (see
[STORAGE.md](STORAGE.md#remote-and-git-backed-databases)):

- **A local path**, file or directory; in a directory the database is
  `tasks.json`. `~` and `~/` expand to the home directory. A relative path is
  taken from the current directory, like the default `.rusk/tasks.json`. A
  local file whose name has a `:` in it is written with `./` in front.
- The **last extension** picks the format: `.csv`, `.md`, `.txt` (todo.txt),
  `.ndjson`/`.jsonl`, `.ics`, `.db`/`.sqlite`/`.sqlite3` (SQLite). Anything
  else is JSON (`notes.txt.json` is JSON). Formats other than JSON and CSV
  need their build feature; a default build has all of them but SQLite. See
  [STORAGE.md](STORAGE.md#database-formats).
- **`https://host`**: the API of a running `rusk serve`. The scheme may be in
  any case; a trailing `/api/tasks` is dropped; a query or fragment is
  refused. The token goes in `db_token`. A `user:password@` in the URL is
  basic authentication (for a reverse proxy); the password is never shown.
- **`[user@]host:path`**, as `scp` reads it: a file over ssh. IPv6 goes in
  brackets (`user@[::1]:/path`); `~/` is the remote home directory. SQLite
  is local only.
- Any other `scheme://` value is refused.

### `git_backend`

- Needs the system `git`, 2.9 or newer, and the `backend-git` feature. A
  build without it says so, and so does a SQLite or remote database.
- rusk does not run git in a repository other users can change, and no hook
  of the repository runs.
- Details in [STORAGE.md](STORAGE.md#remote-and-git-backed-databases).

### `web_timeout`

Seconds a connection of `rusk serve` may wait:

- idle, for its next request;
- for the rest of a request's head after its first byte;
- for a stalled body or answer to move.

Past that, a body or an answer has to keep up 1 KiB/s. A connection that
waits longer is closed, with `408` when part of a request had come. Up to 256
connections are open at once. `0` turns all of these limits off. Details
in [WEB.md](WEB.md#rusk-serve).

### `keywords`

A task whose text starts with a keyword has that word painted in the
`keyword` color wherever the terminal shows the text: in the full and in the
compact list, in search results, in reports and in the delete question. The
editor and the web page do not paint it.

- The keyword is the first word of the first line. Elsewhere in the text it is
  a word like any other.
- Case counts: with `TODO` in the list, `todo` and `TODOS` are no keywords.
- Punctuation after the word does not count and is not painted: `TODO: buy
  milk` and `WIP.` start with a keyword.
- The list of the config replaces the built-in one: `keywords = TODO URGENT`
  leaves out `FIXME`. Words of any script do.
- A done task's keyword is not painted.

Each keyword is a flag of `rusk list` as well, in lower case: `rusk list
--todo` puts the tasks that start with `TODO` first, `rusk list --todo --only`
shows no others.

- Keywords that differ only in case (`BUG bug`) share a flag.
- Punctuation at the end of a keyword is no part of its flag: `TODO:` is
  `--todo`.
- A flag starts with a letter or a digit and holds nothing but letters, digits,
  `-` and `_`. A keyword that does not fit has none (`A/B`, `_LATER`; a
  combining mark, as in the lower case of `İ`, is no letter), nor has one whose
  flag `rusk list` has itself (`HELP`, `COMPACT`). It is painted all the same.

The keywords are a built-in plugin, see [PLUGINS.md](PLUGINS.md). A build
without its feature (`keywords`) warns about a list in the config.

## Theme

Each key colors one semantic group of elements. Values are either one of the
16 ANSI color names or a hex value of six digits like `#ffa500`. The names are
`black`, `red`, `green`, `yellow`, `blue`, `magenta` (alias `purple`), `cyan`,
`white` and their `bright_*` variants. ANSI names follow your terminal palette.

Hex values render as truecolor when `COLORTERM` is `truecolor` or `24bit`.
Without it, as is common over ssh, rusk paints the nearest of the 16 ANSI
colors: the default `#ffa500` is then yellow. If your terminal does have
truecolor, set `COLORTERM=truecolor`.

The value `dim` is the terminal's own foreground, faint. A key whose
default is the terminal default (`task_id`, `hint`, ...) leaves its
elements in the terminal's own foreground color until set; their style
(bold, dim) stays either way.

| Key | Default | Used for |
|---|---|---|
| `error` | `red` | Error messages, the argument errors of the command line included |
| `success` | `green` | What was done: "Added", "Edited", "Marked done", "Priority set" and the like; confirmation checkmarks; a valid value in an argument error |
| `warning` | `yellow` | Warnings, "No tasks", "No database yet", "Not found", "Skipped"; the invalid value in an argument error; the tasks that depend on the one `rusk rm` asks about; "no matches" in the editor's find line |
| `notice` | `dim` | "Unchanged", "Canceled deletion", "Kept", the dependencies a deletion took away; the age and preview in the draft question; in `rusk last` the age, and why there is nothing to compare |
| `info` | `cyan` | The setup instructions of `rusk completions`, the section titles of the editor help (bold there), "Last change" and "Since the backup" of `rusk last` |
| `emphasis` | terminal default | IDs and counts in reports and questions (always bold, like the ids of the list) |
| `accent` | `#ffa500` | The questions of `rusk rm` and of the editor, "Removed"; the main buttons of the web page |
| `list_header` | `blue` | The `id / date / task` header of `rusk list` |
| `done_marker` | `dim` | A done task in the list: its `✔`, id, date and dependencies (never bold); the date and the dependencies in a report on one. On the web page the `✔` and the date, in the page's own gray (`web_muted`) by default |
| `priority_marker` | `#ffa500` | The `p` in the list, and the id of an open priority task that is not overdue (always bold) |
| `task_id` | terminal default | The other ids of open tasks in the list (always bold) |
| `search_match` | `yellow` | Matched text in `rusk search` output and in the editor's search (always bold) |
| `keyword` | `yellow` | A keyword (`TODO`, `FIXME`) at the start of an open task's text, see [`keywords`](#keywords) |
| `date_overdue` | `red` | The dates and, in the list, the ids of open tasks that are overdue; a date before today on the editor's first line (bold there) |
| `date_today` | `cyan` | Dates due today (same as upcoming by default) |
| `date_upcoming` | `cyan` | The later dates of open tasks |
| `editor_date` | `green` | Valid date token on the editor's first line, for today or later (always bold) |
| `editor_footer` | `#808080` | Editor footer and scroll arrows, the find line around its query |
| `editor_dirty` | `#b9b9be` | Editor unsaved-changes dot `●` |
| `editor_clean` | `#646464` | Editor saved dot `○` |
| `hint` | terminal default | `[y/N]` prompt hints; the editor help's notes, rule and hint line (always dim) |
| `editor_help` | terminal default | The editor help's title and key names (always bold) |
| `editor_selection` | terminal default | The editor's selection, the current match of a search included: reverse video by default; a set color is its background |
| `task_text` | terminal default | Task text in the list, the delete question, the reports of `add`, `edit` and `mark` and `rusk last`; the text of the web page's tasks |
| `task_done_text` | `dim` | The text of done tasks: faint in the terminal, as the web page fades it; `task_done_text = task_text` gives it the color of the open ones |
| `editor_text` | terminal default | The text in the editor, and the query in its find line |
| `web_bg`, `web_card`, `web_text`, `web_muted`, `web_border` | the page's own | The web page's surfaces: background, cards and inputs, text, secondary text, borders. Unset, the page keeps its own dark and light colors; set, a key colors both schemes. See [Web mapping](#web-mapping) |
| `web_bg_light`, `web_card_light`, `web_text_light`, `web_muted_light`, `web_border_light` | the page's own | The same for the light scheme alone, over the key without `_light` |
| `web_accent_text` | `#14140a` | Text on the web page's accent buttons |
| `web_error_text` | `#ffffff` | Text on the web page's error banner |
| `web_backdrop` | `#000000` | The backdrop behind the web page's dialogs, shown at 55% |

Out of the box the theme is the one rusk ships with; `default` for a key
brings its color back.

### Web mapping

`rusk gen` and `rusk serve` expose the theme to the web page as CSS custom
properties (`--rusk-date-overdue`, `--rusk-priority-marker`, ...). Only what you
set is exported. A key at its built-in value, at the terminal default or `dim`
leaves the page its own color, which has a value for the dark and one for the
light scheme. A color you set is used in both. Hex values pass through
unchanged. ANSI names map through the canonical xterm palette:

| Name | CSS | Name | CSS |
|---|---|---|---|
| black | `#000000` | bright_black | `#7f7f7f` |
| red | `#cd0000` | bright_red | `#ff0000` |
| green | `#00cd00` | bright_green | `#00ff00` |
| yellow | `#cdcd00` | bright_yellow | `#ffff00` |
| blue | `#0000ee` | bright_blue | `#5c5cff` |
| magenta | `#cd00cd` | bright_magenta | `#ff00ff` |
| cyan | `#00cdcd` | bright_cyan | `#00ffff` |
| white | `#e5e5e5` | bright_white | `#ffffff` |

Terminal rendering of named colors follows *your* terminal palette, while
the web export uses this fixed table.

Besides the `web_*` keys, the page uses these:

- `list_header` for its title, `accent` for the main buttons;
- `priority_marker`, `done_marker`, `date_overdue`, `date_today`,
  `date_upcoming`, `task_text` and `task_done_text` for the tasks, as in the
  list;
- `date_overdue` also for the delete button and the errors in the edit dialog;
- `success` and `error` for the connection dot, `error` also for the error
  banner and the sign-in page's "That is not the access token."

The `web_*` keys color the page itself — its surfaces, text and borders, on
the sign-in page of `rusk serve` too — and nothing in the terminal. One left
at `default` is not exported: the page keeps its own dark and light values
for that surface, following the system `prefers-color-scheme`. `web_bg`
also sets the browser chrome's `theme-color`. Translucent surfaces keep
their opacity over the theme color: the dialog backdrop is `web_backdrop`
at 55%, the button on the error banner `web_error_text` at 20%.

## Example

```
# palette
ink = #e8e8ea
fire = bright_red

# behavior
compact = true
rusk_db = ~/tasks/tasks.json

# theme
accent = #d75f00
priority_marker = accent
date_overdue = fire
emphasis = ink
```
