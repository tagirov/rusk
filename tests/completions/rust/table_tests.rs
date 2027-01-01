//! The completion scripts of all seven shells against one table of cases
//! (`tests/completions/cases.txt`, REVIEW №145): the shell suites next to
//! it checked little more than that a function exists. A shell that is not
//! installed is skipped (said on stderr: `--nocapture` shows it). The
//! scripts run in a [`common::Sandbox`] — its home, config and one-task
//! database, in a debug and a release build alike — with the `rusk` of
//! this build first in PATH, and without the `rusk-*` programs of whoever
//! runs the tests: `rusk list <Tab>` offers a flag for some of those.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::common;

struct Shell {
    /// The program, and what a case calls the shell.
    name: &'static str,
    version_arg: &'static str,
    /// What it takes before the file it is to run.
    args: &'static [&'static str],
    /// Its script in `completions/`.
    script: &'static str,
}

/// The shells of the table.
const SHELLS: &[Shell] = &[
    Shell { name: "bash", version_arg: "--version", args: &["--norc", "--noprofile"], script: "rusk.bash" },
    Shell { name: "zsh", version_arg: "--version", args: &["-f"], script: "rusk.zsh" },
    Shell { name: "fish", version_arg: "--version", args: &["-N"], script: "rusk.fish" },
    Shell { name: "nu", version_arg: "--version", args: &["--no-config-file"], script: "rusk.nu" },
    Shell {
        name: "pwsh",
        version_arg: "-Version",
        args: &["-NoProfile", "-NonInteractive", "-File"],
        script: "rusk.ps1",
    },
    Shell { name: "elvish", version_arg: "-version", args: &[], script: "rusk.elv" },
    Shell { name: "xonsh", version_arg: "--version", args: &["--no-rc"], script: "rusk.xsh" },
];

/// The config the table runs with: two keywords for `rusk list` to have
/// flags of, one of them in another script, and a mistake, about which rusk
/// warns whoever calls it.
const CONFIG: &str = "keywords = TODO СРОЧНО\nno such setting\n";

/// How long one shell may take for the whole table.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Printed on stderr by a batch script whose shell may have complained there
/// itself by then: only what follows counts.
const BEGINS: &str = "-- the batch script begins --";

/// One line of the table.
struct Case {
    line: String,
    candidates: BTreeSet<String>,
}

/// The candidates of a case: separated by spaces; one that holds spaces is
/// written in double quotes.
fn candidates(field: &str) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    let mut rest = field.trim();
    while !rest.is_empty() {
        let (candidate, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').expect("an unclosed quote in the table"),
            None => rest.split_once(' ').unwrap_or((rest, "")),
        };
        all.insert(candidate.to_string());
        rest = after.trim_start();
    }
    all
}

/// The cases for `shell`: the general ones, with the ones that name it in
/// their place, and the ones only it has. A shell a row names must be one
/// of [`SHELLS`] (`powershell` is `pwsh`): a misspelled one would leave the
/// row out in silence.
fn cases_for(shell: &str) -> Vec<Case> {
    let table = std::fs::read_to_string(repository().join("tests/completions/cases.txt")).unwrap();
    let mut general: Vec<Case> = Vec::new();
    let mut special: Vec<Case> = Vec::new();
    for (n, row) in table.lines().enumerate() {
        if row.starts_with('#') || row.trim().is_empty() {
            continue;
        }
        let mut fields = row.split('|');
        let line = fields.next().unwrap().to_string();
        let case = Case {
            candidates: candidates(fields.next().expect("a case needs its candidates")),
            line,
        };
        let into = match fields.next() {
            Some(shells) => {
                let names: Vec<&str> = shells
                    .split(',')
                    .map(|name| match name.trim() {
                        "powershell" => "pwsh",
                        name => name,
                    })
                    .collect();
                for name in &names {
                    assert!(SHELLS.iter().any(|s| s.name == *name), "cases.txt:{}: no shell {name:?}", n + 1);
                }
                if !names.contains(&shell) {
                    continue;
                }
                &mut special
            }
            None => &mut general,
        };
        assert!(!into.iter().any(|c| c.line == case.line), "cases.txt:{}: {:?} twice", n + 1, case.line);
        into.push(case);
    }
    for case in special {
        match general.iter_mut().find(|c| c.line == case.line) {
            Some(general) => general.candidates = case.candidates,
            None => general.push(case),
        }
    }
    // `rusk list` has the flags its features give it: a build without them
    // answers as an older rusk does.
    let mut missing: Vec<&str> = Vec::new();
    if !cfg!(feature = "keywords") {
        missing.extend(["--todo", "--срочно"]);
    }
    if !cfg!(feature = "plugins") {
        missing.push("--x");
    }
    if !cfg!(any(feature = "keywords", feature = "plugins")) {
        missing.extend(["-o", "--only"]);
    }
    for case in general.iter_mut().filter(|c| c.line.contains("rusk l")) {
        case.candidates.retain(|c| !missing.contains(&c.as_str()));
    }
    general
}

/// The cases of a list like the table's, one per line.
#[cfg(unix)]
fn cases(rows: &str) -> Vec<Case> {
    rows.lines()
        .map(|row| {
            let (line, offered) = row.trim_start().split_once('|').unwrap();
            Case { line: line.to_string(), candidates: candidates(offered) }
        })
        .collect()
}

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Whether `program` runs here at all.
pub(crate) fn installed(program: &str, arg: &str) -> bool {
    Command::new(program)
        .arg(arg)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The words of a command line; a line that ends with a space ends with an
/// empty word.
fn words(line: &str) -> Vec<&str> {
    line.split(' ').collect()
}

fn single_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// A script that prints, for every case, `<index>\t<candidates, each
/// followed by \x1f>` on a line of its own. What else a script prints —
/// on stdout or stderr — reaches the terminal of whoever presses Tab, so
/// nothing of it is thrown away here. The lines `first` are what the user's
/// own file has: in Elvish they may name the module, `rusk:`, and go after it.
fn batch_script(shell: &str, script: &Path, first: &str, cases: &[Case]) -> String {
    let script = script.display();
    let mut out = if shell == "elvish" { String::new() } else { first.to_string() };
    match shell {
        "bash" => {
            // Behind sudo it is the bash-completion package that calls the
            // script, as if the line began with the words after it.
            out.push_str(&format!("source '{script}'\n_comp_command_offset() {{ _rusk_completion; }}\n"));
            for (i, case) in cases.iter().enumerate() {
                let (call, line) = match case.line.strip_prefix("sudo ") {
                    Some(line) => ("_comp_command_offset", line),
                    None => ("_rusk_completion", case.line.as_str()),
                };
                let w = words(line);
                let quoted: Vec<String> = w.iter().map(|w| single_quoted(w)).collect();
                out.push_str(&format!(
                    "COMP_WORDS=({}); COMP_CWORD={}; COMP_LINE={}; COMP_POINT=${{#COMP_LINE}}; COMPREPLY=(); \
                     {call}; printf '{i}\\t'; printf '%s\\x1f' \"${{COMPREPLY[@]}}\"; echo\n",
                    quoted.join(" "),
                    w.len() - 1,
                    single_quoted(line)
                ));
            }
        }
        "zsh" => {
            // `compadd` works only inside the completion system. What the
            // script hands to it is collected and filtered the way compadd
            // filters: by `$PREFIX`, the word under the cursor as the
            // shell has it — not by `words`, which a script may change —
            // unless `-U` says not to. Options that take an argument skip
            // it; `-a` names arrays.
            // Sourced to define the functions only, not to run once.
            out.push_str(&format!("_RUSK_ZSH_SKIP_ENTRY=1 source '{script}'\n"));
            out.push_str(
                "compadd() { local unfiltered=0 arrays=0 c; local -a got; \
                   while (( $# )); do case $1 in \
                     --) shift; break;; \
                     -[PSpsIiWdJVXxrRMFEOAD]) shift 2;; \
                     -[PSpsIiWdJVXxrRMFEOAD]*) shift;; \
                     -U) unfiltered=1; shift;; \
                     -a) arrays=1; shift;; \
                     -[QfeqnlkC12]) shift;; \
                     *) break;; \
                   esac; done; \
                   if (( arrays )); then for c in \"$@\"; do got+=(\"${(@P)c}\"); done; else got=(\"$@\"); fi; \
                   for c in \"${got[@]}\"; do \
                     if (( unfiltered )) || [[ $c == ${PREFIX}* ]]; then candidates+=(\"$c\"); fi; \
                   done; }\n",
            );
            // `words` are those of the command under the cursor, with an
            // alias put in; only LBUFFER is the line as it was typed.
            out.push_str(
                "put_in() { local w; for w in \"$@\"; do \
                   if [[ $w != rusk ]] && (( ${+aliases[$w]} )); then put_in ${(z)aliases[$w]}; else words+=(\"$w\"); fi; \
                 done; }\n",
            );
            for (i, case) in cases.iter().enumerate() {
                let ends = ["; ", "& ", "| ", "$("].iter().filter_map(|end| case.line.rfind(end).map(|at| at + end.len()));
                // One that is closed again is a part of the command.
                let ends = ends.filter(|&at| !case.line[..at].ends_with('(') || !case.line[at..].contains(')'));
                let w = words(&case.line[ends.max().unwrap_or(0)..]);
                let quoted: Vec<String> = w.iter().map(|w| single_quoted(w)).collect();
                out.push_str(&format!(
                    "() {{ local -a words candidates; put_in {}; local CURRENT=${{#words}}; \
                     local PREFIX=${{words[CURRENT]}} SUFFIX=''; local LBUFFER={}; \
                     _rusk; printf '{i}\\t'; printf '%s\\x1f' \"${{candidates[@]}}\"; echo }}\n",
                    quoted.join(" "),
                    single_quoted(&case.line)
                ));
            }
        }
        "fish" => {
            out.push_str(&format!("source '{script}'\n"));
            for (i, case) in cases.iter().enumerate() {
                out.push_str(&format!(
                    "printf '{i}\\t'; for c in (complete -C {}); printf '%s\\x1f' (string split -f1 \\t -- $c); end; echo\n",
                    single_quoted(&case.line)
                ));
            }
        }
        "nu" => {
            out.push_str(&format!("use '{script}' *\n["));
            for case in cases {
                let spans: Vec<String> = words(&case.line)
                    .iter()
                    .map(|w| serde_json::to_string(w).unwrap())
                    .collect();
                out.push_str(&format!("[{}] ", spans.join(" ")));
            }
            out.push_str(
                "] | enumerate | each {|case| $\"($case.index)\\t(rusk-completions-main $case.item | get value | each {|v| $v + (char -u '1f')} | str join)\" } | str join \"\\n\" | print\n",
            );
        }
        "pwsh" => {
            // The rows are written as UTF-8 by hand: the console's encoding,
            // on Windows a code page, may lack a letter of theirs.
            out.push_str(&format!(
                ". '{script}'\n\
                 $stdout = [Console]::OpenStandardOutput()\n\
                 function row($text) {{ $bytes = [Text.Encoding]::UTF8.GetBytes($text + \"`n\"); \
                   $stdout.Write($bytes, 0, $bytes.Length); $stdout.Flush() }}\n",
            ));
            for (i, case) in cases.iter().enumerate() {
                let line = case.line.replace('\'', "''");
                // Where a script offers nothing, PowerShell offers the
                // file names of the current directory; those are its own,
                // not the script's, and are left out.
                out.push_str(&format!(
                    "$r = TabExpansion2 -inputScript '{line}' -cursorColumn {}; \
                     $m = $r.CompletionMatches | Where-Object {{ $_.ResultType -notin 'ProviderItem', 'ProviderContainer' }}; \
                     row ('{i}' + \"`t\" + (($m.CompletionText | ForEach-Object {{ $_ + [char]0x1f }}) -join ''))\n",
                    case.line.encode_utf16().count()
                ));
            }
        }
        "elvish" => {
            // `edit:` is there in an interactive session only: the script
            // is evaluated with a stand-in, which keeps the completer it
            // sets. Elvish matches what a completer gives against the word
            // under the cursor; so does `row`.
            out.push_str(&format!(
                "use str\n\
                 var completion: = (ns [&arg-completer=[&]])\n\
                 var edit: = (ns [&completion:=$completion: &complete-filename~={{|cur| put $cur*[nomatch-ok]}} \
                   &complex-candidate~={{|stem &code-suffix='' &display=''| put $stem(str:trim-right $code-suffix ' ')}}])\n\
                 var rusk: = (ns [&])\n\
                 eval (slurp < '{script}') &ns=(ns [&edit:=$edit:]) &on-end={{|ns| set rusk: = $ns }}\n\
                 {first}\
                 fn row {{|i @line| print $i\"\\t\"; $completion:arg-completer[rusk] $@line | \
                   each {{|c| if (str:has-prefix $c $line[-1]) {{ print $c\"\\x1f\" }} }}; echo }}\n",
            ));
            for (i, case) in cases.iter().enumerate() {
                let quoted: Vec<String> =
                    words(&case.line).iter().map(|w| format!("'{}'", w.replace('\'', "''"))).collect();
                out.push_str(&format!("row {i} {}\n", quoted.join(" ")));
            }
        }
        "xonsh" => {
            // Through all of xonsh's completers, so that a case fails when
            // the script leaves the word to them (they know file names).
            // A finished word comes with the space after it. An older xonsh
            // on a newer Python warns that what it uses itself will be gone,
            // when it starts and whenever it parses.
            out.push_str(&format!(
                "import sys, warnings\n\
                 warnings.filterwarnings('ignore', message='.*removed in Python')\n\
                 print('{BEGINS}', file=sys.stderr)\n\
                 source r'{script}'\n\
                 _rusk_register()\n\
                 from xonsh.completer import Completer\n\
                 def row(i, line):\n    \
                     found, _ = Completer().complete_line(line)\n    \
                     print(str(i) + '\\t' + ''.join(str(c).rstrip(' ') + '\\x1f' for c in found))\n\n"
            ));
            for (i, case) in cases.iter().enumerate() {
                out.push_str(&format!("row({i}, {})\n", serde_json::to_string(&case.line).unwrap()));
            }
        }
        _ => unreachable!(),
    }
    out
}

/// `command`'s output, or `None` when it does not end within [`TIMEOUT`]
/// (it is killed then): a script that waits for input must not hang the
/// test run.
fn output_within(mut command: Command) -> Option<std::process::Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).map(|_| bytes)
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Some(std::process::Output {
        status,
        stdout: out.join().unwrap().unwrap(),
        stderr: err.join().unwrap().unwrap(),
    })
}

/// The PATH of whoever runs the tests, without the directories that hold a
/// program called `rusk-<something>`, or one that `left_out` names.
fn path_without_plugins(left_out: &[&str]) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| {
            let Ok(entries) = std::fs::read_dir(dir) else { return false };
            !entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                name.starts_with("rusk-") || left_out.contains(&name.as_str())
            })
        })
        .collect()
}

/// `program` as an absolute path: its directory may not be in the PATH it is
/// given.
fn located(program: &str) -> PathBuf {
    let file = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
        .unwrap_or_else(|| program.into())
}

/// Runs the cases in `shell` in the sandbox, with that PATH; what is wrong.
fn wrong_answers(shell: &Shell, cases: &[Case], sb: &common::Sandbox, path: &[PathBuf]) -> Vec<String> {
    wrong_answers_after("", shell, cases, sb, path)
}

/// [`wrong_answers`] in a shell that has run the lines `first`.
fn wrong_answers_after(
    first: &str,
    shell: &Shell,
    cases: &[Case],
    sb: &common::Sandbox,
    path: &[PathBuf],
) -> Vec<String> {
    let name = shell.name;
    let batch = batch_script(name, &repository().join("completions").join(shell.script), first, cases);
    // `pwsh -File` takes a file only by its extension on Windows.
    let file = sb.path().join(format!("cases.{}", if name == "pwsh" { "ps1" } else { name }));
    std::fs::write(&file, batch).unwrap();
    let config = sb.path().join("rusk.conf");
    std::fs::write(&config, CONFIG).unwrap();
    // For the cases that take a file name.
    std::fs::write(sb.path().join("page.html"), "").unwrap();

    let template = sb.cmd();
    let mut command = Command::new(located(name));
    for (key, value) in template.get_envs() {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    common::shell_at_home_in(&mut command, &sb.path().join("home"));
    let path: OsString = std::env::join_paths(path).unwrap();
    command.args(shell.args).arg(&file).env("PATH", path).env("RUSK_CONFIG", config).current_dir(sb.path());
    let Some(output) = output_within(command) else {
        return vec![format!("{name}: the table did not finish within {TIMEOUT:?}")];
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.split_once(BEGINS).map_or(&*stderr, |(_, after)| after);
    let mut wrong = Vec::new();
    if !stderr.trim().is_empty() {
        wrong.push(format!("{name}: printed on stderr: {}", stderr.trim()));
    }
    let mut got: HashMap<usize, Vec<String>> = HashMap::new();
    for row in stdout.lines() {
        match row.split_once('\t').and_then(|(index, candidates)| Some((index.parse::<usize>().ok()?, candidates))) {
            Some((index, candidates)) => {
                let offered = candidates.split('\x1f').filter(|c| !c.is_empty()).map(str::to_string).collect();
                got.insert(index, offered);
            }
            None => wrong.push(format!("{name}: printed {row:?} (on the user's terminal)")),
        }
    }
    for (i, case) in cases.iter().enumerate() {
        let Some(offered) = got.get(&i) else {
            wrong.push(format!("{name}: {:?} gave no answer", case.line));
            continue;
        };
        let set: BTreeSet<String> = offered.iter().cloned().collect();
        if set.len() != offered.len() {
            wrong.push(format!("{name}: {:?} offered {offered:?}, some twice", case.line));
        } else if set != case.candidates {
            wrong.push(format!("{name}: {:?} offered {set:?}, expected {:?}", case.line, case.candidates));
        }
    }
    wrong
}

/// The shells of the table that are installed; the others are named on
/// stderr.
fn shell(name: &str) -> Option<&'static Shell> {
    let shell = SHELLS.iter().find(|s| s.name == name).unwrap();
    if installed(shell.name, shell.version_arg) {
        return Some(shell);
    }
    eprintln!("{name} is not installed: its completions are not tested");
    None
}

/// Runs the table in the shell called `name`, when it is installed.
fn completes_every_case(name: &str) {
    let Some(shell) = shell(name) else { return };
    // What `rusk list --for-completion-lines` gives the scripts: the tasks
    // of the sandbox's database, whichever build answers.
    let sb = common::Sandbox::with_db(r#"[{"id":1,"text":"buy milk"}]"#);
    // The one program the table knows: `rusk list --x`. Nothing starts it.
    let programs = sb.path().join("on-path");
    let x = programs.join(if cfg!(windows) { "rusk-list-x.cmd" } else { "rusk-list-x" });
    std::fs::create_dir(&programs).unwrap();
    std::fs::write(&x, "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&x, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let rusk = common::require_rusk_bin().unwrap();
    let mut path = vec![rusk.parent().unwrap().to_path_buf(), programs];
    path.extend(path_without_plugins(&[]));
    let wrong = wrong_answers(shell, &cases_for(name), &sb, &path);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
#[cfg(unix)]
fn bash_completes_every_case_of_the_table() {
    completes_every_case("bash");
}

#[test]
#[cfg(unix)]
fn zsh_completes_every_case_of_the_table() {
    completes_every_case("zsh");
}

#[test]
#[cfg(unix)]
fn fish_completes_every_case_of_the_table() {
    completes_every_case("fish");
}

#[test]
fn nu_completes_every_case_of_the_table() {
    completes_every_case("nu");
}

#[test]
fn powershell_completes_every_case_of_the_table() {
    completes_every_case("pwsh");
}

#[test]
fn elvish_completes_every_case_of_the_table() {
    completes_every_case("elvish");
}

#[test]
fn xonsh_completes_every_case_of_the_table() {
    completes_every_case("xonsh");
}

/// Runs `answers`, what is wrong with a shell, for every installed shell of
/// the table, all at the same time.
#[cfg(unix)]
fn in_every_shell(answers: impl Fn(&Shell) -> Vec<String> + Sync) {
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let running: Vec<_> = SHELLS
            .iter()
            .filter_map(|s| shell(s.name))
            .map(|shell| scope.spawn(|| answers(shell)))
            .collect();
        running.into_iter().flat_map(|shell| shell.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A script goes on with whatever rusk is there: one from before the flag it
/// asks with, or none at all.
#[test]
#[cfg(unix)]
fn a_rusk_that_does_not_answer_leaves_the_flags_list_always_had() {
    let list = cases(
        "rusk list |-h --help -c --compact --no-compact --json\n\
         rusk l --no|--no-compact\n\
         rusk list --json |-h --help",
    );
    in_every_shell(|shell| {
        let sb = common::Sandbox::new();
        sb.add_program("rusk", "#!/bin/sh\necho \"error: unexpected argument '$2' found\" >&2\nexit 2\n");
        let mut path = vec![sb.programs_dir()];
        path.extend(path_without_plugins(&[]));
        let mut wrong = wrong_answers(shell, &list, &sb, &path);
        // GNU `which` says on stderr that it found nothing; others are silent.
        let none = common::Sandbox::new();
        none.add_program("which", "#!/bin/sh\necho \"which: no $1 in ($PATH)\" >&2\nexit 1\n");
        let mut path = vec![none.programs_dir()];
        path.extend(path_without_plugins(&["rusk"]));
        wrong.extend(wrong_answers(shell, &list, &none, &path));
        wrong
    });
}

/// Every Tab waits for it, so rusk is asked once, and only where a flag of
/// `rusk list` is completed.
#[test]
#[cfg(unix)]
fn rusk_is_asked_once_and_for_the_flags_of_list_only() {
    let elsewhere = cases(
        "rusk -|-h --help -V --version --json\n\
         rusk list|list\n\
         rusk list x|\n\
         rusk list -- -|\n\
         rusk last -|-h --help\n\
         rusk search -|-h --help --id\n\
         rusk 1 -|-h --help --json\n\
         rusk list --o|--one",
    );
    in_every_shell(|shell| {
        let sb = common::Sandbox::new();
        let asked = sb.path().join("asked");
        sb.add_program("rusk", &format!("#!/bin/sh\necho \"$*\" >> '{}'\necho --one\n", asked.display()));
        let mut path = vec![sb.programs_dir()];
        path.extend(path_without_plugins(&[]));
        let mut wrong = wrong_answers(shell, &elsewhere, &sb, &path);
        let asked = std::fs::read_to_string(asked).unwrap_or_default();
        if asked != "list --for-completion-flags\n" {
            wrong.push(format!("{}: asked rusk {asked:?}", shell.name));
        }
        wrong
    });
}

/// The variables in front of the command are for the rusk that is asked too.
/// (PowerShell and Elvish have no such thing. bash and nu do not tell a
/// completer of them; their scripts take a RUSK_DB they are given.)
#[test]
#[cfg(unix)]
fn the_variables_in_front_of_the_command_are_those_of_the_rusk_asked() {
    in_every_shell(|shell| {
        // `page.html` is in the directory the shell runs in.
        let lines = match shell.name {
            "zsh" | "fish" => {
                "RUSK_DB=other rusk list --o|--other\n\
                 RUSK_CONFIG=page.html rusk list --p|--page.html\n\
                 RUSK_CONFIG=~/own.conf RUSK_DB=other rusk list --o|--other --own.conf\n\
                 RUSK_CONFIG=\"$HOME/own.conf\" rusk list --o|--own.conf\n\
                 RUSK_CONFIG= rusk list --rusk|"
            }
            "bash" | "nu" => "RUSK_DB=other rusk list --o|--other",
            "xonsh" => {
                "$RUSK_DB='other' rusk list --o|--other\n\
                 $RUSK_CONFIG='page.html' rusk list --p|--page.html"
            }
            _ => return Vec::new(),
        };
        let sb = common::Sandbox::new();
        sb.add_program("rusk", "#!/bin/sh\necho \"--$RUSK_DB\"\necho \"--${RUSK_CONFIG##*/}\"\n");
        let mut path = vec![sb.programs_dir()];
        path.extend(path_without_plugins(&[]));
        wrong_answers(shell, &cases(lines), &sb, &path)
    });
}

/// zsh tells a completer the words of the command, not what stands in front of
/// it. That is in the line: the variables of this command, not of an earlier
/// one, and those of an alias. The text is offered when the line tells whose it
/// is, and a Tab runs nothing of the line to find out.
#[test]
#[cfg(unix)]
fn zsh_reads_in_the_line_which_database_it_is() {
    let Some(shell) = shell("zsh") else { return };
    let sb = common::Sandbox::new();
    sb.add_program(
        "rusk",
        "#!/bin/sh\nprintf '1\\tdb %s conf %s\\n' \"${RUSK_DB##*/}\" \"${RUSK_CONFIG##*/}\"\n",
    );
    let mut path = vec![sb.programs_dir()];
    path.extend(path_without_plugins(&[]));
    let (plain, other, work) =
        ("1 db tasks.json conf rusk.conf", "1 db other conf rusk.conf", "1 db work conf rusk.conf");
    let alias = "NAME=tasks\nwork() { export RUSK_DB=work }\nalias rw='RUSK_DB=~/work rusk' rr=rw rr2='cd /; rr' rw2='noglob rw'\n";
    let function = "rusk() { RUSK_DB=work command rusk \"$@\"; }\n";
    let autocd = "setopt autocd\n";
    let tables: [(&str, &[(&str, &str)]); 3] = [
        (
            alias,
            &[
                ("rusk edit 1", plain),
                ("RUSK_DB=other rusk edit 1", other),
                ("RUSK_DB=other rusk list; rusk edit 1", plain),
                ("RUSK_CONFIG=other rusk list && rusk edit 1", plain),
                ("RUSK_DB=other rusk add --json & rusk edit 1", plain),
                ("rusk 1 --json | RUSK_DB=other rusk add --json || rusk edit 1", plain),
                ("RUSK_DB=work rusk list; RUSK_DB=other rusk edit 1", other),
                ("if RUSK_DB=other rusk edit 1", other),
                ("(RUSK_DB=other rusk edit 1", other),
                ("RUSK_DB=work; X=1 RUSK_DB=other command rusk edit 1", other),
                ("env RUSK_DB=other rusk edit 1", other),
                ("RUSK_DB=work RUSK_DB=other rusk edit 1", other),
                ("RUSK_DB=~/my/other rusk edit 1", other),
                ("RUSK_DB=\"$HOME/my $NAME\" rusk edit 1", "1 db my tasks conf rusk.conf"),
                ("RUSK_DB='my $NAME' rusk edit 1", "1 'db my $NAME conf rusk.conf'"),
                ("RUSK_CONFIG=\"$HOME/$NAME\" rusk edit 1", "1 db tasks.json conf tasks"),
                ("rw edit 1", work),
                ("RUSK_DB=other rw edit 1", work),
                ("rr edit 1", work),
                ("rr2 edit 1", work),
                ("rw list; rusk edit 1", plain),
                ("rusk edit rw; rusk edit 1", plain),
                // What the line sets for the shell is there for a later command.
                ("export RUSK_DB=other; rusk edit 1", other),
                ("RUSK_DB=other && rusk edit 1", other),
                ("(export RUSK_DB=other); rusk edit 1", plain),
                ("list && export RUSK_DB=other && rusk edit 1", other),
                ("(export RUSK_DB=other; true); rusk edit 1", plain),
                ("export RUSK_DB=other; (true); rusk edit 1", other),
                ("export RUSK_DB=other | cat; rusk edit 1", plain),
                ("export RUSK_DB=other & rusk edit 1", plain),
                // It may not have been set, or not be any more.
                ("RUSK_DB=other && true & rusk edit 1", ""),
                ("false && export RUSK_DB=other; rusk edit 1", ""),
                ("true || export RUSK_DB=other; rusk edit 1", ""),
                ("export RUSK_DB=other; unset RUSK_DB; rusk edit 1", ""),
                ("if false; then export RUSK_DB=other; fi; rusk edit 1", ""),
                ("if false; then true; export RUSK_DB=other; fi; rusk edit 1", ""),
                ("f() { true; export RUSK_DB=other; }; rusk edit 1", ""),
                ("for i in 1 2; do true; done; rusk edit 1", plain),
                ("export RUSK_DB=$(touch pwned); rusk edit 1", ""),
                ("NAME=$(touch pwned); rusk edit 1", plain),
                // Somewhere else the default database is another one, and so is a
                // relative RUSK_DB. A file or a function may set anything.
                ("cd /; rusk edit 1", ""),
                ("cd / && RUSK_DB=./other rusk edit 1", ""),
                ("export RUSK_DB=other; pushd /; rusk edit 1", ""),
                ("cd / && RUSK_DB=~/other rusk edit 1", other),
                ("cd /; RUSK_DB=\"$HOME/other\" rusk edit 1", other),
                ("cd /; rw edit 1", work),
                ("cd /; RUSK_DB=~+/other rusk edit 1", ""),
                ("builtin cd /; rusk edit 1", ""),
                ("/; rusk edit 1", plain),
                ("(cd /; rusk edit 1", ""),
                ("(cd /; ls); rusk edit 1", plain),
                ("(export RUSK_DB=other; cd /); ( rusk edit 1", plain),
                ("ls; rusk edit 1", plain),
                ("source env; rusk edit 1", ""),
                (". ./env; RUSK_DB=other rusk edit 1", ""),
                ("eval $NAME; rusk edit 1", ""),
                ("work; rusk edit 1", ""),
                ("echo work cd; rusk edit 1", plain),
                // A command within another one is a line of its own.
                ("echo $(rusk edit 1", plain),
                ("cat <(RUSK_DB=other rusk edit 1", other),
                ("RUSK_DB=other echo $(rusk edit 1", plain),
                ("RUSK_DB=~/rusk rusk edit 1", "1 db rusk conf rusk.conf"),
                // What runs there is another rusk, or this one for somebody else.
                ("ssh server rusk edit 1", ""),
                ("sudo RUSK_DB=other rusk edit 1", ""),
                ("env -i rusk edit 1", ""),
                ("rw2 edit 1", ""),
                // What the value is, only the command in it can tell.
                ("RUSK_DB=$(touch pwned) rusk edit 1", ""),
                ("RUSK_DB=\"`touch pwned`\" rusk edit 1", ""),
                ("RUSK_DB=<(touch pwned) rusk edit 1", ""),
                ("RUSK_DB==(touch pwned) rusk edit 1", ""),
                ("RUSK_DB=${NAME:-$(touch pwned)} rusk edit 1", ""),
            ],
        ),
        (
            function,
            &[
                ("rusk edit 1", work),
                ("RUSK_DB=other rusk edit 1", work),
                ("noglob rusk edit 1", work),
                ("! rusk edit 1", work),
                ("command rusk edit 1", plain),
                ("env rusk edit 1", plain),
            ],
        ),
        (
            autocd,
            &[
                ("/; rusk edit 1", ""),
                (".. && rusk edit 1", ""),
                ("~; rusk edit 1", ""),
                ("ls /; rusk edit 1", plain),
            ],
        ),
    ];
    for (first, table) in tables {
        let table: Vec<Case> = table
            .iter()
            .map(|(line, text)| Case {
                line: line.to_string(),
                candidates: Some(text.to_string()).filter(|text| !text.is_empty()).into_iter().collect(),
            })
            .collect();
        let wrong = wrong_answers_after(first, shell, &table, &sb, &path);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
    assert!(!sb.path().join("pwned").exists());
}

/// `rusk` may be a function or an alias of the user's: with another database,
/// or a rusk on another machine and none here. Enter stores the text that a Tab
/// has put on the line, so it has to come from where the line goes; a script
/// that cannot ask there (nu, Xonsh) offers none.
#[test]
#[cfg(unix)]
fn the_rusk_that_the_line_would_run_is_asked() {
    const ANSWERS: &str =
        "#!/bin/sh\nname=${0##*/}\ncase $2 in *-lines) printf '1\\ttext of %s\\n' $name;; *) echo --$name;; esac\n";
    in_every_shell(|shell| {
        let own: &[&str] = match shell.name {
            "bash" => &["shopt -s expand_aliases\nalias rusk=elsewhere\n", "rusk() { elsewhere \"$@\"; }\n"],
            "zsh" => &["alias rusk=elsewhere\n", "rusk() { elsewhere \"$@\"; }\n"],
            "fish" => &["alias rusk=elsewhere\n", "function rusk; elsewhere $argv; end\n"],
            "nu" => &["def --wrapped rusk [...args] { ^elsewhere ...$args }\n"],
            "pwsh" => &[
                "function rusk { Write-Host 'hello'; elsewhere @args }\n",
                "function mine { elsewhere @args }\nSet-Alias rusk mine\n",
            ],
            "elvish" => &["fn rusk {|@args| e:elsewhere $@args }\nset rusk:program~ = $rusk~\n"],
            "xonsh" => &["aliases['rusk'] = ['elsewhere']\n"],
            _ => unreachable!(),
        };
        let mut wrong = Vec::new();
        for program in [true, false] {
            let sb = common::Sandbox::new();
            sb.add_program("elsewhere", ANSWERS);
            if program {
                sb.add_program("rusk", ANSWERS);
            }
            let mut path = vec![sb.programs_dir()];
            path.extend(path_without_plugins(&["rusk"]));
            let asked = cases(match shell.name {
                "fish" => "rusk edit 1 |\"text of elsewhere\"\nrusk list --e|--elsewhere",
                "nu" | "xonsh" if program => "rusk edit 1|\nrusk list --r|--rusk",
                "nu" | "xonsh" => "rusk edit 1|\nrusk list --r|",
                _ => "rusk edit 1|\"1 text of elsewhere\"\nrusk list --e|--elsewhere",
            });
            for first in own {
                let answers = wrong_answers_after(first, shell, &asked, &sb, &path);
                wrong.extend(answers.iter().map(|answer| format!("{answer}, after {first:?}, program: {program}")));
            }
        }
        wrong
    });
}

/// Behind sudo the line changes the database of another user, behind ssh that
/// of another machine; the text of this one's task has no place there. (nu and
/// PowerShell do not complete rusk there. Elvish and Xonsh do behind sudo, and
/// do not tell the script.)
#[test]
#[cfg(unix)]
fn no_text_of_this_database_is_offered_behind_sudo() {
    in_every_shell(|shell| {
        let lines = match shell.name {
            "bash" => "rusk edit 1|\"1 buy milk\"\nsudo rusk edit 1|\nsudo rusk edit -|-h --help",
            "zsh" => "rusk edit 1|\"1 buy milk\"\nsudo rusk edit 1|\nssh server rusk edit 1|\nsudo rusk edit -|-h --help",
            "fish" => {
                "rusk edit 1 |\"buy milk\"\n\
                 command rusk edit 1 |\"buy milk\"\n\
                 sudo rusk edit 1 |-h --help -d --date -a --after\n\
                 ssh server rusk edit 1 |-h --help -d --date -a --after\n\
                 rusk list --o|--one\n\
                 env RUSK_DB=other rusk list --o|"
            }
            _ => return Vec::new(),
        };
        let sb = common::Sandbox::new();
        sb.add_program("rusk", "#!/bin/sh\ncase $2 in *-lines) printf '1\\tbuy milk\\n';; *) echo --one;; esac\n");
        // fish completes the commands that are there.
        sb.add_program("sudo", "#!/bin/sh\n");
        sb.add_program("ssh", "#!/bin/sh\n");
        let mut path = vec![sb.programs_dir()];
        path.extend(path_without_plugins(&[]));
        // Without a config (-N) fish 3 does not look for its own completions.
        // Those of ssh offer every host that this machine knows.
        let first = match shell.name {
            "fish" => {
                "set -q fish_complete_path[1]; or set fish_complete_path $__fish_data_dir/completions\n\
                 function __fish_print_hostnames; end\n"
            }
            _ => "",
        };
        wrong_answers_after(first, shell, &cases(lines), &sb, &path)
    });
}

/// What rusk prints is offered as it is. A shell that expanded it would run
/// what the config or a program of a plugin has in the name of a flag.
#[test]
#[cfg(unix)]
fn nothing_of_what_rusk_prints_is_run() {
    in_every_shell(|shell| {
        let sb = common::Sandbox::new();
        sb.add_program(
            "rusk",
            "#!/bin/sh\nprintf '%s\\n' '--$(touch pwned)' '--`touch pwned`' '--(touch pwned)'\n",
        );
        let mut path = vec![sb.programs_dir()];
        path.extend(path_without_plugins(&[]));
        let offered = "rusk list --|--help --compact --no-compact --json \
                       \"--$(touch pwned)\" \"--`touch pwned`\" \"--(touch pwned)\"";
        let mut wrong = wrong_answers(shell, &cases(offered), &sb, &path);
        if sb.path().join("pwned").exists() {
            wrong.push(format!("{}: ran what rusk printed", shell.name));
        }
        wrong
    });
}

/// On Windows the usual search for a program begins in the current directory,
/// which may hold a rusk.exe of somebody else. Here a `.` in PATH stands for
/// that: xonsh's script, which searches by itself, passes over it.
#[test]
#[cfg(unix)]
fn xonsh_does_not_ask_a_rusk_of_the_current_directory() {
    let Some(shell) = shell("xonsh") else { return };
    let sb = common::Sandbox::new();
    sb.add_program("rusk", "#!/bin/sh\necho --one\n");
    // The directory the shell runs in is the one above.
    sb.add_program("../rusk", "#!/bin/sh\necho --other\n");
    let mut path = vec![PathBuf::from("."), sb.programs_dir()];
    path.extend(path_without_plugins(&[]));
    let wrong = wrong_answers(shell, &cases("rusk list --o|--one"), &sb, &path);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What a Tab must not change for the user: the exit code of the last
/// command and the encoding of the console. The flags are read as UTF-8 in
/// any encoding, and errors that a profile makes fatal are none here.
#[test]
#[cfg(all(unix, feature = "keywords"))]
fn powershell_keeps_the_exit_code_and_the_encoding() {
    let Some(shell) = shell("pwsh") else { return };
    let sb = common::Sandbox::new();
    let config = sb.path().join("rusk.conf");
    std::fs::write(&config, CONFIG).unwrap();
    sb.add_program("rusk", "#!/bin/sh\necho 'an error' >&2\nexit 2\n");
    let script = sb.path().join("keeps.ps1");
    std::fs::write(
        &script,
        format!(
            "$ErrorActionPreference = 'Stop'\n\
             $PSNativeCommandUseErrorActionPreference = $true\n\
             Set-StrictMode -Version Latest\n\
             . '{}'\n\
             [Console]::OutputEncoding = [Text.Encoding]::GetEncoding('iso-8859-1')\n\
             $global:LASTEXITCODE = 7\n\
             foreach ($path in $env:PATHS_TO_TRY.Split('|')) {{\n\
             $env:PATH = $path\n\
             $r = TabExpansion2 -inputScript 'rusk list --' -cursorColumn 12\n\
             $flags = @($r.CompletionMatches | ForEach-Object {{ $_.CompletionText }})\n\
             \"$($flags -ccontains '--json') $($flags -ccontains '--срочно') $LASTEXITCODE $([Console]::OutputEncoding.WebName)\"\n\
             }}\n",
            repository().join("completions").join(shell.script).display()
        ),
    )
    .unwrap();
    let rusk = common::require_rusk_bin().unwrap();
    let paths = [rusk.parent().unwrap(), &sb.programs_dir(), &sb.path().join("nothing-here")]
        .map(|dir| dir.display().to_string())
        .join("|");
    let mut command = Command::new(located(shell.name));
    common::shell_at_home_in(&mut command, &sb.path().join("home"));
    command.args(shell.args).arg(&script).env("PATHS_TO_TRY", paths).env("RUSK_CONFIG", config);
    let output = output_within(command).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "True True 7 iso-8859-1\nTrue False 7 iso-8859-1\nTrue False 7 iso-8859-1\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
