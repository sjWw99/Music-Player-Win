//! Превью отрисовки без Windows: `cargo run --example preview -- out_dir`
#![allow(dead_code)]
#[path = "../src/model.rs"]
mod model;
#[path = "../src/render.rs"]
mod render;
#[path = "../src/draw.rs"]
mod draw;

use draw::{Hit, Panel, View};
use model::{InfoSnap, Kind, ListItem, Track};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tiny_skia::*;

fn art(c1: [u8; 3], c2: [u8; 3]) -> Arc<Pixmap> {
    let mut pm = Pixmap::new(96, 96).unwrap();
    let g = LinearGradient::new(
        Point::from_xy(0.0, 0.0), Point::from_xy(96.0, 96.0),
        vec![GradientStop::new(0.0, Color::from_rgba8(c1[0], c1[1], c1[2], 255)), GradientStop::new(1.0, Color::from_rgba8(c2[0], c2[1], c2[2], 255))],
        SpreadMode::Pad, Transform::identity()).unwrap();
    pm.fill_rect(Rect::from_xywh(0.0, 0.0, 96.0, 96.0).unwrap(), &Paint { shader: g, ..Default::default() }, Transform::identity(), None);
    Arc::new(pm)
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let mut fonts = render::Fonts::load();
    let s = 2.0f32;
    let (w, h) = ((draw::WIN_W * s) as u32, (draw::WIN_H * s) as u32);

    let track = Track {
        kind: Kind::Spotify,
        title: "Blinding Lights".into(),
        artist: "The Weeknd".into(),
        art: Some(art([255, 40, 80], [40, 0, 90])),
        accent: if std::env::var("WHITE").is_ok() { [242, 242, 242] } else { [255, 70, 110] },
        playing: true,
        can_prev: true, can_next: true, can_toggle: true, can_seek: true,
        position: 72.0, duration: 200.0, rate: 1.0, stamp: Instant::now(),
    };
    let ago = |m: u64| Some(Instant::now() - Duration::from_secs(m * 60));
    let item = |t: &str, a: &str, k: Kind, c: Option<Arc<Pixmap>>, m: u64| ListItem { title: t.into(), artist: a.into(), kind: k, art: c, duration: 0.0, at: ago(m) };
    let history = vec![
        item("Blinding Lights", "The Weeknd", Kind::Spotify, track.art.clone(), 0),
        item("Кукушка", "Полина Гагарина", Kind::Vk, None, 4),
        item("Movement", "Hozier", Kind::Yandex, Some(art([255, 200, 0], [120, 60, 0])), 8),
        item("Midnight City", "M83", Kind::SoundCloud, Some(art([255, 90, 0], [60, 0, 40])), 12),
        item("Group B", "Слава Марлоу", Kind::Yandex, None, 19),
        item("Нервы", "Самолёт", Kind::Vk, Some(art([45, 129, 255], [10, 20, 80])), 30),
        item("Starboy", "The Weeknd, Daft Punk", Kind::Spotify, Some(art([200, 0, 0], [20, 20, 20])), 75),
    ];
    let full = (400.0, draw::EXP_H + draw::LIST_H);
    let cases: Vec<(&str, f32, (f32, f32), Hit, f32, &[ListItem])> = vec![
        ("compact", 0.0, (214.0, 36.0), Hit::None, 0.0, &history),
        ("expanded", 0.0, (400.0, draw::EXP_H), Hit::ListBtn, 0.0, &history),
        ("list_history", 1.0, full, Hit::List(Some(2)), 0.0, &history),
        ("list_history_scrolled", 1.0, full, Hit::None, 80.0, &history),
        ("info", 1.0, full, Hit::InfoBtn, 0.0, &history),
        ("list_empty", 1.0, full, Hit::None, 0.0, &[]),
    ];
    let info = InfoSnap {
        cpu: Some(0.23),
        ram: Some(0.51),
        ram_used_gb: 8.1,
        ram_total_gb: 16.0,
        gpu: Some(0.88),
        cpu_name: "AMD Ryzen 7 5800H with Radeon Graphics".into(),
        cpu_cores: 8,
        cpu_threads: 16,
        cpu_mhz: 3200,
        gpu_name: "NVIDIA GeForce RTX 3060 Laptop GPU".into(),
        gpu_vram_mb: 6144,
    };
    for (name, list_t, (iw, ih), hov, scroll, hist) in cases {
        // как в программе: буфер только под остров + тень, со смещением
        let (ix, iy) = ((draw::WIN_W - iw) / 2.0, draw::TOP_GAP);
        let m = draw::SHADOW_MARGIN;
        let x0 = (((ix - m) * s).floor() as i32).max(0);
        let y0 = (((iy - m) * s).floor() as i32).max(0);
        let bw = ((ix + iw + m) * s).ceil() as i32 - x0;
        let bh = ((iy + ih + m) * s).ceil() as i32 - y0;
        let mut pm = Pixmap::new(bw as u32, bh as u32).unwrap();
        let mut layer = Pixmap::new(bw as u32, bh as u32).unwrap();
        let mut mask = draw::Cache::default();
        let mut ll = Pixmap::new((draw::VP_W * s) as u32, (draw::VP_H * s) as u32).unwrap();
        let v = View {
            scale: s,
            island: ((draw::WIN_W - iw) / 2.0, draw::TOP_GAP, iw, ih),
            t: if name == "compact" { 0.0 } else { 1.0 },
            list_t,
            track: Some(&track),
            open: [true, false, false, false],
            bars: [0.4, 0.9, 0.6, 0.75],
            hovered: hov,
            pressed: Hit::None,
            seeking: false,
            seek_frac: 0.0,
            volume: 0.62,
            muted: false,
            vol_drag: false,
            scroll,
            scrolling: scroll > 0.0,
            history: hist,
            panel: if name.starts_with("info") { Panel::Info } else { Panel::History },
            info: &info,
            settled: true,
        };
        draw::render(&mut pm, &mut layer, &mut ll, &mut mask, &mut fonts, &v, (x0 as f32 / s, y0 as f32 / s));
        let mut bg = Pixmap::new(w, h).unwrap();
        if name == "compact" { bg.fill(Color::from_rgba8(12, 12, 14, 255)); } else { bg.fill(Color::from_rgba8(120, 150, 190, 255)); }
        bg.draw_pixmap(x0, y0, pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        bg.save_png(format!("{out}/{name}.png")).unwrap();
    }
}
