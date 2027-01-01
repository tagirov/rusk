<h1 align="center" id="rusk-shell-completions">Rusk Shell Completions</h1>

<br />

- [Quick install](#quick-install-recommended)
- [What is completed](#what-is-completed)
- [Windows](#windows)
- [Termux (Android)](#termux-android)
- [Manual installation](#manual-installation)
  - [Bash](#bash)
  - [Zsh](#zsh)
  - [Fish](#fish)
  - [Nu Shell](#nu-shell)
  - [PowerShell](#powershell)
  - [Elvish](#elvish)
  - [Xonsh](#xonsh)
- [Other shells](#other-shells)

## Quick install (recommended)

Use the built-in command to install completions automatically:

```bash
# Install for a single shell (auto-detects the path)
rusk completions install bash
rusk completions install zsh
rusk completions install fish
rusk completions install nu
rusk completions install powershell
rusk completions install elvish
rusk completions install xonsh

# Install for several shells at once
rusk completions install bash zsh
rusk completions install fish nu powershell

# Dump the script for a manual install
rusk completions show zsh > ~/.zsh/completions/_rusk
```

The installed script is a copy that an upgrade of rusk leaves as it is. Install
it again to have the commands and flags of the new version completed.

The Arch (AUR) and Nix packages bring the scripts for bash, zsh and fish with
them: nothing is to be installed for these three.

## What is completed

- **Commands**: `add`, `edit`, `mark`, `rm`, `last`, `completions`, etc. and
  their aliases.
- **Flags**: `--date` / `--after` (`add`, and `edit` after an id), `--older` / `--newer`
  (`rm`), `--json` (`rusk` itself, `list`, `add` with nothing after it, and
  after the ids of `rusk <ids>`), etc.
- **Flags of the list**: `rusk list <tab>` also offers the flags of your
  keywords (`--todo`) and of the `rusk-list-<name>` programs on `PATH`, with
  `--only` (see [PLUGINS.md](../PLUGINS.md)).
  - The script asks rusk for them at each `<tab>`: a new keyword or program is
    there at once. rusk reads its config and `PATH` for the answer, not the
    database.
  - A flag in front of the cursor is not offered again. `--json` is not offered
    after `-c`, `--compact` or `--no-compact`, nor they after `--json`.
  - Of a rusk older than the script only the flags of `list` itself are
    offered.
  - The names of commands on `PATH` (`rusk-<name>`) are not completed.
- **Task text**: `rusk edit <id><tab>` appends the text of that task, quoted
  so that running the line stores exactly that text.
  - The text is wrapped in single quotes when it contains shell-special
    characters (``| ; & > < ( ) [ ] { } $ " ' ` \ * ? ~ # @ ! % ^ = + - / : ,``),
    line breaks, tabs, runs of spaces or spaces at either end. In nu a raw
    string `r#'…'#` is used if the text has a `'`.
  - A text that starts with `-` is put after `--`, so it is not read as
    options.
  - In nu a text with a `!!`, `!3` or the like is put in double quotes, its `!`
    written as `\u{21}`: nu would replace them by an old command.
  - A text with a control character that the shell would send to the terminal as
    it is (DEL, or one from U+0080 to U+009F) is not offered.
  - In fish the id completes first and the next `<tab>` inserts the text,
    escaped by fish itself (see [Fish](#fish)).
  - Elvish and Xonsh have strings of their own for what single quotes cannot
    hold (see [Elvish](#elvish) and [Xonsh](#xonsh)).
- **A `rusk` of your own**: a function or an alias called `rusk` is asked like
  the program, for the text and for the flags of the list. It may use another
  database (`rusk() { RUSK_DB=~/work.json command rusk "$@"; }`) or a rusk on
  another machine (`alias rusk='ssh server rusk'`): the text is the one of the
  task that the line changes.
  - nu and Xonsh offer no text then. `rusk edit 1` opens the editor.
  - Elvish has to be told (see [Elvish](#elvish)).
- **Behind another command**: `sudo rusk edit 1<tab>` and
  `ssh server rusk edit 1<tab>` offer no text in bash (where the bash-completion
  package completes them), zsh and fish: the line changes another database.
  - Nor does `env RUSK_DB=… rusk edit 1<tab>` in bash and fish, which do not tell
    a script what `env` sets.
  - Elvish and Xonsh do not tell a script of the `sudo`: the text is the one of
    your own database there.
- **Variables in front of the command**: `RUSK_CONFIG=other.conf rusk list <tab>`
  offers the flags of that config, `RUSK_DB=other.json rusk edit 1<tab>` the
  text from that database.
  - In zsh, fish and Xonsh. In zsh and fish those of an alias count as well:
    `alias rw='RUSK_DB=~/work.json rusk'`, then `rw edit 1<tab>`.
    In zsh so does what the line sets before: `export RUSK_DB=x; rusk edit 1<tab>`.
  - bash and nu do not tell a script of them. `RUSK_DB=other.json rusk edit 1<tab>`
    gives the text from the database without the variable there, which is not
    the task that the line changes: leave the `<tab>`, the editor opens.
  - PowerShell and Elvish have no such variables.
  - zsh offers no text for a value with a command in it (`RUSK_DB=$(…)`): a
    `<tab>` runs nothing of the line.
- **After a `cd` on the same line** (`cd ~/work; rusk edit 1<tab>`) zsh offers no
  text either, unless `RUSK_DB` in front of the command is an absolute path: the
  tasks may be others there. The same after `source`, `eval` or a function of
  yours. The other shells give the text of the directory you are in, not of the
  one the line goes to: run the `cd` first.

## Windows

- **Git Bash**: works with the `bash` completions (Unix-style paths).
- **WSL**: as on Linux.
- **Nu Shell**: works natively (`%APPDATA%\nushell\completions\`).
- **PowerShell**: works natively (`Documents\PowerShell\rusk-completions.ps1`).
- **Elvish**: `%APPDATA%\elvish\lib\rusk.elv`, where Elvish looks for modules
  on Windows.
- **Xonsh**: `%USERPROFILE%\.config\xonsh\rc.d\rusk.xsh`, as on the other
  systems.
- **CMD**: the commands of rusk work, without tab completion. A due date is
  given with `-d <date>` (`rusk add`, `rusk edit <id>`) or on the first line
  of the interactive editor. Interactive editing requires Windows 10+ and may
  have limited functionality. Colors work on Windows 10+ (build 1511 and
  later).

## Termux (Android)

`rusk completions install <shell>` works with the files below `$HOME`, as on
Linux. bash, zsh, fish, nu (`pkg install nushell`) and PowerShell
(`pkg install powershell`, 64-bit devices only) are packages of Termux.

- **Bash**: put the `source` line into `~/.bashrc`. Termux reads it in login
  shells as well.
- **Zsh**: Termux's own zsh files do not run `compinit`, so `~/.zshrc` needs
  both lines that the command prints.
- The system-wide installation below (`sudo`, `/etc`) is not for Termux,
  which keeps its files below `$PREFIX`.

This is how Termux's packages are set up; the scripts themselves have not
been tried on a device yet.

## Manual installation

If you prefer manual installation or need to customize the setup:

### Bash

```bash
# Get the script from rusk and save it
mkdir -p ~/.bash_completion.d
rusk completions show bash > ~/.bash_completion.d/rusk

# Or install it system-wide (requires root)
rusk completions show bash | sudo tee /etc/bash_completion.d/rusk > /dev/null

# Then, in your .bashrc, one of (the bash-completion package, where it is
# installed, reads /etc/bash_completion.d by itself):
source ~/.bash_completion.d/rusk
source /etc/bash_completion.d/rusk
```

### Zsh

The completion file **must** be named `_rusk` (leading underscore). Put it
on `fpath` **before** `compinit` runs, otherwise custom completions are
ignored.

```bash
# Get the script from rusk and save it
mkdir -p ~/.zsh/completions
rusk completions show zsh > ~/.zsh/completions/_rusk

# Add to your ~/.zshrc (order matters: fpath first, then compinit)
echo 'fpath=(~/.zsh/completions $fpath)' >> ~/.zshrc
echo 'autoload -Uz compinit && compinit' >> ~/.zshrc
```

If you use **Powerlevel10k instant prompt** (or similar), define
`fpath=(~/.zsh/completions $fpath)` *above* the instant-prompt block, so
that `rusk` completion is available on the first Tab in a new session.

### Fish

```bash
# Get the script from rusk and save it. When XDG_CONFIG_HOME is set, use
# $XDG_CONFIG_HOME/fish/completions instead: that is where fish looks then.
mkdir -p ~/.config/fish/completions
rusk completions show fish > ~/.config/fish/completions/rusk.fish
```

- fish escapes what it completes itself and inserts one word per Tab, so
  `rusk edit 3<TAB>` completes the id and the next `<TAB>` puts the task
  text after it, exactly as it is.
- A text that starts with `-` gets `--` first. fish adds no space after a
  `-`: the next `<TAB>` does, and the one after it gives the text.
- A text with a tab character or one that starts with `~` is not offered:
  fish cannot insert it unchanged.
- The script adds completions only; it binds no keys.

### Nu Shell

```bash
# Get the script from rusk and save it.
# On Windows:
New-Item -ItemType Directory -Force -Path "$env:APPDATA\nushell\completions"
rusk completions show nu | Out-File -FilePath "$env:APPDATA\nushell\completions\rusk.nu" -Encoding utf8

# On Linux/macOS, into nu's own config directory (`$nu.default-config-dir`
# says which: ~/.config/nushell on Linux, ~/Library/Application Support/nushell
# on macOS, $XDG_CONFIG_HOME/nushell when that is set; `rusk completions
# install nu` puts it there):
mkdir -p ~/.config/nushell/completions
rusk completions show nu > ~/.config/nushell/completions/rusk.nu
```

Then add this to your `config.nu`, next to that `completions` directory
(`%APPDATA%\nushell\config.nu` on Windows, `~/.config/nushell/config.nu` on
Linux), to enable external completions:

```nu
# Load the rusk completions module
use ($nu.config-path | path dirname | path join "completions" "rusk.nu") *

# The completer there was goes on with the other commands. With none, `null`
# leaves them to nu, which completes file names
let completer_before_rusk = $env.config.completions.external?.completer?
$env.config.completions.external = {
  enable: true
  completer: {|spans|
    if ($spans.0 == "rusk") {
      try {
        rusk-completions-main $spans
      } catch {
        []
      }
    } else if $completer_before_rusk != null {
      do $completer_before_rusk $spans
    } else {
      null
    }
  }
}
```

### PowerShell

```powershell
# Save the completion script to a file.
# On Windows (PowerShell 7+):
New-Item -ItemType Directory -Force -Path "$env:USERPROFILE\Documents\PowerShell"
rusk completions show powershell | Out-File -FilePath "$env:USERPROFILE\Documents\PowerShell\rusk-completions.ps1" -Encoding utf8

# On Windows (PowerShell 5.1 / Windows PowerShell), use the WindowsPowerShell directory instead:
New-Item -ItemType Directory -Force -Path "$env:USERPROFILE\Documents\WindowsPowerShell"
rusk completions show powershell | Out-File -FilePath "$env:USERPROFILE\Documents\WindowsPowerShell\rusk-completions.ps1" -Encoding utf8

# Add it to your PowerShell profile (5.1: with WindowsPowerShell in the path)
Add-Content $PROFILE ". `"$env:USERPROFILE\Documents\PowerShell\rusk-completions.ps1`""

# On Linux/macOS with PowerShell Core ($XDG_CONFIG_HOME/powershell when
# XDG_CONFIG_HOME is set):
mkdir -p ~/.config/powershell
rusk completions show powershell > ~/.config/powershell/rusk-completions.ps1
Add-Content $PROFILE ". ~/.config/powershell/rusk-completions.ps1"
```

### Elvish

```bash
# Get the module from rusk and save it. When XDG_CONFIG_HOME is set, use
# $XDG_CONFIG_HOME/elvish/lib instead. On Windows it is %APPDATA%\elvish\lib.
mkdir -p ~/.config/elvish/lib
rusk completions show elvish > ~/.config/elvish/lib/rusk.elv
```

Then add this to your `rc.elv`, next to that `lib` directory:

```elvish
use rusk
```

- A text with a line break, a tab or another character that is not printable
  is put on the line as `"…"` with escapes (`"milk\nbread"`), any other one
  that needs quotes as `'…'`.
- Which words fit what is typed is decided by Elvish
  (`$edit:completion:matcher`): by the beginning, unless you changed it.
- A module does not see the functions of `rc.elv`. If `rusk` is one of them,
  say so, or `rusk edit 1<tab>` gives the text of the program's database:

  ```elvish
  fn rusk {|@args| tmp E:RUSK_DB = ~/work.json; e:rusk $@args }
  set rusk:program~ = $rusk~
  ```

### Xonsh

```bash
# Get the script from rusk and save it. When XDG_CONFIG_HOME is set, use
# $XDG_CONFIG_HOME/xonsh/rc.d instead, and $XONSH_CONFIG_DIR/rc.d when that
# is set (xonsh 0.15 and older ignore that variable for rc.d).
mkdir -p ~/.config/xonsh/rc.d
rusk completions show xonsh > ~/.config/xonsh/rc.d/rusk.xsh
```

Xonsh reads the files of `rc.d` by itself when it starts.

- A text that needs quotes is put on the line as a Python string. Xonsh
  expands `$NAME` and `~` in one, so a text with a `$`, a `~` or a `\`
  becomes a raw string, `r'…'`, or `@('…')` when a raw one cannot hold it (it
  has a line break or both kinds of quotes too, or ends with a `\`).
- Variables set for the one command are honored:
  `$RUSK_DB='other.json' rusk edit 1<TAB>` gives the text from that database.
  The value is a bare word, `'…'` without a `\`, or `r'…'`; with any other one
  (`p'…'`, `f'…'`, `@('…')`) nothing is offered.
- Up to version 0.15 xonsh takes a quoted argument that is nothing but `>`
  or `2>1` for a redirection, for any command. A task with such a text is
  edited in the editor there.

## Other shells

- **tcsh** has a `complete` command, but it cannot put a quoted text of
  several lines on the command line, which `rusk edit <id><tab>` needs.
- **ksh**, **mksh** and **cmd.exe** have no programmable completion.

<br />
<p align="center"><a href="#rusk-shell-completions">Back to top</a></p>
