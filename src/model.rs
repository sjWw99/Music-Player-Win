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
