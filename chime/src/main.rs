//! chime — слушает вывод команды и подаёт голос MIDI-нотами.
//!
//! Шаблоны нужны только для сигналов: сам вывод проходит насквозь, если не
//! передан `-f`. Прогресс распознаётся отдельно (проценты, дроби, полоски) и
//! озвучивается хроматизмом от `progress_from` до `progress_to`.

use clap::{Parser, Subcommand};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "chime", about = "Сигналы по шаблонам вывода команд", version)]
struct Cli {
    /// Ноты на каждую строку: C4E4G4, "C4 E4 G4"
    #[arg(short = 'c', long)]
    chime: Option<String>,

    /// Сценарий из конфига
    #[arg(short = 's', long)]
    scenario: Option<String>,

    /// Печатать только строки, совпавшие с шаблоном
    #[arg(short = 'f', long)]
    filter: bool,

    /// Пикать по прогрессу (проценты, дроби, полоски)
    #[arg(short = 'p', long)]
    progress: bool,

    /// Печатать ноты вместо MIDI
    #[arg(long)]
    dry_run: bool,

    /// Устройство raw-MIDI: имя в /dev/snd или полный путь
    #[arg(short = 'd', long)]
    device: Option<String>,

    /// Путь к конфигу
    #[arg(long)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Показать или изменить настройки
    Config {
        /// get | set | list | path
        action: Option<String>,
        /// Ключ (точечный путь, например progress_step)
        key: Option<String>,
        /// Значение для set
        value: Option<String>,
    },
}

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    device: Option<String>,
    #[serde(default = "default_velocity")]
    velocity: u8,
    #[serde(default = "default_ms")]
    note_ms: u64,
    #[serde(default)]
    patterns: HashMap<String, String>,
    #[serde(default)]
    scenarios: HashMap<String, Scenario>,
    /// Нижняя нота прогресса (0 %).
    #[serde(default = "default_from")]
    progress_from: String,
    /// Верхняя нота прогресса (100 %).
    #[serde(default = "default_to")]
    progress_to: String,
    /// Длительность стаккато для пиков прогресса, мс.
    #[serde(default = "default_staccato")]
    progress_staccato_ms: u64,
    /// Шаг прогресса: пик на каждом таком проценте (1, 2, 5, 10…).
    #[serde(default = "default_step")]
    progress_step: f64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            device: None,
            velocity: default_velocity(),
            note_ms: default_ms(),
            patterns: HashMap::new(),
            scenarios: HashMap::new(),
            progress_from: default_from(),
            progress_to: default_to(),
            progress_staccato_ms: default_staccato(),
            progress_step: default_step(),
        }
    }
}

fn default_velocity() -> u8 {
    45
}
fn default_ms() -> u64 {
    180
}
fn default_from() -> String {
    "A2".into()
}
fn default_to() -> String {
    "A6".into()
}
fn default_staccato() -> u64 {
    50
}
fn default_step() -> f64 {
    5.0
}

#[derive(Deserialize, Default)]
struct Scenario {
    #[serde(default)]
    notes: HashMap<String, String>,
    #[serde(default)]
    ms: HashMap<String, u64>,
    /// Сценарий сам включает озвучку прогресса.
    #[serde(default)]
    progress: bool,
    /// Свой шаг прогресса для сценария.
    #[serde(default)]
    progress_step: Option<f64>,
}

fn config_path() -> PathBuf {
    if let Some(p) = env::var_os("CHIME_CONFIG") {
        return PathBuf::from(p);
    }
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let user = home.join(".config/my_gnu/chime.toml");
    if user.exists() {
        return user;
    }
    PathBuf::from("/etc/my_gnu/chime.toml")
}

fn load_config(path: &PathBuf) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Ноты: «C4E4G4», «C4 E4 G4», «F#4, G#4, C5».
fn parse_notes(s: &str) -> Vec<u8> {
    let re = Regex::new(r"(?i)([A-G])([#b]?)(-?\d)").unwrap();
    let mut out = Vec::new();
    for c in re.captures_iter(s) {
        let base = match c[1].to_ascii_uppercase().as_str() {
            "C" => 0,
            "D" => 2,
            "E" => 4,
            "F" => 5,
            "G" => 7,
            "A" => 9,
            "B" => 11,
            _ => continue,
        };
        let alter: i32 = match &c[2] {
            "#" => 1,
            "b" => -1,
            _ => 0,
        };
        let octave: i32 = c[3].parse().unwrap_or(4);
        let note = (octave + 1) * 12 + base + alter;
        if (0..=127).contains(&note) {
            out.push(note as u8);
        }
    }
    out
}

/// Ловит прогресс: проценты, дроби 3/10, «3 of 10», полоски [####   ].
fn detect_progress(
    line: &str,
    re_percent: &Regex,
    re_fraction: &Regex,
    re_of: &Regex,
) -> Option<f64> {
    if let Some(c) = re_percent.captures_iter(line).last() {
        if let Ok(raw) = c[1].replace(',', ".").parse::<f64>() {
            return Some(raw.clamp(0.0, 100.0));
        }
    }
    if let Some(c) = re_fraction.captures_iter(line).last() {
        let a: f64 = c[1].parse().ok()?;
        let b: f64 = c[2].parse().ok()?;
        if b > 0.0 {
            return Some((a / b * 100.0).clamp(0.0, 100.0));
        }
    }
    if let Some(c) = re_of.captures_iter(line).last() {
        let a: f64 = c[1].parse().ok()?;
        let b: f64 = c[2].parse().ok()?;
        if b > 0.0 {
            return Some((a / b * 100.0).clamp(0.0, 100.0));
        }
    }
    // Полоска: [####    ] или 45% [====>   ]
    let trimmed = line.trim();
    if let (Some(open), Some(close)) = (trimmed.find('['), trimmed.rfind(']')) {
        if close > open {
            let bar = &trimmed[open + 1..close];
            // Ширина полоски — все символы внутри скобок, включая пробелы:
            // «[####      ]» это 4 из 10, то есть 40 %.
            let total = bar.chars().count();
            if total >= 5 {
                let filled = bar
                    .chars()
                    .filter(|c| matches!(c, '#' | '=' | '>' | '█' | '■'))
                    .count();
                return Some((filled as f64 / total as f64 * 100.0).clamp(0.0, 100.0));
            }
        }
    }
    None
}

struct Player {
    out: Option<File>,
    velocity: u8,
    dry_run: bool,
}

impl Player {
    fn new(cfg: &Config, device_override: Option<String>, dry_run: bool) -> Player {
        let name = device_override.or_else(|| cfg.device.clone());
        let path = name.map(|n| {
            let p = PathBuf::from(&n);
            if p.is_absolute() {
                p
            } else {
                PathBuf::from("/dev/snd").join(n)
            }
        });
        let out = if dry_run {
            None
        } else {
            path.as_ref().and_then(|p| {
                OpenOptions::new()
                    .write(true)
                    .open(p)
                    .map_err(|e| eprintln!("chime: {}: {e}", p.display()))
                    .ok()
            })
        };
        Player {
            out,
            velocity: cfg.velocity.min(127),
            dry_run,
        }
    }

    fn play(&mut self, note: u8, ms: u64) {
        if self.dry_run {
            eprintln!("chime: ♪ {note}");
            sleep(Duration::from_millis(ms));
            return;
        }
        match self.out.as_mut() {
            Some(f) => {
                let _ = f.write_all(&[0x90, note, self.velocity]);
                let _ = f.flush();
                sleep(Duration::from_millis(ms));
                let _ = f.write_all(&[0x80, note, 0]);
                let _ = f.flush();
            }
            None => {
                eprint!("\x07");
                let _ = io::stderr().flush();
                sleep(Duration::from_millis(ms));
            }
        }
    }

    fn play_all(&mut self, notes: &[u8], ms: u64) {
        for n in notes {
            self.play(*n, ms);
        }
    }

    fn silence(&mut self) {
        if let Some(f) = self.out.as_mut() {
            let _ = f.write_all(&[0xB0, 123, 0]);
            let _ = f.flush();
        }
    }
}

/// Линейная карта процента в ноту между двумя границами.
fn progress_note(pct: f64, from: u8, to: u8) -> u8 {
    let span = to as f64 - from as f64;
    (from as f64 + span * (pct / 100.0)).round().clamp(0.0, 127.0) as u8
}

fn parse_scalar(v: &str) -> toml::Value {
    if let Ok(n) = v.parse::<i64>() {
        return toml::Value::Integer(n);
    }
    if let Ok(f) = v.parse::<f64>() {
        return toml::Value::Float(f);
    }
    if v.eq_ignore_ascii_case("true") {
        return toml::Value::Boolean(true);
    }
    if v.eq_ignore_ascii_case("false") {
        return toml::Value::Boolean(false);
    }
    toml::Value::String(v.to_string())
}

fn set_key(doc: &mut toml::Value, key: &str, value: toml::Value) {
    let parts: Vec<&str> = key.split('.').collect();
    let mut cur = doc;
    for part in &parts[..parts.len() - 1] {
        if !cur.is_table() {
            *cur = toml::Value::Table(Default::default());
        }
        cur = cur
            .as_table_mut()
            .unwrap()
            .entry(part.to_string())
            .or_insert(toml::Value::Table(Default::default()));
    }
    if let Some(t) = cur.as_table_mut() {
        t.insert(parts[parts.len() - 1].to_string(), value);
    }
}

fn get_key<'a>(doc: &'a toml::Value, key: &str) -> Option<&'a toml::Value> {
    let mut cur = doc;
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn cmd_config(action: Option<String>, key: Option<String>, value: Option<String>) {
    let path = config_path();
    let mut doc: toml::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or_else(|| toml::Value::Table(Default::default()));

    match action.as_deref().unwrap_or("list") {
        "path" => println!("{}", path.display()),
        "list" | "show" => match doc.as_table() {
            Some(t) => {
                for (k, v) in t {
                    println!("{k} = {v}");
                }
            }
            None => println!("конфиг пуст"),
        },
        "get" => {
            let Some(key) = key else {
                eprintln!("chime config get <ключ>");
                std::process::exit(2);
            };
            match get_key(&doc, &key) {
                Some(v) => println!("{v}"),
                None => {
                    eprintln!("нет такого ключа: {key}");
                    std::process::exit(1);
                }
            }
        }
        "set" => {
            let (Some(key), Some(value)) = (key, value) else {
                eprintln!("chime config set <ключ> <значение>");
                std::process::exit(2);
            };
            set_key(&mut doc, &key, parse_scalar(&value));
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let text = toml::to_string_pretty(&doc).unwrap_or_default();
            if let Err(e) = std::fs::write(&path, text) {
                eprintln!("chime: {}: {e}", path.display());
                std::process::exit(1);
            }
            println!("{key} = {value}");
        }
        other => {
            eprintln!("неизвестное действие: {other} (get|set|list|path)");
            std::process::exit(2);
        }
    }
}

fn main() {
    let cli = Cli::parse();

    if let Some(Cmd::Config { action, key, value }) = cli.cmd {
        cmd_config(action, key, value);
        return;
    }

    let cfg_path = cli.config.clone().unwrap_or_else(config_path);
    let cfg = match load_config(&cfg_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("chime: конфиг не прочитан ({e}), работаю со значениями по умолчанию");
            Config::default()
        }
    };

    let mut rules: Vec<(String, Regex, Vec<u8>, u64)> = Vec::new();
    let mut scenario_progress = false;
    let mut progress_step = cfg.progress_step;

    if let Some(sc) = &cli.scenario {
        let mapping = cfg.scenarios.get(sc);
        if let Some(m) = mapping {
            scenario_progress = m.progress;
            if let Some(step) = m.progress_step {
                progress_step = step;
            }
        }
        let mut unknown: Vec<String> = Vec::new();
        for (name, pat) in &cfg.patterns {
            let notes = mapping.and_then(|m| m.notes.get(name)).cloned();
            let Some(notes) = notes else {
                unknown.push(name.clone());
                continue;
            };
            match Regex::new(pat) {
                Ok(re) => {
                    let ms = mapping
                        .and_then(|m| m.ms.get(name))
                        .copied()
                        .unwrap_or(cfg.note_ms);
                    rules.push((name.clone(), re, parse_notes(&notes), ms));
                }
                Err(e) => eprintln!("chime: шаблон {name}: {e}"),
            }
        }
        if rules.is_empty() && !scenario_progress {
            eprintln!("chime: в сценарии «{sc}» нет нот (шаблоны без нот: {unknown:?})");
        }
    }

    let inline = cli.chime.as_deref().map(parse_notes).unwrap_or_default();
    let want_progress = cli.progress || scenario_progress;
    if inline.is_empty() && rules.is_empty() && !want_progress {
        eprintln!("chime: нечего играть — задай --chime, --scenario или --progress");
        std::process::exit(2);
    }

    let from = parse_notes(&cfg.progress_from).first().copied().unwrap_or(45);
    let to = parse_notes(&cfg.progress_to).first().copied().unwrap_or(93);
    let staccato = cfg.progress_staccato_ms;

    let re_percent = Regex::new(r"(\d{1,3}(?:[.,]\d+)?)\s*%").unwrap();
    let re_fraction = Regex::new(r"\b(\d+)\s*/\s*(\d+)\b").unwrap();
    let re_of = Regex::new(r"(?i)\b(\d+)\s+(?:of|из)\s+(\d+)\b").unwrap();

    let mut player = Player::new(&cfg, cli.device.clone(), cli.dry_run);
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut buf: Vec<u8> = Vec::new();
    let mut last_tick = f64::NEG_INFINITY;

    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("chime: {e}");
                break;
            }
        }
        let text = buf.clone();
        let mut start = 0usize;
        while start < text.len() {
            let mut end = text.len();
            let mut delim: Option<u8> = None;
            for (i, b) in text.iter().enumerate().skip(start) {
                if *b == b'\n' || *b == b'\r' {
                    end = i;
                    delim = Some(*b);
                    break;
                }
            }
            let piece = String::from_utf8_lossy(&text[start..end]).to_string();
            start = if delim.is_some() { end + 1 } else { text.len() };
            if piece.is_empty() {
                continue;
            }

            let mut matched = false;
            for (_name, re, notes, ms) in &rules {
                if re.is_match(&piece) {
                    matched = true;
                    player.play_all(notes, *ms);
                    break;
                }
            }

            if want_progress {
                if let Some(pct) = detect_progress(&piece, &re_percent, &re_fraction, &re_of) {
                    let tick = (pct / progress_step).floor();
                    if tick > last_tick {
                        last_tick = tick;
                        player.play(progress_note(pct, from, to), staccato);
                    }
                }
            }

            if !inline.is_empty() && !matched {
                player.play_all(&inline, cfg.note_ms);
            }

            if !cli.filter || matched {
                print!("{piece}");
                if delim == Some(b'\n') {
                    print!("\n");
                }
                let _ = io::stdout().flush();
            }
        }
    }
    player.silence();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_parse_compact_and_spaced() {
        assert_eq!(parse_notes("C4E4G4"), vec![60, 64, 67]);
        assert_eq!(parse_notes("C4 E4 G4"), vec![60, 64, 67]);
        assert_eq!(parse_notes("F#4, G#4, C5"), vec![66, 68, 72]);
        assert_eq!(parse_notes("Db5"), vec![73]);
        assert_eq!(parse_notes("A2"), vec![45]);
        assert_eq!(parse_notes("A6"), vec![93]);
    }

    #[test]
    fn progress_mapping_is_linear() {
        assert_eq!(progress_note(0.0, 45, 93), 45);
        assert_eq!(progress_note(100.0, 45, 93), 93);
        assert_eq!(progress_note(50.0, 45, 93), 69);
    }

    #[test]
    fn detects_percent_fraction_and_bar() {
        let p = Regex::new(r"(\d{1,3}(?:[.,]\d+)?)\s*%").unwrap();
        let f = Regex::new(r"\b(\d+)\s*/\s*(\d+)\b").unwrap();
        let o = Regex::new(r"(?i)\b(\d+)\s+(?:of|из)\s+(\d+)\b").unwrap();

        assert_eq!(detect_progress("Progress 42%", &p, &f, &o), Some(42.0));
        assert_eq!(detect_progress("3/10 files", &p, &f, &o), Some(30.0));
        assert_eq!(detect_progress("Copying 5 of 20", &p, &f, &o), Some(25.0));
        let bar = detect_progress("[####      ]", &p, &f, &o).unwrap();
        assert!((bar - 40.0).abs() < 5.0, "bar={bar}");
        assert_eq!(detect_progress("просто строка", &p, &f, &o), None);
    }

    #[test]
    fn config_set_and_get_roundtrip() {
        let mut doc: toml::Value = "velocity = 45\n".parse().unwrap();
        set_key(&mut doc, "velocity", toml::Value::Integer(30));
        assert_eq!(get_key(&doc, "velocity").unwrap().as_integer(), Some(30));
        set_key(&mut doc, "scenarios.apt.notes.done", toml::Value::String("C4".into()));
        assert_eq!(
            get_key(&doc, "scenarios.apt.notes.done")
                .unwrap()
                .as_str(),
            Some("C4")
        );
    }
}
