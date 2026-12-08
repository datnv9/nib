//! Image viewer tab: fit / zoom / pan, checkerboard behind transparency, header-only metadata.
use super::*;
use std::path::Path;

/// Files larger than this are refused (decoding happens inside gpui).
pub const MAX_IMG_BYTES: u64 = 64 * 1024 * 1024;
/// Refuse decoding images with more pixels than this (memory bomb guard).
pub const MAX_PIXELS: u64 = 150_000_000;
const HEAD_READ: usize = 512 * 1024;
const MIN_SCALE: f32 = 0.02;
const MAX_SCALE: f32 = 32.0;

fn be16(b: &[u8], i: usize) -> Option<u32> { Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as u32) }
fn le16(b: &[u8], i: usize) -> Option<u32> { Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]) as u32) }
fn be32(b: &[u8], i: usize) -> Option<u32> { Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?)) }
fn le32(b: &[u8], i: usize) -> Option<u32> { Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?)) }

/// (format, width, height) from the first bytes of PNG / JPEG / GIF / WebP / BMP / ICO. None when unknown or truncated.
pub fn header_dims(b: &[u8]) -> Option<(&'static str, u32, u32)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") { return Some(("PNG", be32(b, 16)?, be32(b, 20)?)); }
    if b.starts_with(b"GIF8") { return Some(("GIF", le16(b, 6)?, le16(b, 8)?)); }
    if b.starts_with(b"BM") {
        let (w, h) = (le32(b, 18)? as i32, le32(b, 22)? as i32);
        return Some(("BMP", w.unsigned_abs(), h.unsigned_abs()));
    }
    if b.starts_with(&[0, 0, 1, 0]) {
        let n = le16(b, 4)? as usize;
        let (mut bw, mut bh) = (0u32, 0u32);
        for k in 0..n.min(64) {
            let o = 6 + k * 16;
            let (w, h) = (*b.get(o)? as u32, *b.get(o + 1)? as u32);
            let (w, h) = (if w == 0 { 256 } else { w }, if h == 0 { 256 } else { h });
            if w * h >= bw * bh { bw = w; bh = h; }
        }
        return (n > 0).then_some(("ICO", bw, bh));
    }
    if b.len() >= 16 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return match b.get(12..16)? {
            b"VP8 " => Some(("WebP", le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff)),
            b"VP8L" => { let v = le32(b, 21)?; Some(("WebP", (v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1)) }
            b"VP8X" => {
                let w = (*b.get(24)? as u32 | (*b.get(25)? as u32) << 8 | (*b.get(26)? as u32) << 16) + 1;
                let h = (*b.get(27)? as u32 | (*b.get(28)? as u32) << 8 | (*b.get(29)? as u32) << 16) + 1;
                Some(("WebP", w, h))
            }
            _ => None,
        };
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 4 <= b.len() {
            if b[i] != 0xFF { i += 1; continue; }
            let m = b[i + 1];
            if m == 0xFF { i += 1; continue; }
            if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) { return Some(("JPEG", be16(b, i + 7)?, be16(b, i + 5)?)); }
            if m == 0x01 || (0xD0..=0xD9).contains(&m) { i += 2; continue; }
            i += 2 + be16(b, i + 2)? as usize;
        }
        return None;
    }
    None
}

/// Size of an SVG from its root `width` / `height` (px, no %), else from `viewBox`.
pub fn svg_dims(text: &str) -> Option<(u32, u32)> {
    let start = text.find("<svg")?;
    let end = text[start..].find('>').map(|e| start + e)?;
    let tag = &text[start..end];
    let attr = |name: &str| -> Option<String> {
        let mut from = 0;
        while let Some(k) = tag[from..].find(name) {
            let at = from + k;
            from = at + name.len();
            let before_ok = at == 0 || tag.as_bytes()[at - 1].is_ascii_whitespace();
            let rest = tag[at + name.len()..].trim_start();
            if !before_ok || !rest.starts_with('=') { continue; }
            let rest = rest[1..].trim_start();
            let q = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let body = &rest[1..];
            return body.find(q).map(|e| body[..e].to_string());
        }
        None
    };
    let num = |s: &str| -> Option<f32> {
        let s = s.trim();
        if s.ends_with('%') { return None; }
        s.trim_end_matches("px").trim().parse::<f32>().ok().filter(|v| *v > 0.0 && v.is_finite())
    };
    if let (Some(w), Some(h)) = (attr("width").and_then(|s| num(&s)), attr("height").and_then(|s| num(&s))) { return Some((w.round() as u32, h.round() as u32)); }
    let vb = attr("viewBox")?;
    let v: Vec<f32> = vb.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    (v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).then(|| (v[2].round() as u32, v[3].round() as u32))
}

/// Header metadata of an image file: (format, w, h). Reads at most 512 KB.
pub fn probe(path: &Path) -> Option<(&'static str, u32, u32)> {
    use std::io::Read;
    let mut buf = vec![];
    std::fs::File::open(path).ok()?.take(HEAD_READ as u64).read_to_end(&mut buf).ok()?;
    if let Some(r) = header_dims(&buf) { return Some(r); }
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext == "svg" || buf.windows(4).take(2048).any(|w| w == b"<svg") {
        let t = String::from_utf8_lossy(&buf);
        return svg_dims(&t).map(|(w, h)| ("SVG", w, h)).or(Some(("SVG", 0, 0)));
    }
    None
}

thread_local! { static DIMS: std::cell::RefCell<std::collections::HashMap<PathBuf, Option<(u32, u32)>>> = Default::default(); }

/// Cached pixel size for inline images in the Markdown preview (reads the header once per path).
pub fn cached_dims(path: &Path) -> Option<(u32, u32)> {
    DIMS.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 512 { c.clear(); }
        *c.entry(path.to_path_buf()).or_insert_with(|| probe(path).map(|(_, w, h)| (w, h)).filter(|d| d.0 > 0 && d.1 > 0))
    })
}

/// Scale that fits (w, h) in the viewport; never enlarges above 100%.
pub fn fit_scale(w: f32, h: f32, vw: f32, vh: f32) -> f32 {
    if w <= 0.0 || h <= 0.0 || vw <= 0.0 || vh <= 0.0 { return 1.0; }
    (vw / w).min(vh / h).min(1.0)
}

pub fn clamp_scale(s: f32) -> f32 { s.clamp(MIN_SCALE, MAX_SCALE) }

pub struct ImgState {
    pub fmt: &'static str,
    pub dims: Option<(u32, u32)>,
    pub size: u64,
    pub err: Option<String>,
    /// None = fit to window.
    pub scale: Option<f32>,
    pub pan: (f32, f32),
    pub drag: Option<((f32, f32), (f32, f32))>,
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl ImgState {
    pub fn load(path: &Path) -> Self {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let mut s = ImgState { fmt: "", dims: None, size, err: None, scale: None, pan: (0.0, 0.0), drag: None, bounds: Rc::new(Cell::new(Bounds::default())) };
        if size > MAX_IMG_BYTES { s.err = Some(format!("Image is too large to open ({} MB, limit {} MB)", size / 1_048_576, MAX_IMG_BYTES / 1_048_576)); return s; }
        match probe(path) {
            Some((f, w, h)) => {
                s.fmt = f;
                if w > 0 && h > 0 { s.dims = Some((w, h)); }
                if (w as u64) * (h as u64) > MAX_PIXELS { s.err = Some(format!("Image dimensions are too large to open ({w} x {h})")); }
            }
            None => s.err = Some(if std::fs::metadata(path).is_err() { "Cannot read the file".into() } else { "Unknown or damaged image format".into() }),
        }
        s
    }

    fn view_size(&self) -> (f32, f32) { let b = self.bounds.get(); (f32::from(b.size.width), f32::from(b.size.height)) }

    /// Effective scale for the current viewport.
    pub fn eff_scale(&self) -> f32 {
        match (self.scale, self.dims) {
            (Some(s), _) => s,
            (None, Some((w, h))) => { let (vw, vh) = self.view_size(); fit_scale(w as f32, h as f32, vw - 24.0, vh - 24.0) }
            _ => 1.0,
        }
    }

    pub fn zoom_to(&mut self, new: f32) {
        let old = self.eff_scale().max(0.0001);
        let new = clamp_scale(new);
        self.pan = (self.pan.0 * new / old, self.pan.1 * new / old);
        self.scale = Some(new);
    }

    pub fn status(&self) -> Vec<String> {
        let mut v = vec![];
        if let Some((w, h)) = self.dims { v.push(format!("{w} x {h}")); }
        if !self.fmt.is_empty() { v.push(self.fmt.to_string()); }
        v.push(fsys::fmt_size(self.size));
        if self.err.is_none() { v.push(format!("{:.0}%", self.eff_scale() * 100.0)); }
        v
    }
}

impl Nib {
    pub(crate) fn open_image_tab(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let st = ImgState::load(&path);
        let id = { self.tab_seq += 1; self.tab_seq };
        self.tabs.push(Tab {
            id, name: name_of(&path), hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&path))), path, buf: Buf::Err(String::new()), scroll: UniformListScrollHandle::new(), hscroll: 0.0, max_w: Rc::new(Cell::new(0.0)),
            sel: Sel::default(), goal: None, hint: None, diff: None, blame: Default::default(),
            x: views::TabX { view: views::View::Image(Box::new(st)), ..Default::default() },
        });
        self.activate(self.tabs.len() - 1, cx);
    }

    fn img_mut(&mut self) -> Option<&mut ImgState> { let i = self.active; self.img_at(i) }
    fn img_at(&mut self, i: usize) -> Option<&mut ImgState> {
        match &mut self.tabs.get_mut(i)?.x.view { views::View::Image(s) => Some(s), _ => None }
    }

    pub(crate) fn img_cmd(&mut self, cmd: &str, cx: &mut Context<Self>) {
        let Some(s) = self.img_mut() else { return };
        match cmd {
            "in" => { let e = s.eff_scale(); s.zoom_to(e * 1.25); }
            "out" => { let e = s.eff_scale(); s.zoom_to(e / 1.25); }
            "100" => { s.zoom_to(1.0); s.pan = (0.0, 0.0); }
            _ => { s.scale = None; s.pan = (0.0, 0.0); }
        }
        cx.notify();
    }

    pub(crate) fn image_view(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.tabs.get(i) else { return div().into_any_element() };
        let views::View::Image(s) = &t.x.view else { return div().into_any_element() };
        if let Some(e) = &s.err { return div().p_4().text_sm().text_color(p.fg_dim).child(e.clone()).into_any_element(); }
        let btn = move |id: &'static str, label: &str| small_btn(id, label, false, p).px_2().border_1().border_color(p.border);
        let bar = h_flex().flex_none().gap_2().p_2().items_center().border_b_1().border_color(p.border)
            .child(btn("iz-out", "\u{2212}").tooltip(crate::tip("Zoom out")).on_click(cx.listener(|this, _, _, cx| this.img_cmd("out", cx))))
            .child(btn("iz-in", "+").tooltip(crate::tip("Zoom in")).on_click(cx.listener(|this, _, _, cx| this.img_cmd("in", cx))))
            .child(btn("iz-100", "100%").tooltip(crate::tip("Show the image at its real pixel size (100%) and centre it")).on_click(cx.listener(|this, _, _, cx| this.img_cmd("100", cx))))
            .child(small_btn("iz-fit", "Fit", s.scale.is_none(), p).px_2().tooltip(crate::tip("Scale the image to fit the window")).on_click(cx.listener(|this, _, _, cx| this.img_cmd("fit", cx))))
            .child(div().id("iz-label").tooltip(crate::tip("Current zoom level; Ctrl+mouse wheel zooms, dragging pans")).text_xs().text_color(p.fg_dim).child(format!("{:.0}%   Ctrl+wheel zoom, drag to pan", s.eff_scale() * 100.0)));
        let (vw, vh) = s.view_size();
        let measured = vw > 1.0;
        let sc = s.eff_scale();
        let (iw, ih) = s.dims.map(|(w, h)| (w as f32 * sc, h as f32 * sc)).unwrap_or((0.0, 0.0));
        let lim = |pan: f32, d: f32, v: f32| pan.clamp(-(d + v) / 2.0 + 24.0, (d + v) / 2.0 - 24.0);
        let (x, y) = ((vw - iw) / 2.0 + lim(s.pan.0, iw, vw), (vh - ih) / 2.0 + lim(s.pan.1, ih, vh));
        let dark = self.mode.is_dark();
        let (c1, c2): (Hsla, Hsla) = if dark { (rgb(0x2b2b2b).into(), rgb(0x383838).into()) } else { (rgb(0xf2f2f2).into(), rgb(0xd9d9d9).into()) };
        let bounds = s.bounds.clone();
        let path = t.path.clone();
        let checker = canvas(|_, _, _| {}, move |b, _, w, _| {
            let vis = b.intersect(&w.content_mask().bounds);
            if vis.size.width <= px(0.) || vis.size.height <= px(0.) { return; }
            let mut tile = 12.0f32;
            let area = f32::from(vis.size.width) * f32::from(vis.size.height);
            while area / (tile * tile) > 30_000.0 { tile *= 2.0; }
            w.paint_quad(fill(b, c1));
            let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
            let (x0, y0) = (((f32::from(vis.origin.x) - ox) / tile).floor() as i32, ((f32::from(vis.origin.y) - oy) / tile).floor() as i32);
            let (x1, y1) = (((f32::from(vis.origin.x + vis.size.width) - ox) / tile).ceil() as i32, ((f32::from(vis.origin.y + vis.size.height) - oy) / tile).ceil() as i32);
            for ty in y0..y1 { for tx in x0..x1 {
                if (tx + ty).rem_euclid(2) == 1 {
                    let r = Bounds { origin: point(px(ox + tx as f32 * tile), px(oy + ty as f32 * tile)), size: size(px(tile), px(tile)) };
                    w.paint_quad(fill(r.intersect(&b), c2));
                }
            } }
        }).absolute().size_full();
        let pic = (iw > 0.0).then(|| {
            div().absolute().left(px(x)).top(px(y)).w(px(iw)).h(px(ih)).child(checker)
                .child(img(path).absolute().size_full().object_fit(ObjectFit::Fill).with_fallback(|| div().text_sm().child("Cannot decode this image").into_any_element()))
        });
        let vp = div().id("img-vp").tooltip(crate::tip("Ctrl+mouse wheel to zoom, drag to pan")).relative().flex_1().min_h_0().overflow_hidden().bg(p.editor)
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().size_full())
            .children(pic)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                if let Some(s) = this.img_at(i) { s.drag = Some((pos, s.pan)); }
                cx.stop_propagation();
            }))
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button != Some(MouseButton::Left) { if let Some(s) = this.img_at(i) { s.drag = None; } return; }
                if let Some(s) = this.img_at(i) {
                    if let Some((m0, p0)) = s.drag { s.pan = (p0.0 + f32::from(ev.position.x) - m0.0, p0.1 + f32::from(ev.position.y) - m0.1); cx.notify(); }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, _| { if let Some(s) = this.img_at(i) { s.drag = None; } }))
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                let (dx, dy) = match ev.delta { ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)), ScrollDelta::Lines(l) => (l.x * 40.0, l.y * 40.0) };
                let ctrl = ev.modifiers.control;
                if let Some(s) = this.img_at(i) {
                    if ctrl { let e = s.eff_scale(); s.zoom_to(e * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 }); }
                    else { s.pan.0 += dx; s.pan.1 += dy; }
                    cx.notify();
                }
            }));
        if !measured {
            // the viewport size is only known after the first paint: draw once more
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(40)).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            }).detach();
        }
        v_flex().flex_1().min_h_0().child(bar).child(vp).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn png_gif_bmp() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(640u32.to_be_bytes()); png.extend(480u32.to_be_bytes());
        assert_eq!(header_dims(&png), Some(("PNG", 640, 480)));
        let mut gif = b"GIF89a".to_vec(); gif.extend(10u16.to_le_bytes()); gif.extend(20u16.to_le_bytes());
        assert_eq!(header_dims(&gif), Some(("GIF", 10, 20)));
        let mut bmp = vec![0u8; 30]; bmp[0] = b'B'; bmp[1] = b'M';
        bmp[18..22].copy_from_slice(&100i32.to_le_bytes()); bmp[22..26].copy_from_slice(&(-50i32).to_le_bytes());
        assert_eq!(header_dims(&bmp), Some(("BMP", 100, 50)));
    }

    #[test]
    fn jpeg_skips_segments() {
        // SOI, APP0 (len 16), SOF0 (h=33, w=44)
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        j.extend([0u8; 14]);
        j.extend([0xFF, 0xC0, 0x00, 0x11, 8, 0x00, 33, 0x00, 44, 3]);
        assert_eq!(header_dims(&j), Some(("JPEG", 44, 33)));
        assert_eq!(header_dims(&j[..10]), None);
    }

    #[test]
    fn webp_variants() {
        let mut w = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
        w.extend([0x1f, 0x01, 0x00, 0xef, 0x00, 0x00]); // 288 x 240
        assert_eq!(header_dims(&w), Some(("WebP", 288, 240)));
        let mut l = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
        let v: u32 = 99 | (49 << 14);
        l.extend(v.to_le_bytes());
        assert_eq!(header_dims(&l), Some(("WebP", 100, 50)));
    }

    #[test]
    fn ico_largest() {
        let mut i = vec![0, 0, 1, 0, 2, 0];
        i.extend([16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        i.extend([0, 0, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(header_dims(&i), Some(("ICO", 256, 256)));
    }

    #[test]
    fn svg_sizes() {
        assert_eq!(svg_dims(r#"<?xml version="1.0"?><svg xmlns="x" width="120px" height='80'>"#), Some((120, 80)));
        assert_eq!(svg_dims(r#"<svg viewBox="0 0 24 12" width="100%">"#), Some((24, 12)));
        assert_eq!(svg_dims("<svg>"), None);
    }

    #[test]
    fn fit_never_enlarges() {
        assert_eq!(fit_scale(100.0, 100.0, 1000.0, 1000.0), 1.0);
        assert_eq!(fit_scale(2000.0, 1000.0, 1000.0, 1000.0), 0.5);
        assert_eq!(fit_scale(0.0, 1.0, 10.0, 10.0), 1.0);
        assert_eq!(clamp_scale(1000.0), MAX_SCALE);
    }

    #[test]
    fn refuses_big_and_unknown() {
        let d = std::env::temp_dir().join(format!("nib-img-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("x.png");
        std::fs::write(&f, b"not an image").unwrap();
        assert!(ImgState::load(&f).err.is_some());
        let _ = std::fs::remove_dir_all(&d);
    }
}
