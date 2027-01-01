# PowerShell completion script for rusk
# 
# Installation:
#   1. Automatic (recommended):
#      rusk completions install powershell
#   
#   2. Manual:
#      Generate script using rusk command:
#      
#      On Windows:
#      New-Item -ItemType Directory -Force -Path "$env:USERPROFILE\Documents\PowerShell"
#      rusk completions show powershell | Out-File -FilePath "$env:USERPROFILE\Documents\PowerShell\rusk-completions.ps1" -Encoding utf8
#
#      On Linux/macOS:
#      New-Item -ItemType Directory -Force -Path "$HOME/.config/powershell"
#      rusk completions show powershell | Out-File -FilePath "$HOME/.config/powershell/rusk-completions.ps1" -Encoding utf8
#
#      Then add to your PowerShell profile ($PROFILE):
#      On Windows: . "$env:USERPROFILE\Documents\PowerShell\rusk-completions.ps1"
#      On Linux/macOS: . "$HOME/.config/powershell/rusk-completions.ps1"
#
# To find your PowerShell profile path, run: $PROFILE
#
# Note: If tab completion shows a list but doesn't insert, try:
#   Set-PSReadLineKeyHandler -Key Tab -Function Complete
#   Set-PSReadLineKeyHandler -Chord 'Ctrl+Spacebar' -Function MenuComplete

# What a line with `rusk` would run, to ask it: the program by its path, a
# function or an alias by the name. They may pick another database, and the text
# of a task has to be the one that the line changes
function _rusk_get_cmd {
    $cmd = Get-Command rusk -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd -and $cmd.CommandType -eq 'Application') {
        return $cmd.Source
    }
    return "rusk"
}

# True if the text would not come back as it is when put on the command line
# bare: a special character (| ; & > < ( ) [ ] { } $ " ' ` \ * ? ~ # @ ! % ^ = + - / : ,),
# a typographic dash or quote (U+2013..U+2015, U+2018..U+201E: PowerShell reads
# them as dashes and quotes), a control character, whitespace other than the
# plain space (PowerShell splits words at a no-break space, U+3000 and the like
# too), or plain spaces other than single ones between words
function _rusk_needs_quotes {
    param([string]$text)
    return ($text -match '[|;\&><\(\)\[\]\{\}\$"\''`\\\*\?\~\#\@\!\%\^\=\+\-\/\:\,\p{Cc}\u2013-\u2015\u2018-\u201E]|[^\S ]') -or
        ($text -match '  |^ | $')
}

# Quote text if it contains special characters
# Always use PowerShell single quoting: inside single quotes the only special
# characters are the single quotes (' and U+2018..U+201B, which PowerShell reads
# as ' too), each escaped by doubling it
function _rusk_quote_text {
    param([string]$text)
    if (-not (_rusk_needs_quotes $text)) {
        return $text
    }
    return "'" + ($text -replace '[''\u2018-\u201B]', '$0$0') + "'"
}

# Shell names for `rusk completions install` / `show` (exclude already-typed full names;
# the word under the cursor is still being typed and is not one of them)
function _rusk_get_remaining_shells_after_install_show {
    param($tokens, [int]$cursorPosition)
    $all = @('bash', 'zsh', 'fish', 'nu', 'powershell', 'elvish', 'xonsh')
    $idx = -1
    for ($i = 2; $i -lt $tokens.Count; $i++) {
        $v = $tokens[$i].Value
        if ($v -eq 'install' -or $v -eq 'show') {
            $idx = $i
            break
        }
    }
    if ($idx -lt 0) {
        return @()
    }
    $picked = @()
    for ($j = $idx + 1; $j -lt $tokens.Count; $j++) {
        if ([int]$tokens[$j].Extent.EndOffset -ge $cursorPosition) { break }
        $w = $tokens[$j].Value
        if ($all -contains $w -and $picked -notcontains $w) {
            $picked += $w
        }
    }
    $all | Where-Object { $picked -notcontains $_ }
}

# Normalize command element/token text across AST node types.
# For CommandParameterAst (e.g. -d), .Value can be empty, so fall back to .Extent.Text.
# A number is taken as it is typed, as rusk gets it: to PowerShell `7d` is 7, `2kb` 2048.
function _rusk_token_text {
    param($token)
    if ($null -eq $token) { return '' }
    if ($token -is [string]) { return $token }
    $vProp = $token.PSObject.Properties['Value']
    if ($vProp -and $vProp.Value -is [string]) {
        $v = $vProp.Value
        if (-not [string]::IsNullOrEmpty($v)) { return $v }
    }
    $eProp = $token.PSObject.Properties['Extent']
    if ($eProp -and $null -ne $eProp.Value) {
        return [string]$eProp.Value.Text
    }
    return ''
}

# True if the character before the cursor is whitespace (`rusk e ` → flags; `rusk e` → still on subcommand token)
function _rusk_cursor_after_whitespace {
    param($commandAst, [int]$cursorPosition)
    try {
        if ($null -eq $commandAst) { return $false }
        $ext = $commandAst.Extent
        $line = [string]$ext.Text
        if ([string]::IsNullOrEmpty($line)) { return $false }
        $start = [int]$ext.StartOffset
        # The command's extent ends with its last token: a cursor past it
        # stands after the whitespace that follows (`rusk e ` + Tab).
        if ($cursorPosition -gt [int]$ext.EndOffset) { return $true }
        $idx = $cursorPosition - $start
        if ($idx -le 0) { return $false }
        if ($idx -gt $line.Length) { $idx = $line.Length }
        return [char]::IsWhiteSpace($line[$idx - 1])
    } catch {
        return $false
    }
}

function _rusk_emit_flag_completions {
    param([string[]]$flags, [string]$wordToComplete, $tokens, [string]$command, [string]$cur)
    $pref = $wordToComplete
    $filtered = if ([string]::IsNullOrEmpty($pref)) {
        $flags
    } else {
        $flags | Where-Object { $_ -like "$pref*" }
    }
    if (-not $filtered) {
        return @()
    }
    return $filtered | ForEach-Object {
        $t = $_
        $desc = switch ($t) {
            '--date' { 'Set task date' }
            '-d' { 'Set task date' }
            '--after' { 'Depend on tasks (comma-separated ids)' }
            '-a' { 'Depend on tasks (comma-separated ids)' }
            '--older' { 'Only the tasks completed this long ago or earlier (7d, 2w, 1m), or on this date or earlier' }
            '--newer' { 'Only the tasks completed this long ago or later, or on this date or later; with --older, a range' }
            '--yes' { 'Delete without asking' }
            '-y' { 'Delete without asking' }
            '--compact' { 'Compact view: one row per task' }
            '-c' { 'Compact view: one row per task' }
            '--no-compact' { 'Full view for this run' }
            '--only' { 'Only the tasks these flags pick' }
            '--output' { 'Output file path' }
            '-o' { if ($command -in 'list', 'l') { 'Only the tasks these flags pick' } else { 'Output file path' } }
            '--host' { 'Bind address' }
            '--port' { 'Port' }
            '--force' { 'Overwrite changes on the other side' }
            '--json' { if ($command -in 'add', 'a') { 'Add the tasks read from standard input as JSON lines' } else { 'Print the tasks as JSON lines' } }
            '--help' { 'Show help' }
            '-h' { 'Show help' }
            # A flag of a keyword or of a program
            default { if ($command -in 'list', 'l') { 'Put the tasks it picks first' } else { $t } }
        }
        [System.Management.Automation.CompletionResult]::new($t, $t, [System.Management.Automation.CompletionResultType]::ParameterName, $desc)
    }
}

# What `rusk list <flag>` prints, line by line; nothing when there is no rusk,
# or it fails: an older one does not know the flag. rusk writes UTF-8, and
# PowerShell reads what the console is set to, on Windows a code page of its
# own. Afterwards the encoding and $LASTEXITCODE are what they were.
function _rusk_ask_list {
    param([string]$flag)
    $exitCode = Get-Variable -Name LASTEXITCODE -Scope Global -ValueOnly -ErrorAction Ignore
    # Windows PowerShell takes a line on stderr for an error, and with 'Stop'
    # in the profile it would end the call.
    $ErrorActionPreference = 'Continue'
    $encoding = $null
    try {
        # Without a console there is no encoding to set.
        try {
            $encoding = [Console]::OutputEncoding
            [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
        } catch { $encoding = $null }
        & (_rusk_get_cmd) list $flag 2>$null 6>$null
    } catch {
        # No rusk in PATH
    } finally {
        if ($encoding) { [Console]::OutputEncoding = $encoding }
        $global:LASTEXITCODE = $exitCode
    }
}

# The flags of list that can still be given: its own, and the ones rusk names,
# of keywords and of programs. Not the ones in front of the cursor, $given, in
# either spelling; --json and the views rule each other out.
function _rusk_list_flags {
    param([string[]]$given)
    $gone = foreach ($word in $given) {
        switch -Regex -CaseSensitive ($word) {
            '^--json$' { '--json', '--compact', '--no-compact'; break }
            '^--(no-)?compact$' { $word, '--json'; break }
            '^--' { $word; break }
            # Short flags may share one dash: -co
            '^-.*c' { '--compact', '--json' }
            '^-.*o' { '--only' }
            '^-.*h' { '--help' }
        }
    }
    $long = @{ '-c' = '--compact'; '-o' = '--only'; '-h' = '--help' }
    $flags = @('--compact', '-c', '--no-compact', '--json') + @(_rusk_ask_list '--for-completion-flags') + @('--help', '-h')
    $flags | Where-Object { $gone -cnotcontains $(if ($long.ContainsKey($_)) { $long[$_] } else { $_ }) }
}

# The text of a task from `rusk list --for-completion-lines`. Each task is one line,
# `<id><TAB><text>`, with \\, \n, \r and \t escaped in the text; no other
# backslash sequence occurs, so [regex]::Unescape gives the text back.
function _rusk_get_task_text {
    param([string]$taskId)
    foreach ($line in @(_rusk_ask_list '--for-completion-lines')) {
        $lineStr = [string]$line
        if ($lineStr.StartsWith("$taskId`t", [System.StringComparison]::Ordinal)) {
            $text = [regex]::Unescape($lineStr.Substring($taskId.Length + 1))
            if ($text) {
                return $text
            }
            return $null
        }
    }
    return $null
}

# Get entered task IDs from tokens
# Excludes the current word being completed (last token if wordToComplete is empty)
function _rusk_get_entered_ids {
    param($tokens, $wordToComplete)
    $enteredIds = @()
    # Start from index 2 to skip "rusk" and command name
    # Determine end index: exclude last token only if wordToComplete is empty AND last token is empty
    $endIndex = $tokens.Count
    if ($tokens.Count -gt 2) {
        # If we are completing a non-empty current word, exclude the last token
        # because it represents the token under the cursor.
        if (-not [string]::IsNullOrEmpty($wordToComplete)) {
            $endIndex = $tokens.Count - 1
        } elseif ([string]::IsNullOrEmpty($wordToComplete)) {
            $lastTokenValue = _rusk_token_text $tokens[$tokens.Count - 1]
            # Only exclude last token if it's empty (represents current word being completed)
            if ([string]::IsNullOrEmpty($lastTokenValue)) {
                $endIndex = $tokens.Count - 1
            }
        }
    }
    for ($i = 2; $i -lt $endIndex; $i++) {
        $tokenValue = _rusk_token_text $tokens[$i]
        # Only count non-empty tokens that are numeric IDs
        if (-not [string]::IsNullOrEmpty($tokenValue) -and $tokenValue -match '^\d+$') {
            $enteredIds += [int]$tokenValue
        }
    }
    return $enteredIds
}

# Check if previous token is a value-taking flag (-d/--date, -a/--after; immediate previous token only)
function _rusk_is_after_date_flag {
    param($prev, $tokens, $commandAst)
    # Only return true if the immediate previous token is a value-taking flag
    if ($prev -eq '--date' -or $prev -eq '-d' -or $prev -eq '--after' -or $prev -eq '-a') {
        return $true
    }
    return $false
}

# add: at least one completed task-text token before cursor (skip value after -d/--date)
function _rusk_add_has_prior_task_text {
    param($tokens, $wordToComplete)
    $endIndex = $tokens.Count
    if ($tokens.Count -gt 2) {
        if (-not [string]::IsNullOrEmpty($wordToComplete)) {
            $endIndex = $tokens.Count - 1
        } elseif ([string]::IsNullOrEmpty($wordToComplete)) {
            $lastTokenValue = _rusk_token_text $tokens[$tokens.Count - 1]
            if ([string]::IsNullOrEmpty($lastTokenValue)) {
                $endIndex = $tokens.Count - 1
            }
        }
    }
    $prev = ""
    for ($i = 2; $i -lt $endIndex; $i++) {
        $w = _rusk_token_text $tokens[$i]
        if ([string]::IsNullOrEmpty($w)) { continue }
        if ($prev -eq '-d' -or $prev -eq '--date' -or $prev -eq '-a' -or $prev -eq '--after') {
            $prev = $w
            continue
        }
        if ($w -eq '-d' -or $w -eq '--date' -or $w -eq '-a' -or $w -eq '--after') {
            $prev = $w
            continue
        }
        if ($w.StartsWith('-', [System.StringComparison]::Ordinal)) {
            $prev = $w
            continue
        }
        return $true
    }
    return $false
}

# edit: at least one id-like token in completed args (skips -d value)
function _rusk_edit_has_task_id {
    param($tokens, $wordToComplete)
    $endIndex = $tokens.Count
    if ($tokens.Count -gt 2) {
        if (-not [string]::IsNullOrEmpty($wordToComplete)) {
            $endIndex = $tokens.Count - 1
        } elseif ([string]::IsNullOrEmpty($wordToComplete)) {
            $lastTokenValue = _rusk_token_text $tokens[$tokens.Count - 1]
            if ([string]::IsNullOrEmpty($lastTokenValue)) {
                $endIndex = $tokens.Count - 1
            }
        }
    }
    $prev = ""
    for ($i = 2; $i -lt $endIndex; $i++) {
        $w = _rusk_token_text $tokens[$i]
        if ([string]::IsNullOrEmpty($w)) { continue }
        if ($prev -eq '-d' -or $prev -eq '--date' -or $prev -eq '-a' -or $prev -eq '--after') {
            $prev = $w
            continue
        }
        if ($w -eq '-d' -or $w -eq '--date' -or $w -eq '-a' -or $w -eq '--after') {
            $prev = $w
            continue
        }
        if ($w.StartsWith('-', [System.StringComparison]::Ordinal)) {
            $prev = $w
            continue
        }
        if ($w -match '^[0-9,]+$') {
            return $true
        }
        $prev = $w
    }
    return $false
}

Register-ArgumentCompleter -Native -CommandName rusk -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)

    # The words up to the cursor: what follows it is not what is completed.
    $tokens = @($commandAst.CommandElements | Where-Object { $_.Extent.StartOffset -lt $cursorPosition })
    $command = $null
    $prev = $null
    $cur = $wordToComplete

    # Parse command and previous token
    if ($tokens.Count -gt 1) {
        $command = _rusk_token_text $tokens[1]
    }
    if ($tokens.Count -gt 2) {
        if ([string]::IsNullOrEmpty($wordToComplete)) {
            # When wordToComplete is empty, cursor is after the last token.
            # If the last AST element is an empty word (cursor after a space), use the token before it
            # so `rusk add text -d <tab>` gets prev = -d, not "".
            $lastVal = _rusk_token_text $tokens[$tokens.Count - 1]
            if ([string]::IsNullOrEmpty($lastVal) -and $tokens.Count -ge 3) {
                $prev = _rusk_token_text $tokens[$tokens.Count - 2]
            } else {
                $prev = $lastVal
            }
        } else {
            # When wordToComplete is not empty, we're typing the current word
            # prev is the token before the current word
            $prev = _rusk_token_text $tokens[$tokens.Count - 2]
        }
    } elseif ($tokens.Count -eq 2) {
        # Only command and current word - prev is the command
        $prev = _rusk_token_text $tokens[1]
    }

    # Complete commands (when only "rusk" is typed)
    if ($tokens.Count -eq 1) {
        $commands = @('add', 'a', 'edit', 'e', 'mark', 'm', 'rm', 'list', 'l', 'last', 'search', 's', 'restore', 'r', 'gen', 'g', 'serve', 'sync', 'completions', 'c', 'help')
        if ([string]::IsNullOrEmpty($wordToComplete)) {
            $filtered = $commands
        } else {
            $filtered = $commands | Where-Object { $_ -like "$wordToComplete*" }
        }
        if ($filtered) {
            return $filtered | ForEach-Object {
                [System.Management.Automation.CompletionResult]::new($_, $_, [System.Management.Automation.CompletionResultType]::ParameterValue, $_)
            }
        }
        return @()
    }

    # The first word after rusk is a command (or a flag of rusk itself), a
    # command typed in full too: Tab ends the word, the next Tab offers what
    # follows it (`rusk e ` + Tab: the flags of edit).
    $allSubcommands = @('add', 'a', 'edit', 'e', 'mark', 'm', 'rm', 'list', 'l', 'last', 'search', 's', 'restore', 'r', 'gen', 'g', 'serve', 'sync', 'completions', 'c', 'help')
    $afterSpace = _rusk_cursor_after_whitespace $commandAst $cursorPosition
    if ($tokens.Count -eq 2 -and -not $afterSpace) {
        $first = _rusk_token_text $tokens[1]
        if ($first.StartsWith('-')) {
            return @('-h', '--help', '-V', '--version', '--json') | Where-Object { $_ -like "$first*" } | ForEach-Object {
                [System.Management.Automation.CompletionResult]::new($_, $_, [System.Management.Automation.CompletionResultType]::ParameterName, $_)
            }
        }
        return $allSubcommands | Where-Object { $_ -like "$first*" } | ForEach-Object {
            [System.Management.Automation.CompletionResult]::new($_, $_, [System.Management.Automation.CompletionResultType]::ParameterValue, $_)
        }
    }

    # Right behind a comma (`1,`) another id comes.
    if (-not $afterSpace -and $tokens[$tokens.Count - 1].Extent.Text.EndsWith(',')) {
        return @()
    }

    # After `--` every word is text, with nothing to offer.
    $last = if ($afterSpace) { $tokens.Count } else { $tokens.Count - 1 }
    for ($i = 2; $i -lt $last; $i++) {
        if ((_rusk_token_text $tokens[$i]) -eq '--') {
            return @()
        }
    }

    # Handle subcommands
    switch ($command) {
        { $_ -in 'add', 'a' } {
            $lineHasDateFlag = ($wordToComplete -in @('-d', '--date'))
            $lineHasAfterFlag = ($wordToComplete -in @('-a', '--after'))
            for ($i = 2; $i -lt $tokens.Count; $i++) {
                $v = _rusk_token_text $tokens[$i]
                if ($v -eq '-d' -or $v -eq '--date' -or $v -like '--date=*' -or $v -cmatch '^-d.') {
                    $lineHasDateFlag = $true
                }
                if ($v -eq '-a' -or $v -eq '--after' -or $v -like '--after=*' -or $v -cmatch '^-a.') {
                    $lineHasAfterFlag = $true
                }
            }
            if (_rusk_is_after_date_flag $prev $tokens $commandAst -or ($lineHasDateFlag -and $lineHasAfterFlag)) {
                if ([string]::IsNullOrEmpty($cur) -or $cur -like '-*') {
                    return _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
                }
                return @()
            }
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                $hasText = _rusk_add_has_prior_task_text $tokens $wordToComplete
                $lineHasJson = $false
                for ($i = 2; $i -lt $last; $i++) {
                    if ((_rusk_token_text $tokens[$i]) -eq '--json') { $lineHasJson = $true }
                }
                $flags = if ($lineHasJson) {
                    @('--help', '-h')
                } elseif ($hasText) {
                    $f = @()
                    if (-not $lineHasDateFlag) { $f += @('--date', '-d') }
                    if (-not $lineHasAfterFlag) { $f += @('--after', '-a') }
                    $f + @('--help', '-h')
                } elseif ($last -eq 2) {
                    # --json takes the tasks from standard input: nothing else goes with it
                    @('--json', '--help', '-h')
                } else {
                    @('--help', '-h')
                }
                return _rusk_emit_flag_completions $flags $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'edit', 'e' } {
            if (_rusk_is_after_date_flag $prev $tokens $commandAst) {
                if ([string]::IsNullOrEmpty($cur) -or $cur -like '-*') {
                    return _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
                }
                return @()
            }
            $enteredIds = _rusk_get_entered_ids $tokens $wordToComplete

            # Suggest task text if current word is a number (ID) and it's the first ID
            # This handles "rusk e 1<tab>" case (without space after ID). Of a list,
            # `2,1`, PowerShell hands over what follows the last comma
            if ($cur -match '^\d+$' -and ($prev -eq 'edit' -or $prev -eq 'e') -and
                $tokens[$tokens.Count - 1].Extent.Text -eq $cur) {
                if ($enteredIds.Count -eq 0) {
                    $taskText = _rusk_get_task_text $cur
                    if ($taskText) {
                        $quotedText = _rusk_quote_text $taskText
                        # A text that starts with `-` would be read as options: after `--` rusk takes it as text
                        if ($taskText.StartsWith('-', [System.StringComparison]::Ordinal)) {
                            $quotedText = "-- $quotedText"
                        }
                        return @([System.Management.Automation.CompletionResult]::new("$cur $quotedText", "$cur $taskText", [System.Management.Automation.CompletionResultType]::ParameterValue, "Append task text"))
                    }
                }
            }

            if ([string]::IsNullOrEmpty($cur) -or $cur -like '-*') {
                $lineHasDateFlag = ($wordToComplete -in @('-d', '--date'))
                $lineHasAfterFlag = ($wordToComplete -in @('-a', '--after'))
                for ($i = 2; $i -lt $tokens.Count; $i++) {
                    $v = _rusk_token_text $tokens[$i]
                    if ($v -eq '-d' -or $v -eq '--date' -or $v -like '--date=*' -or $v -cmatch '^-d.') {
                        $lineHasDateFlag = $true
                    }
                    if ($v -eq '-a' -or $v -eq '--after' -or $v -like '--after=*' -or $v -cmatch '^-a.') {
                        $lineHasAfterFlag = $true
                    }
                }
                $hasId = _rusk_edit_has_task_id $tokens $wordToComplete
                $flags = if ($hasId) {
                    $f = @()
                    if (-not $lineHasDateFlag) { $f += @('--date', '-d') }
                    if (-not $lineHasAfterFlag) { $f += @('--after', '-a') }
                    $f + @('--help', '-h')
                } else {
                    @('--help', '-h')
                }
                return _rusk_emit_flag_completions $flags $wordToComplete $tokens $command $cur
            }

            return @()
        }

        { $_ -in 'mark', 'm' } {
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                return _rusk_emit_flag_completions @('--priority', '-p', '--help', '-h') $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'rm' } {
            # Ids (never offered) or a word, `done` or `all`; `--older`/`--newer`
            # go with a word, `--yes` with both. The words are offered until
            # one of them, or an id, is on the line.
            if ($prev -in @('--older', '--newer')) {
                # Free-form value (an age or a date): no candidates
                return @()
            }
            $hasWord = $false
            $hasId = $false
            for ($i = 2; $i -lt $tokens.Count; $i++) {
                $v = _rusk_token_text $tokens[$i]
                if ($v -in @('done', 'all')) { $hasWord = $true }
                if ($v -match '^[0-9,]+$') { $hasId = $true }
            }
            $results = @()
            if (-not $hasWord -and -not $hasId -and -not ($wordToComplete -like '-*')) {
                if ('done' -like "$wordToComplete*") {
                    $results += [System.Management.Automation.CompletionResult]::new('done', 'done', [System.Management.Automation.CompletionResultType]::ParameterValue, 'The completed tasks')
                }
                if ('all' -like "$wordToComplete*") {
                    $results += [System.Management.Automation.CompletionResult]::new('all', 'all', [System.Management.Automation.CompletionResultType]::ParameterValue, 'Every task, open or done')
                }
            }
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                $flags = if ($hasWord) { @('--older', '--newer', '--yes', '-y', '--help', '-h') }
                         elseif ($hasId) { @('--yes', '-y', '--help', '-h') }
                         else { @('--older', '--newer', '--yes', '-y', '--help', '-h') }
                $results += _rusk_emit_flag_completions $flags $wordToComplete $tokens $command $cur
            }
            return $results
        }

        { $_ -in 'list', 'l' } {
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                $given = @(for ($i = 2; $i -lt $last; $i++) { _rusk_token_text $tokens[$i] })
                return _rusk_emit_flag_completions @(_rusk_list_flags $given) $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'search', 's' } {
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                return _rusk_emit_flag_completions @('--id', '--help', '-h') $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'last', 'restore', 'r' } {
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                return _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'gen', 'g' } {
            if ($prev -eq '-o' -or $prev -eq '--output') {
                # Output value is a file path: return nothing so PowerShell falls back to file completion
                return @()
            }
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                return _rusk_emit_flag_completions @('--output', '-o', '--help', '-h') $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'serve' } {
            if ($prev -eq '--host' -or $prev -eq '--port') {
                # Free-form value: no candidates
                return @()
            }
            if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                return _rusk_emit_flag_completions @('--host', '--port', '--help', '-h') $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'sync' } {
            $hasDirection = $false
            for ($i = 2; $i -lt $tokens.Count; $i++) {
                $v = _rusk_token_text $tokens[$i]
                if ($v -eq 'push' -or $v -eq 'pull') {
                    $hasDirection = $true
                    break
                }
            }
            if ($hasDirection) {
                if ($cur -like '-*' -or [string]::IsNullOrEmpty($cur)) {
                    return _rusk_emit_flag_completions @('--force', '--help', '-h') $wordToComplete $tokens $command $cur
                }
                return @()
            }
            if ($wordToComplete -like '-*') {
                return _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
            }
            $subPrefix = $wordToComplete
            if ($tokens.Count -eq 2 -and (_rusk_token_text $tokens[1]) -eq $wordToComplete) {
                $subPrefix = ''
            }
            $subcmds = if ([string]::IsNullOrEmpty($subPrefix)) {
                @('push', 'pull')
            } else {
                @('push', 'pull') | Where-Object { $_ -like "$subPrefix*" }
            }
            $subcmdResults = $subcmds | ForEach-Object {
                [System.Management.Automation.CompletionResult]::new($_, $_, [System.Management.Automation.CompletionResultType]::ParameterValue, $_)
            }
            if ([string]::IsNullOrEmpty($wordToComplete)) {
                $flagResults = _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
                return @($subcmdResults) + @($flagResults)
            }
            return $subcmdResults
        }

        { $_ -eq '--json' -or $_ -match '^[0-9]' } {
            # Task ids in place of the command (never offered), --json with
            # them; once it is on the line, help only.
            if ([string]::IsNullOrEmpty($cur) -or $cur -like '-*') {
                $hasJson = $false
                for ($i = 1; $i -lt $last; $i++) {
                    if ((_rusk_token_text $tokens[$i]) -eq '--json') { $hasJson = $true }
                }
                $flags = if ($hasJson) { @('--help', '-h') } else { @('--json', '--help', '-h') }
                return _rusk_emit_flag_completions $flags $wordToComplete $tokens $command $cur
            }
            return @()
        }

        { $_ -in 'help' } {
            # `rusk help <command> [<subcommand>]`, nothing more.
            $topics = switch ($last) {
                2 { @('add', 'edit', 'mark', 'rm', 'list', 'last', 'search', 'restore', 'gen', 'serve', 'sync', 'completions') }
                3 {
                    switch (_rusk_token_text $tokens[2]) {
                        'sync' { @('push', 'pull') }
                        'completions' { @('install', 'show') }
                        default { @() }
                    }
                }
                default { @() }
            }
            return $topics | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object {
                [System.Management.Automation.CompletionResult]::new($_, $_, [System.Management.Automation.CompletionResultType]::ParameterValue, $_)
            }
        }
        { $_ -in 'completions', 'c' } {
            $hasInstShow = $false
            for ($i = 2; $i -lt $tokens.Count; $i++) {
                $v = _rusk_token_text $tokens[$i]
                if ($v -eq 'install' -or $v -eq 'show') {
                    $hasInstShow = $true
                    break
                }
            }
            if (-not $hasInstShow) {
                if ($wordToComplete -like '-*') {
                    return _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
                }
                $subPrefix = $wordToComplete
                $subcmds = if ([string]::IsNullOrEmpty($subPrefix)) {
                    @('install', 'show')
                } else {
                    @('install', 'show') | Where-Object { $_ -like "$subPrefix*" }
                }
                $subcmdResults = $subcmds | ForEach-Object {
                    [System.Management.Automation.CompletionResult]::new($_, $_, [System.Management.Automation.CompletionResultType]::ParameterValue, $_)
                }
                if ([string]::IsNullOrEmpty($wordToComplete)) {
                    $flagResults = _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
                    return @($subcmdResults) + @($flagResults)
                }
                return $subcmdResults
            }
            if ($wordToComplete -like '-*') {
                return _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
            }
            $available = _rusk_get_remaining_shells_after_install_show $tokens $cursorPosition
            if ($available.Count -eq 0) {
                if ([string]::IsNullOrEmpty($wordToComplete)) {
                    return _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
                }
                return @()
            }
            $shellPref = $wordToComplete
            $sf = if ([string]::IsNullOrEmpty($shellPref)) {
                $available
            } else {
                $available | Where-Object { $_ -like "$shellPref*" }
            }
            $shellResults = $sf | ForEach-Object {
                [System.Management.Automation.CompletionResult]::new($_, $_, [System.Management.Automation.CompletionResultType]::ParameterValue, $_)
            }
            if ([string]::IsNullOrEmpty($wordToComplete)) {
                $flagResults = _rusk_emit_flag_completions @('--help', '-h') $wordToComplete $tokens $command $cur
                return @($shellResults) + @($flagResults)
            }
            return $shellResults
        }
    }

    return @()
}
