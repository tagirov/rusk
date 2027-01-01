# Nu Shell completion script for rusk
#
# Installation:
#   1. Automatic (recommended):
#      rusk completions install nu
#
#   2. Manual:
#      Generate script using rusk command:
#      On Windows:
#        New-Item -ItemType Directory -Force -Path "$env:APPDATA\nushell\completions"
#        rusk completions show nu | Out-File -FilePath "$env:APPDATA\nushell\completions\rusk.nu" -Encoding utf8
#      On Linux/macOS:
#        mkdir -p ~/.config/nushell/completions
#        rusk completions show nu > ~/.config/nushell/completions/rusk.nu
#
#      Then add to your config.nu:
#
#      # Load rusk completions module
#      use ($nu.config-path | path dirname | path join "completions" "rusk.nu") *
#
#      # The completer there was goes on with the other commands. With none, `null`
#      # leaves them to nu, which completes file names
#      let completer_before_rusk = $env.config.completions.external?.completer?
#      $env.config.completions.external = {
#        enable: true
#        completer: {|spans|
#          if ($spans.0 == "rusk") {
#            try {
#              rusk-completions-main $spans
#            } catch {
#              []
#            }
#          } else if $completer_before_rusk != null {
#            do $completer_before_rusk $spans
#          } else {
#            null
#          }
#        }
#      }

# ============================================================================
# Constants
# ============================================================================

# Command definitions with aliases and descriptions
def get-commands [] {
  [
    {value: "add", aliases: ["a"], description: "Add a new task"}
    {value: "edit", aliases: ["e"], description: "Edit tasks by id(s)"}
    {value: "mark", aliases: ["m"], description: "Mark tasks as done/undone"}
    {value: "rm", aliases: [], description: "Delete tasks by id, the completed ones (rm done) or every task (rm all)"}
    {value: "list", aliases: ["l"], description: "List all tasks"}
    {value: "last", aliases: [], description: "Show the last change of the database"}
    {value: "search", aliases: ["s"], description: "Search tasks by text"}
    {value: "restore", aliases: ["r"], description: "Restore from backup"}
    {value: "gen", aliases: ["g"], description: "Generate a read-only HTML page"}
    {value: "serve", aliases: [], description: "Serve the web UI"}
    {value: "sync", aliases: [], description: "Synchronize with a remote"}
    {value: "completions", aliases: ["c"], description: "Install shell completions"}
    {value: "help", aliases: [], description: "Print help for a command"}
  ]
}

# Common flags
def get-common-flags [] {
  [
    {value: "--help", description: "Show help"}
    {value: "-h", description: "Show help"}
  ]
}

# Version flags
def get-version-flags [] {
  [
    {value: "--version", description: "Show version"}
    {value: "-V", description: "Show version"}
  ]
}

# --json in place of the command, and for list
def get-json-flags [] {
  [
    {value: "--json", description: "Print the tasks as JSON lines"}
  ]
}

# Date flags
def get-date-flags [] {
  [
    {value: "--date", description: "Set task date"}
    {value: "-d", description: "Set task date"}
  ]
}

# Dependency flags
def get-after-flags [] {
  [
    {value: "--after", description: "Depend on tasks (comma-separated ids)"}
    {value: "-a", description: "Depend on tasks (comma-separated ids)"}
  ]
}

# True when the token is a flag that takes a value (-d/--date, -a/--after)
def is-value-flag [token: string] {
  $token == "-d" or $token == "--date" or $token == "-a" or $token == "--after"
}

# rm subcommand: no confirmation
def get-yes-flags [] {
  [
    {value: "--yes", description: "Delete without asking"}
    {value: "-y", description: "Delete without asking"}
  ]
}

# rm subcommand: the age of the tasks to delete (value is free-form)
def get-older-flags [] {
  [
    {value: "--older", description: "Only the tasks completed (with `all`: due) this long ago or earlier (7d, 2w, 1m), or on this date or earlier"}
    {value: "--newer", description: "Only the tasks completed (with `all`: due) this long ago or later, or on this date or later; with --older, a range"}
  ]
}

# list subcommand: its own flags, and the ones rusk names, of keywords and of
# programs (an older rusk answers with an error, and names none)
def get-list-flags [spans: list<string>] {
  [
    {value: "--compact", description: "Compact view: one row per task, … when it goes on"}
    {value: "-c", description: "Compact view: one row per task, … when it goes on"}
    {value: "--no-compact", description: "Full view for this run, even with compact = true"}
  ]
  | append (get-json-flags)
  | append (ask-rusk-list "--for-completion-flags" $spans | lines | each {|flag|
    {
      value: $flag
      description: (if $flag in ["--only" "-o"] { "Only the tasks these flags pick" } else { "Put the tasks it picks first" })
    }
  })
}

# search subcommand: IDs-only output
def get-search-flags [] {
  [
    {value: "--id", description: "Print only the IDs of matching tasks, one per line"}
  ]
}

# gen subcommand: output path (value is a free-form file path)
def get-gen-flags [] {
  [
    {value: "--output", description: "Output file path; pass `-` for stdout"}
    {value: "-o", description: "Output file path; pass `-` for stdout"}
  ]
}

# serve subcommand: bind address and port (values are free-form)
def get-serve-flags [] {
  [
    {value: "--host", description: "Bind address"}
    {value: "--port", description: "Port"}
  ]
}

# sync subcommands
def get-sync-subcommands [] {
  [
    {value: "push", description: "Upload local tasks to the remote"}
    {value: "pull", description: "Replace the local database with the remote tasks"}
  ]
}

# --force flag for sync push/pull
def get-force-flags [] {
  [
    {value: "--force", description: "Overwrite changes on the other side"}
  ]
}

# Shell options for completions command
def get-shells [] {
  [
    {value: "bash", description: "Bash shell"}
    {value: "zsh", description: "Zsh shell"}
    {value: "fish", description: "Fish shell"}
    {value: "nu", description: "Nu shell"}
    {value: "powershell", description: "PowerShell"}
    {value: "elvish", description: "Elvish shell"}
    {value: "xonsh", description: "Xonsh shell"}
  ]
}

# Completions subcommands
def get-completions-subcommands [] {
  [
    {value: "install", description: "Install completions for a shell"}
    {value: "show", description: "Show completion script"}
  ]
}

# ============================================================================
# Utility Functions
# ============================================================================

# Extract RUSK_DB from spans if present, or from environment. (nu 0.112 gives a
# completer the words from `rusk` on, without the variables in front of it.)
def get-rusk-db-from-env [spans: list<string>] {
  # First check spans for RUSK_DB=
  for $span in $spans {
    if ($span | str starts-with "RUSK_DB=") {
      return ($span | str replace "RUSK_DB=" "")
    }
  }
  # If not found in spans, check environment variable
  try {
    if ("RUSK_DB" in $env) {
      return $env.RUSK_DB
    }
  }
  null
}

# What `rusk list <flag>` prints, with the RUSK_DB of the line; "" when there is
# no rusk, or it fails: an older one does not know the flag
def ask-rusk-list [flag: string, spans: list<string>] {
  try {
    let rusk_db = (get-rusk-db-from-env $spans)
    let output = if ($rusk_db != null) {
      with-env {RUSK_DB: $rusk_db} { ^rusk list $flag | complete }
    } else {
      ^rusk list $flag | complete
    }
    if $output.exit_code == 0 { $output.stdout } else { "" }
  } catch {
    ""
  }
}

# The text of a task from `rusk list --for-completion-lines`. Each task is one line,
# `<id><TAB><text>`, with backslash, line feed, carriage return and tab
# escaped in the text as \\, \n, \r and \t. None when rusk is a command of the
# user's own: it may pick another database, and a module cannot ask it
def get-task-text [task_id: int, spans: list<string>] {
  try {
    if (which rusk | get 0?.type?) == "custom" { return null }
    let prefix = ($task_id | into string) + (char tab)
    let listing = (ask-rusk-list "--for-completion-lines" $spans)
    let line = ($listing | split row (char newline) | where {|l| $l | str starts-with $prefix } | get 0?)
    if ($line == null) { return null }
    let text = (decode-listed-text ($line | split row -n 2 (char tab) | get 1))
    if $text != "" { $text } else { null }
  } catch {
    null
  }
}

# The escapes of a `--for-completion-lines` text undone. Every backslash of the text
# is doubled there, so splitting at \\ leaves pieces whose only escapes are
# \n, \r and \t
def decode-listed-text [text: string] {
  $text
  | split row '\\'
  | each {|piece|
    $piece
    | str replace --all '\n' (char newline)
    | str replace --all '\r' (char cr)
    | str replace --all '\t' (char tab)
  }
  | str join '\'
}

# Whether a word is one id. `into int` would take `1,2` for 12
def is-number [str: string] {
  $str =~ '^[0-9]+$'
}

# True if the text would not come back as it is when put on the command line
# bare: a special character — | ; & > < ( ) [ ] { } $ " ' ` \ * ? ~ # @ ! % ^ = + - / : ,
# — a control character, any whitespace but single spaces between words, or a
# word of three or more dots, which is ../.. to Nushell
def needs-quotes [text: string] {
  let special_chars = ["|", ";", "&", ">", "<", "(", ")", "[", "]", "{", "}", "$", '"', "'", "`", "\\", "*", "?", "~", "#", "@", "!", "%", "^", "=", "+", "-", "/", ":", ","]
  let chars = ($text | split chars)
  (($chars | any {|char| $char in $special_chars})
    or ($text =~ '[[:cntrl:]]|  |^ | $|(^| )\.{3,}( |$)'))
}

# Wrap text in quotes if it contains special characters. Single quotes take
# every character as it is but ' itself; a text with one goes into a raw
# string r#'...'#, which ends at the first ' followed by its hashes, so it
# gets one # more than the longest run of them after a ' in the text. The '
# that opens it counts as well, for a text that begins with #
#
# After a space the line editor takes `!!`, `!-1`, `!3` or `!$` for an old
# command when the line is entered, in quotes as well. That command would bring
# quotes of its own and end the string, and the rest of the text would run. So a
# text with one has its ! written as \u{21}, which double quotes read
def quote-if-needed [text: string] {
  if not (needs-quotes $text) {
    return $text
  }
  if ($text =~ '\s!\S') {
    let escaped = (
      $text
      | str replace --all '\' '\\'
      | str replace --all '"' '\"'
      | str replace --all '!' '\u{21}'
    )
    return $'"($escaped)"'
  }
  if not ($text | str contains "'") {
    return $"'($text)'"
  }
  mut hashes = "#"
  while ($"'($text)" | str contains $"'($hashes)") {
    $hashes = $hashes + "#"
  }
  $"r($hashes)'($text)'($hashes)"
}

# Get entered task IDs from spans (skip "rusk" and command)
# Handles both space-separated and comma-separated IDs
def get-entered-ids [spans: list<string>] {
  # Find rusk command index and skip past "rusk command"
  let filtered_spans = ($spans | where $it != "")
  
  let rusk_idx = try {
    ($filtered_spans | enumerate | where {|it| $it.item == "rusk"} | get 0.index)
  } catch {
    -1
  }
  
  let args = if $rusk_idx >= 0 {
    # Skip past "rusk" and command (2 elements after rusk_idx)
    ($filtered_spans | skip ($rusk_idx + 2))
  } else {
    # Fallback to old behavior
    ($filtered_spans | skip 2)
  }
  
  ($args | reduce --fold [] {|arg, acc|
    if ($arg | str starts-with "-") {
      $acc
    } else if ($arg | str contains ",") {
      let parts = ($arg | split row ",")
      let parsed_ids = ($parts 
        | each {|part| $part | str trim }
        | where {|part| ($part | str length) > 0 }
        | where {|part| 
          try { ($part | into int | ignore); true } catch { false }
        }
        | each {|part| $part | into int }
      )
      ($acc | append $parsed_ids)
    } else {
      let is_id = (try { ($arg | into int | ignore); true } catch { false })
      if $is_id {
        ($acc | append [($arg | into int)])
      } else {
        $acc
      }
    }
  })
}

# ============================================================================
# Completion Helper Functions
# ============================================================================

# Filter completions by current input (narrowing)
# (No list<record> annotation: flattened command+alias rows infer as oneof in some Nu versions.)
def filter-by-prefix [completions, prefix: string] {
  if ($prefix == "") {
    $completions
  } else {
    let matching = ($completions | where {|item| ($item.value | str starts-with $prefix) })
    if ($matching | length) > 0 {
      $matching
    } else {
      $completions
    }
  }
}

# Complete flags with filtering
def complete-flags [flags: list<record>, cur: string] {
  filter-by-prefix $flags $cur
}

# Check if word ends with comma
def ends-with-comma [word: string] {
  ($word | str ends-with ",")
}

# Extract ID from word (removing comma if present)
def extract-id [word: string] {
  if (ends-with-comma $word) {
    ($word | str substring 0..(($word | str length) - 1))
  } else {
    $word
  }
}

# ============================================================================
# Command-Specific Completion Functions
# ============================================================================

# Completed arguments after "rusk add|a" (excludes current partial token)
def add-completed-args-after [spans: list<string>] {
  let ctx = (parse-spans $spans)
  let filtered = ($spans | where $it != "")
  let rusk_idx = try {
    ($filtered | enumerate | where {|it| $it.item == "rusk"} | get 0.index)
  } catch {
    -1
  }
  if $rusk_idx < 0 {
    return []
  }
  mut after = ($filtered | skip ($rusk_idx + 2))
  if not $ctx.has_trailing_space and ($after | length) > 0 {
    $after = ($after | take (($after | length) - 1))
  }
  $after
}

# True if add has at least one task-text token before cursor (skips values after -d/--date, -a/--after)
def add-has-prior-task-text [spans: list<string>] {
  let args = (add-completed-args-after $spans)
  mut prev = ""
  for $arg in $args {
    if (is-value-flag $prev) {
      $prev = $arg
      continue
    }
    if (is-value-flag $arg) {
      $prev = $arg
      continue
    }
    if ($arg | str starts-with "-") {
      $prev = $arg
      continue
    }
    if ($arg | str length) > 0 {
      return true
    }
    $prev = $arg
  }
  false
}

# True if edit has at least one task id before cursor (skips -d value)
def edit-has-prior-id [spans: list<string>] {
  (get-entered-ids $spans | length) > 0
}

# Whether `token` gives -d/--date, alone or with its value (`--date=X`, `-dX`).
def is-date-flag-token [token: string] {
  ($token in ["-d" "--date"]) or ($token | str starts-with "--date=") or ($token =~ '^-d.')
}

# Whether `token` gives -a/--after, alone or with its value (`--after=X`, `-aX`).
def is-after-flag-token [token: string] {
  ($token in ["-a" "--after"]) or ($token | str starts-with "--after=") or ($token =~ '^-a.')
}

# Complete add command
def complete-add [spans: list<string>, cur: string, prev: string] {
  # After -d/--date or -a/--after: more flags only (-h/--help), including while the flag token is still current
  if (is-value-flag $prev) and (($cur == "") or ($cur | str starts-with "-")) {
    return (complete-flags (get-common-flags) $cur)
  }

  # Complete flags (-d/--date, -a/--after only after task text)
  if ($cur == "") or ($cur | str starts-with "-") {
    let has_text = (add-has-prior-task-text $spans)
    let args_done = (add-completed-args-after $spans)
    let has_date_on_line = ($args_done | any {|t| is-date-flag-token $t}) or $cur == "-d" or $cur == "--date"
    let has_after_on_line = ($args_done | any {|t| is-after-flag-token $t}) or $cur == "-a" or $cur == "--after"
    let all_flags = if ("--json" in $args_done) {
      (get-common-flags)
    } else if $has_text {
      (if $has_date_on_line { [] } else { (get-date-flags) })
      | append (if $has_after_on_line { [] } else { (get-after-flags) })
      | append (get-common-flags)
    } else if ($args_done | is-empty) {
      # --json takes the tasks from standard input: nothing else goes with it
      [{value: "--json", description: "Add the tasks read from standard input as JSON lines"}]
      | append (get-common-flags)
    } else {
      (get-common-flags)
    }
    return (complete-flags $all_flags $cur)
  }

  []
}

# Complete task ids in place of the command (never offered): --json goes
# with them, and with it on the line help only
def complete-show [before: list<string>, cur: string] {
  if ($cur == "") or ($cur | str starts-with "-") {
    let flags = if ("--json" in $before) {
      (get-common-flags)
    } else {
      (get-json-flags) | append (get-common-flags)
    }
    return (complete-flags $flags $cur)
  }
  []
}

# Complete edit: optional -d <date> / -a <ids> after id(s), else TUI (first line for date)
def complete-edit [spans: list<string>, cur: string, prev: string, has_trailing_space: bool, command: string] {
  if (is-value-flag $prev) and (($cur == "") or ($cur | str starts-with "-")) {
    return (complete-flags (get-common-flags) $cur)
  }

  let entered_ids = (get-entered-ids $spans)
  let args_done = (add-completed-args-after $spans)
  let has_date_on_line = ($args_done | any {|t| is-date-flag-token $t}) or $cur == "-d" or $cur == "--date"
  let has_after_on_line = ($args_done | any {|t| is-after-flag-token $t}) or $cur == "-a" or $cur == "--after"
  let has_id = (edit-has-prior-id $spans)

  let prev_ends_with_comma = (ends-with-comma $prev)
  let prev_id = (extract-id $prev)

  # Space after single ID: -d/--date, -a/--after and help if not on line yet, else -h only
  if ($cur == "") and (is-number $prev_id) and not $prev_ends_with_comma {
    if ($entered_ids | length) == 1 {
      let all_flags = if $has_id {
        (if $has_date_on_line { [] } else { (get-date-flags) })
        | append (if $has_after_on_line { [] } else { (get-after-flags) })
        | append (get-common-flags)
      } else {
        (get-common-flags)
      }
      return (complete-flags $all_flags $cur)
    }
  }
  
  # Case 3: Append task text when ID is immediately followed by <tab> (no space).
  # entered_ids includes the current token; exclude it so `rusk edit 5<TAB>` matches (like bash COMP_CWORD).
  if ($cur != "") and (is-number $cur) and ($prev == "edit" or $prev == "e") and not $has_trailing_space {
    let filtered = ($spans | where $it != "")
    let rusk_idx = try {
      ($filtered | enumerate | where {|it| $it.item == "rusk"} | get 0.index)
    } catch {
      -1
    }
    let rest = if $rusk_idx >= 0 {
      ($filtered | skip ($rusk_idx + 2))
    } else {
      ($filtered | skip 2)
    }
    let n = ($rest | length)
    let before_tokens = if $n > 1 { $rest | take ($n - 1) } else { [] }
    let ids_before_cur = ($before_tokens | where {|x|
      try { ($x | into int | ignore); true } catch { false }
    })
    let last_tok = try { $rest | last } catch { "" }
    if ($last_tok == $cur) and ($ids_before_cur | is-empty) {
      try {
        let current_id = ($cur | into int)
        let task_text = (get-task-text $current_id $spans)
        # The line editor drops control characters other than tab and line
        # feed from what it inserts (a CR, a bell, an escape sequence): such a
        # text would be stored changed, so it is not offered
        if ($task_text != null) and not ($task_text =~ '[\x00-\x08\x0b-\x1f]') {
          let id_str = ($current_id | into string)
          let quoted_text = (quote-if-needed $task_text)
          # A text that starts with `-` would be read as options: after `--` rusk takes it as text
          let dashes = if ($task_text | str starts-with "-") { "-- " } else { "" }
          return [{value: $"($id_str) ($dashes)($quoted_text)", description: "Append task text"}]
        }
      } catch {}
    }
  }
  
  if ($cur == "") or ($cur | str starts-with "-") {
    let all_flags = if $has_id {
      (if $has_date_on_line { [] } else { (get-date-flags) })
      | append (if $has_after_on_line { [] } else { (get-after-flags) })
      | append (get-common-flags)
    } else {
      (get-common-flags)
    }
    return (complete-flags $all_flags $cur)
  }

  []
}

# Complete mark command
def complete-mark [cur: string, command: string] {
  # Complete flags (including empty cur after command)
  if ($cur == "") or ($cur | str starts-with "-") {
    let all_flags = [
      {value: "-p", description: "Toggle the priority flag"},
      {value: "--priority", description: "Toggle the priority flag"}
    ] | append (get-common-flags)
    return (complete-flags $all_flags $cur)
  }

  []
}

# Complete rm: ids, never offered, or a word, `done` or `all`;
# `--older`/`--newer` go with a word, `--yes` with both. The words are
# offered until one of them, or an id, is on the line (the --older/--newer
# value is a free-form age or date: no candidates after it)
def complete-rm [spans: list<string>, cur: string, prev: string] {
  if $prev in ["--older", "--newer"] {
    return []
  }
  let before = (add-completed-args-after $spans)
  let has_word = ("done" in $before) or ("all" in $before)
  let has_id = (($before | where {|w| $w =~ '^[0-9,]+$' } | length) > 0)
  if ($cur == "") or ($cur | str starts-with "-") or ("done" | str starts-with $cur) or ("all" | str starts-with $cur) {
    let candidates = if $has_word {
      (get-older-flags) | append (get-yes-flags) | append (get-common-flags)
    } else if $has_id {
      (get-yes-flags) | append (get-common-flags)
    } else {
      [
        {value: "done", description: "The completed tasks"}
        {value: "all", description: "Every task, open or done"}
      ] | append (get-older-flags) | append (get-yes-flags) | append (get-common-flags)
    }
    return (complete-flags $candidates $cur)
  }
  []
}

# What a finished word of `rusk list` takes away from the flags still to be
# given, in the long spelling: itself, and --json and the views each other
def list-flags-gone-with [word: string] {
  if $word == "--json" {
    ["--json" "--compact" "--no-compact"]
  } else if $word in ["--compact" "--no-compact"] {
    [$word "--json"]
  } else if ($word | str starts-with "--") {
    [$word]
  } else if ($word | str starts-with "-") {
    # Short flags may share one dash: -co
    (if ($word | str contains "c") { ["--compact" "--json"] } else { [] })
    | append (if ($word | str contains "o") { ["--only"] } else { [] })
    | append (if ($word | str contains "h") { ["--help"] } else { [] })
  } else {
    []
  }
}

# Complete list
def complete-list [spans: list<string>, before: list<string>, cur: string] {
  if ($cur != "") and not ($cur | str starts-with "-") {
    return []
  }
  let gone = ($before | each {|word| list-flags-gone-with $word } | flatten)
  (get-list-flags $spans) | append (get-common-flags) | where {|flag|
    let long = match $flag.value {
      "-c" => "--compact"
      "-o" => "--only"
      "-h" => "--help"
      _ => $flag.value
    }
    ($flag.value | str starts-with $cur) and ($long not-in $gone)
  }
}

# Complete last and restore, which take the help flags only
def complete-last-restore [cur: string] {
  if ($cur == "") or ($cur | str starts-with "-") {
    return (complete-flags (get-common-flags) $cur)
  }
  []
}

# Complete search command (query is free text: --id and -h/--help)
def complete-search [cur: string] {
  if ($cur == "") or ($cur | str starts-with "-") {
    return (complete-flags ((get-search-flags) | append (get-common-flags)) $cur)
  }
  []
}

# Complete gen command (-o/--output value is a file path: `null` leaves it to nu)
def complete-gen [cur: string, prev: string] {
  if $prev == "-o" or $prev == "--output" {
    return null
  }
  if ($cur == "") or ($cur | str starts-with "-") {
    return (complete-flags ((get-gen-flags) | append (get-common-flags)) $cur)
  }
  []
}

# Complete serve command (--host/--port values are free-form: no candidates)
def complete-serve [cur: string, prev: string] {
  if $prev == "--host" or $prev == "--port" {
    return []
  }
  if ($cur == "") or ($cur | str starts-with "-") {
    return (complete-flags ((get-serve-flags) | append (get-common-flags)) $cur)
  }
  []
}

# Complete sync command (optional push/pull subcommands; --force after them)
def complete-sync [spans: list<string>, cur: string] {
  let has_direction = ($spans | any {|s| $s == "push" or $s == "pull"})
  if $has_direction {
    if ($cur == "") or ($cur | str starts-with "-") {
      return (complete-flags ((get-force-flags) | append (get-common-flags)) $cur)
    }
    return []
  }
  if ($cur == "") {
    return ((get-sync-subcommands) | append (get-common-flags))
  } else if ($cur | str starts-with "-") {
    return (complete-flags (get-common-flags) $cur)
  } else {
    let matching = (filter-by-prefix (get-sync-subcommands) $cur)
    if ($matching | length) > 0 {
      return $matching
    }
    return []
  }
}

# Get available shells, excluding already selected ones
def get-available-shells [spans: list<string>] {
  let all_shells = (get-shells | get value)
  # The last span is the word under the cursor, still being typed: not a
  # given shell
  let before = ($spans | drop 1)
  let install_show_index = ($before | enumerate | where {|e| $e.item == "install" or $e.item == "show"} | get index | append [-1] | first)
  let selected_shells = if $install_show_index >= 0 {
    $before | skip ($install_show_index + 1) | where {|w| $w in $all_shells}
  } else {
    []
  }

  # Return shells that are not selected
  $all_shells | where {|shell| not ($shell in $selected_shells)}
}

# Check if we have already selected at least one shell after install/show
def has-selected-shell [spans: list<string>] {
  let available_shells = (get-available-shells $spans)
  let all_shells = (get-shells | get value)
  # If available_shells is shorter than all_shells, at least one shell was selected
  ($available_shells | length) < ($all_shells | length)
}

# Check if install or show is already in spans
def has-install-or-show [spans: list<string>] {
  ($spans | any {|s| $s == "install" or $s == "show"})
}

# Complete completions command
def complete-completions [spans: list<string>, cur: string, prev: string, word_count: int, command: string] {
  let is_after_install_or_show = ($prev == "install" or $prev == "show")
  let has_install_show = (has-install-or-show $spans)
  let cur_might_be_subcommand = ($cur != "") and (not ($cur | str starts-with "-")) and (
    ("install" | str starts-with $cur) or ("show" | str starts-with $cur)
  )
  let cur_might_be_shell = ($cur != "") and (not ($cur | str starts-with "-")) and (not $cur_might_be_subcommand) and ($cur != "install") and ($cur != "show")
  let has_shell_selected = (has-selected-shell $spans)
  
  # Show shells if after install/show (allow multiple shells)
  # Check if we're after install/show OR if we have install/show and word_count >= 3 (meaning we might be entering a shell)
  if $is_after_install_or_show or ($has_install_show and $word_count >= 3 and ($command == "completions" or $command == "c") and not $cur_might_be_subcommand) {
    # A shell already selected: the other shells, and the help flags as in
    # every other shell's script (no install/show)
    if $has_shell_selected {
      if ($cur | str starts-with "-") {
        return (complete-flags (get-common-flags) $cur)
      }
      # Get available shells (excluding already selected) and filter by prefix
      let available_shells = (get-available-shells $spans)
      let shell_completions = ($available_shells | each {|shell|
        let shell_info = (get-shells | where {|s| $s.value == $shell} | first)
        if ($shell_info != null) {
          $shell_info
        } else {
          {value: $shell, description: $shell}
        }
      })
      if ($cur == "") {
        return ($shell_completions | append (get-common-flags))
      } else {
        let matching = ($shell_completions | where {|s| $s.value | str starts-with $cur })
        return $matching
      }
    }
    
    # Before shell is selected, show shells and flags
    if ($cur == "") {
      # Get available shells (excluding already selected)
      let available_shells = (get-available-shells $spans)
      let shell_completions = ($available_shells | each {|shell|
        let shell_info = (get-shells | where {|s| $s.value == $shell} | first)
        if ($shell_info != null) {
          $shell_info
        } else {
          {value: $shell, description: $shell}
        }
      })
      return ($shell_completions | append (get-common-flags))
    } else if ($cur | str starts-with "-") {
      return (complete-flags (get-common-flags) $cur)
    } else {
      # Get available shells (excluding already selected) and filter by prefix
      let available_shells = (get-available-shells $spans)
      let shell_completions = ($available_shells | each {|shell|
        let shell_info = (get-shells | where {|s| $s.value == $shell} | first)
        if ($shell_info != null) {
          $shell_info
        } else {
          {value: $shell, description: $shell}
        }
      })
      let matching = ($shell_completions | where {|s| $s.value | str starts-with $cur })
      if ($matching | length) > 0 {
        return $matching
      } else {
        return []
      }
    }
  }
  
  # Complete subcommands (only if install/show not already entered)
  if (not $has_install_show) and ($prev == "completions" or $prev == "c" or $command == "completions" or $command == "c") {
    if ($cur == "") {
      return ((get-completions-subcommands) | append (get-common-flags))
    } else if ($cur | str starts-with "-") {
      return (complete-flags (get-common-flags) $cur)
    } else {
      let matching = (filter-by-prefix (get-completions-subcommands) $cur)
      if ($matching | length) > 0 {
        return $matching
      } else {
        return []
      }
    }
  }
  
  # Complete flags (only if not after install/show with shell selected)
  if (not $has_install_show) or (not $has_shell_selected) {
    if ($cur == "") or ($cur | str starts-with "-") {
      return (complete-flags (get-common-flags) $cur)
    }
  }
  
  []
}

# ============================================================================
# Main Completion Function
# ============================================================================

# Parse spans into context
def parse-spans [spans: list<string>] {
  if ($spans | is-empty) {
    return {
      has_trailing_space: false
      filtered_spans: []
      rusk_spans: []
      word_count: 0
      command: ""
      prev: ""
      cur: ""
    }
  }
  
  let has_trailing_space = (($spans | last) == "")
  let filtered_spans = ($spans | where $it != "")
  
  # Find rusk command index (skip environment variables like RUSK_DB=./)
  mut rusk_idx = -1
  for $i in 0..<($filtered_spans | length) {
    if ($filtered_spans | get $i) == "rusk" {
      $rusk_idx = $i
      break
    }
  }
  
  # Get spans after rusk command
  let rusk_spans = if $rusk_idx >= 0 {
    ($filtered_spans | skip ($rusk_idx + 1))
  } else {
    $filtered_spans
  }
  
  let word_count = ($rusk_spans | length)
  let command = if $word_count > 0 {
    try { ($rusk_spans | get 0) } catch { "" }
  } else {
    ""
  }
  
  # After `rusk e ` (trailing "" span): word_count is 1 but prev must be `e` for edit/mark logic.
  let prev = if $has_trailing_space {
    if $word_count >= 1 {
      try { ($rusk_spans | last) } catch { "" }
    } else {
      ""
    }
  } else if $word_count > 1 {
    try { ($rusk_spans | get ($word_count - 2)) } catch { "" }
  } else {
    ""
  }
  
  let cur = if $has_trailing_space {
    ""
  } else if $word_count > 0 {
    try { ($rusk_spans | last) } catch { "" }
  } else {
    ""
  }
  
  {
    has_trailing_space: $has_trailing_space
    filtered_spans: $filtered_spans
    rusk_spans: $rusk_spans
    word_count: $word_count
    command: $command
    prev: ($prev | default "")
    cur: ($cur | default "")
  }
}

# Complete root-level commands and flags
def complete-root [ctx: record] {
  # Complete flags when typing "rusk -"
  if ($ctx.word_count <= 1) and ($ctx.cur | str starts-with "-") {
    let all_flags = ((get-common-flags) | append (get-version-flags) | append (get-json-flags))
    return (complete-flags $all_flags $ctx.cur)
  }

  # Task ids in place of the command are never offered
  if ($ctx.word_count == 1) and ($ctx.cur =~ '^[0-9]') {
    return []
  }

  # Complete commands when only "rusk" is typed (or partial command without trailing space)
  # When cur is empty or equals "rusk", return all options
  # But NOT if there's already a command and trailing space (word_count == 1 with trailing space means we're after the command)
  if ($ctx.word_count == 0) or ($ctx.word_count == 1 and not $ctx.has_trailing_space) {
    let commands = (get-commands)
    # append aliases (not `[record (each ...)]|flatten`) so nested alias lists flatten correctly in Nu
    let all_options = ($commands | each {|cmd| 
      [{value: $cmd.value, description: $cmd.description}]
      | append ($cmd.aliases | each {|alias| {value: $alias, description: $"Alias for ($cmd.value)"}})
    } | flatten)
    let all_options = ($all_options | append (get-common-flags) | append (get-version-flags) | append (get-json-flags))
    
    # If cur is empty or equals "rusk", return all options without filtering
    if ($ctx.cur == "") or ($ctx.cur == "rusk") {
      return $all_options
    }
    
    return (filter-by-prefix $all_options $ctx.cur)
  }
  
  []
}

# Main completion function
export def rusk-completions-main [spans: list<string>] {
  let ctx = (parse-spans $spans)
  
  # Complete root-level commands
  let root_completions = (complete-root $ctx)
  if ($root_completions | length) > 0 {
    return $root_completions
  }
  
  # Handle empty spans (no command yet)
  if ($ctx.word_count == 0) {
    return []
  }
  
  let cur_n = $ctx.cur

  # After `--` every word is text, with nothing to offer.
  let before = if $ctx.has_trailing_space { $ctx.rusk_spans } else { $ctx.rusk_spans | drop 1 }
  if ($before | any {|w| $w == "--"}) {
    return []
  }
  
  # Handle subcommands
  match $ctx.command {
    "add" | "a" => {
      complete-add $spans $cur_n $ctx.prev
    }
    
    "edit" | "e" => {
      complete-edit $spans $cur_n $ctx.prev $ctx.has_trailing_space $ctx.command
    }
    
    "mark" | "m" => {
      complete-mark $cur_n $ctx.command
    }

    "rm" => {
      complete-rm $spans $cur_n $ctx.prev
    }

    "list" | "l" => {
      complete-list $spans $before $cur_n
    }

    "last" | "restore" | "r" => {
      complete-last-restore $cur_n
    }

    "search" | "s" => {
      complete-search $cur_n
    }

    "gen" | "g" => {
      complete-gen $cur_n $ctx.prev
    }

    "serve" => {
      complete-serve $cur_n $ctx.prev
    }

    "sync" => {
      complete-sync $spans $cur_n
    }

    "completions" | "c" => {
      complete-completions $spans $cur_n $ctx.prev $ctx.word_count $ctx.command
    }

    # `rusk help <command> [<subcommand>]`, nothing more.
    "help" => {
      let position = if $ctx.has_trailing_space { $ctx.word_count + 1 } else { $ctx.word_count }
      let topics = match $position {
        2 => (get-commands | where value != "help" | each {|c| {value: $c.value, description: $c.description} })
        3 => (match ($ctx.rusk_spans | get 1) {
          "sync" => (get-sync-subcommands)
          "completions" => (get-completions-subcommands)
          _ => []
        })
        _ => []
      }
      $topics | where {|t| $t.value | str starts-with $cur_n }
    }
    
    _ => {
      if ($ctx.command == "--json") or ($ctx.command =~ '^[0-9]') {
        complete-show $before $cur_n
      } else {
        []
      }
    }
  }
}
