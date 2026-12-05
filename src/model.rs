//! Данные, не зависящие от Windows (используются и в превью-рендере).

use std::sync::Arc;
use std::time::Instant;
use tiny_skia::Pixmap;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Spotify,
    Yandex,
    SoundCloud,
    Vk,
    Other,
}

pub struct Service {
    pub kind: Kind,
    pub name: &'static str,
    pub color: [u8; 3],
    /// Протокол десктоп-приложения (если оно установлено)
    pub protocol: Option<&'static str>,
    /// Запасной вариант — веб-версия
    pub web: &'static str,
}

pub const ALL: [Service; 4] = [
    Service { kind: Kind::Spotify, name: "Spotify", color: [0x1E, 0xD7, 0x60], protocol: Some("spotify"), web: "https://open.spotify.com" },
    Service { kind: Kind::Yandex, name: "Яндекс", color: [0xFF, 0xCC, 0x00], protocol: Some("yandexmusic"), web: "https://music.yandex.ru" },
    Service { kind: Kind::SoundCloud, name: "SoundCloud", color: [0xFF, 0x55, 0x00], protocol: None, web: "https://soundcloud.com/discover" },
    Service { kind: Kind::Vk, name: "VK Музыка", color: [0x2D, 0x81, 0xFF], protocol: Some("vkmusic"), web: "https://vk.com/audio" },
];

pub const OTHER: Service = Service { kind: Kind::Other, name: "Музыка", color: [0xFF, 0xFF, 0xFF], protocol: None, web: "" };

pub fn get(kind: Kind) -> &'static Service {
    ALL.iter().find(|s| s.kind == kind).unwrap_or(&OTHER)
}

pub fn index(kind: Kind) -> Option<usize> {
    ALL.iter().position(|s| s.kind == kind)
}


#[derive(Clone)]
pub struct Track {
    pub kind: Kind,
    pub title: String,
    pub artist: String,
    pub art: Option<Arc<Pixmap>>,
    pub accent: [u8; 3],
    pub playing: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_toggle: bool,
    pub can_seek: bool,
    /// позиция (сек) на момент `stamp`
    pub position: f64,
    pub duration: f64,
    pub rate: f64,
    pub stamp: Instant,
}

impl Track {
    /// Позиция с интерполяцией (Windows присылает её редко).
    pub fn live_position(&self) -> f64 {
        let mut p = self.position;
        if self.playing {
            p += self.stamp.elapsed().as_secs_f64() * self.rate;
        }
        if self.duration > 0.0 {
            p = p.min(self.duration);
        }
        p.max(0.0)
    }
}


/// Строка в панели истории.
#[derive(Clone)]
pub struct ListItem {
    pub title: String,
    pub artist: String,
    pub kind: Kind,
    pub art: Option<Arc<Pixmap>>,
    /// длительность в секундах (0 — неизвестна)
    pub duration: f64,
    /// когда трек начал играть (для истории)
    pub at: Option<Instant>,
}


/// Нагрузка на ПК — для панели «‹‹».
#[derive(Clone, Default, Debug)]
pub struct InfoSnap {
    /// загрузка процессора, 0..1
    pub cpu: Option<f32>,
    /// занятая память, 0..1
    pub ram: Option<f32>,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    /// загрузка видеокарты (3D), 0..1
    pub gpu: Option<f32>,

    /// модель процессора, например «AMD Ryzen 7 5800H»
    pub cpu_name: String,
    pub cpu_cores: u32,
    pub cpu_threads: u32,
    /// базовая частота, МГц
    pub cpu_mhz: u32,
    /// модель видеокарты, например «NVIDIA GeForce RTX 3060»
    pub gpu_name: String,
    /// выделенная видеопамять, МБ
    pub gpu_vram_mb: u64,
}

/// Русское множественное число: 1 ядро, 2 ядра, 5 ядер.
pub fn plural(n: u64, one: &'static str, few: &'static str, many: &'static str) -> &'static str {
    let (d, h) = (n % 10, n % 100);
    if d == 1 && h != 11 {
        one
    } else if (2..=4).contains(&d) && !(12..=14).contains(&h) {
        few
    } else {
        many
    }
}

/// «8 ядер · 16 потоков · 3.2 ГГц» (пропускает неизвестное).
pub fn cpu_details(i: &InfoSnap) -> String {
    let mut parts = Vec::new();
    if i.cpu_cores > 0 {
        let n = i.cpu_cores as u64;
        parts.push(format!("{n} {}", plural(n, "ядро", "ядра", "ядер")));
    }
    if i.cpu_threads > 0 && i.cpu_threads != i.cpu_cores {
        let n = i.cpu_threads as u64;
        parts.push(format!("{n} {}", plural(n, "поток", "потока", "потоков")));
    }
    if i.cpu_mhz > 0 {
        parts.push(format!("{:.1} ГГц", i.cpu_mhz as f64 / 1000.0));
    }
    parts.join("  ·  ")
}

/// «6 ГБ видеопамяти» / «512 МБ видеопамяти».
pub fn vram_text(mb: u64) -> String {
    if mb == 0 {
        String::new()
    } else if mb >= 1000 {
        format!("{} ГБ видеопамяти", (mb as f64 / 1024.0).round().max(1.0))
    } else {
        format!("{mb} МБ видеопамяти")
    }
}

/// Короткое название процессора: без (R)/(TM), «with Radeon Graphics»,
/// «CPU @ 2.50GHz» (частота показывается отдельно) и «6-Core Processor».
pub fn clean_cpu_name(s: &str) -> String {
    let mut s = s.to_string();
    for junk in ["(R)", "(r)", "(TM)", "(tm)", "(C)"] {
        s = s.replace(junk, "");
    }
    for cut in [" with ", " @ "] {
        if let Some(i) = s.find(cut) {
            s.truncate(i);
        }
    }
    let mut words: Vec<&str> = s.split_whitespace().collect();
    loop {
        match words.last() {
            Some(w) if w.eq_ignore_ascii_case("processor") || w.eq_ignore_ascii_case("cpu") => {
                words.pop();
            }
            // «6-Core», «Eight-Core», «Quad-Core»
            Some(w) if w.to_ascii_lowercase().ends_with("-core") && words.len() > 1 => {
                words.pop();
            }
            _ => break,
        }
    }
    words.join(" ")
}
