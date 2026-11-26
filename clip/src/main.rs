//! clip — копирование и вырезание файлов из терминала.
//!
//! Состояние (режим + список путей) лежит в `$TMPDIR/clipboard` (или в файле
//! из `$CLIP_STATE`). Если в `/etc/my_gnu/clip.toml` разрешена интеграция с
//! системным буфером обмена, пути дополнительно кладутся как file://-ссылки
//! в X11 или Wayland, и тогда файловый менеджер вставляет их сам.

use clap::{Parser, Subcommand};
use serde::Deserialize;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Copy,
    Cut,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Mode::Copy => "copy",
            Mode::Cut => "cut",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s.trim() {
            "copy" => Some(Mode::Copy),
            "cut" => Some(Mode::Cut),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Config {
    /// Класть ли пути в настоящий буфер обмена.
    #[serde(default)]
    system_clipboard: bool,
    /// Разрешить Wayland (wl-copy), если сессия такая.
    #[serde(default = "yes")]
    wayland: bool,
    /// Разрешить X11 (xclip), если сессия такая.
    #[serde(default = "yes")]
    x11: bool,
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Config {
            system_clipboard: false,
            wayland: true,
            x11: true,
        }
    }
}

fn config_path() -> PathBuf {
    if let Some(p) = env::var_os("CLIP_CONFIG") {
        return PathBuf::from(p);
    }
    // Пользовательский конфиг важнее системного, как у остальных утилит.
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let user = home.join(".config/my_gnu/clip.toml");
    if user.exists() {
        return user;
    }
    PathBuf::from("/etc/my_gnu/clip.toml")
}

fn load_config() -> Config {
    match fs::read_to_string(config_path()) {
        Ok(text) => toml::from_str(&text).unwrap_or_default(),
        Err(_) => Config::default(),
    }
}

fn state_path() -> PathBuf {
    if let Some(p) = env::var_os("CLIP_STATE") {
        return PathBuf::from(p);
    }
    let tmp = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    tmp.join("clipboard")
}

struct State {
    mode: Mode,
    paths: Vec<PathBuf>,
}

impl State {
    fn load() -> State {
        let text = fs::read_to_string(state_path()).unwrap_or_default();
        let mut mode = Mode::Copy;
        let mut paths = Vec::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("mode ") {
                if let Some(m) = Mode::from_str(rest) {
                    mode = m;
                }
            } else if !line.trim().is_empty() {
                paths.push(PathBuf::from(line));
            }
        }
        State { mode, paths }
    }

    fn save(&self) -> io::Result<()> {
        let mut out = String::from("mode ");
        out.push_str(self.mode.as_str());
        out.push('\n');
        for p in &self.paths {
            out.push_str(&p.to_string_lossy());
            out.push('\n');
        }
        let path = state_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        // Пишем через временный файл: оборванная запись не оставит полуфайл.
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, out)?;
        fs::rename(&tmp, &path)
    }

    fn clear(&self) -> io::Result<()> {
        match fs::remove_file(state_path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// Приводит аргументы к абсолютным путям и проверяет, что они существуют.
fn collect_paths(args: &[String]) -> Result<Vec<PathBuf>, String> {
    if args.is_empty() {
        return Err("нужно передать хотя бы один файл".into());
    }
    let cwd = env::current_dir().map_err(|e| format!("не удалось получить текущий каталог: {e}"))?;
    let mut out = Vec::new();
    for a in args {
        let p = Path::new(a);
        let abs = if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
        if !abs.exists() {
            return Err(format!("нет такого файла: {}", abs.display()));
        }
        let canon = fs::canonicalize(&abs).unwrap_or(abs);
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
    Ok(out)
}

/// file://-ссылка с процентным кодированием.
fn file_uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// Кладёт файлы в настоящий буфер обмена, если сессия и конфиг позволяют.
fn push_system_clipboard(mode: Mode, paths: &[PathBuf]) {
    let cfg = load_config();
    if !cfg.system_clipboard || paths.is_empty() {
        return;
    }
    let uris: Vec<String> = paths.iter().map(|p| file_uri(p)).collect();
    let list = uris.join("\n") + "\n";

    // Wayland: wl-copy умеет только text/uri-list, режим «вырезать» не передать.
    if cfg.wayland && env::var_os("WAYLAND_DISPLAY").is_some() {
        let ok = Command::new("wl-copy")
            .args(["--type", "text/uri-list"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .and_then(|mut c| {
                c.stdin.as_mut().unwrap().write_all(list.as_bytes())?;
                c.wait()
            })
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return;
        }
    }

    // X11: для «вырезать» нужен x-special/gnome-copied-files, иначе файловый
    // менеджер вставит копию вместо перемещения.
    if cfg.x11 && env::var_os("DISPLAY").is_some() {
        let (target, payload) = match mode {
            Mode::Copy => ("text/uri-list", list),
            Mode::Cut => (
                "x-special/gnome-copied-files",
                format!("cut\n{}", uris.join("\n")),
            ),
        };
        // xclip уходит в фон и живёт, пока буфер кому-то нужен. Его stdout
        // и stderr обязательно отвязываем от наших: иначе ssh-сессия (или
        // конвейер) ждёт закрытия пайпа и висит.
        let _ = Command::new("xclip")
            .args(["-selection", "clipboard", "-t", target, "-i"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .and_then(|mut c| {
                c.stdin.as_mut().unwrap().write_all(payload.as_bytes())?;
                c.wait()
            });
    }
}

fn copy_recursive(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target = fs::read_link(from)?;
            let _ = fs::remove_file(to);
            std::os::unix::fs::symlink(target, to)
        }
        #[cfg(not(unix))]
        {
            fs::copy(from, to).map(|_| ())
        }
    } else {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(from, to).map(|_| ())
    }
}

#[derive(Parser)]
#[command(name = "clip", about = "Копирование и вырезание файлов из терминала", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Положить файлы в буфер (копировать)
    Copy { files: Vec<String> },
    /// Положить файлы в буфер (вырезать)
    Cut { files: Vec<String> },
    /// Добавить файлы к текущему буферу
    Append { files: Vec<String> },
    /// Вставить в каталог (по умолчанию текущий)
    Paste { dir: Option<String> },
    /// Показать, что в буфере
    Show,
    /// Очистить буфер
    Clear,
    /// Показать или изменить настройки
    Config {
        /// get | set | list | path
        action: Option<String>,
        /// Ключ (точечный путь)
        key: Option<String>,
        /// Значение для set
        value: Option<String>,
    },
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.cmd {
        Cmd::Config { action, key, value } => {
            config_cmd(action, key, value);
            Ok(())
        }
        Cmd::Copy { files } => run("copy", &files),
        Cmd::Cut { files } => run("cut", &files),
        Cmd::Append { files } => run("append", &files),
        Cmd::Paste { dir } => run("paste", &dir.into_iter().collect::<Vec<_>>()),
        Cmd::Show => run("show", &[]),
        Cmd::Clear => run("clear", &[]),
    };

    if let Err(e) = result {
        eprintln!("clip: {e}");
        std::process::exit(1);
    }
}

fn run(cmd: &str, rest: &[String]) -> Result<(), String> {
    let mut state = State::load();
    match cmd {
        "copy" | "cut" => {
            let paths = collect_paths(rest)?;
            state.mode = if cmd == "copy" { Mode::Copy } else { Mode::Cut };
            state.paths = paths;
            state.save().map_err(|e| format!("не удалось сохранить буфер: {e}"))?;
            push_system_clipboard(state.mode, &state.paths);
            println!("{}: {} файл(ов)", state.mode.as_str(), state.paths.len());
            Ok(())
        }
        "append" => {
            if state.paths.is_empty() {
                return Err("буфер пуст — сначала copy или cut".into());
            }
            let paths = collect_paths(rest)?;
            for p in paths {
                if !state.paths.contains(&p) {
                    state.paths.push(p);
                }
            }
            state.save().map_err(|e| format!("не удалось сохранить буфер: {e}"))?;
            push_system_clipboard(state.mode, &state.paths);
            println!("{}: {} файл(ов)", state.mode.as_str(), state.paths.len());
            Ok(())
        }
        "paste" => {
            if state.paths.is_empty() {
                return Err("буфер пуст — нечего вставлять".into());
            }
            let dest = rest
                .first()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            fs::create_dir_all(&dest).map_err(|e| format!("каталог {}: {e}", dest.display()))?;
            let mut done = 0usize;
            for src in &state.paths {
                let name = src
                    .file_name()
                    .ok_or_else(|| format!("у пути нет имени: {}", src.display()))?;
                let target = dest.join(name);
                if target.exists() {
                    return Err(format!("уже существует: {}", target.display()));
                }
                match state.mode {
                    Mode::Copy => copy_recursive(src, &target)
                        .map_err(|e| format!("{}: {e}", src.display()))?,
                    Mode::Cut => {
                        if fs::rename(src, &target).is_err() {
                            copy_recursive(src, &target)
                                .map_err(|e| format!("{}: {e}", src.display()))?;
                            remove_any(src).map_err(|e| format!("{}: {e}", src.display()))?;
                        }
                    }
                }
                done += 1;
            }
            state.clear().map_err(|e| format!("не удалось очистить буфер: {e}"))?;
            println!("вставлено {} файл(ов) в {}", done, dest.display());
            Ok(())
        }
        "show" => {
            if state.paths.is_empty() {
                println!("буфер пуст");
            } else {
                println!("режим: {}", state.mode.as_str());
                for p in &state.paths {
                    println!("{}", p.display());
                }
            }
            Ok(())
        }
        "clear" => {
            state.clear().map_err(|e| format!("не удалось очистить буфер: {e}"))?;
            println!("буфер очищен");
            Ok(())
        }
        other => Err(format!("неизвестная команда: {other}")),
    }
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

/// `clip config get|set|list|path` — правка конфига без открытия редактора.
fn config_cmd(action: Option<String>, key: Option<String>, value: Option<String>) {
    let path = config_path();
    let mut doc: toml::Value = fs::read_to_string(&path)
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
                eprintln!("clip config get <ключ>");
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
                eprintln!("clip config set <ключ> <значение>");
                std::process::exit(2);
            };
            set_key(&mut doc, &key, parse_scalar(&value));
            if let Some(dir) = path.parent() {
                let _ = fs::create_dir_all(dir);
            }
            let text = toml::to_string_pretty(&doc).unwrap_or_default();
            if let Err(e) = fs::write(&path, text) {
                eprintln!("clip: {}: {e}", path.display());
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

fn remove_any(p: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(p)?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}
