//! Отрисовка кадра острова. Не зависит от Win32 — можно рендерить превью где угодно.

use crate::model::{self as services, InfoSnap, Kind, ListItem, Track};
use crate::render::{rgba, rrect_path, Fonts, Painter, Weight};
use tiny_skia::{Color, FillRule, Mask, Pixmap, PixmapPaint, Transform};

// ---------- раскладка (DIP, координаты окна) ----------
pub const WIN_W: f32 = 440.0;
pub const WIN_H: f32 = 572.0;
pub const TOP_GAP: f32 = 10.0;
pub const EXP_W: f32 = 400.0;
/// высота развёрнутого острова без плейлиста
pub const EXP_H: f32 = 232.0;
/// на сколько остров вытягивается вниз, когда открыт плейлист
pub const LIST_H: f32 = 300.0;

pub const CX: f32 = 38.0; // левый край контента
pub const CY: f32 = 28.0; // верх контента
pub const CR: f32 = 402.0; // правый край контента
pub const SEEK_X0: f32 = 76.0;
pub const SEEK_X1: f32 = 360.0;
pub const SEEK_Y: f32 = 106.0;
pub const CTRL_Y: f32 = 142.0;
pub const PREV_X: f32 = 154.0;
pub const PLAY_X: f32 = 220.0;
pub const NEXT_X: f32 = 286.0;
pub const LIST_BTN_X: f32 = 380.0;
/// кнопка «‹‹» (нагрузка на ПК) — зеркально кнопке истории
pub const INFO_BTN_X: f32 = WIN_W - LIST_BTN_X;
pub const VOL_Y: f32 = 182.0;
pub const VOL_X0: f32 = 66.0;
pub const VOL_X1: f32 = 372.0;
pub const MUTE_X: f32 = 47.0;
pub const SVC_Y: f32 = 202.0;
pub const SVC_H: f32 = 26.0;

/// плейлист
pub const LIST_TOP: f32 = TOP_GAP + EXP_H; // линия-разделитель
pub const TABS_Y: f32 = LIST_TOP + 6.0;
pub const VP_X: f32 = 26.0;
pub const VP_W: f32 = 388.0;
pub const VP_Y: f32 = LIST_TOP + 40.0;
pub const VP_H: f32 = LIST_H - 40.0 - 12.0;
pub const ROW_H: f32 = 50.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    None,
    Body,
    Art,
    Seek,
    Prev,
    Play,
    Next,
    ListBtn,
    InfoBtn,
    Mute,
    Volume,
    Service(usize),
    /// строка списка (или пустое место в нём)
    List(Option<usize>),
}

/// Что открыто в нижней панели.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Panel {
    /// «»» — история треков
    History,
    /// «‹‹» — нагрузка на ПК
    Info,
}

impl Hit {
    pub fn is_button(self) -> bool {
        !matches!(self, Hit::None | Hit::Body | Hit::List(_))
    }
}

pub fn svc_rect(i: usize) -> (f32, f32) {
    let cell = (CR - CX) / 4.0;
    (CX + i as f32 * cell + 3.0, cell - 6.0)
}

/// Что показывать в панели.
pub enum ListContent<'a> {
    Items { items: &'a [ListItem] },
    Message { title: &'static str, text: String },
}

pub fn list_content(history: &[ListItem]) -> ListContent<'_> {
    if history.is_empty() {
        return ListContent::Message { title: "История пуста", text: "Здесь появятся треки, которые играли".into() };
    }
    ListContent::Items { items: history }
}

pub fn content_height(c: &ListContent) -> f32 {
    match c {
        ListContent::Items { items, .. } => items.len() as f32 * ROW_H,
        _ => 0.0,
    }
}

/// Всё, что нужно для отрисовки одного кадра.
pub struct View<'a> {
    pub scale: f32,
    /// прямоугольник острова (DIP, координаты окна)
    pub island: (f32, f32, f32, f32),
    /// 0 — свёрнут, 1 — развёрнут
    pub t: f32,
    /// 0 — плейлист закрыт, 1 — открыт
    pub list_t: f32,
    pub track: Option<&'a Track>,
    pub open: [bool; 4],
    pub bars: [f64; 4],
    pub hovered: Hit,
    pub pressed: Hit,
    pub seeking: bool,
    pub seek_frac: f32,
    pub volume: f32,
    pub muted: bool,
    pub vol_drag: bool,
    pub scroll: f32,
    pub scrolling: bool,
    pub history: &'a [ListItem],
    pub panel: Panel,
    pub info: &'a InfoSnap,
    /// размер не анимируется — содержимое целиком внутри острова
    pub settled: bool,
}

/// Переиспользуемые между кадрами буферы.
#[derive(Default)]
pub struct Cache {
    mask: Option<Mask>,
    shadow: ShadowCache,
}

/// Тень острова «девятью кусками»: один раз рисуем тень маленького скруглённого
/// прямоугольника, а потом растягиваем её края под размер острова.
/// Рисовать тень заново каждый кадр было самым дорогим во всей отрисовке.
#[derive(Default)]
struct ShadowCache {
    key: (i32, [u8; 3], i32, i32),
    tile: Option<Pixmap>,
    /// размер угла в пикселях (плитка — (2t+1)×(2t+1), середина — 1 px для растяжения)
    t: i32,
    /// радиус острова в пикселях, для которого нарисована плитка
    rs: f32,
}

impl ShadowCache {
    const BANDS: i32 = 10;
    const STEP: f32 = 1.6;
    const DROP: f32 = 2.0;

    fn draw(&mut self, pm: &mut Pixmap, s: f32, rect: (f32, f32, f32, f32), r: f32, glow: [u8; 3], base: f32) {
        let key = ((r * s * 4.0) as i32, glow, (base * 1000.0) as i32, (s * 100.0) as i32);
        if self.key != key || self.tile.is_none() {
            self.key = key;
            let rs = (r * s).round();
            let spread = (Self::BANDS as f32 * Self::STEP + Self::DROP) * s;
            let t = (rs + spread).ceil() as i32 + 1;
            let size = (2 * t + 1) as u32;
            let Some(mut tile) = Pixmap::new(size, size) else { return };
            {
                // остров минимального размера в центре плитки (в пикселях):
                // строки/столбцы 0..t — угол, t — растягиваемая середина
                let mut p = Painter::with_offset(&mut tile, 1.0, 0.0, 0.0);
                let x0 = t as f32 - rs;
                let side = 2.0 * rs + 1.0;
                for i in (1..=Self::BANDS).rev() {
                    let e = i as f32 * Self::STEP * s;
                    let a = base * (1.0 - i as f32 / 11.0).powi(2);
                    p.fill_rrect(x0 - e, x0 - e, side + 2.0 * e, side + 2.0 * e, rs + e, rgba(glow, a));
                }
            }
            self.tile = Some(tile);
            self.t = t;
            self.rs = rs;
        }
        let Some(tile) = self.tile.as_ref() else { return };
        let t = self.t;
        let rs = self.rs as i32;
        // остров в пикселях буфера (целые), тень чуть ниже — будто свет сверху
        let drop = (Self::DROP * s).round() as i32;
        let x0 = (rect.0 * s).round() as i32;
        let y0 = (rect.1 * s).round() as i32 + drop;
        let x1 = ((rect.0 + rect.2) * s).round() as i32;
        let y1 = ((rect.1 + rect.3) * s).round() as i32 + drop;
        if x1 - x0 < 2 * rs || y1 - y0 < 2 * rs {
            return;
        }
        // Девять кусков: углы копируются 1:1, полосы между ними — повтором средней
        // строки/столбца плитки. Середина (под островом) не рисуется.
        // Для координаты экрана возвращает координату в плитке.
        let map = |v: i32, lo: i32, hi: i32| -> i32 {
            if v < lo + rs {
                v - (lo + rs) + t // левый/верхний угол
            } else if v >= hi - rs {
                v - (hi - rs) + t + 1 // правый/нижний угол
            } else {
                t // растягиваемая середина
            }
        };
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let tw = tile.width() as i32;
        let tdata = tile.data();
        let stride = pw as usize * 4;
        let data = pm.data_mut();
        let (ex0, ex1) = ((x0 + rs - t).max(0), (x1 - rs + t + 1).min(pw));
        let (ey0, ey1) = ((y0 + rs - t).max(0), (y1 - rs + t + 1).min(ph));
        // сам остров (без сдвига тени вниз) — по нему тень можно не рисовать
        let (iy0, iy1) = (y0 - drop, y1 - drop);
        for y in ey0..ey1 {
            let ty = map(y, y0, y1).clamp(0, tw - 1);
            // какой отрезок строки точно закрыт островом: в середине — вся ширина,
            // в зоне скруглённых углов — только прямая часть между ними
            let skip = if y >= iy0 + rs && y < iy1 - rs {
                Some((x0, x1))
            } else if y >= iy0 && y < iy1 {
                Some((x0 + rs, x1 - rs))
            } else {
                None
            };
            let row = y as usize * stride;
            let trow = ty as usize * tw as usize * 4;
            let mut x = ex0;
            while x < ex1 {
                if let Some((s0, s1)) = skip {
                    if x >= s0 && x < s1 {
                        x = s1;
                        continue;
                    }
                }
                let tx = map(x, x0, x1).clamp(0, tw - 1);
                let si = trow + tx as usize * 4;
                let a = tdata[si + 3] as u32;
                if a > 0 {
                    let di = row + x as usize * 4;
                    let inv = 255 - a;
                    for k in 0..4 {
                        data[di + k] = (tdata[si + k] as u32 + (data[di + k] as u32 * inv + 127) / 255) as u8;
                    }
                }
                x += 1;
            }
        }
    }
}

/// Поля вокруг острова, куда может попасть тень (DIP).
pub const SHADOW_MARGIN: f32 = 22.0;

/// Рисует кадр в `pm`, левый верхний угол которого — точка `origin` (DIP) окна.
/// Буфер покрывает только остров с тенью, а не всё окно — так кадр в разы дешевле.
pub fn render(
    pm: &mut Pixmap,
    layer: &mut Pixmap,
    list_layer: &mut Pixmap,
    cache: &mut Cache,
    fonts: &mut Fonts,
    v: &View,
    origin: (f32, f32),
) {
    let mask = &mut cache.mask;
    let s = v.scale;
    let (ox, oy) = origin;
    pm.fill(Color::TRANSPARENT);
    let (ix, iy, iw, ih) = v.island;
    let r = (ih / 2.0).min(36.0);
    let t = v.t;

    // --- мягкая тень / цветное свечение ---
    {
        let (glow, base) = match v.track {
            Some(tr) if tr.playing => (tr.accent, 0.055),
            _ => ([0, 0, 0], 0.07),
        };
        cache.shadow.draw(pm, s, (ix - ox, iy - oy, iw, ih), r, glow, base);
        let mut p = Painter::with_offset(pm, s, ox, oy);
        p.fill_rrect(ix, iy, iw, ih, r, Color::BLACK);
    }

    // --- свёрнутый вид ---
    let op_c = (1.0 - t * 3.0).clamp(0.0, 1.0);
    if op_c > 0.01 {
        if let Some(tr) = v.track {
            let mut p = Painter::with_offset(pm, s, ox, oy);
            let ch = ih.min(36.0);
            draw_art(&mut p, tr.art.as_deref(), tr.kind, ix + 7.0, iy + (ch - 24.0) / 2.0, 24.0, 7.0, op_c, false);
            draw_eq(&mut p, &v.bars, ix + iw - 7.0 - 4.0 - 22.0, iy + (ch - 16.0) / 2.0, 22.0, 16.0, 3.0, 2.5, tr.accent, op_c);
        }
    }

    // --- развёрнутый вид (в отдельном слое, обрезается по форме острова) ---
    let op_e = ((t - 0.35) / 0.65).clamp(0.0, 1.0);
    if op_e > 0.01 {
        if op_e >= 0.999 && v.settled {
            // остров раскрыт и стоит на месте: всё содержимое внутри него —
            // рисуем сразу в кадр, без промежуточного слоя и маски
            draw_expanded(&mut Painter::with_offset(pm, s, ox, oy), fonts, v);
            if v.list_t > 0.01 {
                draw_list(pm, list_layer, fonts, v, origin);
            }
            return;
        }
        layer.fill(Color::TRANSPARENT);
        draw_expanded(&mut Painter::with_offset(layer, s, ox, oy), fonts, v);
        if v.list_t > 0.01 {
            draw_list(layer, list_layer, fonts, v, origin);
        }
        if let Some(path) = rrect_path(ix, iy, iw, ih, r) {
            // маска переиспользуется, пока размер буфера не меняется
            if mask.as_ref().map_or(true, |m| m.width() != pm.width() || m.height() != pm.height()) {
                *mask = Mask::new(pm.width(), pm.height());
            }
            if let Some(m) = mask.as_mut() {
                m.clear();
                m.fill_path(&path, FillRule::Winding, true, Transform::from_row(s, 0.0, 0.0, s, -ox * s, -oy * s));
                let paint = PixmapPaint { opacity: op_e, ..Default::default() };
                pm.draw_pixmap(0, 0, layer.as_ref(), &paint, Transform::identity(), Some(m));
            }
        }
    }
}

const WHITE: [u8; 3] = [255, 255, 255];

fn draw_expanded(p: &mut Painter, fonts: &mut Fonts, v: &View) {
    let s = v.scale;
    let track = v.track;
    let playing = track.map_or(false, |t| t.playing);

    // обложка
    match track {
        Some(tr) => draw_art(p, tr.art.as_deref(), tr.kind, CX, CY, 56.0, 13.0, 1.0, true),
        None => {
            p.fill_rrect(CX, CY, 56.0, 56.0, 13.0, rgba([0x1C, 0x1C, 0x1E], 1.0));
            draw_note(p, CX + 28.0, CY + 28.0, rgba(WHITE, 0.4));
        }
    }

    // название / исполнитель / источник
    let (title, artist, source, color) = match track {
        Some(tr) => {
            let svc = services::get(tr.kind);
            (
                if tr.title.trim().is_empty() { "Без названия".to_string() } else { tr.title.clone() },
                if tr.artist.trim().is_empty() { svc.name.to_string() } else { tr.artist.clone() },
                if tr.kind == Kind::Other { String::new() } else { svc.name.to_uppercase() },
                svc.color,
            )
        }
        None => ("Ничего не играет".into(), "Включите музыку или выберите сервис".into(), String::new(), WHITE),
    };
    let tx = CX + 56.0 + 13.0;
    let max_w = CR - tx - if source.is_empty() { 32.0 } else { 88.0 };
    let title = fonts.ellipsize(&title, 15.5, Weight::Semibold, s, max_w);
    let artist = fonts.ellipsize(&artist, 13.0, Weight::Regular, s, CR - tx - 32.0);
    p.text(fonts, &title, 15.5, Weight::Semibold, tx, CY + 7.0, WHITE, 1.0);
    p.text(fonts, &artist, 13.0, Weight::Regular, tx, CY + 30.0, WHITE, 0.6);
    if !source.is_empty() {
        let src = fonts.ellipsize(&source, 10.0, Weight::Semibold, s, 84.0);
        p.text_right(fonts, &src, 10.0, Weight::Semibold, CR, CY + 8.0, color, 0.95);
    }
    if let Some(tr) = track {
        draw_eq(p, &v.bars, CR - 24.0, CY + 30.0, 24.0, 20.0, 3.5, 3.0, tr.accent, 1.0);
    }

    // прогресс
    let (pos, dur) = track.map_or((0.0, 0.0), |t| (t.live_position(), t.duration));
    let has_dur = dur > 0.0;
    let row_a = if has_dur { 1.0 } else { 0.35 };
    let frac = if v.seeking { v.seek_frac } else if has_dur { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let shown_pos = if v.seeking { dur * v.seek_frac as f64 } else { pos };
    let bh = if v.seeking || v.hovered == Hit::Seek { 7.0 } else { 5.0 };
    p.fill_rrect(SEEK_X0, SEEK_Y - bh / 2.0, SEEK_X1 - SEEK_X0, bh, bh / 2.0, rgba(WHITE, 0.2 * row_a));
    if frac > 0.0 {
        p.fill_rrect(SEEK_X0, SEEK_Y - bh / 2.0, ((SEEK_X1 - SEEK_X0) * frac).max(bh), bh, bh / 2.0, rgba(WHITE, row_a));
    }
    p.text(fonts, &fmt_time(shown_pos), 11.0, Weight::Regular, CX, SEEK_Y - 8.0, WHITE, 0.5 * row_a);
    p.text_right(fonts, &format!("-{}", fmt_time(dur - shown_pos)), 11.0, Weight::Regular, CR, SEEK_Y - 8.0, WHITE, 0.5 * row_a);

    // кнопки управления
    let (cp, cn, ct) = track.map_or((false, false, false), |t| (t.can_prev, t.can_next, t.can_toggle));
    let panel_t = |p: Panel| if v.panel == p { v.list_t } else { 0.0 };
    for (hit, cx, enabled, r) in [
        (Hit::Prev, PREV_X, cp, 22.0),
        (Hit::Play, PLAY_X, ct, 25.0),
        (Hit::Next, NEXT_X, cn, 22.0),
        (Hit::ListBtn, LIST_BTN_X, true, 17.0),
        (Hit::InfoBtn, INFO_BTN_X, true, 17.0),
    ] {
        let k = if v.pressed == hit { 0.88 } else { 1.0 };
        let active_list = (hit == Hit::ListBtn && panel_t(Panel::History) > 0.5) || (hit == Hit::InfoBtn && panel_t(Panel::Info) > 0.5);
        if enabled && (v.hovered == hit || v.pressed == hit || active_list) {
            let a = if v.pressed == hit { 0.2 } else if active_list && v.hovered != hit { 0.1 } else { 0.13 };
            p.fill_circle(cx, CTRL_Y, r * k, rgba(WHITE, a));
        }
        // неактивные — непрозрачным серым (иначе заливка и скругляющий контур накладываются)
        let c = if enabled { rgba(WHITE, 1.0) } else { rgba([90, 90, 90], 1.0) };
        match hit {
            Hit::Play if playing => draw_pause(p, cx, CTRL_Y, k, c),
            Hit::Play => draw_play(p, cx, CTRL_Y, k, c),
            Hit::Next => draw_skip(p, cx, CTRL_Y, k, 1.0, c),
            Hit::Prev => draw_skip(p, cx, CTRL_Y, k, -1.0, c),
            Hit::InfoBtn => draw_chevrons(p, cx, CTRL_Y, k, panel_t(Panel::Info), -1.0, rgba(WHITE, 0.85)),
            _ => draw_chevrons(p, cx, CTRL_Y, k, panel_t(Panel::History), 1.0, rgba(WHITE, 0.85)),
        }
    }

    // громкость
    let vol_c = if v.muted { rgba(WHITE, 0.4) } else { rgba(WHITE, 0.75) };
    if v.hovered == Hit::Mute {
        p.fill_circle(MUTE_X + 1.0, VOL_Y, 13.0, rgba(WHITE, 0.12));
    }
    draw_speaker(p, MUTE_X, VOL_Y, if v.muted { -1 } else if v.volume < 0.01 { 0 } else { 1 }, vol_c);
    draw_speaker(p, VOL_X1 + 17.0, VOL_Y, 2, rgba(WHITE, 0.45));
    let vh = if v.vol_drag || v.hovered == Hit::Volume { 7.0 } else { 5.0 };
    p.fill_rrect(VOL_X0, VOL_Y - vh / 2.0, VOL_X1 - VOL_X0, vh, vh / 2.0, rgba(WHITE, 0.2));
    let vf = if v.muted { 0.0 } else { v.volume.clamp(0.0, 1.0) };
    if vf > 0.0 {
        let fill = if v.muted { rgba(WHITE, 0.45) } else { rgba(WHITE, 0.95) };
        p.fill_rrect(VOL_X0, VOL_Y - vh / 2.0, ((VOL_X1 - VOL_X0) * vf).max(vh), vh, vh / 2.0, fill);
    }

    // сервисы
    let cur_kind = track.map(|t| t.kind);
    for (i, svc) in services::ALL.iter().enumerate() {
        let (sx, sw) = svc_rect(i);
        let active = cur_kind == Some(svc.kind);
        let hov = v.hovered == Hit::Service(i);
        if active {
            p.fill_rrect(sx, SVC_Y, sw, SVC_H, 13.0, rgba(svc.color, 0.25));
            p.stroke_rrect(sx + 0.5, SVC_Y + 0.5, sw - 1.0, SVC_H - 1.0, 12.5, 1.0, rgba(svc.color, 0.55));
        } else {
            p.fill_rrect(sx, SVC_Y, sw, SVC_H, 13.0, rgba(WHITE, if hov { 0.14 } else { 0.08 }));
        }
        let label = fonts.ellipsize(svc.name, 11.0, Weight::Semibold, s, sw - 18.0);
        let lw = fonts.measure(&label, 11.0, Weight::Semibold, s);
        let x0 = sx + (sw - (10.0 + lw)) / 2.0;
        p.fill_circle(x0 + 3.0, SVC_Y + SVC_H / 2.0, 3.0, rgba(svc.color, 1.0));
        let a = if active { 1.0 } else if v.open[i] { 0.87 } else { 0.55 };
        p.text(fonts, &label, 11.0, Weight::Semibold, x0 + 10.0, SVC_Y + 5.5, WHITE, a);
    }

    // --- шапка плейлиста (видна, когда остров вытягивается вниз) ---
    if v.list_t > 0.01 {
        p.fill_rrect(CX, LIST_TOP - 0.5, CR - CX, 1.0, 0.5, rgba(WHITE, 0.1));
        match v.panel {
            Panel::History => {
                p.text(fonts, "История", 13.0, Weight::Semibold, CX, TABS_Y + 5.0, WHITE, 0.95);
                let n = v.history.len();
                if n > 0 {
                    let label = format!("{} {}", n, plural(n, "трек", "трека", "треков"));
                    p.text_right(fonts, &label, 11.0, Weight::Regular, CR, TABS_Y + 6.0, WHITE, 0.45);
                }
            }
            Panel::Info => {
                p.text(fonts, "Система", 13.0, Weight::Semibold, CX, TABS_Y + 5.0, WHITE, 0.95);
            }
        }
    }
}

/// Прокручиваемый список рисуется в отдельный слой размером с область просмотра,
/// края плавно гаснут, затем слой кладётся в развёрнутый вид.
fn draw_list(layer: &mut Pixmap, list_layer: &mut Pixmap, fonts: &mut Fonts, v: &View, origin: (f32, f32)) {
    let s = v.scale;
    list_layer.fill(Color::TRANSPARENT);
    let content = list_content(v.history);
    {
        let mut p = Painter::with_offset(list_layer, s, VP_X, VP_Y);
        if v.panel == Panel::Info {
            draw_info(&mut p, fonts, v);
        } else {
        match &content {
            ListContent::Items { items } => {
                let first = (v.scroll / ROW_H).floor().max(0.0) as usize;
                let last = ((v.scroll + VP_H) / ROW_H).ceil() as usize;
                for i in first..items.len().min(last + 1) {
                    let y0 = VP_Y + i as f32 * ROW_H - v.scroll;
                    let it = &items[i];
                    let now_playing = i == 0 && v.track.map_or(false, |t| t.playing && t.title == it.title);
                    if v.hovered == Hit::List(Some(i)) {
                        p.fill_rrect(VP_X + 2.0, y0 + 2.0, VP_W - 4.0, ROW_H - 4.0, 12.0, rgba(WHITE, 0.07));
                    }
                    draw_art(&mut p, it.art.as_deref(), it.kind, CX, y0 + 7.0, 36.0, 8.0, 1.0, false);
                    if it.kind != Kind::Other {
                        // точка сервиса на углу обложки
                        p.fill_circle(CX + 34.0, y0 + 41.0, 5.5, Color::BLACK);
                        p.fill_circle(CX + 34.0, y0 + 41.0, 3.8, rgba(services::get(it.kind).color, 1.0));
                    }
                    let tx = CX + 36.0 + 12.0;
                    let right_w = 56.0;
                    let title = fonts.ellipsize(&it.title, 13.5, Weight::Semibold, s, CR - tx - right_w);
                    let artist = fonts.ellipsize(&it.artist, 11.5, Weight::Regular, s, CR - tx - right_w);
                    let title_c = if now_playing { v.track.map(|t| t.accent).unwrap_or(WHITE) } else { WHITE };
                    p.text(fonts, &title, 13.5, Weight::Semibold, tx, y0 + 7.0, title_c, 1.0);
                    p.text(fonts, &artist, 11.5, Weight::Regular, tx, y0 + 26.0, WHITE, 0.55);
                    if now_playing {
                        let acc = v.track.map(|t| t.accent).unwrap_or(WHITE);
                        draw_eq(&mut p, &v.bars, CR - 20.0, y0 + 16.0, 20.0, 16.0, 3.0, 2.5, acc, 1.0);
                    } else {
                        let right = it.at.map(|t| ago(t.elapsed().as_secs())).unwrap_or_default();
                        p.text_right(fonts, &right, 11.0, Weight::Regular, CR, y0 + 17.0, WHITE, 0.42);
                    }
                }
                // полоса прокрутки
                let total = content_height(&content);
                if total > VP_H {
                    let th = (VP_H * VP_H / total).max(28.0);
                    let ty = VP_Y + (VP_H - th) * (v.scroll / (total - VP_H)).clamp(0.0, 1.0);
                    p.fill_rrect(VP_X + VP_W - 4.0, ty, 3.0, th, 1.5, rgba(WHITE, if v.scrolling { 0.45 } else { 0.22 }));
                }
            }
            ListContent::Message { title, text } => {
                let cx = WIN_W / 2.0;
                let tw = fonts.measure(title, 14.0, Weight::Semibold, s);
                p.text(fonts, title, 14.0, Weight::Semibold, cx - tw / 2.0, VP_Y + 80.0, WHITE, 0.9);
                if !text.is_empty() {
                    let t = fonts.ellipsize(text, 12.0, Weight::Regular, s, VP_W - 24.0);
                    let w = fonts.measure(&t, 12.0, Weight::Regular, s);
                    p.text(fonts, &t, 12.0, Weight::Regular, cx - w / 2.0, VP_Y + 104.0, WHITE, 0.5);
                }
            }
        }
        }
    }

    // Наложение списка: свой цикл — пропускает прозрачные пиксели (их большинство)
    // и заодно плавно гасит верхний и нижний край.
    let opacity = ((v.list_t - 0.2) / 0.8).clamp(0.0, 1.0);
    let (ox, oy) = origin;
    let dx = ((VP_X - ox) * s).round() as i32;
    let dy = ((VP_Y - oy) * s).round() as i32;
    let (lw, lh) = (list_layer.width() as i32, list_layer.height() as i32);
    let (pw, ph) = (layer.width() as i32, layer.height() as i32);
    let (fade_top, fade_bot) = (10.0 * s, 16.0 * s);
    let src = list_layer.data();
    let dst = layer.data_mut();
    for y in 0..lh {
        let ty = y + dy;
        if ty < 0 || ty >= ph {
            continue;
        }
        let edge = if (y as f32) < fade_top {
            y as f32 / fade_top
        } else if ((lh - y) as f32) < fade_bot {
            (lh - y) as f32 / fade_bot
        } else {
            1.0
        };
        let k = (edge * opacity * 256.0) as u32; // 0..256
        if k == 0 {
            continue;
        }
        let x_from = (-dx).max(0);
        let x_to = lw.min(pw - dx);
        let srow = (y * lw) as usize * 4;
        let drow = (ty * pw) as usize * 4;
        for x in x_from..x_to {
            let si = srow + x as usize * 4;
            let sa = src[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            let di = drow + (x + dx) as usize * 4;
            let a = sa * k >> 8;
            let inv = 255 - a;
            for c in 0..4 {
                let sc = src[si + c] as u32 * k >> 8;
                dst[di + c] = (sc + (dst[di + c] as u32 * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------------------
//  Вспомогательное
// ---------------------------------------------------------------------------

pub fn fmt_time(t: f64) -> String {
    let t = t.max(0.0) as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
}

fn plural(n: usize, one: &'static str, few: &'static str, many: &'static str) -> &'static str {
    let (d, h) = (n % 10, n % 100);
    if d == 1 && h != 11 {
        one
    } else if (2..=4).contains(&d) && !(12..=14).contains(&h) {
        few
    } else {
        many
    }
}

fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "сейчас".into(),
        60..=3599 => format!("{} мин", secs / 60),
        _ => format!("{} ч", secs / 3600),
    }
}

fn draw_art(p: &mut Painter, art: Option<&Pixmap>, kind: Kind, x: f32, y: f32, size: f32, r: f32, alpha: f32, big: bool) {
    match art {
        Some(img) => p.image_rrect(img, x, y, size, size, r, alpha),
        None => {
            let c = services::get(kind).color;
            let dim = [(c[0] as f32 * 0.55) as u8, (c[1] as f32 * 0.55) as u8, (c[2] as f32 * 0.55) as u8];
            p.gradient_rrect(x, y, size, size, r, rgba(dim, alpha), rgba([0x1C, 0x1C, 0x1E], alpha));
            if big || size >= 30.0 {
                let k = size / 56.0;
                draw_note_scaled(p, x + size / 2.0, y + size / 2.0, k.max(0.6), rgba([255, 255, 255], 0.45 * alpha));
            }
        }
    }
}

fn draw_eq(p: &mut Painter, bars: &[f64; 4], x: f32, y: f32, w: f32, h: f32, bw: f32, gap: f32, color: [u8; 3], alpha: f32) {
    let total = 4.0 * bw + 3.0 * gap;
    let x0 = x + (w - total) / 2.0;
    for (i, lvl) in bars.iter().enumerate() {
        let bh = bw + (h - bw) * *lvl as f32;
        p.fill_rrect(x0 + i as f32 * (bw + gap), y + (h - bh) / 2.0, bw, bh, bw / 2.0, rgba(color, alpha));
    }
}

fn draw_play(p: &mut Painter, cx: f32, cy: f32, k: f32, c: Color) {
    let s = 11.0 * k;
    p.polygon(&[(cx - s * 0.7, cy - s), (cx + s, cy), (cx - s * 0.7, cy + s)], 3.0 * k, c);
}

fn draw_pause(p: &mut Painter, cx: f32, cy: f32, k: f32, c: Color) {
    let (bw, bh, gap) = (6.0 * k, 21.0 * k, 5.0 * k);
    p.fill_rrect(cx - gap / 2.0 - bw, cy - bh / 2.0, bw, bh, 1.8, c);
    p.fill_rrect(cx + gap / 2.0, cy - bh / 2.0, bw, bh, 1.8, c);
}

/// Двойной треугольник (вперёд, dir = 1) / (назад, dir = -1), как в iOS.
fn draw_skip(p: &mut Painter, cx: f32, cy: f32, k: f32, dir: f32, c: Color) {
    let (w, h) = (10.0 * k, 8.0 * k);
    for i in 0..2 {
        let x0 = cx + dir * (-w + i as f32 * w);
        p.polygon(&[(x0, cy - h), (x0 + dir * w, cy), (x0, cy + h)], 2.0 * k, c);
    }
}

/// «>>» (dir = 1) или «<<» (dir = -1) — поворачивается вниз, когда панель открыта.
fn draw_chevrons(p: &mut Painter, cx: f32, cy: f32, k: f32, open_t: f32, dir: f32, c: Color) {
    let ang = open_t.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    let (sn, cs) = ang.sin_cos();
    // «<<» — зеркальное отражение «>>»: после поворота тоже смотрит вниз
    let rot = |x: f32, y: f32| (cx + dir * (x * cs - y * sn) * k, cy + (x * sn + y * cs) * k);
    for dx in [-4.0f32, 3.0] {
        p.polyline(&[rot(dx - 2.5, -5.5), rot(dx + 3.0, 0.0), rot(dx - 2.5, 5.5)], 2.3, c);
    }
}

/// Динамик: waves = -1 (выключен), 0, 1, 2 волны.
fn draw_speaker(p: &mut Painter, cx: f32, cy: f32, waves: i32, c: Color) {
    let x = cx - 4.0;
    p.polygon(&[(x - 4.0, cy - 2.6), (x - 1.0, cy - 2.6), (x + 3.0, cy - 6.0), (x + 3.0, cy + 6.0), (x - 1.0, cy + 2.6), (x - 4.0, cy + 2.6)], 1.2, c);
    if waves < 0 {
        p.polyline(&[(x + 6.0, cy - 3.0), (x + 12.0, cy + 3.0)], 1.6, c);
        p.polyline(&[(x + 12.0, cy - 3.0), (x + 6.0, cy + 3.0)], 1.6, c);
        return;
    }
    for i in 0..waves {
        let r = 5.0 + i as f32 * 3.8;
        p.arc(x + 2.5, cy, r, -0.75, 0.75, 1.6, c);
    }
}

fn draw_note(p: &mut Painter, cx: f32, cy: f32, c: Color) {
    draw_note_scaled(p, cx, cy, 1.0, c);
}

fn draw_note_scaled(p: &mut Painter, cx: f32, cy: f32, k: f32, c: Color) {
    p.fill_circle(cx - 3.5 * k, cy + 6.0 * k, 4.5 * k, c);
    p.fill_rrect(cx - 0.2 * k, cy - 10.0 * k, 2.2 * k, 16.5 * k, 1.0 * k, c);
    p.polygon(&[(cx + 1.5 * k, cy - 10.0 * k), (cx + 8.0 * k, cy - 6.0 * k), (cx + 8.0 * k, cy - 2.5 * k), (cx + 1.5 * k, cy - 6.0 * k)], 1.0 * k, c);
}

// ---------------------------------------------------------------------------
//  Панель «‹‹»: нагрузка на ПК
// ---------------------------------------------------------------------------

fn draw_info(p: &mut Painter, fonts: &mut Fonts, v: &View) {
    let s = v.scale;
    let info = v.info;
    let pct = |f: Option<f32>| f.map(|f| format!("{:.0}%", f * 100.0)).unwrap_or_else(|| "—".into());
    let ram_label = match info.ram {
        Some(f) if info.ram_total_gb > 0.0 => format!("{:.1} / {:.0} ГБ  ·  {:.0}%", info.ram_used_gb, info.ram_total_gb, f * 100.0),
        _ => "—".into(),
    };
    // под названием — модель и характеристики
    let join = |a: &str, b: String| match (a.is_empty(), b.is_empty()) {
        (false, false) => format!("{a}  ·  {b}"),
        (false, true) => a.to_string(),
        (true, false) => b,
        (true, true) => String::new(),
    };
    let cpu_sub = join(&info.cpu_name, services::cpu_details(info));
    let gpu_sub = join(&info.gpu_name, services::vram_text(info.gpu_vram_mb));
    let ram_sub = if info.ram_total_gb > 0.0 { format!("Свободно {:.1} ГБ", (info.ram_total_gb - info.ram_used_gb).max(0.0)) } else { String::new() };
    let rows: [(&str, Option<f32>, String, String); 3] = [
        ("Процессор", info.cpu, pct(info.cpu), cpu_sub),
        ("Память", info.ram, ram_label, ram_sub),
        ("Видеокарта", info.gpu, pct(info.gpu), gpu_sub),
    ];
    for (i, (name, frac, label, sub)) in rows.iter().enumerate() {
        let ry = VP_Y + 12.0 + i as f32 * 68.0;
        p.text(fonts, name, 13.5, Weight::Semibold, CX, ry, WHITE, 0.92);
        p.text_right(fonts, label, 13.0, Weight::Regular, CR, ry + 0.5, WHITE, 0.6);
        if !sub.is_empty() {
            let sub = fonts.ellipsize(sub, 11.5, Weight::Regular, s, CR - CX);
            p.text(fonts, &sub, 11.5, Weight::Regular, CX, ry + 21.0, WHITE, 0.45);
        }
        let by = ry + 42.0;
        p.fill_rrect(CX, by, CR - CX, 7.0, 3.5, rgba(WHITE, 0.12));
        if let Some(f) = frac {
            let f = f.clamp(0.0, 1.0);
            if f > 0.0 {
                p.fill_rrect(CX, by, ((CR - CX) * f).max(7.0), 7.0, 3.5, rgba(load_color(f), 1.0));
            }
        }
    }
}

/// Зелёный → жёлтый → красный по нагрузке.
fn load_color(f: f32) -> [u8; 3] {
    if f < 0.6 {
        [0x30, 0xD1, 0x58]
    } else if f < 0.85 {
        [0xFF, 0xD6, 0x0A]
    } else {
        [0xFF, 0x45, 0x3A]
    }
}
