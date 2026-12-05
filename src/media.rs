//! Работа с Windows Global System Media Transport Controls (SMTC) в фоновом потоке.
//!
//! Через SMTC Windows отдаёт трек, обложку и управление любого плеера:
//! Spotify, Яндекс Музыка (приложение и сайт), SoundCloud, VK Музыка (в браузере) и т.д.

use crate::native;
use crate::services::{self, Kind};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;
use windows::core::{IUnknown, Interface};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProps,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub use crate::model::{ListItem, Track};

#[derive(Clone, Default)]
pub struct Snapshot {
    pub current: Option<Track>,
    /// какие из 4 сервисов сейчас открыты (есть медиа-сессия)
    pub open: [bool; 4],
    /// увеличивается при смене трека — повод «подпрыгнуть»
    pub track_seq: u64,
    /// история сыгранных треков (новые сверху)
    pub history: Arc<Vec<ListItem>>,
}

pub enum Cmd {
    Toggle,
    Next,
    Prev,
    Seek(f64),
    Prefer(Kind),
    /// записать в файл всё, что видит островок, и открыть его
    Diagnose,
}

struct Entry {
    id: usize,
    session: Session,
    aumid: String,
    key: String,
    art_tries: u8,
    last_detect: Instant,
    track: Track,
    start_ticks: i64,
}

pub fn spawn(shared: Arc<Mutex<Snapshot>>, wake: impl Fn() + Send + 'static) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel::<Cmd>();
    std::thread::Builder::new()
        .name("media".into())
        .spawn(move || {
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
            let mut warned = false;
            let mgr = loop {
                match Manager::RequestAsync().and_then(|op| op.get()) {
                    Ok(m) => break m,
                    Err(e) => {
                        if !warned {
                            warned = true;
                            log_error!("Медиа-интерфейс Windows (SMTC) недоступен, повтор каждые 5 с: {e}");
                        }
                        std::thread::sleep(Duration::from_secs(5));
                    }
                }
            };
            log_info!("Медиа-интерфейс Windows подключён");
            let mut w = Worker {
                mgr,
                entries: Vec::new(),
                preferred: None,
                last_shown: None,
                current: None,
                last_key: String::new(),
                seq: 0,
                history: Vec::new(),
                history_arc: Arc::new(Vec::new()),
                history_key: String::new(),
                uia: crate::uia::Uia::new(),
                shown_key: String::from("\u{0}"),
            };
            if w.uia.is_none() {
                log_warn!("UI Automation недоступен — фоновые вкладки браузера не будут видны");
            }
            loop {
                match rx.recv_timeout(Duration::from_millis(300)) {
                    Ok(cmd) => {
                        w.handle(cmd);
                        while let Ok(c) = rx.try_recv() {
                            w.handle(c);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                w.poll();
                let snap = w.snapshot();
                *shared.lock().unwrap() = snap;
                wake();
            }
        })
        .expect("media thread");
    tx
}

struct Worker {
    mgr: Manager,
    entries: Vec<Entry>,
    preferred: Option<usize>,
    last_shown: Option<usize>,
    current: Option<usize>,
    last_key: String,
    seq: u64,
    history: Vec<ListItem>,
    history_arc: Arc<Vec<ListItem>>,
    uia: Option<crate::uia::Uia>,
    /// ключ трека в history[0]
    history_key: String,
    /// что показывалось на островке в прошлый раз (для журнала)
    shown_key: String,
}

const HISTORY_MAX: usize = 100;

fn session_id(s: &Session) -> usize {
    s.cast::<IUnknown>().map(|u| u.as_raw() as usize).unwrap_or(0)
}

impl Worker {
    fn poll(&mut self) {
        let Ok(list) = self.mgr.GetSessions() else { return };
        let n = list.Size().unwrap_or(0);
        let mut live = Vec::with_capacity(n as usize);
        for i in 0..n {
            if let Ok(s) = list.GetAt(i) {
                live.push(s);
            }
        }
        let live_ids: Vec<usize> = live.iter().map(session_id).collect();

        for e in self.entries.iter().filter(|e| !live_ids.contains(&e.id)) {
            log_info!("Источник звука закрыт: {} (был распознан как {:?})", e.aumid, e.track.kind);
        }
        self.entries.retain(|e| live_ids.contains(&e.id));
        for (s, id) in live.into_iter().zip(live_ids) {
            if !self.entries.iter().any(|e| e.id == id) {
                let aumid = s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default();
                log_info!("Новый источник звука: {aumid}");
                self.entries.push(Entry {
                    id,
                    session: s,
                    aumid,
                    key: String::from("\u{0}"),
                    art_tries: 0,
                    last_detect: Instant::now() - Duration::from_secs(60),
                    track: empty_track(),
                    start_ticks: 0,
                });
            }
        }

        for e in &mut self.entries {
            refresh(e, &mut self.uia);
        }

        if self.preferred.map_or(false, |p| !self.entries.iter().any(|e| e.id == p)) {
            self.preferred = None;
        }
        self.select();
    }

    /// Какую сессию показывать (как на iPhone — ту, что играет).
    fn select(&mut self) {
        let has = |id: Option<usize>, pred: &dyn Fn(&Entry) -> bool| -> Option<usize> {
            id.filter(|i| self.entries.iter().any(|e| e.id == *i && pred(e)))
        };
        // Островок работает только со Spotify, Яндекс Музыкой, SoundCloud и VK Музыкой:
        // YouTube, видеоплееры и прочие источники звука игнорируются.
        let ours = |e: &Entry| e.track.kind != Kind::Other;
        let playing = |e: &Entry| ours(e) && e.track.playing;

        let pick = if self.entries.iter().any(|e| playing(e)) {
            has(self.preferred, &playing)
                .or(has(self.last_shown, &playing))
                .or(self.entries.iter().find(|e| playing(e)).map(|e| e.id))
        } else {
            has(self.preferred, &ours)
                .or(has(self.last_shown, &ours))
                .or_else(|| {
                    let cur = self.mgr.GetCurrentSession().ok()?;
                    let id = session_id(&cur);
                    self.entries.iter().find(|e| e.id == id && ours(e)).map(|e| e.id)
                })
                .or(self.entries.iter().find(|e| ours(e)).map(|e| e.id))
        };

        self.current = pick;
        if pick.is_some() {
            self.last_shown = pick;
        }
        let key = self.cur().map(|e| e.key.clone()).unwrap_or_default();
        if let Some(e) = self.cur() {
            if key != self.last_key && !e.track.title.is_empty() {
                self.seq += 1;
            }
        }
        self.last_key = key;
        self.log_shown();
        self.update_history();
    }

    /// В журнал — что сейчас на островке (только при изменении).
    fn log_shown(&mut self) {
        let (key, line) = match self.cur() {
            Some(e) => (
                format!("{}\u{1}{}\u{1}{:?}", e.id, e.key, e.track.kind),
                format!("На островке: {:?} «{}» — {} (источник {})", e.track.kind, e.track.title, e.track.artist, e.aumid),
            ),
            None => {
                let others = self.entries.len();
                (String::new(), format!("На островке: ничего (источников звука: {others}, ни один не из 4 сервисов)"))
            }
        };
        if key != self.shown_key {
            self.shown_key = key;
            log_info!("{line}");
        }
    }

    /// Записываем в историю каждый трек, который реально заиграл.
    fn update_history(&mut self) {
        let Some(e) = self.cur() else { return };
        if !e.track.playing || e.track.title.trim().is_empty() {
            return;
        }
        let (key, t) = (e.key.clone(), e.track.clone());
        let mut changed = false;
        if key != self.history_key {
            // тот же трек уже был недавно — поднимаем наверх, а не дублируем
            if let Some(pos) = self.history.iter().position(|h| h.title == t.title && h.artist == t.artist) {
                if pos < 3 {
                    self.history.remove(pos);
                }
            }
            self.history.insert(
                0,
                ListItem { title: t.title.clone(), artist: t.artist.clone(), kind: t.kind, art: t.art.clone(), duration: t.duration, at: Some(Instant::now()) },
            );
            self.history.truncate(HISTORY_MAX);
            self.history_key = key;
            changed = true;
        } else if let Some(h) = self.history.first_mut() {
            // обложка/сервис/длительность могли прийти позже
            let art_changed = match (&h.art, &t.art) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                (None, Some(_)) => true,
                _ => false,
            };
            if art_changed || h.kind != t.kind || (h.duration - t.duration).abs() > 0.5 {
                h.art = t.art.clone();
                h.kind = t.kind;
                h.duration = t.duration;
                changed = true;
            }
        }
        if changed {
            self.history_arc = Arc::new(self.history.clone());
        }
    }

    fn diagnose(&mut self) {
        use std::fmt::Write as _;
        self.poll();
        let mut out = String::new();
        let _ = writeln!(out, "Music Player — диагностика\n");
        let _ = writeln!(out, "Медиа-сессии Windows ({}):", self.entries.len());
        for e in &self.entries {
            let mark = if Some(e.id) == self.current { "  ← показывается" } else { "" };
            let _ = writeln!(
                out,
                "  • приложение: {}\n    трек: «{}» — {}\n    играет: {}  |  сервис: {:?}{}\n",
                e.aumid,
                e.track.title,
                e.track.artist,
                if e.track.playing { "да" } else { "нет" },
                e.track.kind,
                mark
            );
        }
        let _ = writeln!(out, "Окна браузеров:");
        for (h, p, t) in services::browser_windows() {
            let _ = writeln!(out, "  • [{}] {}  →  {:?}", p, t, services::describe_title(&t));
            if let Some(u) = self.uia.as_mut() {
                for tab in u.tabs(h) {
                    let _ = writeln!(out, "      вкладка: {}  →  {:?}", tab, services::describe_title(&tab));
                }
            }
        }
        if self.uia.is_none() {
            let _ = writeln!(out, "  (UI Automation недоступен — фоновые вкладки не видны)");
        }
        let _ = writeln!(out, "\nПоказываются только сессии с сервисом Spotify / Yandex / SoundCloud / Vk (Other — игнорируется).");
        if let Some(dir) = crate::settings::data_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("diagnostics.txt");
            // BOM, чтобы Блокнот точно открыл как UTF-8
            match std::fs::write(&path, format!("\u{feff}{out}")) {
                Ok(()) => {
                    log_info!("Диагностика сохранена: {}", path.display());
                    native::shell_open(&path.display().to_string());
                }
                Err(e) => log_error!("Не удалось сохранить диагностику в {}: {e}", path.display()),
            }
        }
    }

    fn cur(&self) -> Option<&Entry> {
        self.current.and_then(|id| self.entries.iter().find(|e| e.id == id))
    }

    fn snapshot(&self) -> Snapshot {
        let mut open = [false; 4];
        for e in &self.entries {
            if let Some(i) = services::index(e.track.kind) {
                open[i] = true;
            }
        }
        Snapshot { current: self.cur().map(|e| e.track.clone()), open, track_seq: self.seq, history: self.history_arc.clone() }
    }

    fn handle(&mut self, cmd: Cmd) {
        if let Cmd::Prefer(kind) = cmd {
            let pick = self
                .entries
                .iter()
                .filter(|e| e.track.kind == kind)
                .max_by_key(|e| e.track.playing)
                .map(|e| e.id);
            if pick.is_some() {
                self.preferred = pick;
                self.last_shown = pick;
            } else {
                log_warn!("Переключение на {kind:?}: нет источника звука этого сервиса");
            }
            return;
        }
        if let Cmd::Diagnose = cmd {
            self.diagnose();
            return;
        }
        let Some(e) = self.cur() else {
            log_warn!("Команда управления пропущена: на островке нет трека");
            return;
        };
        let s = &e.session;
        let (name, r) = match cmd {
            Cmd::Toggle => ("пауза/воспроизведение", s.TryTogglePlayPauseAsync().and_then(|o| o.get())),
            Cmd::Next => ("следующий", s.TrySkipNextAsync().and_then(|o| o.get())),
            Cmd::Prev => ("предыдущий", s.TrySkipPreviousAsync().and_then(|o| o.get())),
            Cmd::Seek(sec) => ("перемотка", s.TryChangePlaybackPositionAsync(e.start_ticks + (sec * 1e7) as i64).and_then(|o| o.get())),
            Cmd::Prefer(_) | Cmd::Diagnose => unreachable!(),
        };
        match r {
            Ok(true) => {}
            Ok(false) => log_warn!("Плеер {} отклонил команду «{name}»", e.aumid),
            Err(e2) => log_error!("Ошибка команды «{name}» для {}: {e2}", e.aumid),
        }
    }
}

fn empty_track() -> Track {
    Track {
        kind: Kind::Other,
        title: String::new(),
        artist: String::new(),
        art: None,
        accent: [255, 255, 255],
        playing: false,
        can_prev: false,
        can_next: false,
        can_toggle: false,
        can_seek: false,
        position: 0.0,
        duration: 0.0,
        rate: 1.0,
        stamp: Instant::now(),
    }
}

fn refresh(e: &mut Entry, uia: &mut Option<crate::uia::Uia>) {
    let s = &e.session;

    // --- метаданные ---
    if let Ok(props) = s.TryGetMediaPropertiesAsync().and_then(|o| o.get()) {
        let title = props.Title().map(|h| h.to_string()).unwrap_or_default();
        let mut artist = props.Artist().map(|h| h.to_string()).unwrap_or_default();
        if artist.trim().is_empty() {
            artist = props.AlbumArtist().map(|h| h.to_string()).unwrap_or_default();
        }
        let key = format!("{title}\u{1}{artist}");
        let changed = key != e.key;
        if changed {
            e.key = key;
            e.track.title = title;
            e.track.artist = artist;
            e.track.art = None;
            e.art_tries = 0;
        }
        if changed || e.last_detect.elapsed() > Duration::from_secs(2) {
            let old = e.track.kind;
            let found = services::detect(&e.aumid, &e.track.title, &e.track.artist, uia);
            e.track.kind = match found {
                services::Found::Music(k) => k,
                services::Found::NotMusic => Kind::Other,
                // не удалось понять (например, вкладка в другом окне свёрнута) —
                // оставляем то, что знали раньше, чтобы трек не пропадал
                services::Found::Unknown => e.track.kind,
            };
            e.last_detect = Instant::now();
            if changed || e.track.kind != old {
                log_info!(
                    "Распознавание [{}] «{}» — {}: {:?} → {:?}{}",
                    e.aumid,
                    e.track.title,
                    e.track.artist,
                    found,
                    e.track.kind,
                    if e.track.kind == Kind::Other { " (игнорируется)" } else { "" }
                );
            }
        }
        // Обложка иногда приходит позже названия (или сначала старая, как у Spotify):
        // грузим, пока её нет, и перепроверяем через ~1 и ~3 секунды после смены трека.
        e.art_tries = e.art_tries.saturating_add(1);
        let recheck = e.art_tries == 4 || e.art_tries == 10;
        if (e.track.art.is_none() && e.art_tries <= 12) || recheck {
            if let Some((pm, accent)) = load_thumb(&props) {
                e.track.art = Some(Arc::new(pm));
                e.track.accent = accent;
            } else if e.track.art.is_none() {
                e.track.accent = services::get(e.track.kind).color;
            }
        }
    }

    // --- состояние воспроизведения ---
    if let Ok(info) = s.GetPlaybackInfo() {
        let was = e.track.playing;
        e.track.playing = info.PlaybackStatus().map_or(false, |st| st == Status::Playing);
        if was != e.track.playing && e.track.kind != Kind::Other {
            log_info!("{:?}: {} «{}»", e.track.kind, if e.track.playing { "играет" } else { "пауза" }, e.track.title);
        }
        if let Ok(c) = info.Controls() {
            e.track.can_prev = c.IsPreviousEnabled().unwrap_or(false);
            e.track.can_next = c.IsNextEnabled().unwrap_or(false);
            e.track.can_toggle = c.IsPlayPauseToggleEnabled().unwrap_or(false)
                || c.IsPlayEnabled().unwrap_or(false)
                || c.IsPauseEnabled().unwrap_or(false);
            e.track.can_seek = c.IsPlaybackPositionEnabled().unwrap_or(false);
        }
        e.track.rate = info.PlaybackRate().and_then(|r| r.Value()).ok().filter(|r| *r > 0.0).unwrap_or(1.0);
    }

    // --- таймлайн ---
    if let Ok(t) = s.GetTimelineProperties() {
        let start = t.StartTime().map(|v| v.Duration).unwrap_or(0);
        let end = t.EndTime().map(|v| v.Duration).unwrap_or(0);
        let pos = t.Position().map(|v| v.Duration).unwrap_or(0);
        let updated = t.LastUpdatedTime().map(|v| v.UniversalTime).unwrap_or(0);
        e.start_ticks = start;
        e.track.duration = ((end - start) as f64 / 1e7).max(0.0);
        let mut p = (pos - start) as f64 / 1e7;
        if e.track.playing && updated > 0 {
            let dt = (native::now_filetime() - updated) as f64 / 1e7;
            if dt > 0.0 && dt < 3.0 * 3600.0 {
                p += dt * e.track.rate;
            }
        }
        e.track.position = p;
        e.track.stamp = Instant::now();
    }
}

fn load_thumb(props: &MediaProps) -> Option<(Pixmap, [u8; 3])> {
    let r = props.Thumbnail().ok()?;
    let stream = r.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 20_000_000 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    reader.LoadAsync(size as u32).ok()?.get().ok()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf).ok()?;

    let img = image::load_from_memory(&buf).ok()?.to_rgba8();
    // браузеры часто отдают 16:9 — обрезаем до квадрата по центру
    let (w, h) = img.dimensions();
    let s = w.min(h);
    let sq = image::imageops::crop_imm(&img, (w - s) / 2, (h - s) / 2, s, s).to_image();
    let big = image::imageops::resize(&sq, 192, 192, image::imageops::FilterType::Triangle);
    let small = image::imageops::resize(&sq, 24, 24, image::imageops::FilterType::Triangle);

    Some((to_pixmap(&big)?, accent(&small)))
}

/// RGBA-картинка → Pixmap tiny-skia (с предумножением альфы).
pub fn to_pixmap(img: &image::RgbaImage) -> Option<Pixmap> {
    let mut pm = Pixmap::new(img.width(), img.height())?;
    for (dst, src) in pm.data_mut().chunks_exact_mut(4).zip(img.pixels()) {
        let a = src[3] as u16;
        dst[0] = (src[0] as u16 * a / 255) as u8;
        dst[1] = (src[1] as u16 * a / 255) as u8;
        dst[2] = (src[2] as u16 * a / 255) as u8;
        dst[3] = a as u8;
    }
    Some(pm)
}

/// Яркий акцентный цвет обложки — для эквалайзера и свечения.
fn accent(img: &image::RgbaImage) -> [u8; 3] {
    let (mut r, mut g, mut b, mut ws) = (0.0, 0.0, 0.0, 0.0);
    for p in img.pixels() {
        let (rr, gg, bb) = (p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0);
        let max = rr.max(gg).max(bb);
        let min = rr.min(gg).min(bb);
        let sat = if max <= 0.0 { 0.0 } else { (max - min) / max };
        let w = 0.05 + sat * sat * max; // серые/чёрные почти не влияют
        r += rr * w;
        g += gg * w;
        b += bb * w;
        ws += w;
    }
    let (r, g, b) = (r / ws, g / ws, b / ws);
    let (h, mut s, mut v) = rgb_to_hsv(r, g, b);
    s = (s * 1.25).clamp(0.0, 0.85);
    v = v.max(0.85).min(1.0);
    if s < 0.12 {
        s = 0.0;
        v = 0.95;
    }
    let (r, g, b) = hsv_to_rgb(h, s, v);
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let s = if max == 0.0 { 0.0 } else { d / max };
    let mut h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, max)
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (r + m, g + m, b + m)
}
