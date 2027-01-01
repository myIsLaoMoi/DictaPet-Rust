//! Off-screen drawing. Each surface owns its GDI bitmap and DC.
use std::ptr::{null, null_mut};
use tiny_skia::*;
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub const NAVY: u32 = 0x172950;
pub const MUTED: u32 = 0x53698c;
pub const BLUE: u32 = 0x405ef0;
pub const WHITE: u32 = 0xffffff;
pub const TEAL: u32 = 0x087365;
pub const WARN: u32 = 0xa04b14;
pub fn mix(start: u32, end: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let a = ((start >> shift) & 255) as f32;
        let b = ((end >> shift) & 255) as f32;
        (a + (b - a) * t).round() as u32
    };
    channel(16) << 16 | channel(8) << 8 | channel(0)
}
pub type Box2 = [i32; 4];
pub fn px(x: i32, k: f32) -> i32 {
    (x as f32 * k).round() as i32
}
pub fn font(size: i32, bold: bool) -> HFONT {
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            if bold { 700 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET as _,
            0,
            0,
            ANTIALIASED_QUALITY as _,
            0,
            wide("Microsoft YaHei UI").as_ptr(),
        )
    }
}
pub fn color(c: u32) -> Color {
    Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
}
pub struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
    data: *mut u8,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}
impl Surface {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as _,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as _);
            Some(Self {
                dc,
                bmp,
                old,
                w,
                h,
                data: bits.cast(),
            })
        }
    }
    pub fn desktop(x: i32, y: i32, w: i32, h: i32) -> Option<Self> {
        let image = Self::new(w, h)?;
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return None;
            }
            let ok = BitBlt(image.dc, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
            ReleaseDC(null_mut(), screen);
            if ok == 0 || GdiFlush() == 0 {
                return None;
            }
        }
        Some(image)
    }
    pub fn dimmed(&self) -> Option<Self> {
        let dim = Self::new(self.w, self.h)?;
        unsafe {
            if PatBlt(dim.dc, 0, 0, self.w, self.h, BLACKNESS) == 0 {
                return None;
            }
            if AlphaBlend(
                dim.dc,
                0,
                0,
                self.w,
                self.h,
                self.dc,
                0,
                0,
                self.w,
                self.h,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as _,
                    BlendFlags: 0,
                    SourceConstantAlpha: 140,
                    AlphaFormat: 0,
                },
            ) == 0
            {
                return None;
            }
        }
        Some(dim)
    }
    pub fn region(&self, r: RECT) -> Option<Pixmap> {
        if r.left < 0
            || r.top < 0
            || r.right > self.w
            || r.bottom > self.h
            || r.right <= r.left
            || r.bottom <= r.top
        {
            return None;
        }
        let width = (r.right - r.left) as usize;
        let mut img = Pixmap::new(width as u32, (r.bottom - r.top) as u32)?;
        unsafe {
            GdiFlush();
            for (y, out) in img.data_mut().chunks_exact_mut(width * 4).enumerate() {
                let offset = ((y + r.top as usize) * self.w as usize + r.left as usize) * 4;
                let src = std::slice::from_raw_parts(self.data.add(offset), width * 4);
                for (dst, bgra) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<4>().0)
                {
                    dst.copy_from_slice(&[bgra[2], bgra[1], bgra[0], 255]);
                }
            }
        }
        Some(img)
    }
    pub fn reveal(&self, dc: HDC, r: RECT) {
        unsafe {
            BitBlt(
                dc,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                self.dc,
                r.left,
                r.top,
                SRCCOPY,
            );
        }
    }
    pub fn blit(&self, dc: HDC, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            BitBlt(dc, 0, 0, w, h, self.dc, x, y, SRCCOPY);
        }
    }
    pub fn layered(&self, hwnd: HWND) -> bool {
        unsafe {
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as _,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as _,
            };
            UpdateLayeredWindow(
                hwnd,
                null_mut(),
                null(),
                &SIZE {
                    cx: self.w,
                    cy: self.h,
                },
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            ) != 0
        }
    }
    #[cfg(test)]
    pub fn export(&self, file: &str) {
        let Some(dir) = std::env::var_os("DICTAPET_PREVIEW_DIR").filter(|dir| !dir.is_empty())
        else {
            return;
        };
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        let mut pix = Pixmap::new(self.w as _, self.h as _).unwrap();
        unsafe {
            GdiFlush();
            pix.data_mut().copy_from_slice(std::slice::from_raw_parts(
                self.data,
                self.w as usize * self.h as usize * 4,
            ));
        }
        for p in pix.data_mut().as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        pix.save_png(dir.join(file)).unwrap()
    }
}
struct Label {
    b: Box2,
    s: String,
    size: i32,
    bold: bool,
    center: bool,
    c: u32,
    gradient: Option<u32>,
}
pub struct Canvas {
    pub img: Pixmap,
    k: f32,
    labels: Vec<Label>,
}
impl Canvas {
    pub fn new(w: i32, h: i32, k: f32) -> Option<Self> {
        Some(Self {
            img: Pixmap::new(px(w, k) as _, px(h, k) as _)?,
            k,
            labels: vec![],
        })
    }
    pub fn from(img: &Pixmap, k: f32) -> Self {
        Self {
            img: img.clone(),
            k,
            labels: vec![],
        }
    }
    pub fn image(&mut self, img: &Pixmap, b: Box2) {
        let [x, y, w, h] = b.map(|v| px(v, self.k));
        let p = PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..Default::default()
        };
        self.img.draw_pixmap(
            0,
            0,
            img.as_ref(),
            &p,
            Transform::from_scale(
                w as f32 / img.width() as f32,
                h as f32 / img.height() as f32,
            )
            .post_translate(x as f32, y as f32),
            None,
        )
    }
    pub fn rect(&mut self, b: Box2, r: i32, c: u32) {
        self.shade(b, r, c, c)
    }
    pub fn shade(&mut self, b: Box2, r: i32, c: u32, end: u32) {
        let [x, y, w, h] = b.map(|n| n as f32);
        let r = r as f32;
        let d = r * 0.448;
        let mut q = PathBuilder::new();
        q.move_to(x + r, y);
        q.line_to(x + w - r, y);
        q.cubic_to(x + w - d, y, x + w, y + d, x + w, y + r);
        q.line_to(x + w, y + h - r);
        q.cubic_to(x + w, y + h - d, x + w - d, y + h, x + w - r, y + h);
        q.line_to(x + r, y + h);
        q.cubic_to(x + d, y + h, x, y + h - d, x, y + h - r);
        q.line_to(x, y + r);
        q.cubic_to(x, y + d, x + d, y, x + r, y);
        q.close();
        let mut p = Paint::default();
        p.set_color(color(c));
        if c != end
            && let Some(shader) = LinearGradient::new(
                Point::from_xy(x, y),
                Point::from_xy(x + w, y + h),
                vec![
                    GradientStop::new(0., color(c)),
                    GradientStop::new(1., color(end)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )
        {
            p.shader = shader
        }
        if let Some(path) = q.finish() {
            self.img.fill_path(
                &path,
                &p,
                FillRule::Winding,
                Transform::from_scale(self.k, self.k),
                None,
            )
        }
    }
    pub fn line(&mut self, pts: &[(i32, i32)], c: u32, width: f32) {
        let mut b = PathBuilder::new();
        for (i, &(x, y)) in pts.iter().enumerate() {
            if i == 0 {
                b.move_to(x as _, y as _)
            } else {
                b.line_to(x as _, y as _)
            }
        }
        let mut p = Paint::default();
        p.set_color(color(c));
        if let Some(path) = b.finish() {
            self.img.stroke_path(
                &path,
                &p,
                &Stroke {
                    width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                },
                Transform::from_scale(self.k, self.k),
                None,
            )
        }
    }
    pub fn label(&mut self, b: Box2, s: &str, size: i32, bold: bool, c: u32, center: bool) {
        self.labels.push(Label {
            b,
            s: s.into(),
            size,
            bold,
            center,
            c,
            gradient: None,
        })
    }
    pub fn left(&mut self, [x, y, w]: [i32; 3], s: &str, size: i32, bold: bool, c: u32) {
        self.label([x, y - size / 2 - 5, w, size + 10], s, size, bold, c, false)
    }
    pub fn gradient_title(&mut self, b: Box2, text: &str, size: i32, start: u32, end: u32) {
        self.labels.push(Label {
            b,
            s: text.into(),
            size,
            bold: true,
            center: false,
            c: start,
            gradient: Some(end),
        });
    }
    pub fn finish(self) -> Option<Surface> {
        let w = self.img.width() as i32;
        let h = self.img.height() as i32;
        let surface = Surface::new(w, h)?;
        // The DIB is top-down BGRA. tiny-skia and UpdateLayeredWindow both use premultiplied alpha.
        unsafe {
            let n = w as usize * h as usize * 4;
            let out = std::slice::from_raw_parts_mut(surface.data, n);
            for (dst, src) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(self.img.data().as_chunks::<4>().0)
            {
                dst.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
            }
            // Render masks at ≥2x even on hosts where Windows font smoothing is off.
            // Reuse one scratch surface for the whole frame. Alpha stays intact on the pet.
            let zoom = if self.k < 1.4 { 3 } else { 2 };
            let sw = self
                .labels
                .iter()
                .map(|l| px(l.b[2], self.k))
                .max()
                .unwrap_or(1)
                * zoom;
            let sh = self
                .labels
                .iter()
                .map(|l| px(l.b[3], self.k))
                .max()
                .unwrap_or(1)
                * zoom;
            let mask = Surface::new(sw, sh)?;
            SetTextColor(mask.dc, WHITE);
            for label in self.labels {
                if label.s.is_empty() {
                    continue;
                }
                let [x, y, width, height] = label.b.map(|v| px(v, self.k));
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: width * zoom,
                    bottom: height * zoom,
                };
                PatBlt(mask.dc, 0, 0, rc.right, rc.bottom, BLACKNESS);
                let f = font(px(label.size * zoom, self.k), label.bold);
                let old = SelectObject(mask.dc, f);
                DrawTextW(
                    mask.dc,
                    wide(&label.s).as_ptr(),
                    -1,
                    &mut rc,
                    DT_SINGLELINE
                        | DT_VCENTER
                        | DT_NOPREFIX
                        | DT_END_ELLIPSIS
                        | if label.center { DT_CENTER } else { DT_LEFT },
                );
                SelectObject(mask.dc, old);
                DeleteObject(f);
                GdiFlush();
                let src = std::slice::from_raw_parts(mask.data, (sw * sh * 4) as usize);
                let solid = label.c.to_le_bytes();
                let gradient = label.gradient.map(|end| {
                    (0..width)
                        .map(|i| mix(label.c, end, i as f32 / width as f32).to_le_bytes())
                        .collect::<Vec<_>>()
                });
                for row in 0..height.min(h - y) {
                    for col in 0..width.min(w - x) {
                        if x + col < 0 || y + row < 0 {
                            continue;
                        }
                        let mut a = 0;
                        let base = (row * sw + col) * zoom;
                        for dy in 0..zoom {
                            for dx in 0..zoom {
                                a += src[((base + dy * sw + dx) * 4) as usize] as u32;
                            }
                        }
                        if a == 0 {
                            continue;
                        }
                        a /= (zoom * zoom) as u32;
                        let rgb = gradient.as_ref().map_or(solid, |g| g[col as usize]);
                        let p = (((y + row) * w + x + col) * 4) as usize;
                        for j in 0..3 {
                            out[p + j] = ((out[p + j] as u32 * (255 - a) + rgb[j] as u32 * a + 127)
                                / 255) as u8;
                        }
                    }
                }
            }
        }
        Some(surface)
    }
}

#[test]
fn region_is_opaque_and_excludes_outside_pixels() {
    let mut canvas = Canvas::new(10, 10, 1.).unwrap();
    canvas.img.fill(color(0xff0000));
    canvas.rect([2, 3, 4, 5], 0, 0x1256aa);
    let image = canvas.finish().unwrap();
    let r = RECT {
        left: 2,
        top: 3,
        right: 6,
        bottom: 8,
    };
    let crop = image.region(r).unwrap();
    assert_eq!(crop.data(), [0x12, 0x56, 0xaa, 255].repeat(20));
    assert!(image.region(RECT { top: -1, ..r }).is_none());
    assert!(image.region(RECT { right: 11, ..r }).is_none());
}
