# Architecture

Cross-platform terminal task/prompt manager with a minimalist interface. Single Rust crate, one library + one binary.

- [Module map](#module-map)
- [Dependency graph (internal)](#dependency-graph-internal)
- [Feature flags](#feature-flags)
- [Interactive editor](#interactive-editor)
- [External dependencies](#external-dependencies)
- [Data flow](#data-flow)
- [Persistence](#persistence)
  - [Location and format](#location-and-format)
  - [Atomic writes](#atomic-writes)
  - [Backups, git and restore](#backups-git-and-restore)
  - [SQLite](#sqlite)
  - [Normalization](#normalization)
  - [What the encoders keep](#what-the-encoders-keep)
  - [Missing, empty, unreadable](#missing-empty-unreadable)
  - [Concurrent writers](#concurrent-writers)
  - [The web API and the page](#the-web-api-and-the-page)
  - [Errors](#errors)
  - [Task ids and dependencies](#task-ids-and-dependencies)
- [Output](#output)
- [Configuration](#configuration)
  - [Dates](#dates)
- [Shell completion](#shell-completion)
- [Tests, CI and packaging](#tests-ci-and-packaging)

## Module map

```
src/
├── main.rs              # Entry point: CLI dispatch, clap parsing
├── lib.rs               # Crate root, re-exports
├── args.rs              # Clap structs: Cli, Command, CompletionAction, SyncDirection
├── model.rs             # Task struct (serde, chrono); normalize: the rules every list read from storage follows
├── storage.rs           # TaskManager: CRUD over a Backend; every change is an `update` (read-modify-write)
├── atomic.rs            # The one local write path: unique temp + fsync + rename, mode/owner kept; Claim: the database's, step by step
├── lock.rs              # Keeps the writers of a file database apart: the lock (`<db>.lock`) and the claims
├── revision.rs          # Content identities: file fingerprint, task-list revision (ETag, sync hash)
├── scratch.rs           # A directory of the user's own below the temp one: `<temp>/rusk-<uid>`
├── width.rs             # Text measured in terminal cells: grapheme clusters, wide chars, cut points
├── printable.rs         # Task text on its way to a terminal: control characters escaped
├── output.rs            # stdout/stderr of the commands: out!/outln!/errln!, a closed pipe (Closed), the color decision (Colors)
├── search.rs            # rusk search: case and whitespace folded alike on both sides, matches as byte ranges
├── codec/               # File formats, chosen by the db extension
│   ├── mod.rs           # DbFormat: detection, encode/decode dispatch (records as written)
│   ├── csv.rs           # RFC 4180, spreadsheet interop
│   ├── markdown.rs      # GitHub task list        [feature = "fmt-markdown"]
│   ├── todotxt.rs       # todo.txt                [feature = "fmt-todotxt"]
│   ├── ndjson.rs        # one JSON task per line (the db format with fmt-ndjson; the --json of list, <IDS> and add always)
│   └── ics.rs           # iCalendar VTODO         [feature = "fmt-ics"]
├── backend/             # Storage backends, chosen by the shape of rusk_db
│   ├── mod.rs           # Backend enum: resolve/parse, load/save/update, StaleDatabase, backup/restore, the backup beside the database (last_save)
│   ├── file.rs          # Local file: load/save via atomic.rs under the writer lock, JSON corruption reports
│   ├── sqlite.rs        # SQLite file             [feature = "backend-sqlite"]
│   ├── http.rs          # rusk serve API client   [feature = "backend-http"]
│   ├── ssh.rs           # File over ssh           [feature = "backend-ssh"]
│   └── git.rs           # Auto-commit layer for file dbs [feature = "backend-git"]
├── base64.rs            # Base64: OSC 52 and HTTP basic authentication
├── bounded.rs           # Reading up to a limit what another program says
├── transport.rs         # System ssh/curl processes: fenced remote read, verified remote write [backend-http/-ssh]
├── location.rs          # One reading of rusk_db / RUSK_DB / sync_remote: local path (~ expanded), http base URL, [user@]host:path
├── config.rs            # Config file (~/.config/rusk/cfg): parser, Theme, global access
├── sync.rs              # rusk sync: conflict detection over the remote backends [feature = "sync"]
├── error.rs             # AppError enum (typed errors for anyhow downcast)
├── parser/
│   ├── mod.rs           # Re-exports
│   ├── date.rs          # Date parsing: absolute (DD-MM-YYYY), relative (2d, 3w, 1q)
│   └── ids.rs           # Task id lists (mark/rm/edit, --after): one comma-separated list, glued back across shell-split commas; edit: ids, then text
├── plugins/             # What rusk can do beside its own commands (PLUGINS.md)
│   ├── mod.rs           # The Plugin trait; what the plugins paint (head), their flags of `rusk list` (ListFlags), the picked tasks first (order)
│   ├── keywords.rs      # The words of `keywords` at the start of a text [feature = "keywords"]
│   └── program.rs       # Programs on PATH: rusk-<name>, rusk-list-<name> [feature = "plugins"]
├── cli/
│   ├── mod.rs           # HandlerCLI struct, submodule declarations
│   ├── handlers.rs      # Command handlers: add, rm, mark, edit, list, search, restore, `rusk <IDS>`
│   ├── last.rs          # rusk last: what became of each task from the backup to now (differences, pure), and telling it
│   ├── report.rs        # What a command says of tasks: `<What>: <ids>`, the words and their colors, id lists, counts
│   ├── formatter.rs     # The list (format_task_list): rows as byte ranges (by cells), search highlight, compact row; ANSI stripping, terminal width
│   ├── dialogs.rs       # Confirmation prompts (crossterm raw mode, only while a key is read)
│   ├── events.rs        # Waiting for the terminal (crossterm), and noticing that it is gone
│   └── editor/          # Interactive full-screen editor (crossterm): task text + first-line date
│       ├── mod.rs       # Session loop: setup → poll → dispatch → render; save/cancel exits
│       ├── state.rs     # EditorState: buffer, cursor, selection, snapshots
│       ├── view.rs      # Layout, word-aware soft wrap by cells, date and match highlighting, footer / find line
│       ├── input.rs     # Key / mouse / paste dispatch into Actions
│       ├── find.rs      # Search in the text: the find line (Ctrl+F) and F3
│       ├── terminal.rs  # TerminalGuard (alt screen / raw mode / signals / panic hook), help, discard confirm
│       ├── history.rs   # Undo/redo stacks with single-char coalescing
│       ├── text_ops.rs  # Pure text helpers: char boundaries, word jumps, multi-line edits
│       ├── draft.rs     # Per-task draft slot: autosave, recovery, private directory
│       ├── clipboard.rs # System clipboard (arboard + OSC 52) + process-local fallback
│       └── mouse.rs     # Click tracking, screen → buffer mapping
├── web/                 # Web frontend [feature = "web"]
│   ├── mod.rs           # Single-file template rendering (gen + serve share it), theme → CSS vars
│   ├── template.html    # Mobile-first UI (vanilla HTML/CSS/JS, embedded via include_str!)
│   ├── api.rs           # JSON API handlers over TaskManager (transport-agnostic, unit-tested)
│   └── server.rs        # tiny_http server, a thread per request: routing, cookie/Bearer auth, Host check, login page
├── completions.rs       # Shell completion scripts (include_str!), Shell enum
└── windows_console.rs   # Windows ANSI support via windows-sys
```

## Dependency graph (internal)

```
main.rs
  ├── args        (Cli, Command)
  ├── cli         (HandlerCLI)
  ├── config      (load, init, theme)
  ├── plugins     (extend, ListFlags, order; program::command)
  ├── parser      (parse_id_args, parse_edit_args, parse_id_list, is_cli_date_help_value)
  ├── storage     (TaskManager)
  ├── codec       (ndjson: rusk add --json)
  ├── output      (Colors, a closed pipe)
  ├── atomic      (rusk gen -o)     [feature = "web"]
  ├── sync        (run)             [feature = "sync"]
  ├── web         (render, server)  [feature = "web"]
  ├── completions (Shell)           [feature = "completions"]
  └── windows_console

cli/handlers
  ├── model       (Task)
  ├── storage     (TaskManager)
  ├── parser/date (parse_cli_date_for_edit)
  ├── search      (Query)
  ├── codec       (ndjson: --json)
  ├── cli/report
  ├── cli/formatter
  ├── cli/editor                   [feature = "interactive"]
  └── cli/dialogs                  [feature = "interactive"]

cli/last
  ├── backend     (Backend::last_save)
  ├── storage     (Changes)
  └── cli/report, cli/formatter

cli/report
  └── cli/formatter                (the text below a report)

cli/formatter
  ├── plugins     (head: the first word of a text, painted)
  └── crossterm::terminal::size    [feature = "interactive", fallback to 80]

cli/editor
  ├── crossterm (raw mode, cursor) [feature = "interactive"]
  ├── search    (Query)
  ├── atomic, scratch, revision    (drafts)
  ├── arboard   (system clipboard) [feature = "clipboard"]
  └── error     (AppError::SkipTask)

cli/dialogs
  ├── cli/report, cli/formatter    (the delete question)
  └── crossterm (raw mode)         [feature = "interactive"]

storage
  ├── model     (Task)
  ├── backend   (Backend: resolve, load, save, restore)
  └── parser/date (parse_cli_date_for_edit)

plugins
  ├── config    (keywords)          [feature = "keywords"]
  └── codec, bounded (the tasks for a program, its answer) [feature = "plugins"]

backend
  ├── location  (what rusk_db names)
  ├── atomic    (database, .backup, .before_restore writes)
  ├── lock      (the writers of a file database, deadlines)
  ├── revision  (what was loaded, compared before a write)
  ├── codec     (DbFormat encode/decode by extension)
  ├── transport (ssh/curl helpers)  [backend-http / backend-ssh]
  ├── rusqlite  (SQLite)            [backend-sqlite]
  └── config    (rusk_db, db_token, git_backend, backup)

config
  ├── colored   (Color for theme values)
  └── dirs      (config_dir, home_dir)

web
  ├── storage   (TaskManager: per-request reload, CRUD)
  ├── revision  (ETag, If-Match)
  ├── lock      (until: how long a request waits for its turn)
  ├── config    (theme → CSS variables, web_host/port/token/timeout)
  └── tiny_http (server loop)      [feature = "web"]

sync
  ├── backend   (local Backend + remote ssh/http backends)
  ├── location  (what sync_remote names)
  ├── revision, atomic (the hashes of the .sync state file, its write)
  └── config    (sync_remote, sync_token)

completions
  └── dirs      (home_dir)
```

Nearly every module also reads `config::theme()` for output colors.

## Feature flags

| Feature          | Default | Gates                                                        |
|------------------|---------|--------------------------------------------------------------|
| `completions`    | yes     | `completions` module, `Completions` CLI command              |
| `interactive`    | yes     | `crossterm` dep, editor, dialogs                             |
| `clipboard`      | yes     | `arboard` dep, the system clipboard in the editor; implies `interactive` |
| `keywords`       | yes     | `plugins::keywords`: the words of `keywords` painted at the start of a task, and as flags of `rusk list` |
| `plugins`        | yes     | `plugins::program`: programs on PATH as commands and as flags of `rusk list` |
| `web`            | yes     | `tiny_http` dep, `web` module, `gen` + `serve` CLI commands  |
| `sync`           | yes     | `sync` module + CLI command; implies `backend-ssh` + `backend-http` |
| `fmt-markdown`   | yes     | `.md` database format (GitHub task list)                     |
| `fmt-todotxt`    | yes     | `.txt` database format (todo.txt)                            |
| `fmt-ndjson`     | yes     | `.ndjson` / `.jsonl` database format (the codec itself is always built: `--json` pipes) |
| `fmt-ics`        | yes     | `.ics` database format (iCalendar VTODO)                     |
| `backend-http`   | yes     | `rusk_db = https://…` (rusk serve API, system curl)          |
| `backend-ssh`    | yes     | `rusk_db = [user@]host:path` (system ssh)                    |
| `backend-git`    | yes     | `git_backend = true` auto-commit (system git)                |
| `backend-sqlite` | **no**  | `.db` / `.sqlite` / `.sqlite3` databases (`rusqlite`, bundled C) |

Builds without a feature:

- A database location whose format/backend feature is compiled out fails
  with an error naming the missing feature instead of mis-parsing the file.
- Without `interactive`: edit commands only work with inline text
  (`rusk edit 1 new text`); `rusk add` and `rusk edit <id>` without text name
  the missing feature; delete skips confirmation; the terminal width falls
  back to 80 columns.
- Without `clipboard`, and on Android, for which `arboard` has no code: a
  copy in the editor goes to the terminal (OSC 52) and to the editor's own
  clipboard, `Ctrl+V` pastes the editor's own. The terminal's own paste
  brings in the system clipboard as before.
- Without `plugins`: PATH is not searched, `rusk foo` is an unknown command
  whatever is on it.
- Without `keywords`: no word of a task is painted, the keywords are no flags
  of `rusk list`, and a `keywords = …` in the config warns that nothing will
  look for it. The setting itself, its parsing and the `keyword` color are the
  config's in every build.
- Without both `rusk list` has no `--only`: it goes with their flags.
- The help names only what the build has (`args::root_after_long_help`, the
  add/edit texts): no editor, SQLite, ssh or sync variables where they are
  compiled out.
- Without `completions`: the `rusk completions` subcommand is unavailable.
- A minimal binary: `cargo build --release --no-default-features`.

`rusk rm` asks before it deletes (`dialogs::read_confirmation`),
on a terminal only. With stdin or stdout not a terminal it refuses before
asking anything and names `--yes`, which deletes without asking in every
build. Either way the deletion goes through `TaskManager::delete_confirmed`,
so a task that changed in the meantime is reported, not deleted. `rusk rm done`
and `rusk rm all` select by a `storage::Selection`: a `Scope` (`Done`, the done
tasks; `All`, every task) and the bounds `--older` / `--newer`, each an age
counted back or a date (`parser::date::day_bound`). The bounds compare the
day of the scope — `done_on`, the day `rusk mark` or the web page marked a
task done, `None` when nothing recorded it; the due date for `All` — and the
tasks without that day are kept and counted.

## Interactive editor

With `interactive`, `rusk edit <id>` opens the full-screen editor for task
text and an optional due date on the first line: `Enter` inserts a newline,
`Ctrl+S` saves, `Esc` skips, `Ctrl+F` searches, `Ctrl+G` / `F1` shows the
in-editor help (including the date syntax). The same editor is used for
`rusk add` with no inline task text (an optional `rusk add -d …` pre-fills
the first line; drafts use the `new-task` key). Both need a TTY and say so
when there is none.

**Giving the terminal back.** However a session ends (`Ctrl+S`, `Esc`, an
error, a panic, or a terminating signal), `terminal::TerminalGuard` gives
the terminal back: raw mode off, alternate screen left, mouse reporting and
bracketed paste off, cursor shown.

- On unix it also catches SIGTERM / SIGHUP / SIGQUIT: a handler that only
  sets an atomic, which the loop notices within half a second, and puts a
  silent pipe in the place of stdin, so that a read in progress ends. The
  buffer is written out as a draft and the process exits `128 + signal`.
- A terminal that is gone is a SIGHUP, sent or not: `events::next` polls it
  before crossterm reads, because crossterm never comes back from it.
- The panic hook is chained once per process and acts only while the
  terminal is the editor's, so a panic message is printed onto the restored
  screen rather than the one being torn down.

**Drafts.**

- A draft is one file per task and database
  (`editor-tasks.json-task-3.draft`) beside the database, or in
  `$XDG_RUNTIME_DIR/rusk` / `<temp>/rusk-<uid>` (0700) when the database is
  remote, with a hash of its address in the name.
- That `<temp>/rusk-<uid>` (`scratch.rs`: made closed to others, refused
  when it is not the user's own directory) also holds the database of debug
  and test builds, `debug/tasks.json`, and those of the unit tests, since
  the temp directory itself is every user's.
- A draft is pinned to the identity of the text it was typed against, so it
  is never offered for a task that reused the id. It is moved aside then
  (`.old-1.draft`), as the editor that opens writes and removes the file of its
  task. A save that is refused, as another process has changed the task, pins it
  to the task as it is now.
- An editor writes and removes only what it has saved or restored itself
  (`Slot::is_own`). A second one on the same task goes on in `.old-1.draft`,
  and `draft::read` offers every draft that belongs to the task.
- It outlives the editor and is removed by whoever stored the text, so a
  save that fails leaves it where the next edit looks.
- One that cannot be parsed is kept as `.corrupt` rather than deleted.

**Task text and the terminal.** Task text is data from anywhere, so no
control character from it reaches the terminal.

- Everything that prints a task (`list`, `search`, `add`/`mark`/`edit`
  reports, the delete dialog, warnings quoting a task, the draft prompt)
  escapes C0/DEL/C1 as `\xNN` via `printable::escape` before wrapping and
  styling it.
- The editor drops them on every way into its buffer
  (`text_ops::clean_input`: opened text, restored draft, paste, a key
  event); tabs become spaces there.
- Opening a task that holds such characters and saving it untouched leaves
  the stored text as it was.

**Keys.**

- Ctrl+←/Ctrl+W go back one word (`text_ops::jump_prev_word`: separators,
  then one word, to the line start at most).
- Every edit ends the selection, an empty one included
  (`EditorState::delete_selection`).
- A Ctrl or Alt shortcut nothing is bound to does nothing
  (`input::types_text`; Ctrl+Alt types only on Windows, where it is AltGr).
- An edit is an undo step only when the text changed (`input::edit`).
- Under Ctrl a letter is its key in either case (Caps Lock on Windows).
  Ctrl+Shift+K deletes the line where the terminal reports the Shift
  (kitty's `CSI 107;6u`); elsewhere it is the byte of Ctrl+K.
- The editor does not switch the kitty keyboard protocol on: with it, a
  non-Latin layout reports Ctrl+S as the letter of that layout and no
  shortcut works.

**Search.**

- The find line (`find::Find`) is state beside `EditorState`, drawn by
  `view::render` in the footer's place. It has no event loop of its own: the
  session loop hands every key, paste and mouse event to it first, and it
  passes back what is the editor's. Signals, autosave and resizes go on as
  before.
- It names the keys as `input::handle_key` does (`input::key_press`: Ctrl+ы,
  Caps Lock).
- `search::Query` runs over the joined buffer once per change of the query
  and never for a frame. The matches are kept as (line, byte) positions; a
  row finds its own with a binary search.
- The current match is the ordinary selection. The place the line was opened
  at (cursor, selection, view) is kept and put back when nothing matches.
- With the line open the view follows the start of the match instead of the
  cursor at its end (`view::settle_on_match`): the end of a match on a soft
  wrap or a line break is on a later row, and a low window would show that
  row alone.

**The date on the first line.**

- The first word of the buffer is the date, `_` the empty date, and a `_`
  word right after either is a mark that the word after it is text
  (`handlers::extract_leading_date`).
- `handlers::edit_prefill` puts the mark in front of a text whose first word
  (as the editor shows it, control characters dropped) reads as a date or
  is `_`, so the word stays text however the date is edited.
- `rusk add -d` on a restored draft that begins with `_` puts the date in
  its place (`handlers::with_seed_date`).
- A date alone on the first line gives no leading empty line.

**The view.**

- The editor's view is state of its own (`EditorState::view_top` +
  `follow_cursor`). The wheel moves only the view: cursor and selection
  stay, and the terminal cursor is hidden while it is out of sight. The
  next key, click or paste brings the view back to the cursor.
- Every frame clamps the view to the text, so a window that grows back
  shows text again.
- Clicks land on visible rows only; a drag past an edge reaches one row
  beyond, which scrolls the view.

## External dependencies

| Crate        | Purpose                                |
|--------------|----------------------------------------|
| `clap`       | CLI argument parsing (derive)          |
| `colored`    | Terminal colors                        |
| `serde`      | Serialization framework                |
| `serde_json` | JSON persistence                       |
| `chrono`     | Date types and arithmetic              |
| `anyhow`     | Error handling                         |
| `tiny_http`  | HTTP server for `rusk serve` (feature `web`) |
| `crossterm`  | Terminal raw mode, cursor, key events  |
| `arboard`    | System clipboard (editor copy/paste, feature `clipboard`) |
| `dirs`       | Config/home directory detection        |
| `unicode-width` | Display width of a character in terminal cells |
| `unicode-segmentation` | Grapheme clusters (the smallest unit a cut may fall between) |
| `rusqlite`   | SQLite backend (feature `backend-sqlite`, bundled) |
| `libc`       | Signals, polling the terminal, file owners (cfg(unix)) |
| `windows-sys`| Windows console API (cfg(windows))     |

The remote backends and `git_backend` deliberately shell out to the system
`ssh`/`curl`/`git` instead of adding TLS/ssh/git crates.

## Data flow

```
User input → clap (args.rs) → main.rs (config::load → init) dispatch
  → HandlerCLI (cli/handlers.rs)
    → TaskManager (storage.rs) → Backend (backend/)
        file:   codec (by extension) ←→ local file (+ optional git commit)
        sqlite: rusqlite ←→ .db file
        http:   curl ←→ GET/PUT /api/tasks of a running rusk serve
        ssh:    ssh ←→ remote file (codec by remote extension)
    → formatter/editor/dialogs → output (out!/outln!) → stdout

rusk serve: browser ←→ tiny_http (web/server.rs) → auth → api.rs handlers
    → fresh TaskManager per request, one request at a time ←→ database

rusk list --todo --only: main::cli_command → plugins::extend (the flags of
    the plugins added to clap's `list`) → ListFlags::given (which, in the
    order of the command line) → plugins::pick (the ids each puts first; the
    tasks are read again after a program, which may have changed them)
    → plugins::order → the list, or its JSON lines

rusk foo (a program rusk-foo on PATH): plugins::program::command, before clap
    reads anything → exec (on Windows: spawn, wait, the same exit code)

rusk <IDS> --json | RUSK_DB=… rusk add --json: the tasks as NDJSON lines
    (codec/ndjson.rs) → TaskManager::add_copies: new ids, dependencies
    among the copies remapped, the rest dropped and reported, one update

rusk sync: sync.rs → the ssh/http backends as transports
    → conflict check against the .sync state file
    → local Backend::save or remote replace
```

**Plugins.** The core asks through `plugins::Plugin` what to paint at the head
of a text, which flags to add to `rusk list` and which tasks a flag puts
first; `plugins::order` makes the list of the answers, whoever gave them.

- PATH is read as little as can be (`program::wanted`): for a word that is no
  command, or a flag that is neither the list's nor a keyword's, that one file
  is looked for. Directories are read for `rusk --help`, `rusk list --help`
  and `--for-completion-flags` only.
- `rusk-list-<name>` gets the tasks as NDJSON from a thread of its own, may
  leave them unread, and its answer is read up to 1 MiB (`bounded.rs`).
- The names of `list`'s own flags are compared by hand (`is_own_flag`): clap
  adds `--help` when it builds the command, after the plugins' flags.

**The http backend.** curl runs with `-q` (no `~/.curlrc`; a config file named
in `RUSK_CURL_CONFIG` is read). A stall of 30 s ends it; a slow transfer does
not, for up to 10 minutes. The `Authorization` header (a token, or
the URL's `user:password`) goes in a private file.

**Output.** Colors come from `config::theme`. Task text goes through
`printable::escape` first, so a control character in it is shown, not
obeyed.

**`rusk serve`.**

- tiny_http is vendored under `vendor/` with rusk's changes (see
  `vendor/README.md`). Each request is read, checked and answered on a
  thread of its own: a body up to 32 MiB, the sign-in form up to 4 KiB.
- Auth: any presented token (cookie, Bearer) matches; without a token only
  a loopback `Host`; a change from another origin by the browser's
  `Sec-Fetch-Site` is 403.
- The work on the tasks is done one request at a time (`server::DATABASE`:
  an ssh database has no lock of its own), against the database and the
  writer lock shared with CLI commands. A request waits for
  `server::TURN_WITHIN` (20 s) in all: for the requests before it, then for
  the writers of other processes (`lock::until`). After that it is answered
  503 and has changed nothing, which the answer says in a field of its own
  (`NOTHING_CHANGED`): the 503, 502 or 504 of a proxy leaves open whether
  the change was made, and the http backend says so. The page and curl give
  up after 30 s, and a change made after that would be made twice. Every backend keeps to that
  deadline: SQLite's busy handler looks at it; http and ssh begin nothing
  past it, and what they began has `transport::FOR_THE_WORK` (10 s) more. A
  server behind this one gets what is left of the time in `X-Rusk-Wait`.
- Limits (`ServeOptions::timeout`, `web_timeout` in the config, a minute by
  default): a connection may wait the timeout, idle, for the rest of a
  request's head, or for a body or an answer to move. Past that a body or
  an answer keeps `server::MIN_RATE` (1 KiB/s) or the connection is closed,
  with 408 when part of a request had come. At most
  `server::MAX_CONNECTIONS` (256, fewer when the file descriptors are not
  to be had) are open at once; the next waits in the listening socket's
  backlog. A connection's requests are read one at a time, so the threads
  in flight are bounded by the same number. `web_timeout = 0` turns all of
  it off.
- An unread body up to `server::DISCARDED_BODY_BYTES` (1 MiB) is thrown
  away by its request before the answer. A bigger one, or a chunked one, by
  tiny_http after it, through a small buffer, and the answer says
  `Connection: close` when the next request could not be found in it.
- A request the server makes to reach an http database carries
  `X-Rusk-Serve: <its id>` (`crate::SERVE_ID`). One that comes back to the
  server itself (its `rusk_db` names its own address) is answered 508 at
  once, before anything else.

**`rusk sync`.**

- Each side is compared with what the `.sync` state file says it held after
  the last sync with this remote (keyed by its canonical form).
- After a local `Backend::save` or a remote replace, the hash of what that
  side holds now is recorded: its format's stored form of the list
  (`DbFormat::stored_form`: encoded, decoded, normalized), worked out rather
  than read back, which would take in another writer's change. A server
  reports its own in the `PUT` reply.
- `--force` needs only the source side. A target that reads is read: with
  the same tasks nothing is written, and its save checks staleness.

## Persistence

### Location and format

The database location comes from `$RUSK_DB`, `rusk_db` in the config, or
the default relative path.

- `location.rs` reads the value, the same way for all three sources and for
  `sync_remote`: `~` expanded, the scheme in any case, an http URL reduced
  to the server base, `[user@]host:path` as `scp` reads it, anything
  unknown refused rather than turned into a local path.
- `backend/mod.rs` picks the backend for it.
- The last extension of the file name, after the suffix of a
  `.backup`/`.before_restore` copy, picks the file format (`codec/mod.rs`).

### Atomic writes

SQLite saves run in a transaction. The other files made of the tasks (the
database, `.backup`, `.before_restore`, `rusk gen -o`, the `.sync` state,
the editor draft) go through `atomic.rs`: a uniquely named temp sibling
created with `create_new` (O_EXCL), fsync, rename, directory fsync.
Concurrent writers never share a temp file, a crash leaves the old or the
new content, and the mode of the replaced file is kept. A temp file that a
killed process leaves behind is removed by a later write of the same file,
once it is an hour old.

Two kinds of destination are told apart:

- **Paths the user named** (the database, `gen -o`). The user's own symlink
  is followed and stays a symlink (a dangling one, or one owned by another
  user, is an error). Each link of a chain is looked at, and the path behind
  them is used, not the name of the first once more. A device or FIFO is
  written into directly. Where a
  rename cannot replace the file (a bind mount) it is rewritten in place
  with a warning, never after a failure a rewrite would hit too (disk
  full). Only `gen -o` also rewrites in place when no temp file can be
  created next to the page.
- **Names rusk derives itself** (`.backup`, `.before_restore`, `.sync`,
  drafts). Whatever sits there may have been planted, so a symlink is
  replaced, never followed, and there is no in-place fallback.

Another user who can write to the directory may swap a file between two steps.
So a file is opened once, without following a link and without waiting at a
FIFO (`open_as_is`), and what the descriptor says is checked, compared and
written, not what the name says by then. The lock file and the drafts are
opened the same way.

### Backups, git and restore

- Local backends auto-backup to `<db>.backup` on every save. `backup =
  false` disables it; a zero-byte database is never copied over an existing
  backup.
- `git_backend = true` additionally commits every save to a git repository
  in the database directory (`backend::git`):
  - git runs with the repository's config, as a `git commit` there would,
    but no hook runs (hook scripts via `core.hooksPath`, config hooks by
    name, fsmonitor);
  - git does not run at all in a repository other users can change, since
    its config could run anything, and none found as a directory in a work
    tree is used (`safe.bareRepository=explicit`): a clone can bring one;
  - git's own identity is kept;
  - a repository is created only where git says there is none and none git
    would find is above (its ceilings and filesystem boundaries respected),
    never in the home directory, the root or a directory others can write
    to. It gets a `.gitignore`. In any repository the auxiliary files are
    excluded through `info/exclude`;
  - one `rev-parse` tells everything about the repository.
- `rusk restore` reads the backup strictly and read-only (an empty file,
  unrecognized content or a SQLite file without a `tasks` table is
  refused), keeps a copy of the current database in
  `<db>.before_restore[.N]` (never overwriting an earlier copy) and then
  puts the backup in place: a file atomically and byte for byte, a separate
  commit with `git_backend`, SQLite through a transaction.
- `rusk last` compares the database with the backup
  (`Backend::last_save`). It reads the backup through the loader of
  `restore`, for a purpose of its own (`BackupFor`): the errors do not talk
  of replacing the database, and what the reading mended is not reported.
  - The times of the files are taken before any is opened, and the backup is
    read before the database: a save in between then shows up as a change
    too many, not as "nothing differs". Nothing waits for a save that has
    made its backup and is still writing the database: for that moment the
    two are equal, as they stay when the save fails.
  - Two files up to 5 s apart are of one save (`are_one_save`), and what
    differs is what it changed. Further apart, the time of the backup is
    named. (The warning of `restore` about an old backup allows a minute: it
    is about backups that are not refreshed.)
  - Neither file is changed, and a file database is not locked. SQLite gets
    the backup as an image in memory, so that no `-wal` or `-shm` appears
    beside it. The database it opens as for any other command: it waits for
    a writer that keeps readers out, and makes the `-shm` that belongs to a
    filled WAL when it is missing. The WAL is left where it is when the
    connection closes, also after a failed read (`SqliteBackend::peek`):
    moved into the file, it would take the time of the last change with it.

### SQLite

- A SQLite database is copied by SQLite, not by its bytes. `.backup` and
  the `.before_restore` of a database that loads are the image
  `sqlite3_serialize` makes inside a transaction (what is committed only in
  a WAL is in it; the header is switched to the rollback journal, so the
  copy is read on its own), written through `atomic.rs` with the mode of the
  database. Only a file SQLite rejects is kept byte for byte, with its
  journal/WAL next to it.
- SQLite finds the journal and the WAL by their names and plays them into the
  database. `refuse_planted_sidecars` looks at whose they are before every
  open. The link rule of the other databases holds too (`resolve_own_links`),
  for a save and for the reset of a file SQLite rejects.
- Reading a SQLite database changes nothing in it: the file is opened
  without being created, no table is created and no column added, a
  write-protected file reads.
- A file without tables is an empty database. One with tables but no
  `tasks` is another program's and is refused on read and on write.
- The save that needs it brings an older table up to date inside its
  transaction (`after` and `done_on` added, each when missing; the one-byte
  `CHECK (id BETWEEN 1 AND 255)` table made anew, its rows being replaced
  right after anyway) and marks the header: the `application_id` is "rusk"
  in ASCII, `user_version` the schema of `SCHEMA` (2: 1 was the table up to
  `after`). A missing column reads as NULL until then.
- A file whose header names another application, or a later schema, is
  refused on read and on write. One without an application id is taken on
  its tables (an older rusk wrote none), and a `user_version` somebody set
  without one is left as it is.
- Every connection sets `secure_delete`, so a deleted text is overwritten
  in the file and in every copy made of it. A save that leaves a quarter of
  the file free runs a `VACUUM`, skipped at once when another process is
  reading.

### Normalization

Every backend implements the same whole-database load/save contract, so the
formats stay interchangeable and `rusk sync` hashes content canonically
(parsed tasks re-encoded as compact JSON) regardless of representation.

A decoder only maps the stored form to records, as written: an item without
an id comes back with id 0, one without text with an empty text. Every list
a backend reads (a load, the re-read inside `update`, a `.backup` for
`restore`, the answer of `GET /api/tasks`, a remote file) then passes
`backend::normalized` → `model::normalize`, so no other code ever sees a
list that breaks the rules:

- A record with neither text nor id is no task and is left out.
- One with an id but no text keeps everything else and gets the text
  `(no text)` (`model::NO_TEXT`, so that `edit`/`rm` can reach it).
- The first task with an id keeps it; a later one with the same id, and one
  without an id, get the lowest free ids, in list order.
- `after` keeps only other tasks that exist, each once. Dependencies are
  settled against the ids the list itself gives before any id is handed
  out, so a dangling one never comes to mean the task that gets the free
  id.
- The result is deterministic (the same file gives the same ids on every
  run until a save writes them), and a list that follows the rules passes
  unchanged.
- What changes a task (a new id, a task without text, a skipped item, a
  dependency on a task that is not there) is reported on stderr, once per
  process. Ids for items added by hand, and self or repeated dependencies,
  are routine and silent.
- The file itself changes only with the next save.
- `PUT /api/tasks` stores a list exactly as sent (sync compares what it
  pushed with what it reads back), so there the same rules are a check: a
  list `normalize` would change is refused with 400.
- In JSON only `text` is required; any other field may be absent or `null`.

The encoders keep their side of it: what rusk writes decodes to the same
tasks (todo.txt marks a word of the text that would read as metadata with a
`\`; Markdown never takes a text's only word for its date), so a list rusk
wrote needs no repairs.

### What the encoders keep

A save replaces the whole file, and one format needs to know what it
replaces: iCalendar clients know a task by its UID and see a new DTSTAMP as
a change.

- A backend hands the encoder the content it is replacing
  (`DbFormat::encode_replacing`; the file backend reads it under the writer
  lock, the ssh backend keeps what it fetched).
- `codec::ics` keeps each task's UID (by id) and, for an unchanged task, its
  DTSTAMP from there. A task new to the file gets
  `rusk-<id>@<hash of id and text>.rusk`: not the UID of a deleted task
  that had the id (unless one save both deletes and reuses it), the same in
  a local file and its sync remote, and readable by rusk before 1.0.0, which
  takes the digits before the `@`.
- The other formats have nothing to keep.
- Markdown writes a text as it is and takes off exactly what it writes
  around it (the one space before the date token and the id comment), so
  spaces, an empty first line and the `! ` in front of it come back as they
  were. Numbered items and one-character checkbox marks at the start of a
  line are tasks, written back as `- [ ]`/`- [x]`. An indented line is a
  new item only as `- [ ]`/`- [x]`, so the continuation lines of a text
  stay text.
- A broken NDJSON line is named by its line and column in the file. The
  report of a broken JSON file shows at most 80 characters of each line
  around the error (`backend::file::clip_line`), a minified database
  included.

### Missing, empty, unreadable

Three different answers, never folded into one, because the contract
replaces the whole database: a database read as "no tasks" is one save away
from being no tasks.

- **Missing.** Only "nothing exists at that path" is a database that is not
  there yet. Locally the read itself says so (ENOENT with no symlink at the
  path). Over ssh a small script does: `cat` answers whenever there is
  anything to read or to complain about, and only a path that holds
  nothing, in a directory that can be searched, exits with the status that
  means "not there". So no banner or `echo` in a login rc file can be
  mistaken for content, and no failing `cat` for an absence. The script
  runs under `sh` and the path travels as its argument, which leaves the
  remote login shell (fish, csh, whatever the user has) one level of
  quoting to undo. `transport::shell_quote` writes that so that every shell
  reads it alike: no backslash stands between quotes.
- **Unreadable.** Everything that exists but cannot be read is an error and
  stops the command: no permission on the file or its directory, a
  directory in its place, an I/O failure, bytes that are no UTF-8 (never
  decoded lossily: U+FFFD in place of what could not be read is what the
  next save would write), a symlink whose target is gone. Local and remote
  answer the same way.
- **Empty.** A file that is there and holds nothing is a third case. Every
  format decodes blanks to zero records, and only the formats that write an
  empty database as an empty file (Markdown, todo.txt, NDJSON) count that
  as a stored state. Elsewhere it is what an interrupted write or a full
  disk leaves behind, so it loads as zero tasks with a warning that the
  next save replaces it, and as a `.backup` it is refused outright.
- A UTF-8 BOM is stripped once for every format (`codec::content`), before
  any decoder: a database saved by a Windows editor is still a database.

`rusk sync` is where the difference decides something. Both sides report
which of the three they are (`backend::Loaded`, `sync::Side`), and a
fast-forward that would replace tasks with nothing is refused without
`--force` whichever the reason. The message says whether the side does not
exist or holds no tasks, so the answer to "where did my tasks go" is in it.

### Concurrent writers

The contract replaces the whole database, so a writer must never put back a
list that is older than what is there. Each backend remembers what it
loaded (`revision.rs`: a fingerprint of the file bytes; SQLite's
`data_version`; the `ETag` of `GET /api/tasks`) and checks it right before
writing:

- `Backend::save` is a compare-and-swap: if the database changed since the
  load it writes nothing and fails with `StaleDatabase`. A backend that
  never loaded (tools writing a fresh list) replaces unconditionally.
- `Backend::update` is the read-modify-write every command uses through
  `TaskManager::update`: the change is a closure over the task list. While
  the database still is what the caller loaded, it runs on the caller's
  list; otherwise the database is read again and it runs on that. Ids are
  allocated, dependencies validated and tasks looked up (by id) inside the
  closure, that is, against the current state. A closure that changes
  nothing writes nothing (no rewrite, no backup rotation, no directory
  created). A list that carries edits made directly in memory is never
  swapped for a fresh read (`StaleDatabase` instead), and such edits count
  as saved only once they were written (`Updated::stored`).

Check and write are one step:

- A file database is written under an exclusive advisory lock on
  `<db>.lock` (`lock.rs`): an empty file that stays in place, released by
  the OS with the process. The lock only makes the writers queue. A holder
  that is stuck is waited for 10 s, and some filesystems have no lock, or
  none that reaches other machines, so no save relies on it.
- What it relies on is its claim (`atomic::Claim`), the temp file the new
  content goes to: create it, look for the claims of other writers, wait
  until those are gone, work out the change, check that the database still
  holds what it was made from, rename. Of two writers the later one sees
  the claim of the earlier one, or what it wrote. One look is enough:
  whoever comes after it sees this claim and waits in turn. Of two that see
  each other the one with the higher digits makes way, it takes its claim
  back until the other is done.
- A claim that stays for 10 s (2 s if it was made under the lock, which its
  maker has let go of) is called off by taking the file away: the rename of
  a stuck writer then fails, whenever it comes, and the save starts over.
  The outcome does not depend on how long anything takes.
- A database that cannot be renamed over (a bind mount) is rewritten in
  place. Nobody can call that off, so a marker file says that it goes on.
  If its writer dies, the database holds the beginning of the claim's file,
  and the next writer adds the rest when it is its turn (`Claim::settle`).
  Without the lock a dead writer cannot be told from a stuck one: saves are
  refused then until the marker is an hour old. A reader that finds no task
  list in such a file takes a turn as well (`FileBackend::read`).
- From the first byte of such a rewrite on, the claim's file is the only
  complete copy, and the marker is what tells it from a leftover. So the
  marker is synced to the disk first (a power cut must not take it alone).
  And whoever calls a claim off takes its file away by a rename, looks for
  the marker, and removes the file only when there is none; its writer makes
  the marker first and opens the file after that.
- Names: `<db>.<hex>.tmp`, `<db>.<hex>.unlocked.tmp` for a claim made
  without the lock, `….inplace.tmp` for the marker, and `….gone.tmp` for a
  claim that was called off, until it is removed. Beside a marker that one
  is the complete copy, and its writer removes it.
- SQLite uses `BEGIN IMMEDIATE`, and notices when the path was made to name
  another file than the one its kept connection has open. The `.backup`
  copy is SQLite's own image of the database, made through the connection
  that holds the write lock: no other descriptor of the file is opened
  (closing one would drop the POSIX locks of the process on it, SQLite's
  write lock included).
- The http backend sends `If-Match` and starts over on 412, with a random
  growing pause.
- ssh has neither lock nor compare-and-swap: content read more than ~2 s
  ago (an editor or prompt sat in between) is read again and compared
  before the write. Its temp file on the remote has the name of a claim,
  so that a rusk running there waits for it; a save that one went ahead of
  is a `StaleDatabase` like any other. It gets the mode and the owner of the
  database as a local one does, from what `ls -n` says about that. The
  login may be root and the directory somebody else's, who can put a link
  in place of any name there. So the file is made in a new directory that
  only the login can write to, gets owner and mode there, and is moved out
  before the data comes; after that the script writes to the open file. A
  link in place of the database is followed only if it is the login's own
  or root's, as it is locally. The directory of a save that was killed
  (`.rusk.<hex>`) is removed by a later save of a rusk running there, once it
  is an hour old.
- The `.backup` rotation and the git commit happen inside that step, after
  the staleness check, so a refused save leaves the backup alone.

Interactive commands add their own condition, because the user decided
looking at a snapshot:

- `rusk edit` stores an editor session only if the task still has the text
  and date the editor showed (`TaskChanged` otherwise; the typed text goes
  back into the draft), one task at a time, right after Ctrl+S.
- `rusk rm` deletes only tasks whose text still is what the prompt showed.

### The web API and the page

- The web API runs every request through `TaskManager::update` and honours
  `If-Match` (412): against the revision of the list for requests on the
  list, against the revision of the task (or of the list) for requests on
  one task (`GET /api/tasks/{id}` serves it as `ETag`).
- The web UI computes the task revision itself from the JSON it was served
  (`taskTag` in `template.html`, the same FNV-1a as
  `revision::task_revision`) and sends it with every PATCH/DELETE. That
  keeps a stale page from touching a task that was changed elsewhere or
  whose id was reused, while changes to other tasks do not get in its way.
- Everything the page changes goes through one `mutate`: changes run one
  after another; a row (or the add form) with a change under way ignores
  further taps until it is re-rendered; the control that started a change
  is reset only once the server has taken it.
- The edit dialog stays open (and cannot be closed) with what was typed,
  shows a refusal or a lost connection inside itself (a modal dialog covers
  the banner), and after a 412 moves its untouched fields on to the task as
  it is now and pauses Save/Delete for a moment, so that a burst of taps
  under way does not run on into the task that is there now.
- Save sends only the fields the user changed, compared with what the form
  controls made of the task (`asShown`), not with the task itself: a field
  that was only looked at is never sent back.
- Every request has a time limit (a request that is never answered would
  otherwise hold up the whole queue in silence). Every answer is checked
  for its shape before it counts as a success. A failure reported in the
  banner survives the success of a change queued after it, and a change
  that went through but whose re-read failed is reported as saved.
- A change that got no answer may have been made. The message says so, and the
  list is read again, so that the user sees it before repeating the change.
- The page has colors of its own, for a dark and a light background. Of the
  theme only what the config sets is handed to it, as CSS variables
  (`web::theme_css`).

### Errors

- Errors are `anyhow` chains and are printed whole (`{err:#}` in `main`, in
  the JSON error bodies of the web API, and wherever one error is folded
  into the message of another). The outermost context names the step and
  the location; the cause under it says what is wrong (the OS error, what
  `curl` or `ssh` wrote to stderr, SQLite's message). A context therefore
  never repeats its cause in its own text.
- SQLite failures go through one function (`explain` in
  `backend/sqlite.rs`), which names what the user can act on, whichever
  call happened to hit it: locked, read-only, cannot be opened, not a
  database (with the way out: `rusk restore`; for the backup itself the
  same condition is a refusal to restore from it).

### Task ids and dependencies

- Task ids are `u32` (`TaskId` in `model.rs`): the smallest free id is
  reused.
- A task may list other task ids in `after` (`--after`). The dependencies
  are shown after the text as `(19,22)` and are stripped when the
  referenced tasks are deleted: `rusk rm` names the dependents in its
  question and says whose lists it changed (`storage::strip_deps` returns
  them). For lists edited outside rusk they are stripped when the list is
  read (see [Normalization](#normalization)).
- A list is a set: the same ids in another order are no change
  (`storage::deps_change`).
- The ordering is advisory, a hint for agents and tooling. `rusk mark` is
  never blocked.

## Output

- What a command prints goes through `output` (`out!` / `outln!`), never
  `println!`, which panics when a write fails. A failed write is an error
  like any other: a reader that stopped reading is `output::Closed`, on
  which `main` exits quietly with 0 (`rusk list | head`); anything else (a
  full disk) is reported, exit 1.
- A command changes what it changes first and reports it after, so an
  output that fails never leaves a change half done. Where a message has to
  come on the way (`restore`'s copy of the current database, the `serve`
  banner), its failure is ignored. Messages on stderr (`errln!`) cannot fail
  the command.
- Colors are decided once at start-up (`output::Colors::decide`), for
  `colored` and for clap (`ColorChoice::Always`/`Never`: clap paints
  `--help` and argument errors on its own and would otherwise decide per
  stream by rules of its own). `RUSK_NO_COLOR`, a non-empty `NO_COLOR` or
  `no_color = true` turn them off, and nothing turns them back on for the
  run. Otherwise `CLICOLOR_FORCE` (not empty, not `0`) turns them on,
  `CLICOLOR=0` or `TERM=dumb` off, and a terminal on stdout decides. clap
  paints in the theme's colors (`Theme::clap_styles`: `error`, `success`
  for a valid value, `warning` for an invalid one).
- The list is laid out by `HandlerCLI::format_task_list`, a pure function
  of the tasks and the width. Wrapping (`wrap_rows`) yields rows as byte
  ranges of the escaped text, so a search match (a byte range from
  `search::Query::find_all`) is painted wherever its words land: across a
  row break, in both pieces of a cut word, over the one space printed for a
  run of whitespace.
- A row's colors say what the task still asks for. An open task's id is in
  `date_overdue` when it is overdue, else in `priority_marker` when it has
  the priority, else in `task_id`. A done task asks for nothing: marker, id,
  date and dependencies are in `done_marker`, the text in `task_done_text`,
  its keyword is not painted and nothing is bold but a search match.
- `search` folds case per character on both sides (ς and σ, ß and ss),
  matches any run of whitespace with any other, and begins and ends a match
  between grapheme clusters only. Accents are not folded.
- What a keyword is, is one function (`plugins::keywords::find`, on the text
  as it is shown): the first word of the first line, punctuation after it
  aside. The formatter asks `plugins::head` for the range to paint and does
  not know who answers; for a done task it does not ask.
- The compact row (`compact_row`) is the first row of the first line with
  sentence punctuation cut (not quotes: a closing one belongs to an opening
  one), and ends in `…` when the task goes on.
- A report is one line, `<What>: <ids>` (`cli/report.rs`): the words in the
  color of what happened (`report::What` holds both, for every command), the
  ids joined with `, ` and bold, no full stop. The text of a task stands
  below it where it is the news, painted as in the list
  (`HandlerCLI::text_block`). Nothing but an id or a count is bold.
- `last` says of a task what the commands would have said, from the same
  `report::What`, whose variants stand in the order they are told in. It names
  removed tasks by id and gives a date or dependencies in parentheses after
  the id: it answers a question, and nobody has just typed them.
- `mark` names what its flag became (done, undone, priority set, priority
  removed), a line and the text for every task.
- `rm` asks about every task first and speaks after the last question: what
  was kept, how many are gone (counted, not named), who lost a dependency,
  the ids no task has, those another process deleted meanwhile. A question
  left with Ctrl+C or Ctrl+D deletes nothing, whatever was answered before.
- `edit` has a line for each kind of change: text (with the new one below),
  date, dependencies, nothing. Which hold for a task is found out where the
  edit is applied (`storage::Changes`, inside `TaskManager::update`), against
  the task as the database has it then, not as it was read at the start. The
  editor reports each task through the same function
  (`handlers::report_edits`) as soon as it is stored.
- In a list in id order a new task is put in front of the first task with a
  higher id (`storage::insert_by_id`), so an id reused after a delete is
  listed in its place. A list in an order of its own gets it at the end.
- Task text is stored without whitespace at its edges
  (`storage::clean_text`: CLI, editor and web API alike), and a new text
  that differs from the stored one only there is no change
  (`storage::text_changes`).
- Every interactive part (the editors, the `rm` prompt) needs a terminal
  on stdin and stdout (`HandlerCLI::on_a_terminal`) and says so without
  one.

## Configuration

- `config.rs` parses a hand-rolled `key = value` format (see CONFIG.md): no
  TOML dependency, user-defined variables, never-fatal warnings with line
  numbers.
- The parsed `Config` lives in a process-wide `OnceLock`
  (`config::config()` / `config::theme()`), initialized once in
  `main::run`. Library and unit-test use falls back to defaults.
- Test/debug isolation mirrors the database rules: the default config path
  is only read by release binaries outside test mode, and `RUSK_CONFIG`
  overrides everywhere (empty = disabled).
- Test mode itself (`is_test_mode`: cargo's test variables, "test" in the
  name of the binary) never applies to the `rusk` command built for release
  (`main` calls `rusk::running_as_the_command()` first): that binary is the
  user's rusk whatever its name and environment. The library linked into a
  test binary is in test mode in any profile, so `cargo test --release`
  does not reach the user's database either. Tests that need test mode in
  the binary itself are `#[cfg(debug_assertions)]`.
- The file is read as bytes (`config::parse_bytes`): a BOM in front of a
  key is dropped, and bytes that are no UTF-8 cost their line only when they
  are in its key or value.
- A value is bare or quoted. In a bare value a comment starts at a `#`
  after whitespace, or at the `#`s that open the value when whitespace or
  nothing follows them (`key = # note` is an empty value). A quoted value
  is literal up to the next `"`, with nothing but a comment after it. A
  quote left open is an error for that line, and the warning does not echo
  the value (it may be a token).
- The bare `default` resets a setting to its built-in value
  (`reset_setting`), whatever an earlier line set. A variable named
  `default` shadows it like any variable.
- Warnings carry their line number and are sorted by it. The ones about
  `git_backend = true` in a build without git and `keywords` in a build
  without them are made after the last line, of the value the file ends with.

### Dates

- Dates are held to four-digit years (`model::YEARS`, 1000–9999) wherever
  they come in: the CLI parser, the editor (which also checks the shape of
  the year: two digits or four), and the web API (`model::parse_iso_date`:
  exactly `YYYY-MM-DD`; an error names the value, apart from JSON that does
  not parse).
- What is stored is read as chrono reads it, in every codec and in SQLite:
  a date outside the years is kept, and `model::normalize` reports it
  (`Repairs::out_of_range`), so a database an older rusk wrote stays open
  to correct it. The editor keeps a task's own date when its token is left
  untouched. A `PUT` refuses a list with one, as it refuses every list a
  load would repair.
- A two-digit year on the command line is 20xx. The list shows `D-mon-yy`
  for 2000–2099 and all four digits otherwise (`1-jan-0205`).
- Relative offsets add all months (m, q, y) in one step, then the days (d,
  w), so the end of a short month is applied once (`+1m1m` is `+2m`). A sum
  past what a date can hold is the same out-of-range error as a year past
  9999.

## Shell completion

- The seven scripts in `completions/` (embedded by `completions.rs`) read
  the tasks through the hidden `rusk list --for-completion-lines`: one line
  per task, `<id>\t<text>`, with `\\`, `\n`, `\r` and `\t` escaped in the
  text (`handlers::completion_line`). No line of a text can pass for a
  task. `printf %b` (bash, zsh, fish), `[regex]::Unescape` (PowerShell),
  a split at `\\` (nu, Elvish) or `re.sub` (Xonsh) gives the text back. A text with a NUL, which no
  argument can carry, is listed empty and offered nowhere.
- They ask whatever the name `rusk` stands for, a function or an alias too:
  it may pick another database, and Enter stores the text that the Tab has
  put on the line. Aliases are put in when a shell reads a line, hence the
  `eval` of bash and zsh. A module of nu or Elvish does not see the user's
  functions, and Xonsh would have to run one in a thread of its own: nu and
  Xonsh offer no text then, Elvish is told by `$rusk:program~`.
- Behind sudo, ssh and env the rest of the line is completed as a line of its
  own. bash and fish tell of it in the stack of their functions only
  (`_comp_command_offset`, `__fish_complete_subcommand`), zsh in `LBUFFER`.
- zsh gives its script the words from `rusk` on. The variables in front of
  it, and an alias that zsh has put in, are only in `LBUFFER`:
  `_rusk_ask_list` reads the last command there as the shell would (that of a
  `$(…` still open), with what the line has set for the shell before it, and
  asks nothing when it cannot tell which rusk runs, or with which value.
- A Tab writes nothing: for `--for-completion*` a config that is missing is
  not made (`config::load`), and the defaults stand for it.
- After `rusk list` the scripts offer the flags they know and what the hidden
  `rusk list --for-completion-flags` prints: the flags of keywords and of
  programs, one per line, and `--only` with them. It is answered without the
  database, and called only when a flag of `list` is completed. An older rusk
  answers with an error, which leaves the flags the script knows. The scripts
  silence stderr: rusk warns there about a mistake in the config.
- PowerShell reads a program's output in the console's encoding, on Windows a
  code page: the script sets UTF-8 for the call and puts the encoding and
  `$LASTEXITCODE` back.
- `rusk edit <id><TAB>` puts the text on the line so that running it stores
  the very same text. bash, zsh and PowerShell single-quote it (PowerShell
  doubling its typographic quotes too), nu uses single quotes or a raw
  string `r#'…'#`, whenever the text holds a special character, a control
  character or whitespace other than single spaces between words. A text
  that starts with `-` goes after `--`.
- fish escapes every candidate itself and inserts one token per Tab, so
  there the id completes first and the next Tab gives the text (`--` first
  when needed, and one more Tab for the space fish does not add after a
  `-`). A text with a tab or a leading `~`, which fish cannot insert as it
  is, is not offered.
- Elvish and Xonsh insert the text raw, next to the id, already quoted.
  Elvish: `repr` gives a string it reads back as the same text. Xonsh
  expands `$NAME` and `~` in a string unless it is raw: a text with a `$`, a
  `~` or a `\` goes as `r'…'`, or as `@('…')` when a raw string cannot hold
  it.
- Elvish loads its module by `use rusk` in rc.elv; xonsh reads `rc.d` by
  itself, for scripts as well, so the script registers its completer in an
  interactive session only.
- No script binds keys.
- The hidden `--for-completion` keeps the listing of rusk 0.7.3 (further
  lines of a text unmarked) byte for byte: scripts installed by an older
  rusk stay behind when the binary is upgraded, and would misread the
  escaped form.

## Tests, CI and packaging

- Unit tests are in the modules, the tests of the binary and the library in
  `tests/` (see [tests/README.md](tests/README.md)), those of the completion
  scripts in `tests/completions/` (see
  [tests/completions/README.md](tests/completions/README.md)).
- `.github/workflows/rust.yml` runs for every push and pull request to `main`:
  the tests with `backend-sqlite` on Linux, macOS and Windows, those of the
  vendored tiny_http, and the tests of a build with the default features and of
  one without any. It checks that rusk builds with single features and for
  Android.
- `.github/workflows/release.yml` builds the files of a release, with
  `backend-sqlite`: Linux (static, musl), macOS and Windows, each for x86_64 and
  ARM64. Every file is unpacked and tried out. Started by hand with the tag of a
  draft, it attaches them and `SHA256SUMS` to that release; it also does so for
  a release published without files. The tag has to be the version in
  `Cargo.toml`.
- `man/rusk.1` is the manual page. A test in `args.rs` holds it to the command
  line: every command, long option and environment variable is in it.
- `flake.nix` has the Nix package, with the manual page and the completions of
  bash, zsh and fish, and a development shell.
- `vendor/` holds tiny_http with rusk's changes (see
  [vendor/README.md](vendor/README.md)).
