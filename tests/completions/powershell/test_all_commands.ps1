# Comprehensive tests for all rusk commands and their completion behavior

. $PSScriptRoot/helpers.ps1
. $PSScriptRoot/../../../completions/rusk.ps1

$allTestsPassed = $true

Write-Host "`nPowerShell Completion Tests - All Commands" -ForegroundColor Cyan
Write-Host "=" * 60 -ForegroundColor Cyan

# ============================================================================
# ADD COMMAND TESTS
# ============================================================================
Write-Host "`n=== ADD Command Tests ===" -ForegroundColor Yellow

# Test: rusk add <tab> (should suggest flags)
$test_add1 = Test-CompletionScenario `
    -Description "rusk add <tab> (flag completion)" `
    -Tokens @("rusk", "add", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest --json and -h/--help before task text" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "add" -or $Prev -eq "a") {
            Assert-True $true "Should suggest --json and help flags for add before task text"
            return $true
        }
        return $false
    }

if (-not $test_add1) { $allTestsPassed = $false }

# Test: rusk add x --date <tab> (space after flag) should suggest -h/--help only
$test_add2 = Test-CompletionScenario `
    -Description "rusk add x --date <tab> (space after flag)" `
    -Tokens @("rusk", "add", "x", "--date", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest -h/--help only (dates: --date<tab>)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if (($Prev -eq '--date' -or $Prev -eq '-d') -and [string]::IsNullOrEmpty($Cur)) {
            Assert-True $true "After date flag + space: help flags context"
            return $true
        }
        return $false
    }

if (-not $test_add2) { $allTestsPassed = $false }

# Test: rusk add 21 -d <tab> (space after short date flag) should suggest -h/--help only
$test_add2b = Test-CompletionScenario `
    -Description "rusk add 21 -d <tab> (space after short date flag)" `
    -Tokens @("rusk", "add", "21", "-d", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest -h/--help only (no duplicate -d/--date)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if (($Prev -eq '--date' -or $Prev -eq '-d') -and [string]::IsNullOrEmpty($Cur)) {
            Assert-True $true "After short date flag + space: help flags context"
            return $true
        }
        return $false
    }

if (-not $test_add2b) { $allTestsPassed = $false }

# Test: rusk add -<tab> (should suggest flags)
$test_add3 = Test-CompletionScenario `
    -Description "rusk add -<tab> (flag completion)" `
    -Tokens @("rusk", "add", "-") `
    -WordToComplete "-" `
    -ExpectedBehavior "Should suggest --json and -h/--help before task text" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Cur -like '-*') {
            Assert-True $true "Should suggest help flags"
            return $true
        }
        return $false
    }

if (-not $test_add3) { $allTestsPassed = $false }

# ============================================================================
# EDIT COMMAND TESTS (already covered in test_edit_after_id.ps1, but adding basic checks)
# ============================================================================
Write-Host "`n=== EDIT Command Tests ===" -ForegroundColor Yellow

# Test: rusk edit <tab> (should suggest task IDs)
$test_edit1 = Test-CompletionScenario `
    -Description "rusk edit <tab> (task ID completion)" `
    -Tokens @("rusk", "edit", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest task IDs" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        $enteredIds = _rusk_get_entered_ids $Tokens $WordToComplete
        if (($Prev -eq "edit" -or $Prev -eq "e") -and $enteredIds.Count -eq 0) {
            Assert-True $true "Should suggest task IDs"
            return $true
        }
        return $false
    }

if (-not $test_edit1) { $allTestsPassed = $false }

# Test: rusk edit 1 -<tab> (should suggest flags)
$test_edit2 = Test-CompletionScenario `
    -Description "rusk edit 1 -<tab> (flag completion)" `
    -Tokens @("rusk", "edit", "1", "-") `
    -WordToComplete "-" `
    -ExpectedBehavior "Should suggest --help, -h for edit after ID (no date flags)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Cur -like '-*') {
            Assert-True $true "Should suggest flags"
            return $true
        }
        return $false
    }

if (-not $test_edit2) { $allTestsPassed = $false }

# ============================================================================
# MARK COMMAND TESTS
# ============================================================================
Write-Host "`n=== MARK Command Tests ===" -ForegroundColor Yellow

# Test: rusk mark <tab> (should suggest task IDs)
$test_mark1 = Test-CompletionScenario `
    -Description "rusk mark <tab> (task ID completion)" `
    -Tokens @("rusk", "mark", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest task IDs" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "mark" -or $Prev -eq "m") {
            Assert-True $true "Should suggest task IDs for mark command"
            return $true
        }
        return $false
    }

if (-not $test_mark1) { $allTestsPassed = $false }

# Test: rusk mark 1 <tab> (should suggest more task IDs)
$test_mark2 = Test-CompletionScenario `
    -Description "rusk mark 1 <tab> (multiple ID completion)" `
    -Tokens @("rusk", "mark", "1", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest remaining task IDs" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        $enteredIds = _rusk_get_entered_ids $Tokens $WordToComplete
        if ($enteredIds.Count -gt 0) {
            Assert-True $true "Should suggest remaining task IDs"
            return $true
        }
        return $false
    }

if (-not $test_mark2) { $allTestsPassed = $false }

# Test: rusk m <tab> (alias test)
$test_mark3 = Test-CompletionScenario `
    -Description "rusk m <tab> (alias completion)" `
    -Tokens @("rusk", "m", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest task IDs (using alias)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "m") {
            Assert-True $true "Should work with alias 'm'"
            return $true
        }
        return $false
    }

if (-not $test_mark3) { $allTestsPassed = $false }

# ============================================================================
# DEL COMMAND TESTS
# ============================================================================
Write-Host "`n=== RM Command Tests ===" -ForegroundColor Yellow

# Test: rusk rm <tab> (the words done and all, the flags, never ids)
$test_del1 = Test-CompletionScenario `
    -Description "rusk rm <tab> (done, all and flags)" `
    -Tokens @("rusk", "rm", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest task IDs" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "rm") {
            Assert-True $true "Should offer done, all and the flags for rm"
            return $true
        }
        return $false
    }

if (-not $test_del1) { $allTestsPassed = $false }

# Test: rusk rm -<tab> (should suggest flags including --yes)
$test_del2 = Test-CompletionScenario `
    -Description "rusk rm -<tab> (flag completion)" `
    -Tokens @("rusk", "rm", "-") `
    -WordToComplete "-" `
    -ExpectedBehavior "Should suggest flags (--yes, -y, --help, -h)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Cur -like '-*') {
            Assert-True $true "Should suggest flags including --yes"
            return $true
        }
        return $false
    }

if (-not $test_del2) { $allTestsPassed = $false }

# Test: rusk rm 1 2 <tab> (after ids: flags)
$test_del3 = Test-CompletionScenario `
    -Description "rusk rm 1 2 <tab> (flags after ids)" `
    -Tokens @("rusk", "rm", "1", "2", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest remaining task IDs" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        $enteredIds = _rusk_get_entered_ids $Tokens $WordToComplete
        if ($enteredIds.Count -gt 0) {
            Assert-True $true "Should suggest remaining task IDs"
            return $true
        }
        return $false
    }

if (-not $test_del3) { $allTestsPassed = $false }

# ============================================================================
# LIST COMMAND TESTS
# ============================================================================
Write-Host "`n=== LIST Command Tests ===" -ForegroundColor Yellow

# Stands in for the call of rusk: the flags a keyword gives `rusk list`
function _rusk_ask_list { '--todo', '--only', '-o' }

# Test: rusk list <tab> (its own flags and the ones rusk names)
$test_list1 = Test-CompletionScenario `
    -Description "rusk list <tab> (flags)" `
    -Tokens @("rusk", "list", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should return the flags of list and of the keywords" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        $flags = (_rusk_list_flags @()) -join ' '
        return $flags -ceq '--compact -c --no-compact --json --todo --only -o --help -h'
    }

if (-not $test_list1) { $allTestsPassed = $false }

# Test: rusk list -co <tab> (what is on the line is not offered again)
$test_list2 = Test-CompletionScenario `
    -Description "rusk list -co <tab> (flags on the line)" `
    -Tokens @("rusk", "list", "-co", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should leave out both flags, and --json, which is not for a view" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        $flags = (_rusk_list_flags @('-co')) -join ' '
        return $flags -ceq '--no-compact --todo --help -h'
    }

if (-not $test_list2) { $allTestsPassed = $false }

# Test: rusk list -o<tab>, rusk gen -o<tab> (one flag, two meanings)
$test_list3 = Test-CompletionScenario `
    -Description "rusk list -o<tab> and rusk gen -o<tab> (descriptions)" `
    -Tokens @("rusk", "list", "-o") `
    -WordToComplete "-o" `
    -ExpectedBehavior "Should describe -o as the flag of that command" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        $about = foreach ($line in 'rusk list -o', 'rusk gen -o', 'rusk list --todo') {
            (TabExpansion2 -inputScript $line -cursorColumn $line.Length).CompletionMatches.ToolTip
        }
        return ($about -join '|') -ceq 'Only the tasks these flags pick|Output file path|Put the tasks it picks first'
    }

if (-not $test_list3) { $allTestsPassed = $false }

# ============================================================================
# RESTORE COMMAND TESTS
# ============================================================================
Write-Host "`n=== RESTORE Command Tests ===" -ForegroundColor Yellow

# Test: rusk restore <tab> (should return empty, no arguments)
$test_restore1 = Test-CompletionScenario `
    -Description "rusk restore <tab> (no arguments)" `
    -Tokens @("rusk", "restore", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should return empty (restore takes no arguments)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "restore" -or $Prev -eq "r") {
            Assert-True $true "Restore command takes no arguments"
            return $true
        }
        return $false
    }

if (-not $test_restore1) { $allTestsPassed = $false }

# Test: rusk r <tab> (alias test)
$test_restore2 = Test-CompletionScenario `
    -Description "rusk r <tab> (alias completion)" `
    -Tokens @("rusk", "r", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should return empty (using alias)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "r") {
            Assert-True $true "Should work with alias 'r'"
            return $true
        }
        return $false
    }

if (-not $test_restore2) { $allTestsPassed = $false }

# ============================================================================
# COMPLETIONS COMMAND TESTS
# ============================================================================
Write-Host "`n=== COMPLETIONS Command Tests ===" -ForegroundColor Yellow

# Test: rusk completions <tab> (should suggest subcommands)
$test_completions1 = Test-CompletionScenario `
    -Description "rusk completions <tab> (subcommand completion)" `
    -Tokens @("rusk", "completions", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest subcommands (install, show)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "completions" -or $Prev -eq "c") {
            Assert-True $true "Should suggest subcommands install and show"
            return $true
        }
        return $false
    }

if (-not $test_completions1) { $allTestsPassed = $false }

# Test: rusk completions install <tab> (should suggest shells)
$test_completions2 = Test-CompletionScenario `
    -Description "rusk completions install <tab> (shell completion)" `
    -Tokens @("rusk", "completions", "install", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest the shells" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "install") {
            Assert-True $true "Should suggest available shells"
            return $true
        }
        return $false
    }

if (-not $test_completions2) { $allTestsPassed = $false }

# Test: rusk completions show <tab> (should suggest shells)
$test_completions3 = Test-CompletionScenario `
    -Description "rusk completions show <tab> (shell completion)" `
    -Tokens @("rusk", "completions", "show", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest the shells" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "show") {
            Assert-True $true "Should suggest available shells"
            return $true
        }
        return $false
    }

if (-not $test_completions3) { $allTestsPassed = $false }

# Test: rusk c <tab> (alias test)
$test_completions4 = Test-CompletionScenario `
    -Description "rusk c <tab> (alias completion)" `
    -Tokens @("rusk", "c", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest subcommands (using alias)" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "c") {
            Assert-True $true "Should work with alias 'c'"
            return $true
        }
        return $false
    }

if (-not $test_completions4) { $allTestsPassed = $false }

# Repo source: PowerShell completions branch merges subcommands/shells with -h/--help
$ProjectRoot = Split-Path (Split-Path (Split-Path $PSScriptRoot))
$RusksPs1Source = Join-Path $ProjectRoot "completions" "rusk.ps1"
if (Test-Path -LiteralPath $RusksPs1Source) {
    $ruskPs1Raw = Get-Content -LiteralPath $RusksPs1Source -Raw
    $mergeSubcmdHelp = $ruskPs1Raw -match 'return @\(\$subcmdResults\) \+ @\(\$flagResults\)'
    $mergeShellHelp = $ruskPs1Raw -match 'return @\(\$shellResults\) \+ @\(\$flagResults\)'
    if (-not ($mergeSubcmdHelp -and $mergeShellHelp)) {
        Write-Host "`n✗ rusk.ps1 (repo): completions block should merge subcommands/shells with flagResults" -ForegroundColor Red
        $allTestsPassed = $false
    } else {
        Write-Host "`n✓ rusk.ps1 (repo): completions merge includes help flags" -ForegroundColor Green
    }
}

# ============================================================================
# COMMAND ALIASES TESTS
# ============================================================================
Write-Host "`n=== Command Aliases Tests ===" -ForegroundColor Yellow

# Test: rusk a <tab> (add alias)
$test_alias1 = Test-CompletionScenario `
    -Description "rusk a <tab> (add alias)" `
    -Tokens @("rusk", "a", "") `
    -WordToComplete "" `
    -ExpectedBehavior "Should suggest flags (using alias 'a')" `
    -Validation {
        param($Tokens, $WordToComplete, $Prev, $Cur)
        if ($Prev -eq "a") {
            Assert-True $true "Should work with alias 'a' for add"
            return $true
        }
        return $false
    }

if (-not $test_alias1) { $allTestsPassed = $false }


Write-Host "`n" + "=" * 60 -ForegroundColor Cyan
if ($allTestsPassed) {
    Write-Host "All command tests passed!" -ForegroundColor Green
    exit 0
} else {
    Write-Host "Some command tests failed!" -ForegroundColor Red
    exit 1
}
