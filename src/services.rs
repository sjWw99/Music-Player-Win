//! Четыре музыкальных сервиса: описание, определение источника, запуск.

use crate::native;
use crate::uia::Uia;

pub use crate::model::{get, index, Kind, Service, ALL};

const BROWSERS: &[&str] = &[
    "chrome", "msedge", "firefox", "opera", "browser", "brave", "vivaldi", "arc", "yandex",
    "chromium", "thorium", "floorp", "librewolf", "zen",
];

/// Результат распознавания источника звука.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Found {
    /// один из наших 4 сервисов
    Music(Kind),
    /// точно не наш (YouTube, видеоплеер, другое приложение)
    NotMusic,
    /// браузер, но сайт определить не удалось — оставляем прежнее решение
    Unknown,
}

/// Определяет сервис по AppUserModelId медиа-сессии Windows.
/// Островок показывает только Spotify / Яндекс Музыку / SoundCloud / VK Музыку.
pub fn detect(aumid: &str, title: &str, artist: &str, uia: &mut Option<Uia>) -> Found {
    let id = aumid.to_lowercase();
    if id.contains("spotify") {
        return Found::Music(Kind::Spotify);
    }
    if id.contains("soundcloud") {
        return Found::Music(Kind::SoundCloud);
    }
    if id.contains("yandex") && id.contains("music") {
        return Found::Music(Kind::Yandex);
    }
    if is_browser(&id) {
        // сайт в браузере — смотрим заголовки окон и вкладок
        return detect_in_browser(title, artist, uia);
    }
    // десктоп-приложение VK Музыки (но не VK Видео, мессенджер и т.п.)
    if (id.contains("vk") && id.contains("music")) || id.contains("vkmusic") || id.contains("boom") {
        return Found::Music(Kind::Vk);
    }
    Found::NotMusic
}

/// AUMID браузера. У Firefox это 16-значный шестнадцатеричный хэш.
fn is_browser(id: &str) -> bool {
    let firefox_hash = id.len() == 16 && id.chars().all(|c| c.is_ascii_hexdigit());
    firefox_hash || BROWSERS.iter().any(|b| id.contains(b))
}

/// Сайты, где играет не музыка (или не наши сервисы) — их не показываем.
/// Только названия сайтов: общие слова («видео», «кино») встречаются в названиях треков.
const NOT_MUSIC: &[&str] = &[
    "youtube", "twitch", "netflix", "rutube", "кинопоиск", "kinopoisk", "vk видео", "vk video",
    "vk клипы", "vk clips", "tiktok", "одноклассники", "ok.ru", "дзен", "dzen.ru", "deezer",
    "apple music", "zvuk.com", "сберзвук",
];

fn kind_from_text(t: &str) -> Kind {
    let l = t.to_lowercase();
    // сначала однозначные названия наших сервисов
    if l.contains("soundcloud") {
        return Kind::SoundCloud;
    }
    if l.contains("яндекс музык") || l.contains("яндекс.музык") || l.contains("yandex music") || l.contains("music.yandex") {
        return Kind::Yandex;
    }
    if l.contains("spotify") {
        return Kind::Spotify;
    }
    if NOT_MUSIC.iter().any(|w| l.contains(w)) {
        return Kind::Other;
    }
    if l.contains("vk музык") || l.contains("vk music") || l.contains("вконтакте")
        || t.contains("| VK") || t.contains("VK |") || t.starts_with("VK ") || l.starts_with("музыка")
    {
        return Kind::Vk;
    }
    Kind::Other
}

fn is_not_music(t: &str) -> bool {
    let l = t.to_lowercase();
    NOT_MUSIC.iter().any(|w| l.contains(w))
}

/// Сервис по заголовку вкладки, где играет этот трек.
fn kind_of_playing_tab(wt: &str) -> Kind {
    let k = kind_from_text(wt);
    if k != Kind::Other || is_not_music(wt) {
        return k;
    }
    // веб-плеер Spotify во время игры пишет в заголовке «Трек • Исполнитель»
    if wt.contains(" • ") {
        return Kind::Spotify;
    }
    // SoundCloud во время игры: «▶ Трек by Исполнитель»
    let t = wt.trim_start();
    if (t.starts_with('▶') || t.starts_with('►')) && wt.contains(" by ") {
        return Kind::SoundCloud;
    }
    Kind::Other
}

/// Видимые окна браузеров: (окно, процесс, заголовок).
pub fn browser_windows() -> Vec<(isize, String, String)> {
    native::visible_windows()
        .into_iter()
        .filter(|(_, p, _)| {
            let p = p.to_lowercase();
            BROWSERS.iter().any(|b| p.contains(b))
        })
        .collect()
}

/// Ищет заголовок с названием трека: это вкладка, где он играет.
fn match_playing(titles: &[String], title: &str, artist: &str) -> Option<Found> {
    if title.chars().count() < 2 {
        return None;
    }
    let mut best: Option<(i32, &str)> = None;
    for wt in titles {
        let wl = wt.to_lowercase();
        if !wl.contains(title) {
            continue;
        }
        let score = 2 + (!artist.is_empty() && wl.contains(artist)) as i32;
        if best.map_or(true, |(b, _)| score > b) {
            best = Some((score, wt.as_str()));
        }
    }
    let (_, wt) = best?;
    match kind_of_playing_tab(wt) {
        Kind::Other if is_not_music(wt) => Some(Found::NotMusic),
        Kind::Other => None, // сайт не опознан — смотрим дальше
        k => Some(Found::Music(k)),
    }
}

fn detect_in_browser(title: &str, artist: &str, uia: &mut Option<Uia>) -> Found {
    let title = title.trim().to_lowercase();
    let artist = artist.trim().to_lowercase();
    let windows = browser_windows();

    // 1) заголовки окон (= активные вкладки) — дёшево
    let mut titles: Vec<String> = windows.iter().map(|(_, _, t)| t.clone()).collect();
    if let Some(f) = match_playing(&titles, &title, &artist) {
        return f;
    }

    // 2) все вкладки, включая фоновые
    if let Some(u) = uia.as_mut() {
        for (h, _, _) in &windows {
            titles.extend(u.tabs(*h));
        }
        if let Some(f) = match_playing(&titles, &title, &artist) {
            return f;
        }
    }

    // 3) название трека нигде не видно (у VK заголовок вкладки — просто «Музыка»):
    //    если из наших сервисов открыт ровно один — значит, играет он
    let mut kinds: Vec<Kind> = titles.iter().map(|t| kind_from_text(t)).filter(|k| *k != Kind::Other).collect();
    kinds.sort_by_key(|k| *k as u8);
    kinds.dedup();
    if kinds.len() == 1 {
        Found::Music(kinds[0])
    } else {
        Found::Unknown
    }
}

/// Для диагностики: как островок понимает заголовок окна.
pub fn describe_title(t: &str) -> Kind {
    kind_of_playing_tab(t)
}

/// Открывает приложение сервиса, если установлено, иначе сайт.
pub fn launch(s: &Service) {
    if let Some(p) = s.protocol {
        if native::protocol_registered(p) {
            native::shell_open(&format!("{p}:"));
            return;
        }
    }
    if !s.web.is_empty() {
        native::shell_open(s.web);
    }
}
