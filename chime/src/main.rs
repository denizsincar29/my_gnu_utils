//! chime — слушает вывод команды и озвучивает события MIDI-нотами.
//!
//! Шаблоны нужны только для сигналов: сам вывод проходит насквозь, если не
//! передан `-f`. Так `sudo apt upgrade | chime --scenario apt` не меняет
//! вывод apt, но подаёт голос, когда apt спрашивает про конфиг-файлы.

use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

#[derive(Deserialize, Default)]
struct Config {
    /// Устройство raw-MIDI: имя в /dev/snd или полный путь.
    #[serde(default)]
    device: Option<String>,
    /// Громкость нот 0–127.
    #[serde(default = "default_velocity")]
    velocity: u8,
    /// Длительность ноты по умолчанию, мс.
    #[serde(default = "default_ms")]
    note_ms: u64,
    /// Шаблоны: имя -> регулярное выражение.
    #[serde(default)]
    patterns: HashMap<String, String>,
    /// Сценарии: имя -> набор нот и длительностей по шаблонам.
    #[serde(default)]
    scenarios: HashMap<String, Scenario>,
}

#[derive(Deserialize, Default)]
struct Scenario {
    /// Шаблон -> ноты.
    #[serde(default)]
    notes: HashMap<String, String>,
    /// Шаблон -> длительность, мс (переопределяет note_ms).
    #[serde(default)]
    ms: HashMap<String, u64>,
}

fn default_velocity() -> u8 {
    100
}

fn default_ms() -> u64 {
    180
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
    let text = fs_read(path)?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn fs_read(path: &PathBuf) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// «C4E4G4», «C4 E4 G4», «F#4, G#4, C5» — всё в список (нота, длительность по умолчанию).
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
        let alter = match &c[2] {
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
        if self.dry_run || self.out.is_none() {
            if self.dry_run {
                eprintln!("chime: ♪ {note}");
            } else {
                eprint!("\x07");
                let _ = io::stderr().flush();
            }
            sleep(Duration::from_millis(ms));
            return;
        }
        let f = self.out.as_mut().unwrap();
        let _ = f.write_all(&[0x90, note, self.velocity]);
        let _ = f.flush();
        sleep(Duration::from_millis(ms));
        let _ = f.write_all(&[0x80, note, 0]);
        let _ = f.flush();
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

struct Args {
    chime: Option<String>,
    scenario: Option<String>,
    filter: bool,
    progress: bool,
    dry_run: bool,
    device: Option<String>,
    config: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut a = Args {
        chime: None,
        scenario: None,
        filter: false,
        progress: false,
        dry_run: false,
        device: None,
        config: None,
    };
    let mut it = env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--chime" | "-c" => a.chime = it.next(),
            "--scenario" | "-s" => a.scenario = it.next(),
            "--device" | "-d" => a.device = it.next(),
            "--config" => a.config = it.next().map(PathBuf::from),
            "-f" | "--filter" => a.filter = true,
            "--progress" => a.progress = true,
            "--dry-run" => a.dry_run = true,
            "-h" | "--help" => {
                eprintln!(
                    "chime — сигналы по шаблонам вывода\n\
                     \n\
                     cmd | chime --chime \"C4E4G4\"            сыграть ноты на каждой строке\n\
                     cmd | chime -s apt                        сценарий из конфига\n\
                     cmd | chime -s apt -f                     и фильтровать вывод по шаблонам\n\
                     cmd | chime --progress                    пикать по процентам (10,20,…)\n\
                     \n\
                     --dry-run — печатать ноты вместо MIDI; --config, --device — переопределить конфиг"
                );
                std::process::exit(0);
            }
            other => {
                eprintln!("chime: не понял аргумент {other}");
                std::process::exit(2);
            }
        }
    }
    a
}

fn main() {
    let args = parse_args();
    let cfg_path = args.config.clone().unwrap_or_else(config_path);
    let cfg = match load_config(&cfg_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("chime: конфиг не прочитан ({e}), работаю со значениями по умолчанию");
            Config::default()
        }
    };

    // Шаблоны выбранного сценария: имя -> (regex, ноты, длительность).
    let mut rules: Vec<(String, Regex, Vec<u8>, u64)> = Vec::new();
    if let Some(sc) = &args.scenario {
        let mapping = cfg.scenarios.get(sc);
        let mut unknown: Vec<&String> = Vec::new();
        for (name, pat) in &cfg.patterns {
            let notes = mapping.and_then(|m| m.notes.get(name)).cloned();
            let Some(notes) = notes else {
                unknown.push(name);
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
        if rules.is_empty() {
            eprintln!(
                "chime: в конфиге нет сценария «{sc}» (или к нему не привязано ни одного шаблона); шаблоны без нот: {unknown:?}"
            );
        }
    }

    let inline = args.chime.as_deref().map(parse_notes).unwrap_or_default();
    if inline.is_empty() && rules.is_empty() && !args.progress {
        eprintln!("chime: нечего играть — задай --chime или --scenario (или --progress)");
        std::process::exit(2);
    }

    let progress_re = Regex::new(r"(\d{1,3})\s*%").unwrap();
    let mut last_decile = -1i32;

    let mut player = Player::new(&cfg, args.device.clone(), args.dry_run);
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut buf: Vec<u8> = Vec::new();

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
        // Прогресс-бары разделены \r, поэтому режем и по нему, а перевод строки
        // возвращаем в вывод вручную: без этого все строки слиплись бы в одну.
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
            if !inline.is_empty() && !matched {
                player.play_all(&inline, cfg.note_ms);
                matched = true;
            }
            if args.progress {
                if let Some(c) = progress_re.captures(&piece) {
                    if let Ok(pct) = c[1].parse::<i32>() {
                        let decile = (pct / 10).min(10);
                        if decile > last_decile {
                            last_decile = decile;
                            // Нота растёт с прогрессом: от C4 до C6.
                            player.play((48 + decile * 2) as u8, 60);
                        }
                    }
                }
            }
            if !args.filter || matched {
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
    }

    #[test]
    fn notes_ignore_garbage() {
        assert!(parse_notes("hello").is_empty());
        assert!(parse_notes("").is_empty());
    }

    #[test]
    fn progress_and_patterns() {
        // apt пишет «Файл конфигурации ... изменён» — корень важен, падеж меняется.
        let re = Regex::new(r"(?i)(configuration file|конфигураци)").unwrap();
        assert!(re.is_match("Файл конфигурации 'x' изменён"));
        assert!(re.is_match("Configuration file '/etc/x'"));
        let p = Regex::new(r"(\d{1,3})\s*%").unwrap();
        let c = p.captures("Progress 42%").unwrap();
        assert_eq!(&c[1], "42");
    }
}
