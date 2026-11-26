//! Программная отрисовка: tiny-skia для фигур и картинок, fontdue для текста.
//! Все координаты — в DIP, перевод в физические пиксели через `scale`.

use std::collections::HashMap;
use tiny_skia::*;

// ---------------------------------------------------------------------------
//  Шрифты
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Semibold,
}

pub struct Fonts {
    regular: fontdue::Font,
    semibold: fontdue::Font,
    /// запасные шрифты для иероглифов и т.п. — грузятся лениво
    fallback: Vec<fontdue::Font>,
    fallback_loaded: bool,
    cache: HashMap<(u8, char, u32), (fontdue::Metrics, Vec<u8>)>,
}

fn load_font(names: &[&str], index: u32) -> Option<fontdue::Font> {
    let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    for n in names {
        if let Ok(bytes) = std::fs::read(dir.join(n)) {
            let settings = fontdue::FontSettings { collection_index: index, ..Default::default() };
            if let Ok(f) = fontdue::Font::from_bytes(bytes, settings) {
                return Some(f);
            }
        }
    }
    None
}

impl Fonts {
    pub fn load() -> Self {
        let regular = load_font(&["segoeui.ttf", "arial.ttf", "tahoma.ttf"], 0).expect("Не найден системный шрифт Segoe UI");
        let semibold = load_font(&["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"], 0).unwrap_or_else(|| regular.clone());
        Fonts { regular, semibold, fallback: Vec::new(), fallback_loaded: false, cache: HashMap::new() }
    }

    /// Шрифт, в котором есть символ (0 — regular, 1 — semibold, 2.. — fallback).
    fn font_for(&mut self, w: Weight, c: char) -> u8 {
        let main = if w == Weight::Semibold { 1 } else { 0 };
        let f = if main == 1 { &self.semibold } else { &self.regular };
        if c.is_whitespace() || f.lookup_glyph_index(c) != 0 {
            return main;
        }
        if !self.fallback_loaded {
            self.fallback_loaded = true;
            for (names, idx) in [
                (&["seguisym.ttf"][..], 0),
                (&["msyh.ttc"][..], 0),
                (&["YuGothM.ttc", "meiryo.ttc"][..], 0),
                (&["malgun.ttf"][..], 0),
                (&["seguiemj.ttf"][..], 0),
            ] {
                if let Some(f) = load_font(names, idx) {
                    self.fallback.push(f);
                }
            }
        }
        for (i, f) in self.fallback.iter().enumerate() {
            if f.lookup_glyph_index(c) != 0 {
                return 2 + i as u8;
            }
        }
        main
    }

    fn font(&self, id: u8) -> &fontdue::Font {
        match id {
            0 => &self.regular,
            1 => &self.semibold,
            n => &self.fallback[(n - 2) as usize],
        }
    }

    fn glyph(&mut self, id: u8, c: char, px: f32) -> &(fontdue::Metrics, Vec<u8>) {
        let key = (id, c, (px * 4.0) as u32);
        if !self.cache.contains_key(&key) {
            if self.cache.len() > 4000 {
                self.cache.clear();
            }
            let g = self.font(id).rasterize(c, px);
            self.cache.insert(key, g);
        }
        &self.cache[&key]
    }

    fn advance(&mut self, w: Weight, c: char, px: f32) -> f32 {
        let id = self.font_for(w, c);
        self.font(id).metrics(c, px).advance_width
    }

    /// Ширина строки в DIP.
    pub fn measure(&mut self, text: &str, size: f32, w: Weight, scale: f32) -> f32 {
        let px = size * scale;
        text.chars().map(|c| self.advance(w, c, px)).sum::<f32>() / scale
    }

    /// Обрезает строку с «…», чтобы она влезла в max_w.
    pub fn ellipsize(&mut self, text: &str, size: f32, w: Weight, scale: f32, max_w: f32) -> String {
        if self.measure(text, size, w, scale) <= max_w {
            return text.to_string();
        }
        let ell = self.measure("…", size, w, scale);
        let mut out = String::new();
        let mut acc = 0.0;
        let px = size * scale;
        for c in text.chars() {
            let a = self.advance(w, c, px) / scale;
            if acc + a + ell > max_w {
                break;
            }
            acc += a;
            out.push(c);
        }
        out.trim_end().to_string() + "…"
    }
}

// ---------------------------------------------------------------------------
//  Рисовалка
// ---------------------------------------------------------------------------

pub struct Painter<'a> {
    pub pm: &'a mut Pixmap,
    pub s: f32,
    /// смещение начала координат (DIP) — для отрисовки в отдельный слой
    pub ox: f32,
    pub oy: f32,
}

pub fn rgba(c: [u8; 3], a: f32) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], (a.clamp(0.0, 1.0) * 255.0) as u8)
}

pub fn rrect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

impl<'a> Painter<'a> {
    pub fn with_offset(pm: &'a mut Pixmap, s: f32, ox: f32, oy: f32) -> Self {
        Painter { pm, s, ox, oy }
    }

    fn ts(&self) -> Transform {
        Transform::from_row(self.s, 0.0, 0.0, self.s, -self.ox * self.s, -self.oy * self.s)
    }

    /// Ломаная со скруглёнными концами (иконки-стрелки, волны динамика).
    pub fn polyline(&mut self, pts: &[(f32, f32)], width: f32, color: Color) {
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 { pb.move_to(*x, *y) } else { pb.line_to(*x, *y) }
        }
        let Some(p) = pb.finish() else { return };
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
        let ts = self.ts();
        self.pm.stroke_path(&p, &paint, &stroke, ts, None);
    }

    /// Дуга окружности (углы в радианах, 0 — вправо, по часовой).
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, width: f32, color: Color) {
        let n = 16;
        let pts: Vec<(f32, f32)> = (0..=n)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / n as f32;
                (cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        self.polyline(&pts, width, color);
    }

    pub fn fill_path(&mut self, path: &Path, color: Color) {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let ts = self.ts();
        self.pm.fill_path(path, &paint, FillRule::Winding, ts, None);
    }

    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
        if let Some(p) = rrect_path(x, y, w, h, r) {
            self.fill_path(&p, color);
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: Color) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
            self.fill_path(&p, color);
        }
    }

    pub fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, color: Color) {
        if let Some(p) = rrect_path(x, y, w, h, r) {
            let mut paint = Paint::default();
            paint.set_color(color);
            paint.anti_alias = true;
            let stroke = Stroke { width, ..Default::default() };
            let ts = self.ts();
            self.pm.stroke_path(&p, &paint, &stroke, ts, None);
        }
    }

    /// Многоугольник со скруглёнными углами (для иконок).
    pub fn polygon(&mut self, pts: &[(f32, f32)], round: f32, color: Color) {
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 { pb.move_to(*x, *y) } else { pb.line_to(*x, *y) }
        }
        pb.close();
        let Some(p) = pb.finish() else { return };
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let ts = self.ts();
        self.pm.fill_path(&p, &paint, FillRule::Winding, ts, None);
        if round > 0.0 {
            let stroke = Stroke { width: round, line_join: LineJoin::Round, ..Default::default() };
            self.pm.stroke_path(&p, &paint, &stroke, ts, None);
        }
    }

    pub fn image_rrect(&mut self, img: &Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, opacity: f32) {
        let Some(path) = rrect_path(x, y, w, h, r) else { return };
        let sx = w / img.width() as f32;
        let sy = h / img.height() as f32;
        // маленьким картинкам бикубика не нужна, а она в разы дороже
        let quality = if w * self.s < 100.0 { FilterQuality::Bilinear } else { FilterQuality::Bicubic };
        let shader = Pattern::new(
            img.as_ref(),
            SpreadMode::Pad,
            quality,
            opacity,
            Transform::from_row(sx, 0.0, 0.0, sy, x, y),
        );
        let paint = Paint { shader, anti_alias: true, ..Default::default() };
        let ts = self.ts();
        self.pm.fill_path(&path, &paint, FillRule::Winding, ts, None);
    }

    pub fn gradient_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, from: Color, to: Color) {
        let Some(path) = rrect_path(x, y, w, h, r) else { return };
        let Some(shader) = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x + w, y + h),
            vec![GradientStop::new(0.0, from), GradientStop::new(1.0, to)],
            SpreadMode::Pad,
            Transform::identity(),
        ) else { return };
        let paint = Paint { shader, anti_alias: true, ..Default::default() };
        let ts = self.ts();
        self.pm.fill_path(&path, &paint, FillRule::Winding, ts, None);
    }

    /// Текст: (x, y) — левый верхний угол строки. Возвращает ширину.
    pub fn text(&mut self, fonts: &mut Fonts, text: &str, size: f32, w: Weight, x: f32, y: f32, color: [u8; 3], alpha: f32) -> f32 {
        let s = self.s;
        let px = size * s;
        let ascent = fonts.regular.horizontal_line_metrics(px).map(|m| m.ascent).unwrap_or(px * 0.9);
        let baseline = ((y - self.oy) * s + ascent).round();
        let mut pen = (x - self.ox) * s;
        let (pw, ph) = (self.pm.width() as i32, self.pm.height() as i32);
        let data = self.pm.data_mut();
        for c in text.chars() {
            let id = fonts.font_for(w, c);
            let (m, bmp) = fonts.glyph(id, c, px);
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = baseline as i32 - m.height as i32 - m.ymin;
            for row in 0..m.height as i32 {
                let yy = gy + row;
                if yy < 0 || yy >= ph {
                    continue;
                }
                for col in 0..m.width as i32 {
                    let xx = gx + col;
                    if xx < 0 || xx >= pw {
                        continue;
                    }
                    let cov = bmp[(row * m.width as i32 + col) as usize] as f32 / 255.0 * alpha;
                    if cov <= 0.0 {
                        continue;
                    }
                    let i = ((yy * pw + xx) * 4) as usize;
                    let inv = 1.0 - cov;
                    for k in 0..3 {
                        data[i + k] = (color[k] as f32 * cov + data[i + k] as f32 * inv).min(255.0) as u8;
                    }
                    data[i + 3] = (255.0 * cov + data[i + 3] as f32 * inv).min(255.0) as u8;
                }
            }
            pen += m.advance_width;
        }
        pen / s - (x - self.ox)
    }

    pub fn text_right(&mut self, fonts: &mut Fonts, text: &str, size: f32, w: Weight, right: f32, y: f32, color: [u8; 3], alpha: f32) {
        let width = fonts.measure(text, size, w, self.s);
        self.text(fonts, text, size, w, right - width, y, color, alpha);
    }
}
