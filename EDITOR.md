<h1 align="center">Rusk Interactive Editor</h1>
<p align="center">TUI multi-line editor for task text</p>

<br />

- [Overview](#overview)
- [Launching](#launching)
- [Visual layout](#visual-layout)
- [Key bindings](#key-bindings)
  - [Save, cancel, help](#save-cancel-help)
  - [Navigation](#navigation)
  - [Selection](#selection)
  - [Search](#search)
  - [Editing](#editing)
  - [Clipboard and undo](#clipboard-and-undo)
  - [Mouse](#mouse)
- [Dirty-state confirmation](#dirty-state-confirmation)
- [Leaving the editor](#leaving-the-editor)
- [Draft autosave and recovery](#draft-autosave-and-recovery)
- [Task date header](#task-date-header)
  - [The `_` marker](#the-_-marker)
  - [Dates on the command line](#dates-on-the-command-line)
- [Output after editing](#output-after-editing)

## Overview

`rusk edit <id>` opens the interactive multi-line editor with the task's
current text preloaded. The editor renders inside an alternate screen and
offers selection, clipboard, undo/redo, search, word navigation, and
crash-safe autosave.

## Launching

```bash
# Add a new task: full-screen editor, empty buffer (or restore a `new-task` draft).
rusk add

# Add with a due date on the first line pre-filled (same token rules as in `rusk add -d …`).
rusk add -d 2w

# Add with a dependency. The editor holds the text and the date only.
rusk add -a 3

# Edit task text and due date (first line) interactively.
rusk edit 1

# Edit several tasks in one session (the editor opens once per id).
rusk edit 1,2,3
```

## Visual layout

```
31-12-2025 first line of the task text 
second line of the task text
third line …

                    ^S save · ^F find · ^G help · Esc cancel    ●
```

**Text rows**

- The text is soft-wrapped to the terminal width. The wrap is word-aware:
  rows break at spaces so words stay whole. Only a word longer than the text
  column is split mid-word.
- Width is counted in terminal cells, not characters. CJK and most emoji
  take two cells, combining marks none. A row is only ever cut between
  grapheme clusters, so a flag, a family emoji or a letter with its accent
  stays whole.
- The cursor, vertical movement and mouse clicks use the same measure: a
  click lands in front of the character drawn under it.
- Arrow keys and Backspace/Delete step by character, not by grapheme
  cluster. Inside a multi-character emoji the cursor column does not move
  until the whole cluster is crossed.

**Date header**

- If the first line starts with a valid due-date token, it is shown in
  color: **green** for today or later, **red** if before today.
- The token is part of the text of that line. The other rows start in the
  same column as the date, not under the words after it.

**What goes into the buffer**

- Tabs become four spaces on the way in (task text, pasted text), so what
  the editor draws is what it saves. A terminal would place a tab on its own
  tab stop, out of step with every other measurement.
- Other control characters (ESC, NUL, BEL, C1) are dropped on the way in. A
  pasted or stored `ESC[31m` would otherwise recolor the screen.
- Opening a task whose text holds a tab or a control character is not an
  edit by itself: saving it untouched leaves the stored text as it was.

**Footer and status**

- The footer is a hotkey hint that adapts to the terminal width: shorter
  wordings on narrow terminals, never overlapped by the status glyph. A
  one-row terminal shows the text only.
- `Ctrl+F` puts the [find line](#search) in the place of the footer.
- On a wide and tall terminal the footer stays on a fixed row a few rows
  above the bottom. On a narrow or short one it follows the text, a couple of
  rows under its last line, and goes no lower than the last row.
- Arrows `↑` / `↓` at the bottom-left appear when the buffer scrolls.
- The status glyph at the bottom-right is `●` (unsaved changes) or `○`
  (saved).

## Key bindings

### Save, cancel, help

| Key | Action |
|-----|--------|
| `Ctrl+S` | Save and exit. The draft goes once the database holds the text. |
| `Esc` | Cancel / skip task. Prompts when the buffer is dirty. |
| `Ctrl+G` or `F1` | Show the in-editor help overlay. In a window it does not fit, `↑`/`↓`, `PageUp`/`PageDown`, `Home`/`End` and the mouse wheel scroll it. |
| `Ctrl+C` | Copy the selection if there is one (the selection stays). Otherwise abort, keeping the buffer as a draft. |

While the [find line](#search) is open, `Esc` and `Ctrl+C` close it and
nothing else; `Ctrl+S` closes it and saves.

### Navigation

| Key | Action |
|-----|--------|
| `←` / `→` | Move by character. |
| `Ctrl+←` / `Ctrl+→` | Jump by word: back to the start of the word before the cursor, forward to the start of the next one. |
| `↑` / `↓` | Move between visual (soft-wrapped) rows. |
| `Ctrl+↑` / `Ctrl+↓` | Move by 5 visual rows. |
| `Home` / `End` | Smart Home (first non-space, then column 0) / end of line. |
| `Ctrl+Home` / `Ctrl+End` | Buffer start / end. |
| `PageUp` / `PageDown` | Scroll one page; the cursor moves with the view. |
| `Ctrl+PageUp` / `Ctrl+PageDown` | Buffer start / end. |

### Selection

| Key | Action |
|-----|--------|
| `Shift+←` / `Shift+→` | Extend the selection by character. |
| `Shift+Ctrl+←` / `Shift+Ctrl+→` | Extend the selection by word. |
| `Shift+↑` / `Shift+↓` | Extend the selection vertically. |
| `Shift+Home` / `Shift+End` | Extend to line start / end. |
| `Shift+Ctrl+Home` / `Shift+Ctrl+End` | Extend to buffer start / end. |
| `Shift` + any other key of [Navigation](#navigation) | Extend by what that key moves, where the terminal passes it on. |
| `Ctrl+A` | Select the whole buffer. |

The selection is drawn in reverse video, or on the background color the
`editor_selection` theme key sets ([CONFIG.md](CONFIG.md#theme)); with
colors off (`NO_COLOR`) in reverse video as well. An empty line inside it
shows one selected cell.

### Search

`Ctrl+F` opens the find line in the place of the footer:

```
Find: milk   2/5   Enter next · Esc close                          ●
```

What you type is looked for at once, from the cursor on (from the start of
the selection, if there is one), and past the end of the text from its
beginning. Every match on the screen is painted in the `search_match` color.
The current one is the selection.

| Key | Action |
|-----|--------|
| `Ctrl+F` | Open the find line. While it is open: the next match. |
| `Enter` or `↓` | Next match. |
| `↑` | Previous match. |
| `F3` | Next match, with the find line closed too. |
| `Shift+Enter`, `Shift+F3` | Previous match, where the terminal tells them apart (see below). |
| `Backspace` | Delete the last character of the query. |
| `Ctrl+W`, `Ctrl+Backspace` | Delete its last word. |
| `Ctrl+U` | Delete all of it. |
| `Ctrl+V`, middle click, the terminal's own paste | Paste into the query, line breaks as spaces. |
| `Esc` or `Ctrl+C` | Close the find line. |
| `Ctrl+S` | Close it and save. |

Other shortcuts do nothing while the find line is open, `F1` and `Ctrl+G`
included. The query is edited at its end only.

- **Matching** is that of `rusk search`: the words are one phrase, case is
  ignored, and any run of spaces matches any other. A line break counts as a
  space, so a phrase is found across it.
- **After `Esc`** the current match stays selected with the cursor at its
  end: typing replaces it, `Ctrl+C` copies it. When nothing matches, or the
  query is empty, the cursor, the selection and the view are where they were
  before `Ctrl+F`.
- **Opened again**, the find line starts with the last query, or with the
  selection if it lies within one line. It is shown selected: the first
  character typed replaces it, `Backspace` corrects it.
- **`F3` with the find line closed** goes on from the selection or the cursor
  and selects the match it comes to. It opens the find line when there is no
  last query yet, or when it matches nothing.
- **A paste on Windows** by the terminal itself arrives as typed keys, a line
  break in it as `Enter`, the next match: the words around it run together.
  Paste a phrase of one line there.
- **The mouse**: a click in the text closes the find line and puts the cursor
  there. A click on the line does nothing. The wheel scrolls the text under
  the open line.
- A search changes no text and is no step to undo. A query is at most 1000
  characters long.
- In a narrow window the key hints go first, then the counter, then the word
  `Find:`. A query longer than the line shows its end. In a one-row window
  the find line stands in for the text while it is open.

**`Shift+Enter`, `Shift+F3` and terminals.** They go back only where the
terminal reports the `Shift`, as kitty does for `Shift+F3`. Elsewhere
`Shift+Enter` arrives as `Enter` and goes forward, and `Shift+F3` does
nothing: what xterm and most others send for it reads as a cursor report.
`↑` in the find line goes back in every terminal.

### Editing

| Key | Action |
|-----|--------|
| `Enter` | Insert a newline (splits the line at the cursor; replaces the selection). |
| `Tab` | Insert four spaces (replaces the selection). |
| `Ctrl+R` | Restore the original task text (prefill). |
| `Backspace` | Delete the character to the left, or the selection. |
| `Delete` | Delete the character to the right, or the selection. |
| `Ctrl+W`, `Ctrl+Backspace` | Delete the word to the left, with the spaces between it and the cursor. |
| `Ctrl+Delete` | Delete the word to the right. |
| `Ctrl+K` | Kill from the cursor to the end of the line, or join with the next line at the end. With a selection, delete the selection. |
| `Ctrl+Shift+K` | Delete the whole current line. With a selection, every line it touches (not the line it ends at the start of). See the note on terminals below. |
| `Ctrl+U` | Kill from the beginning of the line to the cursor. With a selection, delete the selection. |

**`Ctrl+Shift+K` and terminals.** The key works where the terminal reports
the `Shift`: kitty does (as `CSI 107;6u`), and so do terminals in xterm's
`CSI u` key format. Elsewhere the key arrives as `Ctrl+K`. In xterm's default
`modifyOtherKeys` format it does nothing.

**Unbound shortcuts.** A `Ctrl` or `Alt` shortcut that is not in these tables
types nothing into the text. On Windows `Ctrl+Alt` is also how `AltGr`
arrives, so there it types what the layout puts on that key. Typing always
ends a selection, even an empty one, so a capital right after `Ctrl+A` on an
empty buffer is kept.

**Non-Latin layouts.** The shortcuts are named by the keys of the Latin
layout. On another layout many terminals send the `Ctrl` code of the Latin
key anyway, and the shortcut works. A terminal that reports the `Ctrl` with
the letter of the layout instead gets one of them: `Ctrl+ы` is `Ctrl+S`, the
save, because `ы` is on the S key in every layout that has it (Russian,
Belarusian, Mongolian). Other letters sit on different keys in different
layouts (`с` is on C in the Russian layout and on S in the Serbian one), so
under `Ctrl` they do nothing. There the Latin layout is the way to the other
shortcuts. Two function keys work in every layout: `F1` is the help, and `F3`
opens the find line for the first search and goes to the next match after
that. To look for something else then, switch to the Latin layout for
`Ctrl+F`.

### Clipboard and undo

| Key | Action |
|-----|--------|
| `Ctrl+C` | Copy the selection to the system clipboard. |
| `Ctrl+X` | Cut the selection to the system clipboard. |
| `Ctrl+V` | Paste from the system clipboard. |
| `Ctrl+Z` | Undo. Consecutive single-character inserts collapse into one step, and so do consecutive `Backspace`s. A key that changed nothing, such as `Backspace` at the start, is no step. |
| `Ctrl+Y` | Redo. |

Where a copy goes:

- To the system clipboard through
  [`arboard`](https://crates.io/crates/arboard) (X11, Wayland, Windows,
  macOS), in a build with the `clipboard` feature, which is on by default.
- Additionally as an OSC 52 escape, so the terminal stores the text itself
  where it supports that (in tmux, with `set-clipboard on`). This keeps the
  copy alive after rusk exits and works over SSH.
- A copy longer than about 75 000 bytes goes to the system clipboard only:
  terminals drop an OSC 52 sequence much longer than that.
- A process-local fallback covers environments where neither is available
  (headless terminals, for one).

Without the system clipboard (a build without the feature, Android, a
headless machine) `Ctrl+V` pastes what was copied in the editor. The
terminal's own paste (`Ctrl+Shift+V` in most) brings in the system clipboard
there too.

### Mouse

| Gesture | Action |
|---------|--------|
| Left click | Move the cursor; start a selection. |
| Left drag | Extend the selection. |
| Double-click | Select the word under the cursor. |
| Triple-click | Select the whole line. |
| `Shift` + click | Extend the existing selection to the click point, where the terminal passes it on (see below). |
| Middle click | Paste from the system clipboard at the click point, or into the open find line. |
| Scroll wheel | Scroll the view by 3 visual rows. The cursor and the selection stay where they are (the cursor is hidden while out of sight); the next key brings the view back to it. |

Most terminals (xterm, VTE, kitty, alacritty, foot, iTerm2) keep `Shift` +
click for their own selection while an application reads the mouse, so rusk
never sees it. `Shift+←`/`→` and the other selection keys work everywhere.

## Dirty-state confirmation

Pressing `Esc` while the buffer differs from the original text (dirty state,
signalled by `●`) shows an overlay `Discard changes? [y/N]`.

- `y` or `Y` discards the changes, clears the autosave draft and cancels the
  edit. `Ctrl+Y` (redo) or `Alt+Y` is no answer: it returns to the editor
  like any other key.
- `Ctrl+C` in the overlay aborts the session and keeps the buffer as a
  draft.
- A resize while the question is up draws the editor again for the new size
  and asks again.

## Leaving the editor

However the session ends, the terminal is given back: raw mode off, the
alternate screen left, mouse reporting and bracketed paste turned off, the
cursor shown. That holds:

- for `Ctrl+S` and `Esc`;
- for an error inside the editor (the typed text is kept as a draft);
- for a panic (the message is printed onto the restored screen, not onto the
  one being torn down);
- on unix for `SIGTERM`, `SIGHUP` (the window was closed, the connection
  dropped) and `SIGQUIT`. Those also write the buffer out as a draft and exit
  `128 + signal` (143 for `SIGTERM`). A terminal that goes without a signal
  (`trap '' HUP` in the shell) counts as a `SIGHUP`;
- with the help screen or the `Discard changes?` overlay up. They hand
  control back to the editor's own loop rather than waiting for a key that
  is never coming.

`rusk edit <id>` with no new text needs a terminal, exactly as `rusk add`
with no text does. Into a pipe or a redirect it says so instead of painting
an editor nobody can see. So does a terminal that prints escape sequences
instead of obeying them, `TERM=dumb` (Emacs' `M-x shell`, some CI): pass the
text on the command line there. The one-line `rusk rm` question is asked
there as usual.

After `Ctrl+C` the typed text is kept as a draft, and one blank line
separates what rusk says about it from the editor's screen. The exit code is
130. After `Esc` it is 0.

## Draft autosave and recovery

A draft is what the editor had in its buffer when it stopped without storing
anything: `Ctrl+C`, a `SIGTERM`, a save the database refused, a crash. It
exists so that the next edit of that task can offer the text back.

**Where.** One file per task, next to the database and with its name:
`editor-tasks.json-task-3.draft`, `editor-tasks.json-new-task.draft`.
[STORAGE.md](STORAGE.md#database-location) says where the database is. For an
http(s) or ssh database there is no local directory to use, so the drafts go to
`$XDG_RUNTIME_DIR/rusk`, or `<temp>/rusk-<uid>` when there is no runtime
directory, with a hash of the address for the name. That directory is created
`0700`, never a `/tmp/rusk` shared with everyone on the machine.

**When.** Every ~3 seconds while the buffer differs from the stored task, and
once more whenever the editor stops with something unsaved in it.

- Each autosave replaces the previous draft atomically: an interrupted write
  never destroys it.
- The file is readable by its owner only (`0600`).
- If a draft cannot be written, rusk says so once the terminal is back. After
  `Ctrl+C` or a signal it prints the text itself.
- Only a regular file is a draft: a link, a FIFO or a directory in its place is
  left alone. A text of more than 64 MiB is not kept as one.
- Clearing the buffer is an edit like any other: an empty draft is kept, not
  skipped.
- An editor writes and removes only its own draft. Two may be open on the same
  task, or two `rusk add`: the one that finds the file taken uses
  `editor-tasks.json-task-3.old-1.draft`, and the next edit offers both.

**Payload.** JSON with the task key, the identity of the text the draft was
typed against, a timestamp, and the text:

```json
{ "key": "task-3", "base": "8f1c…", "text": "...", "timestamp": "2026-04-21T10:20:30+00:00" }
```

**Removed when the text is somewhere safer**: once the database holds it, on
a confirmed discard (`Esc` → `y`), and as soon as the buffer is brought back
to the task's own text, since nothing unsaved is left to keep. `Ctrl+S` on an
empty buffer changes no task and adds none, and removes the draft as well. So
does `Ctrl+S` on a new task that has a date and no text, which is an error. A
`rusk rm` takes the draft of the deleted task with it.

**`Ctrl+S` stores the task right away.** In `rusk edit 1,2,3` each task is
stored as soon as its editor is closed, so a later `Esc` or `Ctrl+C` does not
take the earlier edits with it.

- If the save is refused or fails (another process changed the task while the
  editor was open, the database cannot be reached), nothing is overwritten and
  **the draft is still there**. Run the command again, answer `y`, and merge
  your text with the task as it is now.
- If another process deleted the task, there is none to run the command for:
  the error carries your text.
- Where not even the draft could be written (a read-only directory refuses
  the database and the draft alike), the error says so and carries your text
  instead, so it is on the screen rather than lost.
- `Edited: 3` is printed only once the task is stored.

**Recovery.** When the editor is about to open a task that has a draft, it
says how old the draft is and what is in it:

```
Restore unsaved draft for task 3 (12 minutes ago, “buy oat milk and bread”)? [y/N]:
```

- `y` loads the draft into the buffer. The task's stored text stays the
  baseline, so `●` shows at once, `Esc` asks before discarding, and `Ctrl+R`
  goes back to what the task actually holds.
- `Ctrl+C` and `Ctrl+D` keep the draft and end the command: no editor opens.
- Any other answer deletes the draft and opens the stored text. If there are
  more drafts of the task, they are offered first, one after another.
- A draft is pinned to the text and the due date it was typed against. One
  left over from a task that has since been deleted is never offered for the
  **new** task that reused its id, nor one typed before the task was changed
  (by `rusk edit 3 -d tomorrow`, say). Such a draft is kept as
  `editor-tasks.json-task-3.old-1.draft`, and rusk says so.
- `rusk add -d <date>` keeps its date when a draft is restored. The draft
  holds text, not a due date, so the date is put back in front unless the
  draft already begins with one. A draft that begins with `_` (no date) gets
  the date in its place, and the words after it stay text.
- A draft that cannot be read is not thrown away. It is kept as
  `editor-tasks.json-task-3.draft.corrupt` and rusk says where it went,
  because the text inside it may still be readable by a human.
- rusk 0.7.3 and older kept one draft for all tasks, `editor.draft` in the
  directory of the database. It is not offered. If such a file is left there,
  take your text out of it and delete it.

## Task date header

The due date, if any, is **only** the first whitespace-delimited token at the
**very start of the first line**. It takes the same forms as `-d` on the
command line:

| Form | Examples | Notes |
|---|---|---|
| Absolute | `31-12-2025`, `11-jan-25`, `1-sept-2026` | `DD-MM-YYYY`, slashes or dots too. A two-digit year is 20xx. The month may be a name. Years run from 1000 to 9999 |
| Words | `today`, `tomorrow` | |
| Relative | `2d`, `2w`, `10d5w`, `1m3q` | an offset from today. The months are added first, in one step, then the days |
| From the task's date | `+2w`, `+10d5w` | an offset from **this task's current due date**. If the task had no due date yet, `+` uses today, same as `rusk add -d` |
| Clear | `_` | as the only date token: removes the deadline |

- A **recognized** token is **highlighted in color** on that line: green for
  today or later, red if before today. Text that does not parse as a date is
  not colored.
- The text after the token is the body. A date alone on the first line is
  fine: the text starts on the next one.
- When only the date is left of a task you edit, the task keeps its text and
  takes the date. A new task needs a text.
- Empty lines before and after the text are not stored.
- A task due in a year outside 1000–9999 (a file an older rusk wrote; see
  [STORAGE.md](STORAGE.md#what-every-format-is-held-to)) opens with that
  date as its first token, and keeps it when you leave the token as it is.

Full syntax, including the relative forms, is in the in-editor help
(`Ctrl+G` / `F1`).

### The `_` marker

A `_` word right after the date, or right after the `_` that is no date, is
dropped too, and the word after it stays text: `01-01-2027 _ 2d fix` is due
on 1 January with the text `2d fix`.

So a text that starts with a word that reads as a date (`tomorrow call mom`,
`2d fix`) opens as `_ tomorrow call mom` for a task without a due date, and
as `01-01-2027 _ tomorrow call mom` for one with a date. The word stays text
when you:

- save it untouched;
- type a date in front;
- delete the date, or replace it with `_`.

Delete the `_ ` together with its space and the word becomes the due date,
which the coloring shows before you save. A text that starts with a `_` word
gets the mark too: `_ _ _ note`.

### Dates on the command line

`rusk edit <id> -d <date>` (with a value) sets the date without opening the
TUI. The same relative rules apply as for the first-line token, including a
leading `+`.

- **Bare** `-d` / `--date` (no value) is not supported: use the TUI to edit
  the first line.
- The interactive buffer is still the authoritative place for a due date:
  whatever appears as the first token on the first line, or nothing.
- For **`rusk add` with no text**, a leading `+` on a relative form still
  uses **today**, since there is no existing task due date yet. Same as
  `rusk add -d`.

## Output after editing

Once an editor is closed, rusk says what became of its task: the new text
below `Edited`, a line for a date that was set, moved or removed, or that
nothing changed. The task list is not printed; `rusk` shows it.

```
Edited: 3
    buy oat milk
Edited date: 3
```

With several ids (`rusk edit 9,3,4,5`) every task gets its line once its
editor is closed. Ids that no task has are named before the first editor
opens. `Esc` skips a task, the last one too, and the next one opens. `Ctrl+C`,
or a save that fails, ends the command: the task it happened in and those
after it get no line and stay as they are. What was saved before stays saved.

```
Not found: 9
Edited: 3
    buy oat milk
Unchanged: 4
Skipped: 5
```

`Esc` in the editor of the only task prints nothing.
