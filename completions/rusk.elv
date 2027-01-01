# Elvish completion module for rusk
#
# Installation:
#   1. Automatic (recommended):
#      rusk completions install elvish
#
#   2. Manual:
#      Generate the module using rusk command:
#      mkdir -p ~/.config/elvish/lib
#      rusk completions show elvish > ~/.config/elvish/lib/rusk.elv
#      (when XDG_CONFIG_HOME is set: $XDG_CONFIG_HOME/elvish/lib/rusk.elv;
#      on Windows: %AppData%\elvish\lib\rusk.elv)
#
#   Then add to your rc.elv, next to that `lib` directory:
#      use rusk
#
# The module works in an interactive Elvish only (`edit:` exists nowhere
# else), which is where rc.elv is read. Elvish itself matches the candidates
# against the word under the cursor, by $edit:completion:matcher.

use platform
use re
use str

# ============================================================================
# The words
# ============================================================================

# The commands with their aliases, and what `rusk help` takes.
var commands = [add a edit e mark m rm list l last search s restore r gen g serve sync completions c help]
var help-topics = [add edit mark rm list last search restore gen serve sync completions]

# What `rusk completions install` and `show` take.
var shells = [bash zsh fish nu powershell elvish xonsh]

var help-flags = [-h --help]
var date-flags = [-d --date]
var after-flags = [-a --after]

# What the list of candidates says next to a word.
var about = [
  &add='Add a new task'                       &a='Add a new task'
  &edit='Edit tasks by id(s)'                 &e='Edit tasks by id(s)'
  &mark='Mark tasks as done/undone'           &m='Mark tasks as done/undone'
  &rm='Delete tasks'
  &list='List all tasks'                      &l='List all tasks'
  &last='Show the last change of the database'
  &search='Search tasks by text'              &s='Search tasks by text'
  &restore='Restore from backup'              &r='Restore from backup'
  &gen='Generate a read-only HTML page'       &g='Generate a read-only HTML page'
  &serve='Serve the web UI'
  &sync='Synchronize with a remote'
  &completions='Install shell completions'    &c='Install shell completions'
  &help='Print help for a command'
  &-h='Show help'                             &--help='Show help'
  &-V='Show version'                          &--version='Show version'
  &--json='Tasks as JSON lines'
  &-d='Set task date'                         &--date='Set task date'
  &-a='Depend on tasks'                       &--after='Depend on tasks'
  &-p='Toggle priority'                       &--priority='Toggle priority'
  &-c='One line per task'                     &--compact='One line per task'
  &--no-compact='Full view for this run'
  &--only='Only the tasks these flags pick'
  &--id='Print only the ids'
  &done='The completed tasks'                 &all='Every task, open or done'
  &--older='Completed this long ago or earlier'
  &--newer='Completed this long ago or later'
  &-y='Delete without asking'                 &--yes='Delete without asking'
  &-o='Output file path'                      &--output='Output file path'
  &--host='Bind address'                      &--port='Port'
  &push='Upload local tasks to the remote'
  &pull='Replace the local database with the remote tasks'
  &--force='Overwrite changes on the other side'
  &install='Install completions for a shell'  &show='Show completion script'
]

# ============================================================================
# Helpers
# ============================================================================

# Offers the $words that fit what is typed: flags once it starts with `-`,
# words of the command once it starts with anything else. What $about does not
# know is described by $other.
fn offer {|cur words &about=$about &other=''|
  for word $words {
    if (or (eq $cur '') (eq (str:has-prefix $cur -) (str:has-prefix $word -))) {
      var display = $word
      if (has-key $about $word) {
        set display = $word' ('$about[$word]')'
      } elif (not-eq $other '') {
        set display = $word' ('$other')'
      }
      edit:complex-candidate $word &code-suffix=' ' &display=$display
    }
  }
}

# The words of $all that are not in $given.
fn without {|all given|
  each {|word|
    if (not (has-value $given $word)) {
      put $word
    }
  } $all
}

fn has-any {|list words|
  for word $words {
    if (has-value $list $word) {
      put $true
      return
    }
  }
  put $false
}

# Whether an id, or a comma-separated list of them, is among $words.
fn has-id {|words|
  for word $words {
    if (re:match '^[0-9,]+$' $word) {
      put $true
      return
    }
  }
  put $false
}

# What the finished arguments of `add` and `edit` hold, three values: a list
# of the words that are no flags (the task text, the ids); a list of the
# flags not given yet of -d/--date and -a/--after (each can be given once,
# also as `--date=X` or `-dX`); whether the last one still waits for its
# value.
fn read-args {|args|
  var words = []
  var date after waits = $false $false $false
  for arg $args {
    if $waits {
      set waits = $false
    } elif (has-value $date-flags $arg) {
      set date waits = $true $true
    } elif (has-value $after-flags $arg) {
      set after waits = $true $true
    } elif (re:match '^(--date=|-d)' $arg) {
      set date = $true
    } elif (re:match '^(--after=|-a)' $arg) {
      set after = $true
    } elif (not (str:has-prefix $arg -)) {
      set words = [$@words $arg]
    }
  }
  var unused = []
  if (not $date) {
    set unused = [$@unused $@date-flags]
  }
  if (not $after) {
    set unused = [$@unused $@after-flags]
  }
  put $words $unused $waits
}

# ============================================================================
# What rusk says
# ============================================================================

# What is asked. A module cannot see that rusk is a function in rc.elv, which may
# pick another database; `set rusk:program~ = $rusk~` after it tells.
var program~ = $e:rusk~

# What `rusk list $flag` prints, line by line.
fn ask-list {|flag|
  var devnull = /dev/null
  if $platform:is-windows {
    set devnull = NUL
  }
  try {
    program list $flag 2>$devnull < $devnull | from-lines
  } catch e {
    # No rusk in PATH, a database it cannot read, or an older rusk that does
    # not know $flag: nothing to offer.
    nop $e
  }
}

# The flags of `list` that can still be given after $args: its own, and the
# ones rusk names, of keywords and of programs. Not the ones among $args, in
# either spelling; --json and the views rule each other out.
fn list-flags {|args|
  var gone = [(each {|arg|
      if (eq $arg --json) {
        put --json --compact --no-compact
      } elif (has-value [--compact --no-compact] $arg) {
        put $arg --json
      } elif (str:has-prefix $arg --) {
        put $arg
      } elif (str:has-prefix $arg -) {
        # Short flags may share one dash: -co
        if (str:contains $arg c) { put --compact --json }
        if (str:contains $arg o) { put --only }
        if (str:contains $arg h) { put --help }
      }
  } $args)]
  var long = [&-c=--compact &-o=--only &-h=--help]
  for flag [-c --compact --no-compact --json (ask-list --for-completion-flags) $@help-flags] {
    var name = $flag
    if (has-key $long $flag) {
      set name = $long[$flag]
    }
    if (not (has-value $gone $name)) {
      put $flag
    }
  }
}

# The text of task $id from `rusk list --for-completion-lines`, or nothing.
# Each task is one line, `<id><TAB><text>`, with `\\`, `\n`, `\r` and `\t`
# escaped in the text. Every backslash of the text is doubled there, so
# splitting at `\\` leaves pieces whose only escapes are the other three.
fn task-text {|id|
  var start = $id"\t"
  ask-list --for-completion-lines | each {|line|
    if (str:has-prefix $line $start) {
      str:split '\\' (str:trim-prefix $line $start) | each {|piece|
        str:replace '\n' "\n" $piece |
          str:replace '\r' "\r" (one) |
          str:replace '\t' "\t" (one)
      } | str:join '\' [(all)]
    }
  }
}

# $text for the command line: bare when Elvish writes each word between
# single spaces bare and rusk would read none of them as an option. Else as
# Elvish writes the whole: '…', or "…" with escapes when it holds something
# that is not printable.
fn quote-text {|text|
  var words = [(str:split ' ' $text)]
  if (and (eq $words [(each $repr~ $words)]) (not (re:match '(^| )-' $text))) {
    put $text
    return
  }
  var quoted = (repr $text)
  if (str:has-prefix $quoted '"') {
    # Elvish 0.18 writes a no-break space as `\xa0` and reads that as a
    # byte: `\u00a0` is right in every version. Pieces between two
    # backslashes, as in task-text.
    set quoted = (str:split '\\' $quoted | each {|piece|
        re:replace '\\x([89a-f])' '\u00$1' $piece
    } | str:join '\\')
  }
  put $quoted
}

# `rusk edit <id><TAB>`: the id with the text of the task after it. A text
# that starts with `-` would be read as options: after `--` rusk takes it as
# text.
fn offer-text {|id|
  for text [(task-text $id)] {
    if (not-eq $text '') {
      var dashes = ''
      if (str:has-prefix $text -) {
        set dashes = '-- '
      }
      edit:complex-candidate $id &code-suffix=' '$dashes(quote-text $text)' ' ^
        &display=$id' '(re:replace '\pC' ' ' $text)
    }
  }
}

# ============================================================================
# The completer
# ============================================================================

# Gets the words of the command line up to the cursor, `rusk` first and the
# word under the cursor, which may be empty, last.
fn complete {|@line|
  var cur = $line[-1]
  var before = $line[1..-1]

  # The first word is a command (or a flag of rusk itself), a command typed
  # in full too: Tab ends the word, the next Tab offers what follows it.
  if (eq $before []) {
    if (str:has-prefix $cur -) {
      offer $cur [$@help-flags -V --version --json]
    } else {
      offer $cur $commands
    }
    return
  }

  var command @args = $@before
  var prev = $before[-1]

  # After `--` every word is text.
  if (has-value $args --) {
    return
  }

  if (has-value [add a] $command) {
    var words unused waits = (read-args $args)
    if (or $waits (has-value $args --json)) {
      offer $cur $help-flags
    } elif (not-eq $words []) {
      offer $cur [$@unused $@help-flags]
    } elif (eq $args []) {
      # --json takes the tasks from standard input: nothing else goes with it
      offer $cur [--json $@help-flags]
    } else {
      offer $cur $help-flags
    }

  } elif (has-value [edit e] $command) {
    var words unused waits = (read-args $args)
    if (and (eq $args []) (re:match '^[0-9]+$' $cur)) {
      offer-text $cur
    } elif (and (not $waits) (has-id $words)) {
      offer $cur [$@unused $@help-flags]
    } else {
      offer $cur $help-flags
    }

  } elif (has-value [mark m] $command) {
    offer $cur [-p --priority $@help-flags]

  } elif (eq $command rm) {
    # Ids (never offered) or a word, `done` or `all`; `--older`/`--newer`
    # go with a word and take a free value, `--yes` goes with both. The
    # words are offered until one of them, or an id, is on the line.
    if (has-value [--older --newer] $prev) {
      return
    }
    var yes = [-y --yes $@help-flags]
    if (has-any $args [done all]) {
      offer $cur [--older --newer $@yes]
    } elif (has-id $args) {
      offer $cur $yes
    } else {
      offer $cur [done all --older --newer $@yes]
    }

  } elif (has-value [list l] $command) {
    if (or (eq $cur '') (str:has-prefix $cur -)) {
      offer $cur [(list-flags $args)] &about=(assoc $about -o $about[--only]) ^
        &other='Put the tasks it picks first'
    }

  } elif (has-value [search s] $command) {
    offer $cur [--id $@help-flags]

  } elif (has-value [last restore r] $command) {
    offer $cur $help-flags

  } elif (has-value [gen g] $command) {
    if (has-value [-o --output] $prev) {
      edit:complete-filename $cur
    } else {
      offer $cur [-o --output $@help-flags]
    }

  } elif (eq $command serve) {
    # --host and --port take a free value
    if (not (has-value [--host --port] $prev)) {
      offer $cur [--host --port $@help-flags]
    }

  } elif (eq $command sync) {
    if (has-any $args [push pull]) {
      offer $cur [--force $@help-flags]
    } else {
      offer $cur [push pull $@help-flags]
    }

  } elif (has-value [completions c] $command) {
    # The shells not on the line yet, for `install` and `show` alike
    if (has-any $args [install show]) {
      offer $cur [(without $shells $args) $@help-flags]
    } else {
      offer $cur [install show $@help-flags]
    }

  } elif (eq $command help) {
    # `rusk help <command> [<subcommand>]`, nothing more
    if (eq $args []) {
      offer $cur $help-topics
    } elif (eq $args [sync]) {
      offer $cur [push pull]
    } elif (eq $args [completions]) {
      offer $cur [install show]
    }

  } elif (re:match '^(--json$|[0-9])' $command) {
    # Task ids in place of the command, never offered, and --json with them
    if (has-value $before --json) {
      offer $cur $help-flags
    } else {
      offer $cur [--json $@help-flags]
    }
  }
}

set edit:completion:arg-completer[rusk] = $complete~
