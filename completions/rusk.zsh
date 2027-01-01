#compdef rusk

# Zsh completion script for rusk
#
# Installation:
#   1. Automatic (recommended):
#      rusk completions install zsh
#
#   2. Manual:
#      Generate script using rusk command:
#      mkdir -p ~/.zsh/completions
#      rusk completions show zsh > ~/.zsh/completions/_rusk
#
#      Then add to your ~/.zshrc:
#      fpath=(~/.zsh/completions $fpath)
#      autoload -U compinit && compinit

# True if the text would not come back as it is when put on the command line
# bare: a shell-special character, or any whitespace but single spaces between
# words (tabs, line breaks, runs of spaces and spaces at either end).
_rusk_needs_quotes() {
    local text="$1"
    # Special chars: | ; & > < ( ) [ ] { } $ " ' ` \ * ? ~ # @ ! % ^ = + - / : ,
    # Using case statement for reliability across different zsh versions
    case "$text" in
        *[\|\;\&\>\<\(\)\[\]\{\}\$\"\'\`\\*\?\~\#\@\!\%\^\=\+\-\/\:\,]*)
            return 0
            ;;
        *[[:cntrl:]]* | *'  '* | ' '* | *' ')
            return 0
            ;;
    esac
    return 1
}

# Quote text if it contains special characters
# Always single-quote: every character except ' is literal inside single quotes,
# and each embedded ' is emitted as '\'' (close quote, escaped quote, reopen).
_rusk_quote_text() {
    local text="$1"
    if ! _rusk_needs_quotes "$text"; then
        print -r -- "$text"
        return
    fi

    # The replacement must be an unquoted expansion: inside double quotes zsh
    # keeps the replacement-text backslashes literally instead of stripping them.
    local escaped=${text//\'/\'\\\'\'}
    # print -r: zsh's echo would reprocess backslash escapes in the text
    print -r -- "'$escaped'"
}

# What `rusk list $1` prints, asked the way the line under the cursor calls rusk.
# The text of a task has to be the one that the line changes, and another
# database may be picked by a function or an alias called rusk, by the variables
# in front of it, or by those of an alias like `rw='RUSK_DB=~/work.json rusk'`:
# zsh has put that one in before it completes, but not in LBUFFER. What an
# earlier command of the line sets for the shell counts as well:
# `export RUSK_DB=x; rusk edit 1`. Nothing is asked when the line cannot tell:
# behind ssh or sudo, for a value that takes a command to run, after one that
# may not have been set (`false && export RUSK_DB=x; rusk edit 1`), or after a
# `cd` or anything else that may change what the database is. Its messages
# are not for the command line: a mistake in the config, or a $1 that an older
# rusk does not know.
_rusk_ask_list() {
    # `rusk_at`: in front of the name of the command, or what the name is
    local rusk_word rusk_call="" rusk_at=front rusk_export="" rusk_lost=""
    # `rusk_after`: what stands between this command and the one before it.
    # `rusk_maybe`: something was set behind a `&&`, so only if that was reached
    # `rusk_branch`: from here on a command may run later, or not at all
    local rusk_after=";" rusk_maybe="" rusk_branch="" rusk_moved=""
    # `rusk_moved`: the shell may be in another directory by then, or have got
    # other variables
    # `rusk_subs`: how much was set in front of each `(` that is open, and
    # `rusk_lost` and `rusk_moved` there
    local -a rusk_line rusk_vars rusk_aliases rusk_set rusk_subs
    rusk_line=(${(z)${:-"$PREBUFFER$LBUFFER"}})
    while (( ${#rusk_line} )); do
        rusk_word="${rusk_line[1]}"
        rusk_line[1]=()
        [[ "$rusk_word" == (then|else|elif|do|case|function|*'()') ]] && rusk_branch=1
        if (( ! ${#rusk_line} )) && [[ "$rusk_word" == *('`'|'$('|[\<\>=]'(')* ]]; then
            # The cursor is in a command of its own: `echo $(rusk edit 1`
            rusk_at=front rusk_call="" rusk_export="" rusk_vars=() rusk_aliases=()
            rusk_line=(${(z)rusk_word#*(\`|\$\(|[\<\>=]\()})
        elif [[ "$rusk_word" == (';'|'&'|'&&'|'||'|'|'|'|&'|'&|'|'&!'|'(') ]]; then
            # What stands in front of one command is not for the next one, but
            # with no command behind it, it is for the shell
            if [[ "$rusk_word" == (';'|'&&'|'||') && "$rusk_at" == (front|unknown) && -z "$rusk_call" ]]; then
                if [[ "${rusk_vars[*]}" == *RUSK_* ]]; then
                    [[ "$rusk_at" == unknown || -n "$rusk_branch" || "$rusk_after" == ('||'|'|'|'|&') ]] && rusk_lost=1
                    [[ "$rusk_after" == '&&' ]] && rusk_maybe=1
                fi
                [[ "$rusk_at" == front ]] && rusk_set+=("${rusk_vars[@]}")
            fi
            [[ "$rusk_word" == (';'|'||') && -n "$rusk_maybe" ]] && rusk_lost=1
            # `RUSK_DB=x && true &` sets it in the background only
            [[ "$rusk_word" == ('&'|'&|'|'&!') && "${rusk_set[*]}" == *RUSK_* ]] && rusk_lost=1
            [[ "$rusk_word" == '(' ]] && rusk_subs+=(${#rusk_set} "$rusk_lost" "$rusk_moved")
            rusk_after="$rusk_word"
            rusk_at=front rusk_call="" rusk_export="" rusk_vars=() rusk_aliases=()
        elif [[ "$rusk_word" == ')' ]] && (( ${#rusk_subs} )); then
            # What a subshell has set is gone with it, and where it went
            rusk_set=("${(@)rusk_set[1,${rusk_subs[-3]}]}")
            rusk_lost="${rusk_subs[-2]}" rusk_moved="${rusk_subs[-1]}"
            rusk_subs[-3,-1]=()
            rusk_at=other rusk_maybe=""
        elif [[ "$rusk_at" == unknown && ! "$rusk_word" =~ '^[A-Za-z_][A-Za-z0-9_]*[+]?=' ]]; then
            rusk_at=other
        elif [[ "$rusk_at" != (front|unknown) ]]; then
            # `unset RUSK_DB`, or `then export RUSK_DB=x`
            [[ "$rusk_at" == other && "$rusk_word" == *RUSK_* ]] && rusk_lost=1
        elif [[ "$rusk_word" == export ]]; then
            rusk_export=1
        elif [[ -n "$rusk_export" && "$rusk_word" =~ '^[A-Za-z_][A-Za-z0-9_]*$' ]]; then
            rusk_vars+=("export $rusk_word")
        elif [[ "$rusk_word" =~ '^[A-Za-z_][A-Za-z0-9_]*[+]?=' ]]; then
            [[ "$rusk_word" == *('`'|'$('|'${('|[\<\>=]'(')* ]] && rusk_at=unknown
            rusk_vars+=("$rusk_word")
            [[ -n "$rusk_export" ]] && rusk_vars+=("export ${rusk_word%%[+=]*}")
        elif [[ "$rusk_word" == rusk ]]; then
            rusk_at=rusk
        elif [[ -z "$rusk_call" ]] && (( ${+aliases[$rusk_word]} && ! ${rusk_aliases[(Ie)$rusk_word]} )); then
            rusk_aliases+=("$rusk_word")
            rusk_line=(${(z)aliases[$rusk_word]} "${rusk_line[@]}")
        elif [[ "$rusk_word" == (command|noglob|env|exec) ]]; then
            rusk_call+="$rusk_word "
        elif (( ! ${reswords[(Ie)$rusk_word]} )); then
            rusk_at=other
            # The default database is that of the directory, and a function may
            # export anything
            [[ "$rusk_word" == (cd|chdir|pushd|popd|source|.|eval|builtin) ]] \
                || [[ -o autocd && ( "$rusk_word" == (*/*|\~*) || -d "$rusk_word" ) ]] \
                || (( ${+functions[$rusk_word]} )) && rusk_moved=1
        fi
    done
    # Unless the command names a database that is the same one everywhere (`~+`,
    # `~-` and `~1` are not)
    [[ -n "$rusk_moved" && "${rusk_vars[*]}" != *RUSK_DB=(|\")(/|\~[^-+0-9]|\$HOME/)* ]] && rusk_lost=1
    [[ "$rusk_at" == rusk && -z "$rusk_lost" ]] && whence rusk >/dev/null || return
    (
        for rusk_word in "${rusk_set[@]}"; do
            eval "$rusk_word"
        done
        # The shell reads the quotes, the `~` and the `$HOME` of a value
        for rusk_word in "${rusk_vars[@]}"; do
            eval "$rusk_word; export ${rusk_word%%[+=]*}"
        done
        # zsh completes with them off, and puts one in when it reads a line
        setopt aliases
        eval "$rusk_call"'rusk list "$1"'
    ) 2>/dev/null </dev/null
}

# Sets REPLY to the text of task $1 from `rusk list --for-completion-lines`; fails
# when there is none. Each task is one line, `<id><TAB><text>`, with `\\`,
# `\n`, `\r` and `\t` escaped in the text: `printf %b` gives it back. REPLY
# rather than output: a command substitution would drop trailing newlines.
_rusk_get_task_text_raw() {
    local task_id="$1"
    local output=$(_rusk_ask_list --for-completion-lines)
    local line
    REPLY=""
    for line in "${(@f)output}"; do
        if [[ "$line" == "$task_id"$'\t'* ]]; then
            printf -v REPLY '%b' "${line#*$'\t'}"
            break
        fi
    done
    [[ -n "$REPLY" ]]
}

# Count how many IDs have been entered
_rusk_count_ids() {
    local count=0
    local i
    # Find rusk command index
    local rusk_idx=-1
    for ((i=1; i<=${#words[@]}; i++)); do
        if [[ "${words[i]}" == "rusk" ]]; then
            rusk_idx=$i
            break
        fi
    done
    # Start from word after command (rusk_idx + 2: skip "rusk" and command like "edit")
    # Stop before CURRENT (word being completed), matching bash COMP_CWORD semantics:
    # `rusk edit 5<TAB>` → count 0 → task text; `rusk edit 5 <TAB>` → count 1 → flags
    local start_idx=$((rusk_idx + 2))
    local end_idx=${CURRENT:-${#words[@]}}
    for ((i=start_idx; i<end_idx; i++)); do
        if [[ "${words[i]}" =~ ^[0-9,]+$ ]]; then
            ((count++))
        fi
    done
    echo $count
}

# add: task text before cursor (completed words only)
_rusk_add_has_task_text() {
    local rusk_idx=-1
    local i
    for ((i=1; i<=${#words[@]}; i++)); do
        if [[ "${words[i]}" == "rusk" ]]; then
            rusk_idx=$i
            break
        fi
    done
    [[ $rusk_idx -ge 1 ]] || return 1
    local cmd="${words[$((rusk_idx+1))]}"
    [[ "$cmd" == "add" || "$cmd" == "a" ]] || return 1
    local start=$((rusk_idx+2))
    [[ -n "$CURRENT" ]] || return 1
    local prev=""
    local w
    for ((i=start; i<CURRENT; i++)); do
        w="${words[i]}"
        [[ -n "$w" ]] || continue
        if [[ "$prev" == "-d" || "$prev" == "--date" || "$prev" == "-a" || "$prev" == "--after" ]]; then
            prev="$w"
            continue
        fi
        if [[ "$w" == "-d" || "$w" == "--date" || "$w" == "-a" || "$w" == "--after" ]]; then
            prev="$w"
            continue
        fi
        if [[ "$w" == -* ]]; then
            prev="$w"
            continue
        fi
        return 0
    done
    return 1
}

# After -d/--date: offer -h/--help only (new word after flag, or cursor still on -d/--date).
_rusk_add_help_after_date_only() {
    [[ "$prev" == "-d" || "$prev" == "--date" || "$prev" == "-a" || "$prev" == "--after" ]] && return 0
    if [[ "$cur" == "-d" || "$cur" == "--date" || "$cur" == "-a" || "$cur" == "--after" ]] && _rusk_add_has_task_text; then
        return 0
    fi
    return 1
}

# edit: at least one task id token (skips -d value)
_rusk_edit_has_task_id() {
    local rusk_idx=-1
    local i
    for ((i=1; i<=${#words[@]}; i++)); do
        if [[ "${words[i]}" == "rusk" ]]; then
            rusk_idx=$i
            break
        fi
    done
    [[ $rusk_idx -ge 1 ]] || return 1
    local sub="${words[$((rusk_idx+1))]}"
    [[ "$sub" == "edit" || "$sub" == "e" ]] || return 1
    local start=$((rusk_idx+2))
    local prev_w=""
    local w
    for ((i=start; i<CURRENT; i++)); do
        w="${words[i]}"
        [[ -n "$w" ]] || continue
        if [[ "$prev_w" == "-d" || "$prev_w" == "--date" || "$prev_w" == "-a" || "$prev_w" == "--after" ]]; then
            prev_w="$w"
            continue
        fi
        if [[ "$w" == "-d" || "$w" == "--date" || "$w" == "-a" || "$w" == "--after" ]]; then
            prev_w="$w"
            continue
        fi
        if [[ "$w" == -* ]]; then
            prev_w="$w"
            continue
        fi
        if [[ "$w" =~ ^[0-9,]+$ ]]; then
            return 0
        fi
        prev_w="$w"
    done
    return 1
}

_rusk_edit_help_after_date_only() {
    [[ "$prev" == "-d" || "$prev" == "--date" || "$prev" == "-a" || "$prev" == "--after" ]] && return 0
    if [[ "$cur" == "-d" || "$cur" == "--date" || "$cur" == "-a" || "$cur" == "--after" ]] && _rusk_edit_has_task_id; then
        return 0
    fi
    return 1
}

# The value flags of add/edit not on the line yet, in `reply`: -d/--date
# and -a/--after can each be given once, also as `--date=X` or `-dX`.
_rusk_unused_value_flags() {
    reply=()
    local rusk_i=-1 j a p="" have_d=0 have_a=0
    for ((j=1; j<=${#words[@]}; j++)); do
        if [[ "${words[j]}" == "rusk" ]]; then
            rusk_i=$j
            break
        fi
    done
    if [ $rusk_i -ge 0 ]; then
        for ((j=rusk_i+2; j<CURRENT; j++)); do
            a="${words[j]}"
            [[ -n "$a" ]] || continue
            if [[ "$p" == "-d" || "$p" == "--date" || "$p" == "-a" || "$p" == "--after" ]]; then
                p="$a"
                continue
            fi
            case "$a" in
                -d|--date|--date=*|-d?*) have_d=1 ;;
                -a|--after|--after=*|-a?*) have_a=1 ;;
            esac
            p="$a"
        done
    fi
    (( have_d )) || reply+=(-d --date)
    (( have_a )) || reply+=(-a --after)
}

_rusk_zsh_compadd_edit_flags() {
    if _rusk_edit_has_task_id; then
        local -a reply
        _rusk_unused_value_flags
        compadd -- "${reply[@]}" -h --help
    else
        compadd -- -h --help
    fi
}

# Offers the flags of list that can still be given: its own, and the ones rusk
# names, of keywords and of programs. Not the ones in front of the cursor, in
# either spelling; --json and the views rule each other out.
_rusk_zsh_compadd_list_flags() {
    local j word flag
    local -a gone offered
    local -A long
    long=(-c --compact -o --only -h --help)
    for ((j=rusk_idx+2; j<CURRENT; j++)); do
        word="${words[j]}"
        case "$word" in
            --json) gone+=(--json --compact --no-compact) ;;
            --compact|--no-compact) gone+=("$word" --json) ;;
            --*) gone+=("$word") ;;
            -*)
                # Short flags may share one dash: -co
                [[ "$word" == *c* ]] && gone+=(--compact --json)
                [[ "$word" == *o* ]] && gone+=(--only)
                [[ "$word" == *h* ]] && gone+=(--help)
                ;;
        esac
    done
    for flag in -c --compact --no-compact --json ${(f)"$(_rusk_ask_list --for-completion-flags)"} -h --help; do
        (( ${gone[(Ie)${long[$flag]:-$flag}]} )) || offered+=("$flag")
    done
    (( ${#offered} )) && compadd -- "${offered[@]}"
}

# Whether a `--` comes before the word under the cursor: every word after
# it is text, with nothing to offer.
_rusk_after_double_dash() {
    local j
    for ((j=rusk_idx+2; j<CURRENT; j++)); do
        [[ "${words[j]}" == "--" ]] && return 0
    done
    return 1
}

# Whether a `--json` comes before the word under the cursor.
_rusk_json_on_line() {
    local j
    for ((j=rusk_idx+1; j<CURRENT; j++)); do
        [[ "${words[j]}" == "--json" ]] && return 0
    done
    return 1
}

_rusk_main() {
    # Find rusk command index
    local rusk_idx=-1
    local i
    for ((i=1; i<=${#words[@]}; i++)); do
        if [[ "${words[i]}" == "rusk" ]]; then
            rusk_idx=$i
            break
        fi
    done
    
    # The first word after "rusk" is a command (or a flag of rusk itself),
    # a command typed in full too: Tab ends the word, the next Tab offers
    # what follows it.
    if [ $rusk_idx -ge 0 ] && [ -n "$CURRENT" ] && [ "$CURRENT" -eq $((rusk_idx + 1)) ] 2>/dev/null; then
        case "${words[CURRENT]}" in
            -*) compadd -- -h --help -V --version --json ;;
            *) compadd add edit mark rm list last search restore gen serve sync completions help a e m l s r g c ;;
        esac
        return
    fi
    _rusk_after_double_dash && return
    
    # Get command (word after rusk)
    local cmd=""
    if [ $rusk_idx -ge 0 ] && [ $((rusk_idx + 1)) -le ${#words[@]} ]; then
        cmd="$words[$((rusk_idx + 1))]"
    fi
    
    local prev=""
    local cur=""
    
    if [ -n "$CURRENT" ] && [ "$CURRENT" -gt 1 ] 2>/dev/null; then
        prev="$words[$((CURRENT-1))]"
    fi
    if [ -n "$CURRENT" ] && [ "$CURRENT" -le ${#words[@]} ] 2>/dev/null; then
        cur="$words[$CURRENT]"
    fi
    
    case "$cmd" in
        add|a)
            if _rusk_add_help_after_date_only; then
                if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                    compadd -- -h --help
                fi
            elif [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                if _rusk_json_on_line; then
                    compadd -- -h --help
                elif _rusk_add_has_task_text; then
                    local -a reply
                    _rusk_unused_value_flags
                    compadd -- "${reply[@]}" -h --help
                elif (( CURRENT == rusk_idx + 2 )); then
                    # --json takes the tasks from standard input: nothing else goes with it
                    compadd -- --json -h --help
                else
                    compadd -- -h --help
                fi
            fi
            ;;
            
        edit|e)
            if _rusk_edit_help_after_date_only; then
                if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                    compadd -- -h --help
                fi
            # Support completion without a space after ID: `rusk edit <id><TAB>`
            elif [[ "$cur" =~ ^[0-9]+$ ]] && [[ ("$prev" == "edit" || "$prev" == "e") ]]; then
                local count_ids=$(_rusk_count_ids)
                if [ "$count_ids" -eq 0 ]; then
                    if _rusk_get_task_text_raw "$cur"; then
                        local raw_text="$REPLY"
                        # Quote only when needed; do not escape plain spaces.
                        local quoted_text="$(_rusk_quote_text "$raw_text")"
                        # A text that starts with `-` would be read as options: after `--` rusk takes it as text.
                        [[ "$raw_text" == -* ]] && quoted_text="-- ${quoted_text}"
                        # Do not assign to BUFFER in zsh completion: it's read-only in real completion context.
                        # Instead, return a completion candidate that includes the ID plus the quoted task text.
                        local completion_value="${cur} ${quoted_text}"
                        reply=()
                        # In real completion context, `compadd` will insert the value into the buffer.
                        # In our unit tests, `compadd` may be disallowed (no completion context), so we
                        # keep `reply` as the runtime evidence for what would be inserted.
                        # -Q helps zsh insert the candidate as-is (instead of backslash-escaped spaces)
                        compadd -Q -S '' -- "$completion_value" 2>/dev/null || reply=("$completion_value")
                        return 0
                    fi
                fi
            elif [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                _rusk_zsh_compadd_edit_flags
            fi
            # No task ID completion for edit
            ;;
            
        mark|m)
            if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                compadd -- -p --priority -h --help
            fi
            ;;

        rm)
            # Ids (never offered) or a word, `done` or `all`; `--older`/`--newer`
            # go with a word, `--yes` with both. The words are offered until
            # one of them, or an id, is on the line (the words before the one
            # being completed, as above).
            if [[ "$prev" == "--older" || "$prev" == "--newer" ]]; then
                # Free-form value (an age or a date): no candidates
                :
            elif [[ -z "$cur" ]] || [[ "$cur" == -* ]] || [[ "done" == "$cur"* ]] || [[ "all" == "$cur"* ]]; then
                local has_word=0 rm_i
                local rm_end=${CURRENT:-${#words[@]}}
                for ((rm_i=1; rm_i<rm_end; rm_i++)); do
                    [[ "${words[rm_i]}" == "done" || "${words[rm_i]}" == "all" ]] && has_word=1
                done
                if (( has_word )); then
                    compadd -- --older --newer --yes -y --help -h
                elif [[ "$(_rusk_count_ids)" -gt 0 ]]; then
                    compadd -- --yes -y --help -h
                else
                    compadd -- done all --older --newer --yes -y --help -h
                fi
            fi
            ;;

        list|l)
            if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                _rusk_zsh_compadd_list_flags
            fi
            ;;
        search|s)
            if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                compadd -- --id -h --help
            fi
            ;;
        last|restore|r)
            if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                compadd -- -h --help
            fi
            ;;

        gen|g)
            if [[ "$prev" == "-o" || "$prev" == "--output" ]]; then
                # Output value is a file path: use compsys file completion when available
                if [[ "$cur" != -* ]] && (( $+functions[_files] )); then
                    _files 2>/dev/null
                fi
            elif [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                compadd -- -o --output -h --help
            fi
            ;;

        serve)
            if [[ "$prev" == "--host" || "$prev" == "--port" ]]; then
                # Free-form value: no candidates
                :
            elif [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                compadd -- --host --port -h --help
            fi
            ;;

        sync)
            local saw_dir=0
            for ((i=rusk_idx+2; i<=${#words[@]}; i++)); do
                if [[ "${words[i]}" == "push" || "${words[i]}" == "pull" ]]; then
                    saw_dir=1
                    break
                fi
            done
            if (( saw_dir )); then
                if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                    compadd -- --force -h --help
                fi
            else
                compadd -- push pull -h --help
            fi
            ;;

        completions|c)
            local saw_inst=0
            # Do not redeclare `local i` here: a second `local i` in the same function can make
            # zsh print the previous value to stdout during completion (corrupts the command line).
            for ((i=rusk_idx+2; i<CURRENT; i++)); do
                if [[ "${words[i]}" == "install" || "${words[i]}" == "show" ]]; then
                    saw_inst=1
                    break
                fi
            done
            if (( saw_inst )); then
                local -a all_shells=("bash" "zsh" "fish" "nu" "powershell" "elvish" "xonsh")
                local -a selected_shells=()
                local install_idx=-1
                for ((i=1; i<CURRENT; i++)); do
                    if [[ "${words[i]}" == "install" || "${words[i]}" == "show" ]]; then
                        install_idx=$i
                        break
                    fi
                done
                # The word under the cursor is still being typed: not a given shell
                if (( install_idx > 0 )); then
                    for ((i=install_idx+1; i<CURRENT; i++)); do
                        local w="${words[i]}"
                        for sh in "${all_shells[@]}"; do
                            if [[ "$w" == "$sh" ]]; then
                                selected_shells+=("$w")
                            fi
                        done
                    done
                fi
                local -a remaining_shells=()
                for sh in "${all_shells[@]}"; do
                    local found=0
                    for sel in "${selected_shells[@]}"; do
                        if [[ "$sh" == "$sel" ]]; then
                            found=1
                            break
                        fi
                    done
                    if (( ! found )); then
                        remaining_shells+=("$sh")
                    fi
                done
                if [[ -z "$cur" ]]; then
                    if [ ${#remaining_shells[@]} -gt 0 ]; then
                        compadd -- "${remaining_shells[@]}" -h --help
                    else
                        compadd -- -h --help
                    fi
                elif [[ "$cur" == -* ]]; then
                    compadd -- -h --help
                elif [ ${#remaining_shells[@]} -gt 0 ]; then
                    compadd -- "${remaining_shells[@]}"
                fi
            else
                compadd -- install show -h --help
            fi
            ;;

        --json|[0-9]*)
            # Task ids in place of the command (never offered), --json with
            # them; once it is on the line, help only.
            if [[ -z "$cur" ]] || [[ "$cur" == -* ]]; then
                if _rusk_json_on_line; then
                    compadd -- -h --help
                else
                    compadd -- --json -h --help
                fi
            fi
            ;;

        help)
            # `rusk help <command> [<subcommand>]`, nothing more.
            case $((CURRENT - rusk_idx)) in
                2) compadd add edit mark rm list last search restore gen serve sync completions ;;
                3)
                    case "${words[rusk_idx + 2]}" in
                        sync) compadd push pull ;;
                        completions) compadd install show ;;
                    esac
                    ;;
            esac
            ;;
    esac
}

if [[ -z ${_RUSK_ZSH_SKIP_ENTRY:-} ]]; then
  _rusk_main "$@"
fi

_rusk() {
  _rusk_main "$@"
}
