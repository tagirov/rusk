//! User configuration: `~/.config/rusk/cfg` (see CONFIG.md).
//!
//! A deliberately tiny hand-rolled `key = value` format instead of TOML:
//! the target syntax uses bare unquoted values (`list_header = blue`,
//! `priority_marker = accent`) which are invalid TOML, and supports
//! user-defined variables resolved top-to-bottom — with zero new
//! dependencies and line-numbered warnings.
//!
//! Parse problems are never fatal: every issue becomes a warning and the
//! built-in default is kept, so a broken theme can not lock the user out
//! of their tasks. Environment variables always win over config values.

use colored::{Color, ColoredString, Colorize};
use std::path::PathBuf;
use std::sync::OnceLock;

/// The 16 ANSI colors: config name, terminal color, canonical CSS hex
/// (xterm defaults) used by the web frontend.
const PALETTE: [(&str, Color, &str); 16] = [
    ("black", Color::Black, "#000000"),
    ("red", Color::Red, "#cd0000"),
    ("green", Color::Green, "#00cd00"),
    ("yellow", Color::Yellow, "#cdcd00"),
    ("blue", Color::Blue, "#0000ee"),
    ("magenta", Color::Magenta, "#cd00cd"),
    ("cyan", Color::Cyan, "#00cdcd"),
    ("white", Color::White, "#e5e5e5"),
    ("bright black", Color::BrightBlack, "#7f7f7f"),
    ("bright red", Color::BrightRed, "#ff0000"),
    ("bright green", Color::BrightGreen, "#00ff00"),
    ("bright yellow", Color::BrightYellow, "#ffff00"),
    ("bright blue", Color::BrightBlue, "#5c5cff"),
    ("bright magenta", Color::BrightMagenta, "#ff00ff"),
    ("bright cyan", Color::BrightCyan, "#00ffff"),
    ("bright white", Color::BrightWhite, "#ffffff"),
];

/// Whether the terminal says that it has truecolor, as `colored` reads it.
fn has_truecolor() -> bool {
    std::env::var("COLORTERM").is_ok_and(|value| value == "truecolor" || value == "24bit")
}

/// A theme color: a named ANSI-16 color (index into [`PALETTE`]), a truecolor
/// RGB value from `#rrggbb`, the terminal's default foreground, or that
/// foreground faint (`dim`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorValue {
    Named(u8),
    Rgb(u8, u8, u8),
    /// No coloring: the terminal's default foreground (e.g. `task_id`).
    Default,
    /// The terminal's default foreground, faint (e.g. `notice`).
    Dim,
}

impl ColorValue {
    /// Parses an ANSI-16 color name (`red`, `bright_black`, `purple` alias),
    /// a `#rrggbb` hex value or `dim`. Never falls back silently: unknown
    /// names are an error (unlike `colored`'s `From<&str>`, which yields
    /// White).
    pub fn parse(s: &str) -> Result<Self, String> {
        let norm = s.trim().to_ascii_lowercase();
        if let Some(hex) = norm.strip_prefix('#') {
            if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
                return Ok(ColorValue::Rgb(byte(0), byte(2), byte(4)));
            }
            return Err(format!("invalid hex color '{s}' (expected #rrggbb)"));
        }
        if norm == "dim" {
            return Ok(ColorValue::Dim);
        }
        let name = norm.replace('_', " ");
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let name = if name == "purple" {
            "magenta".to_string()
        } else {
            name
        };
        if let Some(idx) = PALETTE.iter().position(|(n, _, _)| *n == name) {
            return Ok(ColorValue::Named(idx as u8));
        }
        Err(format!(
            "unknown color '{s}' (expected one of the 16 ANSI names, #rrggbb or dim)"
        ))
    }

    /// The `colored` color to render with; `None` for the terminal default
    /// (faint or not).
    pub fn to_colored(self) -> Option<Color> {
        match self {
            ColorValue::Named(i) => Some(PALETTE[i as usize].1),
            ColorValue::Rgb(r, g, b) => Some(Color::TrueColor { r, g, b }),
            ColorValue::Default | ColorValue::Dim => None,
        }
    }

    /// CSS hex for the web frontend; named colors map through the canonical
    /// xterm palette. `None` for the terminal default and `dim` (template
    /// fallback wins).
    pub fn to_css_hex(self) -> Option<String> {
        match self {
            ColorValue::Named(i) => Some(PALETTE[i as usize].2.to_string()),
            ColorValue::Rgb(r, g, b) => Some(format!("#{r:02x}{g:02x}{b:02x}")),
            ColorValue::Default | ColorValue::Dim => None,
        }
    }

    /// Applies this color to `s` (no-op coloring for [`ColorValue::Default`],
    /// the faint attribute for [`ColorValue::Dim`]). Styles chain as usual:
    /// `theme().task_id.paint("1").bold()`.
    pub fn paint(self, s: &str) -> ColoredString {
        match self {
            ColorValue::Dim => s.dimmed(),
            _ => match self.to_colored() {
                Some(color) => s.color(color),
                None => s.normal(),
            },
        }
    }

    /// The color as the terminal can show it: where it does not say that it
    /// has truecolor, `colored` paints the nearest of the 16 colors, and what
    /// is painted past `colored` is not to look otherwise.
    fn shown(self, truecolor: bool) -> Self {
        let ColorValue::Rgb(r, g, b) = self else {
            return self;
        };
        if truecolor {
            return self;
        }
        let distance = |hex: &str| -> u32 {
            let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or_default();
            [(r, 1), (g, 3), (b, 5)].map(|(c, i)| u32::from(c.abs_diff(channel(i))).pow(2)).iter().sum()
        };
        let nearest = (0..PALETTE.len()).min_by_key(|&i| distance(PALETTE[i].2)).unwrap_or_default();
        ColorValue::Named(nearest as u8)
    }

    /// The crossterm color for the editor, which paints past `colored`;
    /// `None` for the terminal default. A named color is its index in the
    /// terminal's palette, as `colored` renders it.
    #[cfg(feature = "interactive")]
    pub fn to_crossterm(self) -> Option<crossterm::style::Color> {
        match self.shown(has_truecolor()) {
            ColorValue::Named(i) => Some(crossterm::style::Color::AnsiValue(i)),
            ColorValue::Rgb(r, g, b) => Some(crossterm::style::Color::Rgb { r, g, b }),
            ColorValue::Default | ColorValue::Dim => None,
        }
    }

    /// The color for clap's `--help` and argument errors; `None` for the
    /// terminal default.
    pub fn to_anstyle(self) -> Option<clap::builder::styling::Color> {
        use clap::builder::styling::{AnsiColor, Color, RgbColor};
        const ANSI: [AnsiColor; 16] = [
            AnsiColor::Black,
            AnsiColor::Red,
            AnsiColor::Green,
            AnsiColor::Yellow,
            AnsiColor::Blue,
            AnsiColor::Magenta,
            AnsiColor::Cyan,
            AnsiColor::White,
            AnsiColor::BrightBlack,
            AnsiColor::BrightRed,
            AnsiColor::BrightGreen,
            AnsiColor::BrightYellow,
            AnsiColor::BrightBlue,
            AnsiColor::BrightMagenta,
            AnsiColor::BrightCyan,
            AnsiColor::BrightWhite,
        ];
        match self.shown(has_truecolor()) {
            ColorValue::Named(i) => Some(Color::Ansi(ANSI[i as usize])),
            ColorValue::Rgb(r, g, b) => Some(Color::Rgb(RgbColor(r, g, b))),
            ColorValue::Default | ColorValue::Dim => None,
        }
    }
}

/// Defines [`Theme`] with per-key defaults plus key-string lookup used by the
/// parser (`set`) and the web frontend (`entries`).
macro_rules! theme_keys {
    ( $( $field:ident => $default:expr ),+ $(,)? ) => {
        /// Semantic color groups with the colors rusk ships with.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Theme {
            $( pub $field: ColorValue, )+
        }

        impl Default for Theme {
            fn default() -> Self {
                Self { $( $field: $default, )+ }
            }
        }

        impl Theme {
            pub const KEYS: &'static [&'static str] = &[ $( stringify!($field), )+ ];

            fn get(&self, key: &str) -> Option<ColorValue> {
                match key {
                    $( stringify!($field) => Some(self.$field), )+
                    _ => None,
                }
            }

            fn set(&mut self, key: &str, value: ColorValue) {
                match key {
                    $( stringify!($field) => self.$field = value, )+
                    _ => unreachable!("unknown theme key '{key}'"),
                }
            }

            /// `(key, color)` pairs for iteration (web CSS variables).
            pub fn entries(&self) -> Vec<(&'static str, ColorValue)> {
                vec![ $( (stringify!($field), self.$field), )+ ]
            }

            /// clap's styles for `--help` and argument errors: its own
            /// (bold, underline) with the theme's colors where clap paints
            /// one — an error, a valid value, an invalid one.
            pub fn clap_styles(&self) -> clap::builder::Styles {
                use clap::builder::styling::Style;
                clap::builder::Styles::styled()
                    .error(Style::new().bold().fg_color(self.error.to_anstyle()))
                    .valid(Style::new().fg_color(self.success.to_anstyle()))
                    .invalid(Style::new().fg_color(self.warning.to_anstyle()))
            }
        }
    };
}

theme_keys! {
    error => ColorValue::Named(1),            // red
    success => ColorValue::Named(2),          // green
    warning => ColorValue::Named(3),          // yellow
    notice => ColorValue::Dim,                // faint: nothing happened
    info => ColorValue::Named(6),             // cyan
    emphasis => ColorValue::Default,          // bold only: ids in reports and questions, like the list
    accent => ColorValue::Rgb(255, 165, 0),   // questions, "Removed"
    list_header => ColorValue::Named(4),      // blue
    done_marker => ColorValue::Dim,           // a done task's ✔, id, date and dependencies: faint, like its text
    priority_marker => ColorValue::Rgb(255, 165, 0),
    task_id => ColorValue::Default,           // bold only
    search_match => ColorValue::Named(3),     // yellow: what a search found
    keyword => ColorValue::Named(3),          // yellow TEMP / INFO tokens
    date_overdue => ColorValue::Named(1),     // red
    date_upcoming => ColorValue::Named(6),    // cyan
    date_today => ColorValue::Named(6),       // cyan (same as upcoming by default)
    editor_date => ColorValue::Named(2),      // green first-line date
    editor_footer => ColorValue::Rgb(128, 128, 128),
    editor_dirty => ColorValue::Rgb(185, 185, 190),
    editor_clean => ColorValue::Rgb(100, 100, 100),
    hint => ColorValue::Default,              // dim only: `[y/N]`, the editor help's notes
    editor_help => ColorValue::Default,       // bold only: the editor help's title and keys
    editor_selection => ColorValue::Default,  // reverse video; a color is the background
    task_text => ColorValue::Default,         // task text in the list, dialogs, reports
    task_done_text => ColorValue::Dim,        // done tasks' text: faint, as the web page fades it; Default = task_text
    editor_text => ColorValue::Default,       // the editor's text
    // The web page's own surfaces: the template's dark and light values
    // unless set. A `web_*` key colors both schemes, its `_light` twin
    // the light one alone.
    web_bg => ColorValue::Default,
    web_card => ColorValue::Default,
    web_text => ColorValue::Default,
    web_muted => ColorValue::Default,
    web_border => ColorValue::Default,
    web_bg_light => ColorValue::Default,
    web_card_light => ColorValue::Default,
    web_text_light => ColorValue::Default,
    web_muted_light => ColorValue::Default,
    web_border_light => ColorValue::Default,
    web_accent_text => ColorValue::Default,   // text on accent buttons (#14140a)
    web_error_text => ColorValue::Default,    // text on the error banner (#fff)
    web_backdrop => ColorValue::Default,      // dialog backdrop, at 55% (#000)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Database location: a path, `https://host` (backend-http) or
    /// `[user@]host:path` (backend-ssh) — see `crate::location`.
    pub rusk_db: Option<String>,
    pub db_token: Option<String>,
    pub git_backend: bool,
    pub no_color: bool,
    pub compact: bool,
    pub backup: bool,
    pub web_host: String,
    pub web_port: u16,
    pub web_token: Option<String>,
    /// Seconds a connection of `rusk serve` may wait — idle, for the rest
    /// of a request's head, for the socket to move; 0 turns the server's
    /// limits off (see `web::server::ServeOptions::timeout`).
    pub web_timeout: u64,
    pub sync_remote: Option<String>,
    pub sync_token: Option<String>,
    /// The words the `keywords` plugin looks for at the start of a task's
    /// text (see `crate::plugins::keywords`).
    pub keywords: Vec<String>,
    pub theme: Theme,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            rusk_db: None,
            db_token: None,
            git_backend: false,
            no_color: false,
            compact: false,
            backup: true,
            web_host: "127.0.0.1".to_string(),
            web_port: 7272,
            web_token: None,
            web_timeout: 60,
            sync_remote: None,
            sync_token: None,
            keywords: ["TEMP", "INFO", "FIXME", "WIP", "PLAN", "TODO"]
                .map(String::from)
                .to_vec(),
            theme: Theme::default(),
        }
    }
}

/// Non-theme setting keys recognized by the parser.
const SETTINGS: &[&str] = &[
    "rusk_db",
    "db_token",
    "git_backend",
    "no_color",
    "compact",
    "backup",
    "web_host",
    "web_port",
    "web_token",
    "web_timeout",
    "sync_remote",
    "sync_token",
    "keywords",
];

fn is_setting(key: &str) -> bool {
    SETTINGS.contains(&key) || Theme::KEYS.contains(&key)
}

fn is_valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Splits a raw (already trimmed) value into its content and whether it was
/// quoted. Quoted values are literal: no comment stripping, no variable
/// resolution, no escapes. In bare values an inline comment starts at a `#`
/// that is preceded by whitespace, or at the `#`s that open the value when
/// whitespace or nothing follows them (`rusk_db = # note` and `## note` are
/// an empty value, REVIEW №41); `#` glued to what follows (`#ffa500`) is
/// part of the value. A quote that is never closed, or anything but a
/// comment after the closing one, is an error (REVIEW №129): the value
/// would otherwise be something else than it looks. The error does not
/// quote the value: it may be a token (review of R25).
fn parse_value(raw: &str) -> Result<(String, bool), String> {
    if let Some(rest) = raw.strip_prefix('"') {
        let Some(end) = rest.find('"') else {
            return Err("a quoted value without its closing quote".to_string());
        };
        let after = rest[end + 1..].trim_start();
        if !after.is_empty() && !after.starts_with('#') {
            return Err(
                "text after the closing quote (a quoted value holds no quotes of its own)"
                    .to_string(),
            );
        }
        return Ok((rest[..end].to_string(), true));
    }
    let mut cut = raw.len();
    let mut prev_is_space = true;
    let opens_with_comment = raw.trim_start_matches('#').chars().next().is_none_or(char::is_whitespace);
    for (i, c) in raw.char_indices() {
        let starts_comment = c == '#' && prev_is_space && (i > 0 || opens_with_comment);
        if starts_comment {
            cut = i;
            break;
        }
        prev_is_space = c.is_whitespace();
    }
    Ok((raw[..cut].trim_end().to_string(), false))
}

/// A non-empty environment variable wins over the config value. One that
/// is not valid UTF-8 is an error: taking it for unset would quietly use
/// the config value — another server, another token — instead.
#[cfg(feature = "backend-http")]
pub(crate) fn env_or_config(
    env: &str,
    config_value: &Option<String>,
) -> anyhow::Result<Option<String>> {
    match std::env::var_os(env).filter(|v| !v.is_empty()) {
        Some(value) => match value.into_string() {
            Ok(value) => Ok(Some(value)),
            Err(_) => anyhow::bail!("{env} is not valid UTF-8"),
        },
        None => Ok(config_value.clone()),
    }
}

fn parse_bool(value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("expected true or false, got '{value}'")),
    }
}

#[derive(Default)]
pub struct LoadOutcome {
    pub config: Config,
    pub warnings: Vec<String>,
}

struct Var {
    name: String,
    value: String,
    line: usize,
    referenced: bool,
}

/// Sets `key` back to its built-in value: the literal `default`, even after
/// an earlier line set it (REVIEW №127).
fn reset_setting(config: &mut Config, key: &str) {
    let defaults = Config::default();
    match key {
        "rusk_db" => config.rusk_db = defaults.rusk_db,
        "db_token" => config.db_token = defaults.db_token,
        "no_color" => config.no_color = defaults.no_color,
        "compact" => config.compact = defaults.compact,
        "backup" => config.backup = defaults.backup,
        "git_backend" => config.git_backend = defaults.git_backend,
        "web_host" => config.web_host = defaults.web_host,
        "web_port" => config.web_port = defaults.web_port,
        "web_token" => config.web_token = defaults.web_token,
        "web_timeout" => config.web_timeout = defaults.web_timeout,
        "sync_remote" => config.sync_remote = defaults.sync_remote,
        "sync_token" => config.sync_token = defaults.sync_token,
        "keywords" => config.keywords = defaults.keywords,
        theme_key => {
            if let Some(color) = defaults.theme.get(theme_key) {
                config.theme.set(theme_key, color);
            }
        }
    }
}

fn apply_setting(
    config: &mut Config,
    key: &str,
    value: &str,
    line: usize,
    warnings: &mut Vec<String>,
) {
    let mut warn = |msg: String| warnings.push(format!("cfg:{line}: {msg}; the line is ignored"));
    // Only `keywords` accepts an empty value (`keywords =` clears the list).
    if value.is_empty() && key != "keywords" {
        warn(format!("empty value for '{key}'"));
        return;
    }
    match key {
        "rusk_db" => config.rusk_db = Some(value.to_string()),
        "db_token" => config.db_token = Some(value.to_string()),
        "no_color" | "compact" | "backup" | "git_backend" => match parse_bool(value) {
            Ok(b) => match key {
                "no_color" => config.no_color = b,
                "compact" => config.compact = b,
                "git_backend" => config.git_backend = b,
                _ => config.backup = b,
            },
            Err(e) => warn(format!("invalid value for '{key}': {e}")),
        },
        "web_host" => config.web_host = value.to_string(),
        "web_port" => match value.parse::<u16>() {
            Ok(p) => config.web_port = p,
            Err(_) => warn(format!("invalid port '{value}' for 'web_port'")),
        },
        "web_token" => config.web_token = Some(value.to_string()),
        "web_timeout" => match value.parse::<u64>() {
            Ok(seconds) => config.web_timeout = seconds,
            Err(_) => warn(format!(
                "invalid value '{value}' for 'web_timeout': seconds, 0 for no limits"
            )),
        },
        "sync_remote" => config.sync_remote = Some(value.to_string()),
        "sync_token" => config.sync_token = Some(value.to_string()),
        // Space- or comma-separated tokens; an empty value (`keywords =`)
        // disables highlighting. Any whitespace is a space here: a keyword
        // ends at one in the text of a task, so it can have none in it.
        "keywords" => {
            config.keywords = value
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
        }
        theme_key => match ColorValue::parse(value) {
            Ok(color) => config.theme.set(theme_key, color),
            // A color value may also reference another theme key
            // (e.g. `priority_marker = accent`), copying its current value.
            Err(e) => match config.theme.get(value) {
                Some(color) => config.theme.set(theme_key, color),
                None => warn(format!("{e} for '{theme_key}'")),
            },
        },
    }
}

/// Parses config text into a [`Config`]. Pure and never fatal: anything
/// unparseable keeps its default and is reported in `warnings`, in the
/// order of the lines (REVIEW №130).
pub fn parse(text: &str) -> LoadOutcome {
    parse_bytes(text.as_bytes())
}

/// [`parse`] of the file as it is: bytes that are not UTF-8 (a Latin-1
/// letter) cost the line they are in when they are in its key or value —
/// not the whole file, and not the line when they are in its comment
/// (REVIEW №128, review of R25).
pub fn parse_bytes(bytes: &[u8]) -> LoadOutcome {
    let mut config = Config::default();
    let mut warnings: Vec<(usize, String)> = Vec::new();
    let mut vars: Vec<Var> = Vec::new();
    // The lines that last set `git_backend` and a list of `keywords`.
    let mut git_backend_line = None;
    let mut keywords_line = None;

    for (i, raw_line) in bytes.split(|&b| b == b'\n').enumerate() {
        let line_no = i + 1;
        let not_utf8 = || (line_no, format!("cfg:{line_no}: not valid UTF-8; line skipped"));
        let (raw_line, lossy) = match std::str::from_utf8(raw_line) {
            Ok(line) => (std::borrow::Cow::Borrowed(line), false),
            Err(_) => (String::from_utf8_lossy(raw_line), true),
        };
        let replaced = |part: &str| lossy && part.contains(char::REPLACEMENT_CHARACTER);
        // A byte order mark in front of a key is none of the key's, at the
        // start of the file or of a file appended to another (REVIEW №126).
        let line = raw_line.trim_end_matches('\r').trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(eq) = line.find('=') else {
            warnings.push(if replaced(line) {
                not_utf8()
            } else {
                (line_no, format!("cfg:{line_no}: expected `key = value`; line skipped"))
            });
            continue;
        };
        let key = line[..eq].trim();
        if replaced(key) {
            warnings.push(not_utf8());
            continue;
        }
        if !is_valid_key(key) {
            warnings.push((
                line_no,
                format!("cfg:{line_no}: invalid key '{}'; line skipped", key.escape_debug()),
            ));
            continue;
        }
        let (value, quoted) = match parse_value(line[eq + 1..].trim()) {
            Ok((value, _)) if replaced(&value) => {
                warnings.push(not_utf8());
                continue;
            }
            Ok(parsed) => parsed,
            Err(why) => {
                warnings.push((line_no, format!("cfg:{line_no}: {why} for '{key}'; line skipped")));
                continue;
            }
        };
        // Settings decide themselves what an empty value means
        // (`keywords =` clears the list); an empty variable is a mistake.
        if value.is_empty() && !is_setting(key) {
            warnings.push((line_no, format!("cfg:{line_no}: empty value for '{key}'; line skipped")));
            continue;
        }

        // Bare values resolve against previously defined variables.
        let resolved = if quoted {
            value
        } else if let Some(var) = vars.iter_mut().find(|v| v.name == value) {
            var.referenced = true;
            var.value.clone()
        } else {
            value
        };

        if is_setting(key) {
            // The literal `default` is the built-in value, so the shipped
            // template can document every setting without changing behavior.
            if !quoted && resolved == "default" {
                reset_setting(&mut config, key);
                if key == "keywords" {
                    keywords_line = None;
                }
                continue;
            }
            let mut messages = Vec::new();
            apply_setting(&mut config, key, &resolved, line_no, &mut messages);
            if key == "git_backend" && messages.is_empty() {
                git_backend_line = Some(line_no);
            }
            if key == "keywords" {
                keywords_line = (!config.keywords.is_empty()).then_some(line_no);
            }
            warnings.extend(messages.into_iter().map(|m| (line_no, m)));
        } else if let Some(var) = vars.iter_mut().find(|v| v.name == key) {
            var.value = resolved;
            var.line = line_no;
        } else {
            vars.push(Var {
                name: key.to_string(),
                value: resolved,
                line: line_no,
                referenced: false,
            });
        }
    }

    // A build without the git layer would take the setting and commit
    // nothing, in silence (REVIEW №59); said of the value the file ends
    // with, not of a line a later one undid (review of R25).
    if cfg!(not(feature = "backend-git"))
        && config.git_backend
        && let Some(line) = git_backend_line
    {
        warnings.push((
            line,
            format!(
                "cfg:{line}: git_backend = true needs the 'backend-git' feature, which this \
                 build lacks; saves are not committed"
            ),
        ));
    }
    if cfg!(not(feature = "keywords"))
        && let Some(line) = keywords_line
    {
        warnings.push((
            line,
            format!("cfg:{line}: keywords needs the 'keywords' feature, which this build lacks"),
        ));
    }
    for var in &vars {
        if !var.referenced {
            warnings.push((
                var.line,
                format!("cfg:{}: unused variable '{}' — did you mean a setting?", var.line, var.name),
            ));
        }
    }
    warnings.sort_by_key(|(line, _)| *line);

    LoadOutcome {
        config,
        warnings: warnings.into_iter().map(|(_, message)| message).collect(),
    }
}

/// Template written on first run. The two active lines reproduce the built-in
/// defaults exactly (and demonstrate referencing another theme key).
const DEFAULT_CONFIG: &str = concat!(
    r"#  ____  _   _ ____  _  __
# |  _ \| | | / ___|| |/ /
# | |_) | | | \___ \| ' /
# |  _ <| |_| |___) | . \
# |_| \_\\___/|____/|_|\_\
#
",
    "\
# rusk configuration file (auto-created; safe to edit or delete).
# Docs: CONFIG.md — https://github.com/tagirov/rusk/blob/main/CONFIG.md
#
# Syntax: `key = value`, one per line; `#` starts a comment.
# Any key that is not a recognized setting defines a variable; a later bare
# value that matches a variable name resolves to it. The bare value
# `default` is the built-in value, also after an earlier line set another.
# Colors: one of the 16 ANSI names (black, red, green, yellow, blue, magenta,
# cyan, white, bright_black, bright_red, ...), a hex value like #ffa500, or
# dim (the terminal's own text, faint).
# Environment variables always override this file:
#   RUSK_CONFIG, RUSK_DB, RUSK_DB_TOKEN, RUSK_NO_COLOR / NO_COLOR,
#   RUSK_SYNC_REMOTE, RUSK_SYNC_TOKEN.

# --- variables (any unrecognized key defines one) ---
# my_accent = #d75f00

# --- behavior ---
# rusk_db = default          # database location. A path: the extension picks the format
#                            # (.json default; .csv, and as far as rusk was built with
#                            # them .md, .txt (todo.txt), .ndjson/.jsonl, .ics and
#                            # .db/.sqlite/.sqlite3).
#                            # Remote: https://host (rusk serve API) or user@host:/path (ssh).
# Bearer token when rusk_db is an http(s) location:
# db_token =
# git_backend = false        # commit every save of a local file database to a git repo
#                            # in the database directory (history + undo; needs `git`)
# no_color = false           # disable ANSI colors in terminal output
# compact = false            # compact `rusk list` view by default
# backup = true              # keep a .backup copy next to the database on every save
# keywords = TEMP INFO FIXME WIP PLAN TODO
#                            # keywords highlighted when a task text starts with one
#                            # (space- or comma-separated, case-sensitive;
#                            # `keywords =` with no value disables)

# --- web: rusk serve / rusk gen ---
# web_host = 127.0.0.1
# web_port = 7272
# Access token, required when web_host is not a loopback address:
# web_token =
# web_timeout = 60           # seconds a connection may wait: idle, for the rest of a
#                            # request's head, for a stalled transfer; 0 turns off
#                            # this and the limit of 256 connections

# --- sync: rusk sync ---
# user@host:/path/tasks.json (ssh) or https://host (rusk serve API):
# sync_remote =
# Bearer token for http(s) remotes:
# sync_token =

# --- theme ---
# A color value is an ANSI name, a hex #rrggbb, a variable, or another theme key.
accent = #ffa500
priority_marker = accent     # the `p` of a priority task, and its id
# error = red
# success = green
# warning = yellow
# notice = dim
# info = cyan
# emphasis = default
# list_header = blue
# done_marker = dim          # a done task's ✔, id, date and dependencies
# task_id = default
# search_match = yellow
# keyword = yellow
# date_overdue = red         # overdue dates, and the ids of overdue tasks
# date_upcoming = cyan
# date_today = cyan
# editor_date = green
# editor_footer = #808080
# editor_dirty = #b9b9be
# editor_clean = #646464
# hint = default             # `[y/N]` hints, the editor help's notes (always dim)
# editor_help = default      # the editor help's title and key names (always bold)
# editor_selection = default # the editor's selection: reverse video, or a background color
# task_text = default        # task text in the list, the delete dialog and the reports
# task_done_text = dim       # text of done tasks: faint, as the web page fades it;
#                            # `task_done_text = task_text` gives it the color of open ones
# editor_text = default      # the text in the editor

# --- theme: web page (rusk serve / rusk gen) ---
# The page's own surfaces; `default` keeps the page's dark and light colors.
# A key colors both schemes; its _light twin the light scheme alone.
# web_bg = default
# web_card = default
# web_text = default
# web_muted = default
# web_border = default
# web_bg_light = default
# web_card_light = default
# web_text_light = default
# web_muted_light = default
# web_border_light = default
# web_accent_text = default  # text on accent buttons
# web_error_text = default   # text on the error banner
# web_backdrop = default     # the dialog backdrop, shown at 55%
"
);

/// Default config path: `<config_dir>/rusk/cfg`
/// (`~/.config/rusk/cfg` on Linux).
pub fn default_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("rusk").join("cfg"))
}

fn load_from(path: PathBuf, create: bool) -> LoadOutcome {
    if !path.exists() {
        if !create {
            return LoadOutcome::default();
        }
        // Best-effort auto-creation: the commented template doubles as docs.
        let created = path
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| std::fs::write(&path, DEFAULT_CONFIG).map(Some));
        if let Err(e) = created {
            return LoadOutcome {
                warnings: vec![format!(
                    "could not create config file {}: {e}",
                    path.display()
                )],
                ..LoadOutcome::default()
            };
        }
    }
    match std::fs::read(&path) {
        Ok(bytes) => parse_bytes(&bytes),
        Err(e) => LoadOutcome {
            warnings: vec![format!(
                "could not read config file {}: {e}",
                path.display()
            )],
            ..LoadOutcome::default()
        },
    }
}

/// Resolves the config path and loads it. A missing file is made when
/// `create` says so; otherwise the defaults stand for it, which is what it
/// would hold. `RUSK_CONFIG` overrides the path; when set but empty the
/// config system is disabled (defaults only — used by the test harness).
/// Without `RUSK_CONFIG`, test/debug runs never touch the real config.
pub fn load(create: bool) -> LoadOutcome {
    // `var_os`: a path does not have to be UTF-8, and one that is not must
    // not be taken for "unset" and replaced by the default config.
    match std::env::var_os("RUSK_CONFIG") {
        Some(path) if path.is_empty() => LoadOutcome::default(),
        Some(path) => load_from(PathBuf::from(path), create),
        None => {
            if crate::is_test_mode() || cfg!(debug_assertions) {
                return LoadOutcome::default();
            }
            match default_config_path() {
                Some(path) => load_from(path, create),
                None => LoadOutcome::default(),
            }
        }
    }
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Stores the loaded config for global access. A second call is a no-op.
pub fn init(config: Config) {
    let _ = CONFIG.set(config);
}

/// The process-wide config; defaults when [`init`] was never called
/// (library consumers, unit tests).
pub fn config() -> &'static Config {
    CONFIG.get_or_init(Config::default)
}

pub fn theme() -> &'static Theme {
    &config().theme
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(text: &str) -> Config {
        parse(text).config
    }

    /// REVIEW №41: `key = # note` made the note the value.
    #[test]
    fn a_comment_after_an_empty_value_is_a_comment() {
        let parsed = parse("rusk_db = # some comment\nweb_token =      # required\nkeywords =   # disabled\n");
        assert_eq!(parsed.config.rusk_db, None);
        assert_eq!(parsed.config.web_token, None);
        assert!(parsed.config.keywords.is_empty());
        assert_eq!(parsed.warnings.len(), 2, "{:?}", parsed.warnings);
        // A hex color keeps its `#`, and so does a value that is not a comment.
        assert_eq!(cfg("error = #ff0000\n").theme.error, ColorValue::parse("#ff0000").unwrap());
        assert_eq!(cfg("db_token = #tok\n").db_token.as_deref(), Some("#tok"));
        assert_eq!(cfg("db_token = a#b # note\n").db_token.as_deref(), Some("a#b"));
        // Review of R25: so are the `#`s of `## note`; `##tok` is a value.
        assert_eq!(cfg("db_token = ## note\n").db_token, None);
        assert_eq!(cfg("db_token = ##tok\n").db_token.as_deref(), Some("##tok"));
    }

    /// REVIEW №125: every setting and theme key is in the template.
    #[test]
    fn the_template_lists_every_setting() {
        for key in SETTINGS.iter().chain(Theme::KEYS) {
            assert!(
                DEFAULT_CONFIG.lines().any(|l| l.trim_start_matches("# ").starts_with(&format!("{key} ="))),
                "{key} is not in the template"
            );
        }
        // And uncommenting all of them — `# db_token =` too, which ends at
        // its `=` — gives the built-in values: no value that is really a
        // comment, and nothing but the empty values and the example
        // variable to warn of (review of R25).
        let is_setting_line = |l: &&str| l.split_once(" =").is_some_and(|(key, _)| is_valid_key(key));
        let uncommented: String = DEFAULT_CONFIG
            .lines()
            .map(|l| l.strip_prefix("# ").filter(is_setting_line).unwrap_or(l))
            .map(|l| format!("{l}\n"))
            .collect();
        let parsed = parse(&uncommented);
        assert_eq!(parsed.config, Config::default());
        let (empty, other): (Vec<_>, Vec<_>) = parsed.warnings.iter().partition(|w| w.contains("empty value"));
        assert_eq!(empty.len(), 4, "{:?}", parsed.warnings);
        // A build without keywords says so of the list.
        let (keywords, other): (Vec<_>, Vec<_>) = other.into_iter().partition(|w| w.contains("'keywords' feature"));
        assert_eq!(keywords.len(), usize::from(cfg!(not(feature = "keywords"))), "{keywords:?}");
        assert!(matches!(other.as_slice(), [w] if w.contains("unused variable 'my_accent'")), "{other:?}");
    }

    /// REVIEW №126: a BOM made the first key invalid.
    #[test]
    fn a_byte_order_mark_is_not_part_of_the_first_key() {
        let parsed = parse("\u{feff}no_color = true\n");
        assert!(parsed.config.no_color);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        // Review of R25: nor of a key further down (a file appended to
        // another); a key that is invalid for a character nobody sees shows it.
        let parsed = parse("error = green\n\u{feff}no_color = true\n");
        assert!(parsed.config.no_color);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert_eq!(warnings("no\u{200b}_color = true\n"), ["cfg:1: invalid key 'no\\u{200b}_color'; line skipped"]);
    }

    /// REVIEW №127: `default` skipped the line and kept an earlier value.
    #[test]
    fn default_resets_what_an_earlier_line_set() {
        let c = cfg("error = green\nerror = default\nkeywords = A B\nkeywords = default\nweb_port = 1\nweb_port = default\n");
        let defaults = Config::default();
        assert_eq!(c.theme.error, defaults.theme.error);
        assert_eq!(c.keywords, defaults.keywords);
        assert_eq!(c.web_port, defaults.web_port);
    }

    /// REVIEW №128: one byte that is not UTF-8 dropped the whole file.
    #[test]
    fn a_line_that_is_not_utf8_costs_only_that_line() {
        let parsed = parse_bytes(b"# caf\xe9\nerror = green\ncompact = true\nwarning = \xffoo\n");
        assert!(parsed.config.compact);
        assert_eq!(parsed.config.theme.error, ColorValue::parse("green").unwrap());
        assert_eq!(parsed.warnings, ["cfg:4: not valid UTF-8; line skipped"]);
        // Review of R25: in a comment after a value the bytes cost nothing;
        // in a key or a quoted value they cost the line.
        let parsed = parse_bytes(b"error = green # caf\xe9\ncaf\xe9 = 1\ninfo = \"caf\xe9\"\n");
        assert_eq!(parsed.config.theme.error, ColorValue::parse("green").unwrap());
        assert_eq!(parsed.warnings, ["cfg:2: not valid UTF-8; line skipped", "cfg:3: not valid UTF-8; line skipped"]);
    }

    /// REVIEW №129: an unclosed quote, junk after the closing one, `\"`
    /// were taken in silence.
    #[test]
    fn a_broken_quote_is_said() {
        let parsed = parse("error = \"green\nwarning = \"cyan\" trailing junk\nweb_token = \"a\\\"b\"\ninfo = \"cyan\" # ok\n");
        assert_eq!(parsed.config.theme.error, Config::default().theme.error);
        assert_eq!(parsed.config.theme.warning, Config::default().theme.warning);
        assert_eq!(parsed.config.web_token, None);
        assert_eq!(parsed.config.theme.info, ColorValue::parse("cyan").unwrap());
        assert_eq!(parsed.warnings.len(), 3, "{:?}", parsed.warnings);
        assert!(parsed.warnings[0].contains("without its closing quote"), "{:?}", parsed.warnings);
        // Review of R25: what follows the closing quote is not echoed — the
        // value may be a token.
        let w = warnings("web_token = \"abc\"def123\n");
        assert!(w.len() == 1 && w[0].contains("after the closing quote") && !w[0].contains("def123"), "{w:?}");
    }

    /// REVIEW №59, review of R25: a build without the git layer says that
    /// `git_backend = true` commits nothing — of the value the file ends
    /// with, not of a line a later one undid.
    #[test]
    #[cfg(not(feature = "backend-git"))]
    fn git_backend_without_git_is_said_of_the_last_value() {
        assert!(warnings("git_backend = true\n")[0].starts_with("cfg:1: git_backend = true needs"));
        assert!(warnings("git_backend = true\ngit_backend = default\n").is_empty());
        assert!(warnings("git_backend = true\ngit_backend = false\n").is_empty());
        let w = warnings("git_backend = true\ngit_backend = maybe\n");
        assert!(w.len() == 2 && w[0].starts_with("cfg:1: git_backend = true needs"), "{w:?}");
    }

    /// A list of keywords that nothing will look for is said, of the last
    /// line that sets one.
    #[test]
    #[cfg(not(feature = "keywords"))]
    fn keywords_without_the_feature_are_said() {
        let w = warnings("keywords = TODO\nkeywords = BUG HACK\n");
        assert_eq!(w, ["cfg:2: keywords needs the 'keywords' feature, which this build lacks"]);
        assert!(warnings("keywords =\n").is_empty());
        assert!(warnings("keywords = TODO\nkeywords =\n").is_empty());
        assert!(warnings("keywords = TODO\nkeywords = default\n").is_empty());
    }

    /// REVIEW №130: warnings came out of line order.
    #[test]
    fn warnings_follow_the_lines() {
        let w = warnings("unused1 = 1\nerror = zzz\n");
        assert!(w[0].starts_with("cfg:1:") && w[1].starts_with("cfg:2:"), "{w:?}");
    }

    fn warnings(text: &str) -> Vec<String> {
        parse(text).warnings
    }

    #[test]
    fn defaults_pin_previous_hardcoded_colors() {
        let t = Theme::default();
        assert_eq!(t.error, ColorValue::Named(1));
        assert_eq!(t.success, ColorValue::Named(2));
        assert_eq!(t.warning, ColorValue::Named(3));
        assert_eq!(t.notice, ColorValue::Dim);
        assert_eq!(t.info, ColorValue::Named(6));
        assert_eq!(t.emphasis, ColorValue::Default);
        assert_eq!(t.accent, ColorValue::Rgb(255, 165, 0));
        assert_eq!(t.list_header, ColorValue::Named(4));
        assert_eq!(t.done_marker, ColorValue::Dim);
        assert_eq!(t.priority_marker, ColorValue::Rgb(255, 165, 0));
        assert_eq!(t.task_id, ColorValue::Default);
        assert_eq!(t.date_overdue, ColorValue::Named(1));
        assert_eq!(t.date_upcoming, ColorValue::Named(6));
        assert_eq!(t.date_today, ColorValue::Named(6));
        assert_eq!(t.editor_date, ColorValue::Named(2));
        assert_eq!(t.editor_footer, ColorValue::Rgb(128, 128, 128));
        assert_eq!(t.editor_dirty, ColorValue::Rgb(185, 185, 190));
        assert_eq!(t.editor_clean, ColorValue::Rgb(100, 100, 100));
        // The elements that had no color of their own keep the terminal's
        // (and the web page its own values) until a key is set.
        for key in [
            "hint", "editor_help", "editor_selection", "task_text", "editor_text",
            "web_bg", "web_text_light", "web_error_text", "web_backdrop",
        ] {
            assert_eq!(t.get(key), Some(ColorValue::Default), "{key}");
        }
        // Done tasks read as done at a glance: their text is faint, as the
        // web page fades it.
        assert_eq!(t.task_done_text, ColorValue::Dim);
    }

    #[test]
    fn the_new_elements_take_a_color() {
        let c = cfg("hint = bright_black\neditor_selection = #112233\nweb_bg = black\nweb_bg_light = #fafafa\n");
        assert_eq!(c.theme.hint, ColorValue::Named(8));
        assert_eq!(c.theme.editor_selection, ColorValue::Rgb(0x11, 0x22, 0x33));
        assert_eq!(c.theme.web_bg, ColorValue::Named(0));
        assert_eq!(c.theme.web_bg_light, ColorValue::Rgb(0xfa, 0xfa, 0xfa));
        assert_eq!(c.theme.web_card, ColorValue::Default);
    }

    #[test]
    fn clap_styles_follow_the_theme() {
        use clap::builder::styling::{AnsiColor, Color};
        let styles = Theme::default().clap_styles();
        assert_eq!(styles.get_error().get_fg_color(), Some(Color::Ansi(AnsiColor::Red)));
        assert_eq!(styles.get_valid().get_fg_color(), Some(Color::Ansi(AnsiColor::Green)));
        assert_eq!(styles.get_invalid().get_fg_color(), Some(Color::Ansi(AnsiColor::Yellow)));
        let styles = cfg("error = #123456\nwarning = bright_black\n").theme.clap_styles();
        assert_eq!(styles.get_error().get_fg_color(), ColorValue::Rgb(0x12, 0x34, 0x56).to_anstyle());
        assert!(styles.get_error().get_fg_color().is_some());
        assert_eq!(styles.get_invalid().get_fg_color(), Some(Color::Ansi(AnsiColor::BrightBlack)));
        // A key at the terminal default leaves clap's own style without a color.
        let plain = Theme { success: ColorValue::Default, ..Theme::default() }.clap_styles();
        assert_eq!(plain.get_valid().get_fg_color(), None);
        assert_eq!(plain.get_error().get_fg_color(), Some(Color::Ansi(AnsiColor::Red)));
        assert_eq!(ColorValue::Default.to_anstyle(), None);
    }

    #[cfg(feature = "interactive")]
    #[test]
    fn crossterm_colors() {
        use crossterm::style::Color;
        assert_eq!(ColorValue::Named(9).to_crossterm(), Some(Color::AnsiValue(9)));
        let rgb = ColorValue::Rgb(1, 2, 3).to_crossterm();
        let nearest = Some(Color::AnsiValue(0));
        assert_eq!(rgb, if has_truecolor() { Some(Color::Rgb { r: 1, g: 2, b: 3 }) } else { nearest });
        assert_eq!(ColorValue::Default.to_crossterm(), None);
    }

    /// The editor, the help and the list show a color alike: what `colored`
    /// makes of it is the measure.
    #[test]
    fn without_truecolor_the_nearest_of_the_sixteen_is_shown() {
        let _colors = crate::cli::tests::force_colors();
        for (r, g, b, nearest) in [
            (0xff, 0xa5, 0x00, 3),
            (1, 2, 3, 0),
            (0xfa, 0xfa, 0xfa, 15),
            (0x80, 0x7f, 0x80, 8),
            (0x10, 0x30, 0xff, 4),
            (0x70, 0x60, 0xff, 12),
        ] {
            let color = ColorValue::Rgb(r, g, b);
            assert_eq!(color.shown(true), color);
            assert_eq!(color.shown(false), ColorValue::Named(nearest), "{r} {g} {b}");
            if !has_truecolor() {
                let named = ColorValue::Named(nearest);
                assert_eq!(color.paint("x").to_string(), named.paint("x").to_string(), "{r} {g} {b}");
            }
        }
        for color in [ColorValue::Named(9), ColorValue::Default, ColorValue::Dim] {
            assert_eq!(color.shown(false), color);
        }
    }

    #[test]
    fn default_template_parses_cleanly_and_keeps_defaults() {
        let outcome = parse(DEFAULT_CONFIG);
        assert_eq!(outcome.warnings, Vec::<String>::new());
        assert_eq!(outcome.config, Config::default());
    }

    #[test]
    fn color_names_and_hex() {
        assert_eq!(ColorValue::parse("red"), Ok(ColorValue::Named(1)));
        assert_eq!(ColorValue::parse("BRIGHT_BLACK"), Ok(ColorValue::Named(8)));
        assert_eq!(ColorValue::parse("bright black"), Ok(ColorValue::Named(8)));
        assert_eq!(ColorValue::parse("purple"), Ok(ColorValue::Named(5)));
        assert_eq!(
            ColorValue::parse("#ffa500"),
            Ok(ColorValue::Rgb(255, 165, 0))
        );
        assert!(ColorValue::parse("#fff").is_err());
        assert!(ColorValue::parse("#ffa500aa").is_err());
        assert!(ColorValue::parse("blu").is_err());
        assert_eq!(ColorValue::parse("dim"), Ok(ColorValue::Dim));
        assert_eq!(ColorValue::parse(" DIM "), Ok(ColorValue::Dim));
    }

    /// `dim` is the terminal's text, faint: no color anywhere, the faint
    /// attribute in the terminal.
    #[test]
    fn dim_is_faint_default_text() {
        let _colors = crate::cli::tests::force_colors();
        assert_eq!(ColorValue::Dim.paint("x").to_string(), "x".dimmed().to_string());
        assert_eq!(ColorValue::Dim.paint("x").bold().to_string(), "x".dimmed().bold().to_string());
        assert_eq!(ColorValue::Dim.to_colored(), None);
        assert_eq!(ColorValue::Dim.to_css_hex(), None);
        assert_eq!(ColorValue::Dim.to_anstyle(), None);
        assert_eq!(cfg("warning = dim\n").theme.warning, ColorValue::Dim);
    }

    #[test]
    fn css_hex_mapping() {
        assert_eq!(ColorValue::Named(1).to_css_hex().unwrap(), "#cd0000");
        assert_eq!(
            ColorValue::Rgb(255, 165, 0).to_css_hex().unwrap(),
            "#ffa500"
        );
        assert_eq!(ColorValue::Default.to_css_hex(), None);
    }

    #[test]
    fn comments_and_blank_lines() {
        let c = cfg("# full comment\n\n  \nerror = green # inline\n");
        assert_eq!(c.theme.error, ColorValue::Named(2));
    }

    #[test]
    fn hex_value_is_not_a_comment() {
        let c = cfg("accent = #cd00cd\n");
        assert_eq!(c.theme.accent, ColorValue::Rgb(0xcd, 0x00, 0xcd));
    }

    #[test]
    fn quoted_values_are_literal() {
        let c = cfg("rusk_db = \"/tmp/my # tasks/db.json\"\n");
        assert_eq!(c.rusk_db.unwrap(), "/tmp/my # tasks/db.json");
    }

    #[test]
    fn variables_resolve_and_chain() {
        let text = "base = cyan\nalias = base\nerror = alias\n";
        let c = cfg(text);
        assert_eq!(c.theme.error, ColorValue::Named(6));
        assert_eq!(warnings(text), Vec::<String>::new());
    }

    #[test]
    fn theme_key_reference() {
        let c = cfg("accent = #123456\npriority_marker = accent\n");
        assert_eq!(c.theme.priority_marker, ColorValue::Rgb(0x12, 0x34, 0x56));
    }

    #[test]
    fn unused_variable_warns_with_line_number() {
        let w = warnings("\nno_colour = true\n");
        assert_eq!(w.len(), 1);
        assert!(w[0].starts_with("cfg:2:"), "{w:?}");
        assert!(w[0].contains("no_colour"));
    }

    #[test]
    fn forward_reference_is_a_literal_and_warns() {
        // `alias` is defined after use, so `error = alias` fails color parse.
        let w = warnings("error = alias\nalias = red\nwarning = alias\n");
        assert_eq!(w.len(), 1);
        assert!(w[0].starts_with("cfg:1:"), "{w:?}");
    }

    #[test]
    fn missing_equals_and_bad_key_warn_and_skip() {
        let w = warnings("just some words\nBadKey = red\n");
        assert_eq!(w.len(), 2);
        assert!(w[0].starts_with("cfg:1:"));
        assert!(w[1].starts_with("cfg:2:"));
    }

    #[test]
    fn duplicate_key_last_wins() {
        let c = cfg("error = green\nerror = yellow\n");
        assert_eq!(c.theme.error, ColorValue::Named(3));
    }

    #[test]
    fn default_keyword_keeps_builtin() {
        let c = cfg("error = default\nrusk_db = default\nweb_port = default\n");
        assert_eq!(c, Config::default());
    }

    #[test]
    fn default_can_be_shadowed_by_a_variable() {
        let c = cfg("default = /tmp/x.json\nrusk_db = default\n");
        assert_eq!(c.rusk_db.unwrap(), "/tmp/x.json");
    }

    #[test]
    fn bools_are_strict() {
        let c = cfg("no_color = true\ncompact = true\nbackup = false\n");
        assert!(c.no_color && c.compact && !c.backup);
        let w = warnings("no_color = yes\n");
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("no_color"));
    }

    #[test]
    fn keywords_default_and_custom_lists() {
        assert_eq!(
            Config::default().keywords,
            vec!["TEMP", "INFO", "FIXME", "WIP", "PLAN", "TODO"]
        );
        // Space- and comma-separated forms are equivalent.
        assert_eq!(cfg("keywords = BUG HACK\n").keywords, vec!["BUG", "HACK"]);
        assert_eq!(cfg("keywords = BUG, HACK\n").keywords, vec!["BUG", "HACK"]);
        assert_eq!(cfg("keywords = BUG\tHACK,\t XXX\u{a0}WIP\n").keywords, vec!["BUG", "HACK", "XXX", "WIP"]);
        // An empty value disables highlighting, silently (`""` works too);
        // other settings still reject empty values.
        let outcome = parse("keywords =\n");
        assert!(outcome.config.keywords.is_empty());
        assert!(outcome.warnings.is_empty());
        assert!(cfg("keywords = \"\"\n").keywords.is_empty());
        let w = warnings("web_token =\n");
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("empty value"));
    }

    #[test]
    fn invalid_color_warns_and_keeps_default() {
        let outcome = parse("error = blu\n");
        assert_eq!(outcome.config.theme.error, ColorValue::Named(1));
        assert_eq!(outcome.warnings.len(), 1);
        assert!(outcome.warnings[0].contains("'error'"));
        assert!(outcome.warnings[0].contains("the line is ignored"));
        // What an earlier line has set stays.
        let outcome = parse("error = green\nerror = blu\n");
        assert_eq!(outcome.config.theme.error, ColorValue::Named(2));
        assert_eq!(outcome.warnings.len(), 1);
    }

    #[test]
    fn web_and_sync_settings() {
        let c = cfg(
            "web_host = 0.0.0.0\nweb_port = 8080\nweb_token = s3cret\nweb_timeout = 15\n\
             sync_remote = user@host:/tasks/tasks.json\nsync_token = tok\n",
        );
        assert_eq!(c.web_host, "0.0.0.0");
        assert_eq!(c.web_port, 8080);
        assert_eq!(c.web_token.as_deref(), Some("s3cret"));
        assert_eq!(c.web_timeout, 15);
        assert_eq!(c.sync_remote.as_deref(), Some("user@host:/tasks/tasks.json"));
        assert_eq!(c.sync_token.as_deref(), Some("tok"));
    }

    /// R33: `web_timeout` is seconds, 0 for no limits; anything else keeps
    /// the default (a minute) with a warning that says what it takes.
    #[test]
    fn web_timeout_is_seconds_or_zero() {
        assert_eq!(Config::default().web_timeout, 60);
        assert_eq!(cfg("web_timeout = 0\n").web_timeout, 0);
        assert_eq!(cfg("web_timeout = 600\n").web_timeout, 600);
        assert_eq!(cfg("web_timeout = 5\nweb_timeout = default\n").web_timeout, 60);
        for bad in ["web_timeout = 30s\n", "web_timeout = -1\n", "web_timeout = 1.5\n"] {
            let outcome = parse(bad);
            assert_eq!(outcome.config.web_timeout, 60, "{bad}");
            assert_eq!(outcome.warnings.len(), 1, "{bad}");
            assert!(outcome.warnings[0].contains("'web_timeout': seconds, 0 for no limits"), "{}", outcome.warnings[0]);
        }
    }

    #[test]
    fn crlf_is_tolerated() {
        let c = cfg("error = green\r\ncompact = true\r\n");
        assert_eq!(c.theme.error, ColorValue::Named(2));
        assert!(c.compact);
    }

    #[test]
    fn empty_value_warns() {
        let w = warnings("web_token =\n");
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("empty value"));
    }

    #[test]
    fn rusk_db_is_kept_as_written() {
        // `~` is expanded where every location is read (crate::location),
        // for RUSK_DB as much as for rusk_db.
        let c = cfg("rusk_db = ~/tasks/db.json\n");
        assert_eq!(c.rusk_db.as_deref(), Some("~/tasks/db.json"));
    }

    #[test]
    fn remote_locations_are_kept_verbatim() {
        let c = cfg("rusk_db = https://tasks.example.com\ndb_token = tok\ngit_backend = true\n");
        assert_eq!(c.rusk_db.as_deref(), Some("https://tasks.example.com"));
        assert_eq!(c.db_token.as_deref(), Some("tok"));
        assert!(c.git_backend);
    }

    /// The manual page names every setting. The theme keys are in CONFIG.md.
    #[test]
    fn the_manual_page_has_every_setting() {
        let page = include_str!("../man/rusk.1");
        for key in SETTINGS {
            assert!(
                page.lines().any(|line| line.split('|').next() == Some(key)),
                "{key} is not in the table of man/rusk.1"
            );
        }
    }

    #[test]
    fn theme_entries_cover_all_keys() {
        let t = Theme::default();
        assert_eq!(t.entries().len(), Theme::KEYS.len());
        assert_eq!(t.entries().len(), 39);
    }
}
