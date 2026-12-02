//! The settings of the in-game menu (`F1`; off with `VICTORY_MENU=0`).
//!
//! Settings, descriptions, choices, folders and display defaults come from
//! `config/menu.default.txt` (or the file `VICTORY_MENU_DEFS` names). The menu
//! saves its overrides to `VICTORY_MENU_FILE` (`local/victory-settings.txt`
//! under `run.sh`), which `run.sh` parses as plain `NAME=value` data after
//! `run.conf` while keeping CLI arguments above both.

use std::path::{Path, PathBuf};

/// Built-in menu definitions (`config/menu.default.txt`), used whenever
/// `VICTORY_MENU_DEFS` is unset or unreadable.
pub const DEFAULT_DEFS: &str = include_str!("../../../config/menu.default.txt");

/// One setting from `config/menu.default.txt`: variable name, menu label and
/// folder, description, cycled choices (besides "not set"), display default
/// when unset, and whether changes apply immediately in the running process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    pub name: String,
    pub label: String,
    pub folder: String,
    pub help: String,
    pub choices: Vec<String>,
    pub default: String,
    pub live: bool,
}

fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Safe scalar value for menu settings (covers resolutions, floats, negative
/// biases, `series-x`, `nativeaa`, and aspect ratios like `21:9`; rejects any
/// shell metacharacter, whitespace, quotes, or path separators).
pub fn valid_value(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn default_label(name: &str) -> String {
    name.strip_prefix("VICTORY_")
        .unwrap_or(name)
        .replace('_', " ")
        .to_ascii_uppercase()
}

/// Parses `config/menu.default.txt` (or `run.conf.default`): comment lines
/// above a `NAME=default` line describe it; `# folder: ...`, `# label: ...`,
/// `# choices: a|b|c` (default `0|1`) and `# live: 1` supply metadata.
pub fn parse_defs(text: &str) -> Vec<Setting> {
    let mut out = Vec::new();
    let mut folder = String::from("SETTINGS");
    let mut label: Option<String> = None;
    let mut help: Vec<&str> = Vec::new();
    let mut choices: Option<Vec<String>> = None;
    let mut live = false;

    for line in text.lines().map(str::trim) {
        if let Some(c) = line.strip_prefix('#') {
            let c = c.trim();
            if let Some(f) = c.strip_prefix("folder:") {
                let f = f.trim();
                if !f.is_empty() {
                    folder = f.to_ascii_uppercase();
                }
                label = None;
                help.clear();
                choices = None;
                live = false;
            } else if let Some(l) = c.strip_prefix("label:") {
                let l = l.trim();
                if !l.is_empty() {
                    label = Some(l.to_ascii_uppercase());
                }
            } else if let Some(list) = c.strip_prefix("choices:") {
                let parsed: Vec<String> = list
                    .split('|')
                    .map(str::trim)
                    .filter(|v| !v.is_empty() && valid_value(v))
                    .map(str::to_owned)
                    .collect();
                if !parsed.is_empty() {
                    choices = Some(parsed);
                }
            } else if let Some(v) = c.strip_prefix("live:") {
                live = matches!(v.trim(), "1" | "true" | "yes");
            } else if !c.is_empty() {
                help.push(c);
            }
        } else if let Some((name, default)) = line.split_once('=') {
            let name = name.trim();
            let default = default.trim();
            if valid_ident(name) && valid_value(default) {
                out.push(Setting {
                    name: name.to_owned(),
                    label: label.take().unwrap_or_else(|| default_label(name)),
                    folder: folder.clone(),
                    help: help.join(" "),
                    choices: choices
                        .take()
                        .unwrap_or_else(|| vec!["0".into(), "1".into()]),
                    default: default.to_owned(),
                    live,
                });
            }
            label = None;
            help.clear();
            choices = None;
            live = false;
        } else {
            label = None;
            help.clear();
            choices = None;
            live = false;
        }
    }
    out
}

/// Loads definitions from `VICTORY_MENU_DEFS` when set and readable, else
/// [`DEFAULT_DEFS`].
pub fn load_defs() -> Vec<Setting> {
    if let Some(path) = std::env::var_os("VICTORY_MENU_DEFS").filter(|v| !v.is_empty())
        && let Ok(text) = std::fs::read_to_string(path)
    {
        let parsed = parse_defs(&text);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    parse_defs(DEFAULT_DEFS)
}

/// The rows below the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Save settings, close the game cleanly and ask `run.sh` to start again.
    Restart,
    /// Save settings and close the game cleanly.
    Quit,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::Restart => "Save settings and restart game",
            Action::Quit => "Quit game",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            Action::Restart => {
                "Enter or F10: saves the settings, closes the game and starts it again."
            }
            Action::Quit => "Enter: saves the settings and closes the game.",
        }
    }
}

/// The file whose presence at exit asks `run.sh` to start the game again,
/// next to the menu's own file (`local/restart` under `run.sh`).
pub fn restart_flag(menu_file: &Path) -> PathBuf {
    menu_file.with_file_name("restart")
}

/// The file the game lists the settings it turned off in, next to the
/// menu's own file: `NAME=reason` lines, rewritten at every start.
pub fn attention_file(menu_file: &Path) -> PathBuf {
    menu_file.with_file_name("attention")
}

fn menu_file() -> Option<PathBuf> {
    std::env::var_os("VICTORY_MENU_FILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Forgets the settings turned off by an earlier start.
pub fn clear_attention() {
    if let Some(file) = menu_file() {
        let _ = std::fs::remove_file(attention_file(&file));
    }
}

/// The game turned `name` off for this run (`reason`) instead of failing:
/// said on the console, and listed for the menu to mark.
pub fn needs_attention(name: &str, reason: &str) {
    eprintln!("VIctory: {name} is off: {reason}");
    let Some(file) = menu_file() else { return };
    let line = format!("{name}={}\n", reason.replace(['\n', '\r'], " "));
    let path = attention_file(&file);
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")));
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    text.push_str(&line);
    let _ = std::fs::write(path, text);
}

/// What `needs_attention` listed: `(name, reason)`.
pub fn read_attention(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().split_once('='))
        .map(|(n, r)| (n.trim().to_owned(), r.trim().to_owned()))
        .collect()
}

static OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the F1 settings menu is open: the title gets no keyboard or mouse
/// input while it is.
pub fn is_open() -> bool {
    OPEN.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_open(open: bool) {
    OPEN.store(open, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the menu is enabled (on unless `VICTORY_MENU=0`).
pub fn enabled() -> bool {
    !std::env::var("VICTORY_MENU").is_ok_and(|v| v.trim() == "0")
}

/// Parses `NAME=value` lines of known settings (comments, blank lines, unknown
/// names and unsafe values are ignored).
pub fn parse_saved(settings: &[Setting], conf: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in conf.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((n, v)) = trimmed.split_once('=') else {
            continue;
        };
        let (n, v) = (n.trim(), v.trim());
        if !settings.iter().any(|s| s.name == n) || !valid_value(v) {
            continue;
        }
        out.retain(|(existing, _)| existing != n);
        if !v.is_empty() {
            out.push((n.to_owned(), v.to_owned()));
        }
    }
    out
}

/// The menu's data model: a value (or none) for each setting, and the selected
/// row.
pub struct Menu {
    pub settings: Vec<Setting>,
    values: Vec<Option<String>>,
    /// Settings the game turned off at this start, and why.
    pub attention: Vec<(String, String)>,
    pub selected: usize,
}

impl Menu {
    /// The values in `conf` (`NAME=value` lines), else those `env` reports;
    /// `None` means the setting's default applies.
    pub fn new(settings: Vec<Setting>, conf: &str, env: impl Fn(&str) -> Option<String>) -> Menu {
        let parsed = parse_saved(&settings, conf);
        let values = settings
            .iter()
            .map(|s| {
                parsed
                    .iter()
                    .find(|(n, _)| *n == s.name)
                    .map(|(_, v)| v.clone())
                    .or_else(|| env(&s.name).filter(|v| !v.is_empty() && valid_value(v)))
            })
            .collect();
        Menu {
            settings,
            values,
            attention: Vec::new(),
            selected: 0,
        }
    }

    /// `defs`: path to definitions file; `file`: path to the menu's saved file.
    pub fn load(defs: &Path, file: &Path) -> Menu {
        let defs_text = std::fs::read_to_string(defs).unwrap_or_else(|_| DEFAULT_DEFS.to_owned());
        let conf = std::fs::read_to_string(file).unwrap_or_default();
        let mut menu = Menu::new(parse_defs(&defs_text), &conf, |n| std::env::var(n).ok());
        menu.attention = read_attention(&attention_file(file));
        menu
    }

    /// Why the game turned `row`'s setting off at this start, if it did.
    pub fn attention_for(&self, row: usize) -> Option<&str> {
        let name = &self.settings.get(row)?.name;
        self.attention
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r.as_str())
    }

    /// The rows: each setting, then the actions.
    pub fn rows(&self) -> usize {
        self.settings.len() + 2
    }

    /// The action the selected row is, if it is not a setting.
    pub fn action(&self) -> Option<Action> {
        match self.selected.checked_sub(self.settings.len()) {
            Some(0) => Some(Action::Restart),
            Some(_) => Some(Action::Quit),
            None => None,
        }
    }

    pub fn up(&mut self) {
        let n = self.rows();
        self.selected = (self.selected + n - 1) % n;
    }

    pub fn down(&mut self) {
        self.selected = (self.selected + 1) % self.rows();
    }

    /// Steps the selected setting to its next (`1`) or previous (`-1`) value;
    /// "not set" sits before the first choice and after the last.
    pub fn change(&mut self, step: i32) {
        let Some(setting) = self.settings.get(self.selected) else {
            return;
        };
        let at = match &self.values[self.selected] {
            None => 0,
            Some(v) => setting
                .choices
                .iter()
                .position(|c| c == v)
                .map_or(0, |i| i + 1),
        };
        let n = setting.choices.len() as i32 + 1;
        let next = (at as i32 + step).rem_euclid(n) as usize;
        self.values[self.selected] = (next > 0).then(|| setting.choices[next - 1].clone());
    }

    pub fn reset(&mut self) {
        if let Some(v) = self.values.get_mut(self.selected) {
            *v = None;
        }
    }

    pub fn value(&self, row: usize) -> Option<&str> {
        self.values.get(row)?.as_deref()
    }

    /// What applies for `row`: its explicit value (`false`), else its default (`true`).
    pub fn effective(&self, row: usize) -> (&str, bool) {
        match self.value(row) {
            Some(v) => (v, false),
            None => (&self.settings[row].default, true),
        }
    }

    /// Serialized `NAME=value` text for every setting that has an explicit value.
    pub fn conf(&self) -> String {
        self.settings
            .iter()
            .zip(&self.values)
            .filter_map(|(s, v)| v.as_ref().map(|v| format!("{}={v}\n", s.name)))
            .collect()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.conf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFS: &str = "# header\n\n# folder: GRAPHICS\n# Warm up.\n# More.\nVICTORY_WARM=\n\n# Size.\n# label: OUTPUT\n# choices: a|b\nVICTORY_OUTPUT=a\nbad name=1\nMUTE=\n";

    fn none(_: &str) -> Option<String> {
        None
    }

    fn menu(conf: &str) -> Menu {
        Menu::new(parse_defs(DEFS), conf, none)
    }

    #[test]
    fn the_defaults_file_gives_names_help_choices_and_defaults() {
        let s = parse_defs(DEFS);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].name, "VICTORY_WARM");
        assert_eq!(s[0].folder, "GRAPHICS");
        assert_eq!(s[0].label, "WARM");
        assert_eq!(s[0].help, "Warm up. More.");
        assert_eq!(s[0].choices, ["0", "1"]);
        assert_eq!(s[1].label, "OUTPUT");
        assert_eq!(s[1].choices, ["a", "b"]);
        assert_eq!(s[1].default, "a");
        assert_eq!(s[2].help, "");
    }

    #[test]
    fn the_real_defaults_file_parses_and_includes_new_switches() {
        let s = parse_defs(DEFAULT_DEFS);
        assert!(s.len() >= 28);
        assert!(
            s.iter()
                .all(|s| !s.help.is_empty() && !s.choices.is_empty() && !s.label.is_empty())
        );
        for (name, default) in [
            ("VICTORY_ASPECT", ""),
            ("VICTORY_HUD_LINES", ""),
            ("VICTORY_PILLARBOX", ""),
            ("VICTORY_LOD_SCALE", ""),
            ("VICTORY_SMALL_CULL", ""),
            ("VICTORY_VEHICLE_LOD_BIAS", ""),
            ("VICTORY_QUAD_GUARD", ""),
            ("VICTORY_PANEL", "full"),
            ("VICTORY_LOG", "info"),
        ] {
            assert!(
                s.iter().any(|s| s.name == name && s.default == default),
                "missing {name}={default} in config/menu.default.txt"
            );
        }
        let fsr = s.iter().find(|s| s.name == "VICTORY_FSR_4K").unwrap();
        assert!(fsr.choices.iter().any(|c| c == "nativeaa"));
    }

    #[test]
    fn all_real_defaults_choices_round_trip() {
        let settings = parse_defs(DEFAULT_DEFS);
        for (row, setting) in settings.iter().enumerate() {
            for choice in &setting.choices {
                let conf = format!("{}={choice}\n", setting.name);
                let menu = Menu::new(settings.clone(), &conf, none);
                assert_eq!(
                    menu.value(row),
                    Some(choice.as_str()),
                    "{}={choice} should round-trip through parse_saved()",
                    setting.name
                );
                assert_eq!(menu.conf(), conf);
            }
        }
    }

    #[test]
    fn cycles_through_unset_and_the_choices() {
        let mut m = menu("");
        assert_eq!(m.effective(0), ("", true));
        m.change(1);
        assert_eq!(m.value(0), Some("0"));
        m.change(1);
        assert_eq!(m.value(0), Some("1"));
        m.change(1);
        assert_eq!(m.value(0), None);
        m.change(-1);
        assert_eq!(m.value(0), Some("1"));
        m.reset();
        assert_eq!(m.effective(1), ("a", true));
    }

    #[test]
    fn the_file_round_trips_and_wins_over_the_environment() {
        let env = |n: &str| (n == "MUTE").then(|| "1".to_owned());
        let m = Menu::new(parse_defs(DEFS), "VICTORY_OUTPUT=b\nMUTE=0\n", env);
        assert_eq!(m.value(1), Some("b"));
        assert_eq!(m.value(2), Some("0"));
        assert_eq!(m.conf(), "VICTORY_OUTPUT=b\nMUTE=0\n");
        let m = Menu::new(parse_defs(DEFS), "", env);
        assert_eq!(m.value(2), Some("1"));
    }

    #[test]
    fn unknown_names_and_odd_values_are_dropped() {
        let m = menu("EVIL=1\nMUTE=$(rm -rf ~)\nVICTORY_WARM=0\n");
        assert_eq!(m.conf(), "VICTORY_WARM=0\n");
    }

    #[test]
    fn rows_the_game_turned_off_are_marked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("victory-settings.txt");
        std::fs::write(attention_file(&file), "MUTE=needs a sound card\nOTHER=x\n").unwrap();
        let defs = dir.path().join("defs.txt");
        std::fs::write(&defs, DEFS).unwrap();
        let m = Menu::load(&defs, &file);
        assert_eq!(m.attention_for(2), Some("needs a sound card"));
        assert_eq!(m.attention_for(0), None);
    }

    #[test]
    fn selection_wraps_and_restart_label_matches() {
        let mut m = menu("");
        m.up();
        assert_eq!(m.action(), Some(Action::Quit));
        m.up();
        assert_eq!(m.action(), Some(Action::Restart));
        assert_eq!(Action::Restart.label(), "Save settings and restart game");
        m.change(1);
        m.reset();
        assert_eq!(m.conf(), "");
        m.up();
        assert_eq!(m.selected, 2);
        m.down();
        m.down();
        m.down();
        assert_eq!(m.selected, 0);
        assert_eq!(m.action(), None);
        assert_eq!(
            restart_flag(Path::new("local/victory-settings.txt")),
            Path::new("local/restart")
        );
    }
}
