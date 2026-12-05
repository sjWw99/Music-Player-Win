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

/// Однозначные признаки вкладки одного из наших сервисов (по её заголовку).
/// Всё, что не опознано, — НЕ наш сервис: работаем по белому списку.
fn kind_from_text(t: &str) -> Kind {
    let l = t.to_lowercase();
    // сначала отсекаем чужие сайты: «Spotify playlist - YouTube» — это YouTube
    if is_not_music(&l) {
        return Kind::Other;
    }
    if l.contains("soundcloud") {
        return Kind::SoundCloud;
    }
    if l.contains("яндекс музык") || l.contains("яндекс.музык") || l.contains("yandex music") || l.contains("music.yandex") {
        return Kind::Yandex;
    }
    if l.contains("spotify") {
        return Kind::Spotify;
    }
    if is_vk_music(&l) {
        return Kind::Vk;
    }
    Kind::Other
}

/// Вкладка именно VK Музыки, а не любая страница ВКонтакте (лента, видео, мессенджер).
fn is_vk_music(l: &str) -> bool {
    let l = l.trim();
    l.contains("vk музык")
        || l.contains("vk music")
        || l.contains("музыка вконтакте")
        || l.contains("vk.com/audio")
        || l == "музыка"
        || (l.starts_with("музыка") && (l.contains("vk") || l.contains("вконтакте")))
}

fn is_not_music(l: &str) -> bool {
    NOT_MUSIC.iter().any(|w| l.contains(w))
}

/// Сервис по заголовку вкладки, в которой нашлось название играющего трека.
/// `title` и `artist` — уже в нижнем регистре.
fn kind_of_playing_tab(wt: &str, title: &str, artist: &str) -> Kind {
    let k = kind_from_text(wt);
    if k != Kind::Other || is_not_music(&wt.to_lowercase()) {
        return k;
    }
    let wl = wt.to_lowercase();
    // веб-плеер Spotify во время игры пишет в заголовке ровно «Трек • Исполнитель».
    // Проверяем и трек, и исполнителя: « • » встречается в заголовках многих сайтов.
    // После « • » должен идти только исполнитель (и, возможно, имя браузера в заголовке окна),
    // иначе это чужой сайт вроде «Стрим • Канал на Kick».
    if !title.is_empty() && !artist.is_empty() {
        if let Some(rest) = wl.trim().strip_prefix(&format!("{title} • ")) {
            if let Some(tail) = rest.strip_prefix(artist) {
                if tail.trim().is_empty() || is_browser_suffix(tail) {
                    return Kind::Spotify;
                }
            }
        }
    }
    // SoundCloud во время игры: «▶ Трек by Исполнитель»
    let t = wl.trim_start();
    if (t.starts_with('▶') || t.starts_with('►')) && !title.is_empty() && wl.contains(&format!("{title} by ")) {
        return Kind::SoundCloud;
    }
    Kind::Other
}

/// « - Google Chrome», « — Mozilla Firefox» и т.п. в конце заголовка окна.
fn is_browser_suffix(tail: &str) -> bool {
    let t = tail.trim_start();
    (t.starts_with("- ") || t.starts_with("— "))
        && ["chrome", "firefox", "edge", "opera", "яндекс", "yandex", "brave", "vivaldi", "браузер", "browser", "arc", "chromium", "thorium", "floorp", "librewolf", "zen"]
            .iter()
            .any(|b| t.contains(b))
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

/// Ищет вкладки с названием трека: в одной из них он и играет.
/// Если такие вкладки есть, но ни одна не наш сервис, — значит, играет чужой сайт.
fn match_playing(titles: &[String], title: &str, artist: &str) -> Option<Found> {
    if title.chars().count() < 2 {
        return None;
    }
    let mut best: Option<(i32, Kind)> = None;
    let mut any_match = false;
    for wt in titles {
        let wl = wt.to_lowercase();
        if !wl.contains(title) {
            continue;
        }
        any_match = true;
        let k = kind_of_playing_tab(wt, title, artist);
        if k == Kind::Other {
            continue;
        }
        let score = 2 + (!artist.is_empty() && wl.contains(artist)) as i32;
        if best.map_or(true, |(b, _)| score > b) {
            best = Some((score, k));
        }
    }
    match best {
        Some((_, k)) => Some(Found::Music(k)),
        // трек виден только во вкладках чужих/неизвестных сайтов (YouTube, RuTube, ...)
        None if any_match => Some(Found::NotMusic),
        None => None,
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

    decide_without_title(&titles)
}

/// 3) Название трека не видно ни в одной вкладке (у VK заголовок вкладки — просто «Музыка»):
///    если из наших сервисов открыт ровно один — играет он; если ни одного — точно не наш.
fn decide_without_title(titles: &[String]) -> Found {
    let mut kinds: Vec<Kind> = titles.iter().map(|t| kind_from_text(t)).filter(|k| *k != Kind::Other).collect();
    kinds.sort_by_key(|k| *k as u8);
    kinds.dedup();
    match kinds.len() {
        0 => Found::NotMusic,
        1 => Found::Music(kinds[0]),
        _ => Found::Unknown,
    }
}

/// Для диагностики: как островок понимает заголовок окна.
pub fn describe_title(t: &str) -> Kind {
    kind_from_text(t)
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
