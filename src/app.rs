//! Состояние острова: пружинные анимации, перетаскивание, мышь, плейлист, громкость.

use crate::draw::{self, *};
use crate::media::{Cmd, Snapshot, Track};
use crate::model::InfoSnap;
use crate::native;
use crate::render::Fonts;
use crate::services::{self, Kind};
use crate::settings::Settings;
use crate::volume::Volume;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------- размеры (DIP) ----------
const IDLE: (f64, f64) = (126.0, 34.0);
const COMPACT: (f64, f64) = (214.0, 36.0);
const EXP: (f64, f64) = (EXP_W as f64, EXP_H as f64);
const TOP: f64 = TOP_GAP as f64;

pub enum Pace {
    /// идёт анимация — рисуем каждый кадр монитора
    Vsync,
    /// ждать сообщений не дольше N мс
    Wait(u32),
}

pub enum MenuCmd {
    Center = 1,
    Hover,
    Peek,
    Autostart,
    Diagnose,
    Logs,
    Exit,
}

struct Dib {
    hdc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Dib {
    fn new(w: i32, h: i32) -> Dib {
        unsafe {
            let hdc = CreateCompatibleDC(None);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(hdc, &bi, DIB_RGB_COLORS, &mut bits, None, 0).expect("CreateDIBSection");
            let old = SelectObject(hdc, bmp);
            Dib { hdc, bmp, old, bits: bits as *mut u8, w, h }
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.hdc);
        }
    }
}

/// Перетаскивание списка пальцем/мышью.
struct ListDrag {
    start_y: f64,
    start_scroll: f64,
    last_y: f64,
    last_t: Instant,
    moved: bool,
}

pub struct App {
    hwnd: HWND,
    scale: f64,
    pub settings: Settings,
    shared: Arc<Mutex<Snapshot>>,
    tx: Sender<Cmd>,
    snap: Snapshot,
    last_seq: Option<u64>,
    fonts: Fonts,


    // громкость
    volume: Volume,
    vol: f32,
    muted: bool,
    vol_drag: bool,
    vol_polled: Instant,

    // пружина размера
    w: f64,
    h: f64,
    vw: f64,
    vh: f64,
    tw: f64,
    th: f64,

    // позиция окна (физические пиксели, левый-верхний угол)
    x: f64,
    y: f64,
    tx_: f64,
    ty_: f64,
    last_x: f64,
    vel_x: f64,
    stretch: f64,

    // состояние
    expanded: bool,
    pinned: bool,
    mouse_down: bool,
    dragging: bool,
    ignore_up: bool,
    down_cursor: (f64, f64),
    grab: (f64, f64),
    inside: bool,
    hover_since: Option<Instant>,
    leave_since: Option<Instant>,
    peek_until: Option<Instant>,
    seeking: bool,
    seek_frac: f64,
    hovered: Hit,
    pressed: Hit,
    click_through: bool,
    pub menu_request: Option<(i32, i32)>,
    /// открыто контекстное меню — не сворачиваемся под ним
    pub menu_open: bool,

    // нижняя панель: история или нагрузка на ПК
    list_open: bool,
    panel: Panel,
    info_shared: Arc<Mutex<InfoSnap>>,
    info: InfoSnap,
    info_polled: Instant,
    scroll: f64,
    scroll_target: f64,
    scroll_vel: f64,
    list_drag: Option<ListDrag>,
    scrolling_until: Option<Instant>,

    // эквалайзер
    eq_phase: f64,
    bars: [f64; 4],
    rng: u64,

    // отрисовка
    pm: Pixmap,
    layer: Pixmap,
    list_layer: Pixmap,
    cache: draw::Cache,
    dib: Dib,
    /// смещение реального окна (только остров + тень) внутри виртуального холста, физ. пиксели
    org: (i32, i32),
    /// в прошлом кадре шла анимация (иначе первый шаг считаем ровным кадром)
    was_animating: bool,
    dirty: bool,
    shown: bool,
    last_tick: Instant,
}

impl App {
    pub fn new(
        hwnd: HWND,
        shared: Arc<Mutex<Snapshot>>,
        tx: Sender<Cmd>,
        info_shared: Arc<Mutex<InfoSnap>>,
    ) -> App {
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) }.max(96);
        let scale = dpi as f64 / 96.0;
        let settings = Settings::load();
        let (pw, _) = phys(scale);
        let (lw, lh) = list_phys(scale);

        // стартовая позиция: сохранённая или по центру сверху основного монитора
        let (x, y) = match (settings.center_x, settings.top) {
            (Some(cx), Some(top)) if on_screen(cx, top) => (cx - pw as f64 / 2.0, top - TOP * scale),
            _ => {
                let m = native::monitor_at(0.0, 0.0);
                ((m.left + m.right) / 2.0 - pw as f64 / 2.0, m.top)
            }
        };
        let mut volume = Volume::new();
        let (vol, muted) = volume.get().unwrap_or((0.5, false));

        App {
            hwnd,
            scale,
            settings,
            shared,
            tx,
            snap: Snapshot::default(),
            last_seq: None,
            fonts: Fonts::load(),
            volume,
            vol,
            muted,
            vol_drag: false,
            vol_polled: Instant::now(),
            w: IDLE.0,
            h: IDLE.1,
            vw: 0.0,
            vh: 0.0,
            tw: IDLE.0,
            th: IDLE.1,
            x,
            y,
            tx_: x,
            ty_: y,
            last_x: x,
            vel_x: 0.0,
            stretch: 0.0,
            expanded: false,
            pinned: false,
            mouse_down: false,
            dragging: false,
            ignore_up: false,
            down_cursor: (0.0, 0.0),
            grab: (0.0, 0.0),
            inside: false,
            hover_since: None,
            leave_since: None,
            peek_until: None,
            seeking: false,
            seek_frac: 0.0,
            hovered: Hit::None,
            pressed: Hit::None,
            click_through: false,
            menu_request: None,
            menu_open: false,
            list_open: false,
            panel: Panel::History,
            info_shared,
            info: InfoSnap::default(),
            info_polled: Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or_else(Instant::now),
            scroll: 0.0,
            scroll_target: 0.0,
            scroll_vel: 0.0,
            list_drag: None,
            scrolling_until: None,
            eq_phase: 0.0,
            bars: [0.0; 4],
            rng: 0x9E37_79B9_7F4A_7C15,
            pm: Pixmap::new(64, 64).unwrap(),
            layer: Pixmap::new(64, 64).unwrap(),
            list_layer: Pixmap::new(lw, lh).unwrap(),
            cache: draw::Cache::default(),
            dib: Dib::new(64, 64),
            org: (0, 0),
            was_animating: false,
            dirty: true,
            shown: false,
            last_tick: Instant::now(),
        }
    }

    /// Ширина виртуального холста (всё окно 440×572 DIP) в физических пикселях.
    fn win_w(&self) -> f64 {
        (WIN_W as f64 * self.scale).round()
    }

    // =====================================================================
    //  Данные от фоновых потоков
    // =====================================================================
    pub fn on_media(&mut self) {
        let snap = self.shared.lock().unwrap().clone();
        let seq = snap.track_seq;
        self.snap = snap;
        match self.last_seq {
            None => self.last_seq = Some(seq),
            Some(old) if old != seq => {
                self.last_seq = Some(seq);
                self.on_track_changed();
            }
            _ => {}
        }
        self.set_target_size();
        self.clamp_scroll();
        self.dirty = true;
    }

    fn on_track_changed(&mut self) {
        if !self.settings.peek_on_track_change || self.expanded || self.dragging {
            return;
        }
        self.set_expanded(true);
        self.peek_until = Some(Instant::now() + Duration::from_millis(3200));
    }

    fn track(&self) -> Option<&Track> {
        self.snap.current.as_ref()
    }

    // =====================================================================
    //  Размер / раскрытие / плейлист
    // =====================================================================
    fn set_target_size(&mut self) {
        let (w, h) = if self.expanded {
            (EXP.0, EXP.1 + if self.list_open { LIST_H as f64 } else { 0.0 })
        } else if self.track().is_some() {
            COMPACT
        } else {
            IDLE
        };
        self.tw = w;
        self.th = h;
    }

    fn set_expanded(&mut self, on: bool) {
        if self.expanded == on {
            return;
        }
        self.expanded = on;
        if !on {
            self.pinned = false;
            self.set_list_open(false);
        } else {
            self.poll_volume();
        }
        self.set_target_size();
        if on {
            self.clamp_target();
        }
    }

    fn set_list_open(&mut self, open: bool) {
        if self.list_open == open {
            return;
        }
        self.list_open = open;
        if open {
            log_info!("Открыта панель: {}", match self.panel { Panel::History => "история", Panel::Info => "система" });
            if self.panel == Panel::Info {
                self.pull_info();
            }
            self.pinned = true; // чтобы не свернулся, пока листаешь
            self.scroll = 0.0;
            self.scroll_target = 0.0;
            self.scroll_vel = 0.0;
        }
        self.set_target_size();
        self.clamp_target();
        self.dirty = true;
    }

    /// Кнопки «»» и «‹‹»: повторное нажатие закрывает панель, другая — переключает.
    fn toggle_panel(&mut self, p: Panel) {
        if self.list_open && self.panel == p {
            self.set_list_open(false);
        } else if self.list_open {
            self.panel = p;
            log_info!("Панель переключена: {}", match p { Panel::History => "история", Panel::Info => "система" });
            self.scroll = 0.0;
            self.scroll_target = 0.0;
            self.scroll_vel = 0.0;
            self.pull_info();
            self.dirty = true;
        } else {
            self.panel = p;
            self.set_list_open(true);
        }
    }

    /// Свежие цифры нагрузки из фонового потока.
    fn pull_info(&mut self) {
        self.info_polled = Instant::now();
        if let Ok(g) = self.info_shared.lock() {
            self.info = g.clone();
        }
        self.dirty = true;
    }

    fn try_collapse(&mut self) {
        if self.pinned || self.dragging || self.seeking || self.vol_drag || self.list_drag.is_some() || self.inside {
            return;
        }
        if self.peek_until.map_or(false, |t| Instant::now() < t) {
            return;
        }
        self.set_expanded(false);
    }

    fn max_scroll(&self) -> f64 {
        if self.panel == Panel::Info {
            return 0.0;
        }
        let c = draw::list_content(&self.snap.history);
        (draw::content_height(&c) - VP_H).max(0.0) as f64
    }

    fn clamp_scroll(&mut self) {
        let m = self.max_scroll();
        self.scroll_target = self.scroll_target.clamp(0.0, m);
        if self.list_drag.is_none() {
            self.scroll = self.scroll.clamp(0.0, m);
        }
    }

    // =====================================================================
    //  Громкость
    // =====================================================================
    fn poll_volume(&mut self) {
        self.vol_polled = Instant::now();
        if let Some((v, m)) = self.volume.get() {
            if (v - self.vol).abs() > 0.002 || m != self.muted {
                self.vol = v;
                self.muted = m;
                self.dirty = true;
            }
        }
    }

    fn set_volume(&mut self, v: f32) {
        self.vol = v.clamp(0.0, 1.0);
        if self.vol > 0.0 {
            self.muted = false;
        }
        self.volume.set(self.vol);
        self.vol_polled = Instant::now();
        self.dirty = true;
    }

    fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.volume.set_mute(self.muted);
        self.vol_polled = Instant::now();
        self.dirty = true;
    }

    // =====================================================================
    //  Геометрия
    // =====================================================================
    /// Прямоугольник острова в DIP относительно окна.
    fn island_rect(&self) -> (f64, f64, f64, f64) {
        let w = self.w * (1.0 + self.stretch);
        let h = self.h * (1.0 - self.stretch * 0.6);
        ((WIN_W as f64 - w) / 2.0, TOP, w, h)
    }

    fn expanded_t(&self) -> f64 {
        ((self.h - COMPACT.1) / (EXP.1 - COMPACT.1)).clamp(0.0, 1.0)
    }

    fn list_t(&self) -> f64 {
        if !self.list_open && self.h <= EXP.1 + 0.5 {
            return 0.0;
        }
        ((self.h - EXP.1) / LIST_H as f64).clamp(0.0, 1.0)
    }

    fn hit_test(&self, px: f64, py: f64) -> Hit {
        let (ix, iy, iw, ih) = self.island_rect();
        if px < ix || px > ix + iw || py < iy || py > iy + ih {
            return Hit::None;
        }
        if self.expanded_t() < 0.6 {
            return Hit::Body;
        }
        let (x, y) = (px as f32, py as f32);
        let in_rect = |x0: f32, y0: f32, w: f32, h: f32| x >= x0 && x <= x0 + w && y >= y0 && y <= y0 + h;
        let near = |cx: f32, cy: f32, r: f32| (x - cx).powi(2) + (y - cy).powi(2) <= r * r;

        // --- плейлист ---
        if y >= LIST_TOP {
            if self.list_t() < 0.6 {
                return Hit::Body;
            }
            if in_rect(VP_X, VP_Y, VP_W, VP_H) {
                if self.panel == Panel::Info {
                    return Hit::List(None);
                }
                return match draw::list_content(&self.snap.history) {
                    ListContent::Items { items } => {
                        let i = ((y - VP_Y + self.scroll as f32) / ROW_H).floor();
                        Hit::List((i >= 0.0 && (i as usize) < items.len()).then_some(i as usize))
                    }
                    ListContent::Message { .. } => Hit::List(None),
                };
            }
            return Hit::Body;
        }

        if in_rect(CX, CY, 56.0, 56.0) {
            return Hit::Art;
        }
        if in_rect(SEEK_X0 - 4.0, SEEK_Y - 9.0, SEEK_X1 - SEEK_X0 + 8.0, 18.0) {
            return Hit::Seek;
        }
        if near(PREV_X, CTRL_Y, 24.0) {
            return Hit::Prev;
        }
        if near(PLAY_X, CTRL_Y, 27.0) {
            return Hit::Play;
        }
        if near(NEXT_X, CTRL_Y, 24.0) {
            return Hit::Next;
        }
        if near(LIST_BTN_X, CTRL_Y, 20.0) {
            return Hit::ListBtn;
        }
        if near(INFO_BTN_X, CTRL_Y, 20.0) {
            return Hit::InfoBtn;
        }
        if near(MUTE_X + 1.0, VOL_Y, 13.0) {
            return Hit::Mute;
        }
        if in_rect(VOL_X0 - 4.0, VOL_Y - 9.0, VOL_X1 - VOL_X0 + 8.0, 18.0) {
            return Hit::Volume;
        }
        for i in 0..4 {
            let (sx, sw) = svc_rect(i);
            if in_rect(sx, SVC_Y, sw, SVC_H) {
                return Hit::Service(i);
            }
        }
        Hit::Body
    }

    fn cursor_in_island(&self) -> bool {
        let (cx, cy) = native::cursor_pos();
        let s = self.scale;
        let (lx, ly) = ((cx - self.x.round()) / s, (cy - self.y.round()) / s);
        let (ix, iy, iw, ih) = self.island_rect();
        lx >= ix && lx <= ix + iw && ly >= iy && ly <= iy + ih
    }

    // =====================================================================
    //  Перемещение и примагничивание
    // =====================================================================
    fn end_drag(&mut self) {
        self.dragging = false;
        self.snap_after_drag();
    }

    fn snap_after_drag(&mut self) {
        let s = self.scale;
        let win_w = self.win_w();
        let cx = self.tx_ + win_w / 2.0;
        let top = self.ty_ + TOP * s;
        let mon = native::monitor_at(cx, top + 10.0);
        let mon_cx = (mon.left + mon.right) / 2.0;

        if top - mon.top < 70.0 * s {
            self.ty_ = mon.top; // к верхнему краю
        }
        if (cx - mon_cx).abs() < 90.0 * s {
            self.tx_ = mon_cx - win_w / 2.0; // к центру
        }
        self.clamp_target();
        self.save_position();
    }

    /// Не даём острову (в текущем целевом размере) уйти за край монитора.
    fn clamp_target(&mut self) {
        let s = self.scale;
        let win_w = self.win_w();
        let cx = self.tx_ + win_w / 2.0;
        let mon = native::monitor_at(cx, self.ty_ + TOP * s + 10.0);
        let work = native::work_area_at(cx, self.ty_ + TOP * s + 10.0);
        let half = (EXP.0 / 2.0 + 6.0) * s;
        let cx = cx.clamp(mon.left + half, (mon.right - half).max(mon.left + half));
        self.tx_ = cx - win_w / 2.0;
        let h = self.th.max(EXP.1);
        let max_top = work.bottom - (TOP + h + 8.0) * s;
        self.ty_ = self.ty_.clamp(mon.top, max_top.max(mon.top));
    }

    pub fn snap_to_top_center(&mut self) {
        let win_w = self.win_w();
        let mon = native::monitor_at(self.x + win_w / 2.0, self.y + 20.0);
        self.tx_ = (mon.left + mon.right) / 2.0 - win_w / 2.0;
        self.ty_ = mon.top;
        self.save_position();
    }

    fn save_position(&mut self) {
        self.settings.center_x = Some(self.tx_ + self.win_w() / 2.0);
        self.settings.top = Some(self.ty_ + TOP * self.scale);
        self.settings.save();
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        let center = self.x + self.win_w() / 2.0;
        let tcenter = self.tx_ + self.win_w() / 2.0;
        self.scale = dpi.max(96) as f64 / 96.0;
        let (pw, _) = phys(self.scale);
        let (lw, lh) = list_phys(self.scale);
        self.list_layer = Pixmap::new(lw, lh).unwrap();
        self.x = center - pw as f64 / 2.0;
        self.tx_ = tcenter - pw as f64 / 2.0;
        self.last_x = self.x;
        self.dirty = true;
    }

    // =====================================================================
    //  Мышь
    // =====================================================================
    fn to_dip(&self, lx: i32, ly: i32) -> (f64, f64) {
        ((lx + self.org.0) as f64 / self.scale, (ly + self.org.1) as f64 / self.scale)
    }

    pub fn on_mouse_move(&mut self, lx: i32, ly: i32) {
        let (px, py) = self.to_dip(lx, ly);
        if self.seeking {
            self.seek_frac = frac_at(px, SEEK_X0, SEEK_X1);
            self.dirty = true;
            return;
        }
        if self.vol_drag {
            self.set_volume(frac_at(px, VOL_X0, VOL_X1) as f32);
            return;
        }
        let max_scroll = if self.list_drag.is_some() { self.max_scroll() } else { 0.0 };
        if let Some(d) = self.list_drag.as_mut() {
            let now = Instant::now();
            let dt = (now - d.last_t).as_secs_f64().max(0.001);
            if (py - d.start_y).abs() > 4.0 {
                d.moved = true;
            }
            if d.moved {
                let v = -(py - d.last_y) / dt;
                self.scroll_vel = self.scroll_vel * 0.6 + v * 0.4;
                // за краями — «резинка»
                let raw = d.start_scroll - (py - d.start_y);
                self.scroll = rubber(raw, max_scroll);
                self.scroll_target = self.scroll;
                self.scrolling_until = Some(now + Duration::from_millis(700));
            }
            d.last_y = py;
            d.last_t = now;
            self.dirty = true;
            return;
        }
        let h = self.hit_test(px, py);
        if h != self.hovered {
            self.hovered = h;
            self.dirty = true;
        }
        if self.mouse_down && !self.dragging {
            let (cx, cy) = native::cursor_pos();
            if (cx - self.down_cursor.0).abs() + (cy - self.down_cursor.1).abs() >= 6.0 {
                self.dragging = true;
                self.hover_since = None;
                self.peek_until = None;
                self.grab = (self.down_cursor.0 - self.x, self.down_cursor.1 - self.y);
                if self.expanded {
                    self.set_expanded(false);
                }
            }
        }
    }

    pub fn on_mouse_down(&mut self, lx: i32, ly: i32, double: bool) {
        let (px, py) = self.to_dip(lx, ly);
        let h = self.hit_test(px, py);
        match h {
            Hit::None => return,
            Hit::Body if double => {
                self.snap_to_top_center();
                self.ignore_up = true;
                return;
            }
            Hit::Body => {
                self.mouse_down = true;
                self.down_cursor = native::cursor_pos();
            }
            Hit::Seek => {
                if self.track().map_or(true, |t| t.duration <= 0.0) {
                    return;
                }
                self.seeking = true;
                self.seek_frac = frac_at(px, SEEK_X0, SEEK_X1);
            }
            Hit::Volume => {
                self.vol_drag = true;
                self.set_volume(frac_at(px, VOL_X0, VOL_X1) as f32);
            }
            Hit::List(_) => {
                self.scroll_vel = 0.0;
                self.scroll_target = self.scroll;
                self.list_drag = Some(ListDrag { start_y: py, start_scroll: self.scroll, last_y: py, last_t: Instant::now(), moved: false });
            }
            _ => self.pressed = h,
        }
        unsafe {
            SetCapture(self.hwnd);
        }
        self.dirty = true;
    }

    pub fn on_mouse_up(&mut self, lx: i32, ly: i32) {
        let (px, py) = self.to_dip(lx, ly);
        if std::mem::take(&mut self.ignore_up) {
            return;
        }
        if self.seeking {
            self.seeking = false;
            if let Some(t) = self.snap.current.as_mut() {
                let pos = t.duration * self.seek_frac;
                log_info!("Перемотка на {}", draw::fmt_time(pos));
                t.position = pos;
                t.stamp = Instant::now();
                let _ = self.tx.send(Cmd::Seek(pos));
            }
        } else if self.vol_drag {
            self.vol_drag = false;
            log_info!("Громкость: {:.0}%", self.vol * 100.0);
        } else if let Some(d) = self.list_drag.take() {
            // если только что тянули быстро — пусть едет по инерции
            if !d.moved || d.last_t.elapsed() > Duration::from_millis(80) {
                self.scroll_vel = 0.0;
            }
            let m = self.max_scroll();
            self.scroll_target = self.scroll.clamp(0.0, m);
        } else if self.pressed != Hit::None {
            let p = std::mem::replace(&mut self.pressed, Hit::None);
            if self.hit_test(px, py) == p {
                self.activate(p);
            }
        } else if self.mouse_down {
            self.mouse_down = false;
            if self.dragging {
                self.end_drag();
            } else if self.expanded && self.pinned {
                self.set_expanded(false);
            } else {
                self.set_expanded(true);
                self.pinned = true;
            }
        }
        unsafe {
            let _ = ReleaseCapture();
        }
        self.dirty = true;
    }

    /// Колесо мыши: над списком — прокрутка, над остальным островом — громкость.
    pub fn on_wheel(&mut self, sx: i32, sy: i32, delta: i32) {
        let s = self.scale;
        let (px, py) = ((sx as f64 - self.x.round()) / s, (sy as f64 - self.y.round()) / s);
        let h = self.hit_test(px, py);
        let notches = delta as f64 / 120.0;
        match h {
            Hit::None => {}
            Hit::List(_) => {
                let m = self.max_scroll();
                self.scroll_vel = 0.0;
                self.scroll_target = (self.scroll_target - notches * ROW_H as f64 * 1.3).clamp(0.0, m);
                self.scrolling_until = Some(Instant::now() + Duration::from_millis(700));
            }
            _ => {
                if self.expanded {
                    self.poll_volume();
                }
                let base = if self.muted { 0.0 } else { self.vol };
                self.set_volume(base + notches as f32 * 0.04);
            }
        }
        self.dirty = true;
    }

    pub fn on_capture_lost(&mut self) {
        if self.dragging {
            self.end_drag();
        }
        self.mouse_down = false;
        self.seeking = false;
        self.vol_drag = false;
        if self.list_drag.take().is_some() {
            self.scroll_target = self.scroll.clamp(0.0, self.max_scroll());
        }
        self.pressed = Hit::None;
        self.dirty = true;
    }

    pub fn on_right_click(&mut self) {
        let (x, y) = native::cursor_pos();
        self.menu_request = Some((x as i32, y as i32));
    }

    pub fn cursor(&self) -> windows::core::PCWSTR {
        if self.dragging {
            IDC_SIZEALL
        } else if self.hovered.is_button() {
            IDC_HAND
        } else {
            IDC_ARROW
        }
    }

    fn activate(&mut self, h: Hit) {
        match h {
            Hit::Play => {
                log_info!("Нажато: пауза/воспроизведение ({})", self.track().map(|t| if t.playing { "было: играет" } else { "было: пауза" }).unwrap_or("нет трека"));
                // мгновенный отклик, не дожидаясь плеера
                if let Some(t) = self.snap.current.as_mut() {
                    t.position = t.live_position();
                    t.stamp = Instant::now();
                    t.playing = !t.playing;
                }
                let _ = self.tx.send(Cmd::Toggle);
            }
            Hit::Next => {
                log_info!("Нажато: следующий трек");
                let _ = self.tx.send(Cmd::Next);
            }
            Hit::Prev => {
                log_info!("Нажато: предыдущий трек");
                let _ = self.tx.send(Cmd::Prev);
            }
            Hit::ListBtn => self.toggle_panel(Panel::History),
            Hit::InfoBtn => self.toggle_panel(Panel::Info),
            Hit::Mute => {
                self.toggle_mute();
                log_info!("Нажато: звук {}", if self.muted { "выключен" } else { "включён" });
            }
            Hit::Service(i) => {
                let svc = &services::ALL[i];
                log_info!("Нажата кнопка сервиса {} ({})", svc.name, if self.snap.open[i] { "открыт — переключаемся" } else { "не открыт — запускаем" });
                if self.snap.open[i] {
                    let _ = self.tx.send(Cmd::Prefer(svc.kind));
                } else {
                    services::launch(svc);
                }
            }
            Hit::Art => {
                if let Some(t) = self.track() {
                    log_info!("Нажата обложка: открыть {:?}", t.kind);
                    if t.kind != Kind::Other {
                        services::launch(services::get(t.kind));
                    }
                }
            }
            _ => {}
        }
    }

    pub fn menu_command(&mut self, cmd: u32) -> bool {
        match cmd {
            x if x == MenuCmd::Center as u32 => {
                log_info!("Меню: вернуть наверх по центру");
                self.snap_to_top_center();
            }
            x if x == MenuCmd::Hover as u32 => {
                self.settings.expand_on_hover = !self.settings.expand_on_hover;
                log_info!("Меню: раскрывать при наведении = {}", self.settings.expand_on_hover);
                self.settings.save();
            }
            x if x == MenuCmd::Peek as u32 => {
                self.settings.peek_on_track_change = !self.settings.peek_on_track_change;
                log_info!("Меню: показывать новый трек = {}", self.settings.peek_on_track_change);
                self.settings.save();
            }
            x if x == MenuCmd::Autostart as u32 => {
                let on = !native::autostart_enabled();
                native::set_autostart(on);
                log_info!("Меню: автозапуск = {on} (сейчас в реестре: {})", native::autostart_enabled());
            }
            x if x == MenuCmd::Diagnose as u32 => {
                log_info!("Меню: диагностика");
                let _ = self.tx.send(Cmd::Diagnose);
            }
            x if x == MenuCmd::Logs as u32 => crate::logger::open_folder(),
            x if x == MenuCmd::Exit as u32 => {
                log_info!("Меню: выход");
                return false;
            }
            _ => {}
        }
        true
    }

    // =====================================================================
    //  Кадр
    // =====================================================================
    pub fn tick(&mut self) -> Pace {
        let now = Instant::now();
        let mut dt = (now - self.last_tick).as_secs_f64().clamp(0.0005, 1.0 / 30.0);
        if !self.was_animating {
            // после простоя не «перепрыгиваем» несколько кадров разом
            dt = 1.0 / 60.0;
        }
        self.last_tick = now;

        // --- наведение (опрос курсора: окно «прозрачно» для кликов вне острова) ---
        let busy = self.dragging || self.seeking || self.mouse_down || self.vol_drag || self.list_drag.is_some() || self.menu_open;
        let inside = self.cursor_in_island() || busy;
        if inside != self.inside {
            self.inside = inside;
            if inside {
                self.leave_since = None;
                if self.settings.expand_on_hover && !self.expanded {
                    self.hover_since = Some(now);
                }
            } else {
                self.hover_since = None;
                self.leave_since = Some(now);
                if self.hovered != Hit::None {
                    self.hovered = Hit::None;
                    self.dirty = true;
                }
            }
        }
        self.set_click_through(!inside);

        if self.hover_since.map_or(false, |t| now - t > Duration::from_millis(110)) {
            self.hover_since = None;
            if self.inside && !self.dragging {
                self.set_expanded(true);
            }
        }
        if self.leave_since.map_or(false, |t| now - t > Duration::from_millis(420)) {
            self.leave_since = None;
            self.try_collapse();
        }
        if self.peek_until.map_or(false, |t| now > t) {
            self.peek_until = None;
            self.try_collapse();
        }

        // открыта панель «Система» — раз в секунду берём свежие цифры
        if self.list_open && self.panel == Panel::Info && self.info_polled.elapsed() > Duration::from_millis(1000) {
            self.pull_info();
        }

        // громкость могли поменять кнопками клавиатуры — подхватываем
        if self.expanded && !self.vol_drag && self.vol_polled.elapsed() > Duration::from_millis(400) {
            self.poll_volume();
        }

        // --- пружина размера (лёгкий «перелёт», как на iPhone) ---
        let (k, damp) = (340.0, 27.0);
        let steps = 4;
        let h = dt / steps as f64;
        for _ in 0..steps {
            self.vw += ((self.tw - self.w) * k - self.vw * damp) * h;
            self.w += self.vw * h;
            self.vh += ((self.th - self.h) * k - self.vh * damp) * h;
            self.h += self.vh * h;
        }
        let mut size_anim = true;
        if (self.tw - self.w).abs() < 0.05 && self.vw.abs() < 0.05 && (self.th - self.h).abs() < 0.05 && self.vh.abs() < 0.05 {
            self.w = self.tw;
            self.h = self.th;
            self.vw = 0.0;
            self.vh = 0.0;
            size_anim = false;
        }

        // --- прокрутка списка: инерция + плавное доведение ---
        let mut scroll_anim = false;
        if self.list_drag.is_none() {
            let m = self.max_scroll();
            if self.scroll_vel.abs() > 5.0 {
                self.scroll_target = (self.scroll + self.scroll_vel * dt).clamp(0.0, m);
                self.scroll = self.scroll_target;
                self.scroll_vel *= (-dt * 4.5).exp();
                if self.scroll <= 0.0 || self.scroll >= m {
                    self.scroll_vel = 0.0;
                }
                scroll_anim = true;
            } else {
                self.scroll_vel = 0.0;
                let f = 1.0 - (-dt * 16.0).exp();
                self.scroll += (self.scroll_target - self.scroll) * f;
                if (self.scroll_target - self.scroll).abs() < 0.2 {
                    self.scroll = self.scroll_target;
                } else {
                    scroll_anim = true;
                }
            }
        }
        if self.scrolling_until.map_or(false, |t| now > t) {
            self.scrolling_until = None;
            self.dirty = true;
        }

        // --- плавное движение окна за курсором ---
        if self.dragging {
            let (cx, cy) = native::cursor_pos();
            self.tx_ = cx - self.grab.0;
            self.ty_ = cy - self.grab.1;
        }
        let follow = 1.0 - (-dt * if self.dragging { 24.0 } else { 11.0 }).exp();
        let (ox, oy) = (self.x, self.y);
        self.x += (self.tx_ - self.x) * follow;
        self.y += (self.ty_ - self.y) * follow;
        if (self.tx_ - self.x).abs() < 0.3 {
            self.x = self.tx_;
        }
        if (self.ty_ - self.y).abs() < 0.3 {
            self.y = self.ty_;
        }
        let moved = (self.x - ox).abs() > 0.01 || (self.y - oy).abs() > 0.01;

        // «желе»: лёгкая деформация от скорости
        let vx = (self.x - self.last_x) / dt;
        self.last_x = self.x;
        self.vel_x += (vx - self.vel_x) * (dt * 14.0).min(1.0);
        let stretch = (self.vel_x.abs() / 9000.0 * self.scale.recip()).clamp(0.0, 0.07);
        let stretch_anim = (stretch - self.stretch).abs() > 0.0005 || stretch > 0.0005;
        self.stretch = if stretch < 0.0005 { 0.0 } else { stretch };

        // --- эквалайзер ---
        let playing = self.track().map_or(false, |t| t.playing);
        let eq_anim = playing || self.bars.iter().any(|b| *b > 0.001);
        if eq_anim {
            self.eq_phase += dt;
            for i in 0..4 {
                let target = if playing {
                    let f = i as f64;
                    0.35 + 0.65 * (self.eq_phase * (5.1 + f * 1.7) + f * 1.3).sin().abs() * (0.75 + 0.25 * self.rand())
                } else {
                    0.0
                };
                self.bars[i] += (target - self.bars[i]) * (dt * 16.0).min(1.0);
                if !playing && self.bars[i] < 0.001 {
                    self.bars[i] = 0.0;
                }
            }
        }

        let animating = size_anim || moved || stretch_anim || scroll_anim || self.x != self.tx_ || self.y != self.ty_;
        let redraw = self.dirty || animating || eq_anim || (self.expanded && playing);
        if redraw {
            self.render();
            self.present();
            self.dirty = false;
        }

        // эквалайзер тоже рисуем каждый кадр монитора — 30 к/с заметно дёргаются
        let vsync = animating || self.dragging || self.list_drag.is_some() || eq_anim;
        self.was_animating = vsync;
        if vsync {
            Pace::Vsync
        } else if self.hover_since.is_some() || self.leave_since.is_some() {
            Pace::Wait(20)
        } else {
            Pace::Wait(60)
        }
    }

    fn rand(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    fn set_click_through(&mut self, on: bool) {
        if on == self.click_through {
            return;
        }
        self.click_through = on;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let t = WS_EX_TRANSPARENT.0 as isize;
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, if on { ex | t } else { ex & !t });
        }
    }

    fn present(&mut self) {
        let src = self.pm.data();
        let n = (self.dib.w * self.dib.h) as usize;
        let dst = unsafe { std::slice::from_raw_parts_mut(self.dib.bits as *mut u32, n) };
        // RGBA → BGRA (оба с предумноженной альфой); по 4 байта за раз — компилятор векторизует
        for (d, s) in dst.iter_mut().zip(src.chunks_exact(4)) {
            let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            *d = (v & 0xFF00_FF00) | ((v & 0xFF) << 16) | ((v >> 16) & 0xFF);
        }
        unsafe {
            let pos = POINT { x: self.x.round() as i32 + self.org.0, y: self.y.round() as i32 + self.org.1 };
            let size = SIZE { cx: self.dib.w, cy: self.dib.h };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let screen = GetDC(None);
            let _ = UpdateLayeredWindow(self.hwnd, screen, Some(&pos), Some(&size), self.dib.hdc, Some(&src_pt), COLORREF(0), Some(&blend), ULW_ALPHA);
            ReleaseDC(None, screen);
            if !self.shown {
                self.shown = true;
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    // =====================================================================
    //  Отрисовка
    // =====================================================================
    fn render(&mut self) {
        let (ix, iy, iw, ih) = self.island_rect();
        let s = self.scale;
        let m = SHADOW_MARGIN as f64;
        let x0 = (((ix - m) * s).floor() as i32).max(0);
        let y0 = (((iy - m) * s).floor() as i32).max(0);
        let x1 = ((ix + iw + m) * s).ceil() as i32;
        let y1 = ((iy + ih + m) * s).ceil() as i32;
        let bucket = |v: i32| ((v.max(1) + 63) / 64 * 64) as u32;
        let (bw, bh) = (bucket(x1 - x0), bucket(y1 - y0));
        // буфер чуть больше острова; остров в нём по центру по горизонтали
        let x0 = (x0 - (bw as i32 - (x1 - x0)) / 2).max(0);
        if self.pm.width() != bw || self.pm.height() != bh {
            self.pm = Pixmap::new(bw, bh).unwrap();
            self.layer = Pixmap::new(bw, bh).unwrap();
            self.dib = Dib::new(bw as i32, bh as i32);
        }
        self.org = (x0, y0);
        let origin = (x0 as f32 / s as f32, y0 as f32 / s as f32);
        let view = View {
            scale: self.scale as f32,
            island: (ix as f32, iy as f32, iw as f32, ih as f32),
            t: self.expanded_t() as f32,
            list_t: self.list_t() as f32,
            track: self.snap.current.as_ref(),
            open: self.snap.open,
            bars: self.bars,
            hovered: self.hovered,
            pressed: self.pressed,
            seeking: self.seeking,
            seek_frac: self.seek_frac as f32,
            volume: self.vol,
            muted: self.muted,
            vol_drag: self.vol_drag,
            scroll: self.scroll as f32,
            scrolling: self.scrolling_until.is_some() || self.list_drag.is_some(),
            history: &self.snap.history,
            panel: self.panel,
            info: &self.info,
            settled: self.w == self.tw && self.h == self.th && self.stretch == 0.0,
        };
        draw::render(&mut self.pm, &mut self.layer, &mut self.list_layer, &mut self.cache, &mut self.fonts, &view, origin);
    }
}

// ---------------------------------------------------------------------------
//  Вспомогательное
// ---------------------------------------------------------------------------

fn phys(scale: f64) -> (u32, u32) {
    ((WIN_W as f64 * scale).round() as u32, (WIN_H as f64 * scale).round() as u32)
}

fn list_phys(scale: f64) -> (u32, u32) {
    ((VP_W as f64 * scale).round() as u32, (VP_H as f64 * scale).round() as u32)
}

fn on_screen(x: f64, y: f64) -> bool {
    let m = native::monitor_at(x, y);
    x >= m.left && x <= m.right && y >= m.top && y <= m.bottom
}

fn frac_at(px: f64, x0: f32, x1: f32) -> f64 {
    ((px as f32 - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64
}

/// Прокрутка за край списка с сопротивлением.
fn rubber(raw: f64, max: f64) -> f64 {
    if raw < 0.0 {
        -(-raw).sqrt() * 4.0
    } else if raw > max {
        max + (raw - max).sqrt() * 4.0
    } else {
        raw
    }
}
