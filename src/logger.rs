//! Журнал работы программы: %APPDATA%\MusicPlayer\logs\musicplayer-ГГГГ-ММ-ДД.log
//!
//! Пишется всё, что помогает понять поломку: запуск и выход, какие источники звука
//! видит Windows и как островок их распознал, что показывалось, что нажимал
//! пользователь, ошибки и падения. Хранится 7 последних дней, файл за день — до 5 МБ.
//! Всё остаётся только на этом компьютере.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const KEEP_DAYS: usize = 7;
const MAX_FILE: u64 = 5 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Info,
    Warn,
    Error,
}

struct Log {
    file: Option<File>,
    day: String,
    written: u64,
    /// уже предупредили, что файл за день переполнен
    full: bool,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(st: *mut SystemTime);
}

fn now() -> SystemTime {
    let mut st = SystemTime::default();
    unsafe { GetLocalTime(&mut st) };
    st
}

pub fn dir() -> Option<PathBuf> {
    Some(crate::settings::data_dir()?.join("logs"))
}

fn open(day: &str) -> Option<(File, u64)> {
    let dir = dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("musicplayer-{day}.log"));
    let f = OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    Some((f, len))
}

/// Удаляет журналы старше KEEP_DAYS дней (по имени файла, они сортируются по дате).
fn cleanup() {
    let Some(dir) = dir() else { return };
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).map_or(false, |n| n.starts_with("musicplayer-") && n.ends_with(".log")))
        .collect();
    files.sort();
    if files.len() > KEEP_DAYS {
        for p in &files[..files.len() - KEEP_DAYS] {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Запуск журнала: чистка старых файлов и перехват падений.
pub fn init() {
    cleanup();
    std::panic::set_hook(Box::new(|info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "неизвестная ошибка".to_string()
        };
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        write(Level::Error, &format!("ПАДЕНИЕ в потоке «{thread}»: {msg} ({place})"));
    }));
}

pub fn write(level: Level, msg: &str) {
    let t = now();
    let day = format!("{:04}-{:02}-{:02}", t.year, t.month, t.day);
    let tag = match level {
        Level::Info => "INFO ",
        Level::Warn => "WARN ",
        Level::Error => "ERROR",
    };
    let thread = std::thread::current().name().unwrap_or("main").to_string();
    let line = format!("{:02}:{:02}:{:02}.{:03} {tag} [{thread}] {msg}\r\n", t.hour, t.minute, t.second, t.ms);

    let Ok(mut g) = LOG.lock() else { return };
    let log = g.get_or_insert_with(|| Log { file: None, day: String::new(), written: 0, full: false });
    if log.day != day || log.file.is_none() {
        let (f, len) = match open(&day) {
            Some(v) => (Some(v.0), v.1),
            None => (None, 0),
        };
        *log = Log { file: f, day, written: len, full: false };
    }
    if log.written > MAX_FILE {
        if !log.full {
            log.full = true;
            let note = "--- журнал за день достиг 5 МБ, дальше пишутся только ошибки ---\r\n";
            if let Some(f) = log.file.as_mut() {
                let _ = f.write_all(note.as_bytes());
            }
        }
        if level != Level::Error {
            return;
        }
    }
    if let Some(f) = log.file.as_mut() {
        if f.write_all(line.as_bytes()).is_ok() {
            log.written += line.len() as u64;
            let _ = f.flush();
        }
    }
}

/// Открывает папку с журналами в Проводнике.
pub fn open_folder() {
    if let Some(d) = dir() {
        let _ = std::fs::create_dir_all(&d);
        crate::native::shell_open(&d.display().to_string());
    }
}

macro_rules! log_info {
    ($($a:tt)*) => { $crate::logger::write($crate::logger::Level::Info, &format!($($a)*)) };
}
macro_rules! log_warn {
    ($($a:tt)*) => { $crate::logger::write($crate::logger::Level::Warn, &format!($($a)*)) };
}
macro_rules! log_error {
    ($($a:tt)*) => { $crate::logger::write($crate::logger::Level::Error, &format!($($a)*)) };
}
