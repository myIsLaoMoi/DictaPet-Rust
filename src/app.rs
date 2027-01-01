//! The UI thread owns every HWND and bitmap. Native callbacks only paint or
//! enqueue commands; window state changes happen back in the message loop.
use crate::snip;
use crate::{
    autostart, diagnostics,
    dock::{Dock, Edge},
    draw::*,
    motion::{Motion, POPUP_MS, TRANSITION_MS, popup_frame},
    session::{Event, Job},
    store::{self, ChatPrefs, CopyRecord, Key, Kind, Prefs, Shortcut},
    view::{
        Action::{self, *},
        Artwork, Auth, Bubble, Button, ChatStage, ENTRY_RECT, Feedback, Layout, PORT_RECT, Page,
        Pet, STYLE_RECT, TranslationView, View,
    },
};
use dictapet_rust::{
    Error, Language,
    chat::Voice,
    ocr::{self, Recognition, Source},
    tools::Recording,
};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Instant,
};
use tiny_skia::Pixmap;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::*, Threading::*},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const COMMAND: u32 = WM_APP + 1;
const QUIT: u32 = WM_APP + 2;
const WAKE: u32 = WM_APP + 3;
const SCREEN: u32 = WM_APP + 4;
const CANCEL: u32 = WM_APP + 5;
const ENTRY_CHANGED: u32 = WM_APP + 6;
const ENTRY_FOCUS: u32 = WM_APP + 7;
const EDITOR_CHANGED: u32 = WM_APP + 8;
const CAPTURE_LOST: u32 = WM_APP + 9;
const RESIZE_DOCUMENT: u32 = WM_APP + 10;
const STYLE_CHANGED: u32 = WM_APP + 11;
const PORT_CHANGED: u32 = WM_APP + 12;
const HOTKEY: i32 = 87;
const CHAT_HOTKEY: i32 = 88;
const MOTION_TIMER: usize = 3;
const POPUP_TIMER: usize = 4;
const SWITCH_TIMER: usize = 2;
const KEY_INPUT: i32 = 2;
const STYLE_INPUT: i32 = 3;
const PORT_INPUT: i32 = 4;
const FAILURE: &str = "无法创建窗口或加载界面资源，请关闭其他程序后重试。";
type Result<T> = std::result::Result<T, &'static str>;
struct Frame {
    hwnd: HWND,
    bitmap: Surface,
    buttons: Vec<Button>,
}
thread_local! {static FRAMES:RefCell<Vec<Frame>>=const{RefCell::new(Vec::new())};}
fn action(hwnd: HWND, id: usize) -> Option<Action> {
    FRAMES.with_borrow(|v| {
        v.iter()
            .find(|a| a.hwnd == hwnd)?
            .buttons
            .iter()
            .find(|b| b.0 as usize == id)
            .map(|b| b.0)
    })
}
fn set_text(hwnd: HWND, s: &str) {
    unsafe {
        SetWindowTextW(hwnd, wide(s).as_ptr());
    }
}
fn text(hwnd: HWND) -> String {
    unsafe {
        let mut buf =
            vec![0; GetWindowTextLengthW(hwnd).clamp(0, ocr::EDIT_LIMIT as i32) as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}
fn show(hwnd: HWND, on: bool) {
    unsafe {
        ShowWindow(hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}
fn invalidate(h: HWND) {
    unsafe {
        InvalidateRect(h, null(), 0);
    }
}
fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        GetCursorPos(&mut p);
    }
    p
}
fn mouse_position(m: &MSG) -> POINT {
    // Use the event coordinates, including negative offsets during capture.
    let mut point = POINT {
        x: m.lParam as i16 as i32,
        y: (m.lParam >> 16) as i16 as i32,
    };
    if unsafe { ClientToScreen(m.hwnd, &mut point) } == 0 {
        cursor()
    } else {
        point
    }
}
fn window(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        GetWindowRect(h, &mut r);
    }
    r
}
fn work(p: POINT) -> RECT {
    unsafe {
        let mut m = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        if GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut m) == 0 {
            return RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            };
        }
        m.rcWork
    }
}
fn clamp(p: POINT, w: i32, h: i32) -> POINT {
    let area = work(p);
    POINT {
        x: p.x.clamp(area.left, (area.right - w).max(area.left)),
        y: p.y.clamp(area.top, (area.bottom - h).max(area.top)),
    }
}
fn pos(h: HWND, p: POINT, w: i32, height: i32, top: bool) {
    unsafe {
        SetWindowPos(
            h,
            if top { HWND_TOPMOST } else { HWND_NOTOPMOST },
            p.x,
            p.y,
            w,
            height,
            SWP_NOACTIVATE,
        );
    }
}
fn round(h: HWND, w: i32, height: i32, r: i32) {
    unsafe {
        let region = CreateRoundRectRgn(0, 0, w + 1, height + 1, r * 2, r * 2);
        if !region.is_null() && SetWindowRgn(h, region, 1) == 0 {
            DeleteObject(region);
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    layout: Bubble,
    x: i32,
    y: i32,
    tip: i32,
}
impl Placement {
    fn width(area: RECT, k: f32) -> i32 {
        (((area.right - area.left) as f32 / k).floor() as i32).clamp(300, 438)
    }
    fn fit(pet: RECT, area: RECT, k: f32, lines: i32, line_height: i32) -> Self {
        let gap = px(4, k);
        let above = pet.top - area.top - gap;
        let below = area.bottom - pet.bottom - gap;
        let width = Self::width(area, k);
        let mut layout = Bubble {
            width,
            editor_height: 0,
            below: false,
            document: false,
            truncated: false,
        };
        let height = |n: i32| ((n * line_height + 2) as f32 / k).ceil() as i32;
        let mut rows = lines.clamp(1, 7);
        layout.editor_height = height(rows);
        layout.below = above < px(layout.height(), k) && below > above;
        while rows > 1 && px(layout.height(), k) > above.max(below) {
            rows -= 1;
            layout.editor_height = height(rows);
        }
        let h = px(layout.height(), k);
        let w = px(width, k);
        let center = (pet.left + pet.right) / 2;
        let x = (center - w / 2).clamp(area.left, (area.right - w).max(area.left));
        let y = if layout.below {
            pet.bottom + gap
        } else {
            pet.top - gap - h
        };
        let y = y.clamp(area.top, (area.bottom - h).max(area.top));
        let tip = (center - x).clamp(px(34, k), w - px(34, k));
        Self { layout, x, y, tip }
    }
    fn shape(self, hwnd: HWND, k: f32) -> Result<()> {
        let w = px(self.layout.width, k);
        let h = px(self.layout.height(), k);
        let d = px(Bubble::TAIL, k);
        let r = px(36, k);
        let (top, bottom, base, end) = if self.layout.below {
            (d, h, d + 1, 0)
        } else {
            (0, h - d, h - d - 1, h)
        };
        let points = [
            POINT {
                x: self.tip - px(12, k),
                y: base,
            },
            POINT {
                x: self.tip,
                y: end,
            },
            POINT {
                x: self.tip + px(12, k),
                y: base,
            },
        ];
        unsafe {
            let region = CreateRoundRectRgn(0, top, w + 1, bottom + 1, r, r);
            if region.is_null() {
                return Err(FAILURE);
            }
            let tail = CreatePolygonRgn(points.as_ptr(), 3, WINDING);
            let ok = !tail.is_null() && CombineRgn(region, region, tail, RGN_OR) != 0;
            if !tail.is_null() {
                DeleteObject(tail);
            }
            // Windows takes ownership only on a successful SetWindowRgn.
            if !ok || SetWindowRgn(hwnd, region, 1) == 0 {
                DeleteObject(region);
                return Err(FAILURE);
            }
        }
        Ok(())
    }
}

fn text_height(font: HFONT, k: f32) -> i32 {
    unsafe {
        let dc = GetDC(null_mut());
        if dc.is_null() {
            return px(23, k);
        }
        let old = SelectObject(dc, font);
        let mut metrics = TEXTMETRICW::default();
        GetTextMetricsW(dc, &mut metrics);
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
        if metrics.tmHeight > 0 {
            metrics.tmHeight
        } else {
            px(23, k)
        }
    }
}

fn render(h: HWND, mut layout: Layout, k: f32, reset: bool) -> Result<()> {
    let bitmap = layout.paint.finish().ok_or(FAILURE)?;
    for Button(_, b, _) in &mut layout.buttons {
        *b = b.map(|v| px(v, k))
    }
    unsafe {
        if reset {
            let mut child = GetWindow(h, GW_CHILD);
            while !child.is_null() {
                if GetDlgCtrlID(child) >= 10 {
                    show(child, false)
                }
                child = GetWindow(child, GW_HWNDNEXT)
            }
        }
        for &Button(id, [x, y, w, height], ref name) in &layout.buttons {
            let mut btn = GetDlgItem(h, id as i32);
            if btn.is_null() {
                btn = CreateWindowExW(
                    0,
                    wide("BUTTON").as_ptr(),
                    wide(name).as_ptr(),
                    WS_CHILD | WS_TABSTOP | BS_OWNERDRAW as u32,
                    x,
                    y,
                    w,
                    height,
                    h,
                    id as usize as HMENU,
                    GetModuleHandleW(null()),
                    null(),
                );
                if btn.is_null() {
                    return Err(FAILURE);
                }
            }
            if reset {
                MoveWindow(btn, x, y, w, height, 0);
                show(btn, true)
            }
            if text(btn) != *name {
                set_text(btn, name);
            }
            invalidate(btn);
        }
    }
    FRAMES.with_borrow_mut(|v| {
        v.retain(|f| f.hwnd != h);
        v.push(Frame {
            hwnd: h,
            bitmap,
            buttons: layout.buttons,
        })
    });
    invalidate(h);
    Ok(())
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                FRAMES.with_borrow(|v| {
                    if let Some(f) = v.iter().find(|f| f.hwnd == h) {
                        f.bitmap.blit(dc, 0, 0, r.right, r.bottom)
                    }
                });
                EndPaint(h, &ps);
                0
            }
            WM_DRAWITEM if l != 0 => {
                let item = &*(l as *const DRAWITEMSTRUCT);
                FRAMES.with_borrow(|frames| {
                    if let Some(frame) = frames.iter().find(|f| f.hwnd == h)
                        && let Some(Button(_, [x, y, width, height], _)) =
                            frame.buttons.iter().find(|b| b.0 as u32 == item.CtlID)
                    {
                        frame.bitmap.blit(
                            item.hDC,
                            *x,
                            *y - i32::from(item.itemState & ODS_SELECTED != 0),
                            *width,
                            *height,
                        );
                        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0
                        {
                            let mut rect = item.rcItem;
                            InflateRect(&mut rect, -4, -4);
                            DrawFocusRect(item.hDC, &rect);
                        }
                    }
                });
                1
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let dc = w as HDC;
                SetTextColor(dc, NAVY.swap_bytes() >> 8);
                if l != 0
                    && matches!(
                        GetDlgCtrlID(l as HWND),
                        KEY_INPUT | STYLE_INPUT | PORT_INPUT
                    )
                {
                    let color = 0xf8faff_u32.swap_bytes() >> 8;
                    SetBkColor(dc, color);
                    SetDCBrushColor(dc, color);
                    return GetStockObject(DC_BRUSH) as _;
                }
                SetBkColor(dc, WHITE);
                GetStockObject(WHITE_BRUSH) as _
            }
            WM_ERASEBKGND => 1,
            WM_COMMAND
                if w & 0xffff == 1 && w >> 16 == EN_CHANGE as usize && IsWindowVisible(h) != 0 =>
            {
                PostMessageW(h, EDITOR_CHANGED, 0, 0);
                0
            }
            WM_COMMAND if w & 0xffff == KEY_INPUT as usize && w >> 16 == EN_CHANGE as usize => {
                PostMessageW(h, ENTRY_CHANGED, 0, 0);
                0
            }
            WM_COMMAND if w & 0xffff == PORT_INPUT as usize && w >> 16 == EN_CHANGE as usize => {
                PostMessageW(h, PORT_CHANGED, 0, 0);
                0
            }
            WM_COMMAND if w & 0xffff == STYLE_INPUT as usize && w >> 16 == EN_CHANGE as usize => {
                PostMessageW(h, STYLE_CHANGED, 0, 0);
                0
            }
            WM_COMMAND
                if w & 0xffff == KEY_INPUT as usize
                    && matches!((w >> 16) as u32, EN_SETFOCUS | EN_KILLFOCUS) =>
            {
                PostMessageW(h, ENTRY_FOCUS, 0, 0);
                0
            }
            WM_COMMAND if w >> 16 == 0 && w >= 10 => {
                PostMessageW(h, COMMAND, w, 0);
                0
            }
            WM_CLOSE => {
                PostMessageW(h, QUIT, 0, 0);
                0
            }
            WM_GETMINMAXINFO
                if l != 0 && GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME != 0 =>
            {
                let limits = &mut *(l as *mut MINMAXINFO);
                let k = GetDpiForSystem() as f32 / 96.;
                limits.ptMinTrackSize = POINT {
                    x: px(490, k),
                    y: px(300, k),
                };
                0
            }
            WM_SIZE if GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME != 0 => {
                if w != SIZE_MINIMIZED as usize {
                    PostMessageW(h, RESIZE_DOCUMENT, 0, 0);
                }
                0
            }
            WM_SIZE if w == SIZE_MINIMIZED as usize => {
                PostMessageW(h, CANCEL, 0, 0);
                0
            }
            WM_CAPTURECHANGED => {
                PostMessageW(h, CAPTURE_LOST, 0, 0);
                0
            }
            WM_DISPLAYCHANGE => {
                PostMessageW(h, SCREEN, 0, 0);
                0
            }
            WM_SETTINGCHANGE if w == SPI_SETWORKAREA as usize => {
                PostMessageW(h, SCREEN, 0, 0);
                0
            }
            WM_ENDSESSION if w != 0 => {
                PostQuitMessage(0);
                0
            }
            WM_LBUTTONDOWN
                if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_LAYERED == 0
                    && GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME == 0
                    && ((l >> 16) & 65535) < 90 =>
            {
                ReleaseCapture();
                SendMessageW(h, WM_NCLBUTTONDOWN, HTCAPTION as _, 0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}
fn make(class: &[u16], title: &str, ex: u32, w: i32, height: i32) -> Result<HWND> {
    unsafe {
        let h = CreateWindowExW(
            ex,
            class.as_ptr(),
            wide(title).as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN | WS_SYSMENU | WS_MINIMIZEBOX,
            0,
            0,
            w,
            height,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if h.is_null() {
            return Err(FAILURE);
        }
        Ok(h)
    }
}
fn edit(parent: HWND, b: Box2, k: f32, font: HFONT, id: i32) -> Result<HWND> {
    unsafe {
        let [x, y, w, h] = b.map(|v| px(v, k));
        let style = match id {
            KEY_INPUT => (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
            STYLE_INPUT => ES_AUTOHSCROLL as u32,
            PORT_INPUT => (ES_AUTOHSCROLL | ES_NUMBER) as u32,
            _ => (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
        };
        let e = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | WS_TABSTOP | style,
            x,
            y,
            w,
            h,
            parent,
            id as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        if e.is_null() {
            return Err(FAILURE);
        }
        SendMessageW(e, WM_SETFONT, font as _, 1);
        SendMessageW(
            e,
            EM_SETLIMITTEXT,
            match id {
                KEY_INPUT => 1281,
                STYLE_INPUT => 160,
                PORT_INPUT => 6,
                _ => ocr::EDIT_LIMIT,
            },
            0,
        );
        if id == KEY_INPUT || id == STYLE_INPUT {
            SendMessageW(
                e,
                EM_SETCUEBANNER,
                1,
                wide(if id == KEY_INPUT {
                    "粘贴新的 API Key"
                } else {
                    "例如：像朋友一样聊天，偶尔开个小玩笑"
                })
                .as_ptr() as _,
            );
        }
        Ok(e)
    }
}
fn image(bytes: &[u8]) -> Result<Pixmap> {
    Pixmap::decode_png(bytes).map_err(|_| FAILURE)
}
fn pet_scale(k: f32, size: usize) -> f32 {
    k * [0.84, 1., 1.20][size]
}
fn pet_art(k: f32) -> Result<Artwork> {
    let idle = image(include_bytes!("../assets/idle.png"))?;
    let sprite = |source: &Pixmap| Pet::sprite(source, k, 0).ok_or(FAILURE);
    let expression = |patch: &[u8]| {
        let mut layer = idle.clone();
        layer.draw_pixmap(
            132,
            206,
            image(patch)?.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
        sprite(&layer)
    };
    Ok(Artwork {
        open: sprite(&idle)?,
        half: expression(include_bytes!("../assets/blink-half.png"))?,
        closed: expression(include_bytes!("../assets/blink-closed.png"))?,
        smile: expression(include_bytes!("../assets/smile.png"))?,
        // The recording artwork has less space above its headdress. Match
        // the idle frame's top margin so the upward rebound stays in bounds.
        speaking: Pet::sprite(&image(include_bytes!("../assets/speaking.png"))?, k, 4)
            .ok_or(FAILURE)?,
    })
}
fn animations_enabled() -> bool {
    let mut enabled = 1i32;
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0);
    }
    enabled != 0
}
fn bg(bytes: &[u8], k: f32) -> Result<Pixmap> {
    let mut c = Canvas::new(760, 528, k).ok_or(FAILURE)?;
    c.img.fill(color(WHITE));
    c.image(&image(bytes)?, [0, 0, 760, 528]);
    Ok(c.img)
}
struct PetDrag {
    start: POINT,
    origin: POINT,
    moved: bool,
}
struct Request<T> {
    result: Receiver<std::result::Result<T, Error>>,
    // Dropping the sender cancels the worker when the input or page changes.
    _cancel: tokio::sync::oneshot::Sender<()>,
}
impl<T: Send + 'static> Request<T> {
    fn start(
        name: &'static str,
        task: impl Future<Output = std::result::Result<T, Error>> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, result) = mpsc::channel();
        let (cancel, abort) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                diagnostics::start_task();
                log::info!("request start worker={name}");
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    log::error!("request runtime_failed worker={name}");
                    return;
                };
                rt.block_on(async {
                    tokio::select! {biased;
                        _ = abort => log::info!("request cancelled worker={name}"),
                        reply = task => {
                            match &reply {
                                Ok(_) => log::info!("request completed worker={name}"),
                                Err(e) => log::warn!("request failed worker={name} reason={}", e.category()),
                            }
                            let _ = tx.send(reply);
                        }
                    }
                });
            }).inspect_err(|e| log::error!("request spawn_failed worker={name} kind={:?}", e.kind()))?;
        Ok(Self {
            result,
            _cancel: cancel,
        })
    }
}
fn editor_text(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[derive(Default)]
struct Translation {
    language: Language,
    source: String,
    output: Option<String>,
    show_output: bool,
    stale: bool,
    warning: Option<&'static str>,
    pending: Option<Request<String>>,
    standalone: bool,
}
impl Translation {
    // A missing source starts a blank text session, independent of speech preferences.
    fn for_bubble(prefs: &Prefs, kind: Kind, recognized: Option<String>) -> Option<Self> {
        let standalone = recognized.is_none();
        (standalone || prefs.shows_translation(kind)).then(|| Self {
            source: recognized.unwrap_or_default(),
            language: prefs.language,
            standalone,
            ..Default::default()
        })
    }
    fn should_resume(&self) -> bool {
        self.standalone || self.pending.is_some() || self.output.is_some()
    }
    fn view(&self) -> TranslationView {
        TranslationView {
            language: self.language,
            show_output: self.show_output,
            has_output: self.output.is_some(),
            busy: self.pending.is_some(),
            warning: self
                .warning
                .or_else(|| (self.stale && self.pending.is_none()).then_some("译文待更新")),
            standalone: self.standalone,
        }
    }
    fn current(&self) -> &str {
        if self.show_output {
            self.output.as_deref().unwrap_or_default()
        } else {
            &self.source
        }
    }
    // A queued EDIT notification can also follow a programmatic tab change.
    fn edit(&mut self, value: String) -> bool {
        if value == self.current() {
            return false;
        }
        self.pending = None;
        self.warning = None;
        if self.show_output {
            self.output = Some(value);
        } else {
            self.source = value;
            self.stale = self.output.is_some();
        }
        true
    }
    fn change_language(&mut self, language: Language) {
        if self.language != language {
            self.language = language;
            self.pending = None;
            self.warning = None;
            self.stale = self.output.is_some();
        }
    }
    fn start(&mut self, demo: bool) {
        if self.pending.is_some() {
            return;
        }
        if self.source.trim().is_empty() {
            self.warning = Some("请先填写原文");
            return;
        }
        if self.source.len() > 131072 && !self.standalone {
            self.warning = Some("原文过长，请分段翻译");
            return;
        }
        let source = self.source.clone();
        let target = self.language;
        self.warning = None;
        let task = async move {
            log::info!("translate target={} demo={demo}", target.name());
            if demo {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                return Ok(format!("【离线演示 · {}】\r\n{source}", target.name()));
            }
            let (_, key) = store::resolve().map_err(|_| Error::Credential)?;
            dictapet_rust::translate(&key, &source, target).await
        };
        match Request::start("dictapet-translate", task) {
            Ok(request) => self.pending = Some(request),
            Err(_) => self.warning = Some("无法启动翻译"),
        }
    }
    fn finish(&mut self, result: std::result::Result<String, Error>) {
        self.pending = None;
        match result {
            Ok(value) => {
                self.output = Some(editor_text(&value));
                self.show_output = true;
                self.stale = false;
                self.warning = None;
            }
            Err(error) => {
                self.show_output = false;
                self.warning = Some(match error {
                    Error::Unauthorized | Error::Credential => "请检查 API Key",
                    Error::Http(402, _) => "账户余额不足",
                    Error::Http(429, _) => "请求频繁，请稍候",
                    Error::Http(403, _) => "无翻译权限",
                    Error::InvalidResponse(_) => "译文无效，请重试",
                    _ => "翻译失败，请重试",
                });
            }
        }
    }
}

fn choose_style(owner: HWND, current: &str) -> Option<&'static str> {
    const STYLES: [&str; 5] = ["", "温柔耐心", "活泼俏皮", "幽默风趣", "冷静理性"];
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for (index, style) in STYLES.iter().enumerate() {
            let name = if style.is_empty() {
                "默认（清空）"
            } else {
                style
            };
            AppendMenuW(
                menu,
                if *style == current {
                    MF_CHECKED
                } else {
                    MF_STRING
                },
                index + 1,
                wide(name).as_ptr(),
            );
        }
        let anchor = window(GetDlgItem(owner, StylePreset as i32));
        let choice = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            anchor.left,
            anchor.bottom,
            0,
            owner,
            null(),
        );
        DestroyMenu(menu);
        STYLES.get((choice as usize).checked_sub(1)?).copied()
    }
}

fn choose_kind(owner: HWND, id: Action, current: Kind) -> Option<Kind> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for (i, kind) in Kind::ALL.into_iter().enumerate() {
            if id == ShortcutTarget && kind == Kind::Speech {
                continue;
            }
            AppendMenuW(
                menu,
                if kind == current {
                    MF_CHECKED
                } else {
                    MF_STRING
                },
                i + 1,
                wide(kind.label()).as_ptr(),
            );
        }
        let anchor = window(GetDlgItem(owner, id as i32));
        let choice = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            anchor.left,
            anchor.bottom,
            0,
            owner,
            null(),
        );
        DestroyMenu(menu);
        Kind::ALL.get((choice as usize).checked_sub(1)?).copied()
    }
}
fn choose_language(owner: HWND, current: Language) -> Option<Language> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for language in Language::all() {
            let flags = if language == current {
                MF_CHECKED
            } else {
                MF_STRING
            };
            AppendMenuW(
                menu,
                flags,
                language.index() as usize + 1,
                wide(language.name()).as_ptr(),
            );
        }
        let anchor = window(GetDlgItem(owner, ChooseLanguage as i32));
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            anchor.left,
            anchor.bottom,
            0,
            owner,
            null(),
        );
        DestroyMenu(menu);
        Language::from_index((id as u32).checked_sub(1)?)
    }
}

fn entry_value(raw: &str) -> Result<&str> {
    let key = raw.trim();
    if !raw.is_empty() && dictapet_rust::validate_key(key).is_err() {
        return Err("请检查 API Key 的长度、空格和无效字符。");
    }
    Ok(key)
}
struct App {
    home: HWND,
    pet: HWND,
    bubble: HWND,
    entry: HWND,
    style: HWND,
    port: HWND,
    editor: HWND,
    font: HFONT,
    k: f32,
    backgrounds: [Pixmap; 2],
    portrait: Pixmap,
    art: Artwork,
    motion: Option<Motion>,
    dock: Dock,
    motion_interval: u32,
    v: View,
    prefs: Prefs,
    chat_prefs: ChatPrefs,
    trace_next_chat: bool,
    chat: Option<ChatStage>,
    chat_hotkey: bool,
    demo: bool,
    autostart: bool,
    hover: Option<Action>,
    drag: Option<PetDrag>,
    keys: Option<Receiver<Key>>,
    probe: Option<Request<()>>,
    translation: Option<Translation>,
    job: Option<Job>,
    ocr: Option<Request<Recognition>>,
    kind: Kind,
    truncated: bool,
    hotkey: bool,
    // Swap the active result pane so both windows use one editor/translation flow.
    other_pane: (HWND, HWND),
    in_document: bool,
    begin: Option<Instant>,
    processing: bool,
    clipboard: Option<CopyRecord>,
    feedback: Feedback,
    placement: Option<Placement>,
    popup: Option<Instant>,
    line_height: i32,
    started: Instant,
}
impl App {
    fn create(class: &[u16], demo: bool, autostart_requested: bool) -> Result<Self> {
        unsafe {
            let area = work(cursor());
            let width = area.right - area.left;
            let height = area.bottom - area.top;
            let k = (GetDpiForSystem() as f32 / 96.)
                .min((width - 18) as f32 / 760.)
                .min((height - 18) as f32 / 528.)
                .clamp(0.5, 3.);
            let w = px(760, k);
            let h = px(528, k);
            let home = make(class, "DictaPet", WS_EX_APPWINDOW, w, h)?;
            // Offline demo windows can be selected individually by UI test clients.
            let float_style = if demo {
                WS_EX_APPWINDOW
            } else {
                WS_EX_TOOLWINDOW
            };
            let pet = make(
                &wide("DictaPet.TransparentSprite"),
                "DictaPet · 点击录音，右键打开菜单",
                WS_EX_LAYERED | float_style,
                1,
                1,
            )?;
            let bubble = make(class, "DictaPet · 识别结果", float_style, 1, 1)?;
            pos(
                home,
                POINT {
                    x: area.left + (width - w) / 2,
                    y: area.top + (height - h) / 2,
                },
                w,
                h,
                false,
            );
            round(home, w, h, px(22, k));
            let font = font(px(16, k), false);
            let entry = edit(home, ENTRY_RECT, k, font, KEY_INPUT)?;
            let style = edit(home, STYLE_RECT, k, font, STYLE_INPUT)?;
            let port = edit(home, PORT_RECT, k, font, PORT_INPUT)?;
            let editor = edit(bubble, [29, 61, 380, 48], k, font, 1)?;
            let doc = CreateWindowExW(
                WS_EX_APPWINDOW,
                class.as_ptr(),
                wide("DictaPet · 文件识别").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                px(740, k).min(width),
                px(650, k).min(height),
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if doc.is_null() {
                return Err(FAILURE);
            }
            let doc_editor = edit(doc, [29, 61, 600, 400], k, font, 1)?;
            ShowScrollBar(doc_editor, SB_VERT, 1);
            let prefs = if demo {
                Prefs::default()
            } else {
                Prefs::load()
            };
            let v = View {
                draft: prefs,
                ..Default::default()
            };
            let mut app = Self {
                home,
                pet,
                bubble,
                entry,
                style,
                port,
                editor,
                font,
                k,
                backgrounds: [
                    bg(include_bytes!("../assets/home.png"), k)?,
                    bg(include_bytes!("../assets/settings.png"), k)?,
                ],
                motion: None,
                dock: Dock::default(),
                motion_interval: 0,
                art: pet_art(pet_scale(k, prefs.size))?,
                portrait: image(include_bytes!("../assets/portrait.png"))?,
                v,
                prefs,
                chat_prefs: if demo {
                    ChatPrefs::default()
                } else {
                    ChatPrefs::load()
                },
                chat: None,
                trace_next_chat: false,
                chat_hotkey: false,
                demo,
                autostart: autostart_requested && !demo,
                hover: None,
                drag: None,
                keys: None,
                probe: None,
                translation: None,
                job: None,
                ocr: None,
                kind: Kind::Speech,
                truncated: false,
                hotkey: false,
                other_pane: (doc, doc_editor),
                in_document: false,
                begin: None,
                processing: false,
                clipboard: None,
                feedback: Feedback::Ready,
                placement: None,
                popup: None,
                line_height: text_height(font, k),
                started: Instant::now(),
            };
            let saved = if demo { None } else { store::position() };
            if let Some((x, y)) = saved {
                app.move_pet(POINT { x, y })?;
                app.park_pet()?;
            } else {
                app.move_pet(POINT {
                    x: area.right - px(240, k),
                    y: area.bottom - px(222, k),
                })?;
            }
            app.check();
            app.refresh(true)?;
            if !app.autostart {
                ShowWindow(home, SW_SHOW);
                SetForegroundWindow(home);
            }
            Ok(app)
        }
    }
    fn timer(&self) {
        unsafe {
            if self.keys.is_some()
                || self.job.is_some()
                || self.ocr.is_some()
                || self.probe.is_some()
                || self
                    .translation
                    .as_ref()
                    .is_some_and(|t| t.pending.is_some())
            {
                SetTimer(self.home, 1, 100, None);
            } else {
                KillTimer(self.home, 1);
            }
        }
    }
    fn check(&mut self) {
        if self.demo {
            self.v.key = Key::Demo;
            self.v.notice = "离线演示模式 · 不调用麦克风，不联网，不保存设置。".into();
            return;
        }
        let (send, rx) = mpsc::channel();
        self.v.key = Key::Pending;
        self.keys = Some(rx);
        let _ = std::thread::Builder::new().spawn(move || {
            let source = Key::check();
            log::info!("credential source={source:?}");
            let _ = send.send(source);
        });
        self.timer();
    }
    fn refresh(&self, reset: bool) -> Result<()> {
        let ui = Layout::launcher(
            &self.backgrounds[self.v.settings as usize],
            &self.portrait,
            self.k,
            &self.v,
            self.hover,
        );
        render(self.home, ui, self.k, reset)?;
        if reset {
            show(self.entry, self.v.settings && self.v.page == Page::General);
            show(self.style, self.v.settings && self.v.page == Page::Chat);
            show(self.port, self.v.settings && self.v.page == Page::Tools);
        }
        Ok(())
    }
    fn swap_pane(&mut self) {
        std::mem::swap(&mut self.bubble, &mut self.other_pane.0);
        std::mem::swap(&mut self.editor, &mut self.other_pane.1);
        self.in_document = !self.in_document;
    }
    fn dismiss(&mut self) {
        if self.chat.take().is_some() {
            self.job = None;
            self.begin = None;
            self.processing = false;
        }
        self.translation = None;
        self.timer();
        show(self.bubble, false);
        self.end_popup();
        self.placement = None;
        set_text(self.editor, "");
        if self.in_document {
            FRAMES.with_borrow_mut(|frames| frames.retain(|f| f.hwnd != self.bubble));
            self.swap_pane();
        }
        self.kind = Kind::Speech;
        self.truncated = false;
        if let Some(record) = self.clipboard.take()
            && !record.clear(self.home)
        {
            log::warn!("clipboard clear_failed");
            self.clipboard = Some(record);
            self.v.notice = "剪贴板正在使用中，未能清理自动复制的内容。".into()
        }
    }
    fn cancel(&mut self) {
        self.stop_slide();
        self.stop_probe();
        let audio = self.job.take().is_some();
        let ocr = self.ocr.take().is_some();
        if audio || ocr {
            self.v.notice = "已取消本次任务，后续结果将被丢弃。".into()
        }
        self.begin = None;
        self.processing = false;
        self.timer();
        self.dismiss();
    }
    fn launcher(&mut self, settings: bool) -> Result<()> {
        log::info!("launcher settings={settings}");
        self.release_key();
        self.v.record_key = false;
        self.cancel();
        self.stop_motion();
        self.v.settings = settings;
        self.v.page = Page::General;
        self.v.chat = self.chat_prefs.clone();
        set_text(self.style, &self.v.chat.style);
        set_text(self.port, &self.v.chat.tools.port.to_string());
        self.v.focused = false;
        if settings && !self.demo {
            match autostart::enabled() {
                Ok(enabled) => self.prefs.autostart = enabled,
                Err(e) => {
                    log::warn!("autostart read_failed kind={:?}", e.kind());
                    self.v.notice =
                        format!("无法确认开机自启动状态（{}）。", store::short_error(&e))
                }
            }
        }
        self.v.draft = self.prefs;
        self.v.clear = false;
        self.v.editing = false;
        self.v.draft_auth = Auth::Unknown;
        self.v.reveal = false;
        self.v.good = false;
        if self.demo && self.v.notice.is_empty() {
            self.v.notice = "离线演示模式 · 不调用麦克风，不联网，不保存设置。".into();
        }
        self.hover = None;
        show(self.pet, false);
        unsafe {
            set_text(self.entry, "");
            SendMessageW(self.entry, EM_SETPASSWORDCHAR, 0x25cf, 0);
            EnableWindow(self.entry, 1);
            self.refresh(true)?;
            if self.autostart {
                show(self.home, true);
                return Ok(());
            }
            ShowWindow(self.home, SW_RESTORE);
            SetForegroundWindow(self.home);
            if settings {
                SetFocus(self.entry);
            } else {
                SetFocus(self.home);
            }
        }
        Ok(())
    }
    fn wake(&mut self) -> Result<()> {
        self.stop_slide();
        self.stop_probe();
        if !self.v.key.ready() {
            return self.launcher(true);
        }
        if !self.hotkey {
            self.hotkey = self
                .prefs
                .shortcut
                .is_some_and(|s| self.register(HOTKEY, s));
        }
        if !self.chat_hotkey {
            self.chat_hotkey = self
                .chat_prefs
                .active_key()
                .is_some_and(|s| self.register(CHAT_HOTKEY, s));
        }
        log::info!(
            "pet awake chat_enabled={} chat_hotkey={} ocr_hotkey={} tools={} lxmusic={}",
            self.chat_prefs.enabled,
            self.chat_hotkey,
            self.hotkey,
            self.chat_prefs.tools.enabled,
            self.chat_prefs.tools.lxmusic
        );
        self.v.running = true;
        self.v.notice.clear();
        self.v.settings = false;
        set_text(self.entry, "");
        self.motion = Some(Motion::new(animations_enabled()));
        self.dock.park(self.dock.edge, Instant::now(), cursor());
        self.paint_pet()?;
        show(self.home, false);
        show(self.pet, true);
        if !self.autostart {
            unsafe {
                SetForegroundWindow(self.pet);
            }
        }
        Ok(())
    }
    fn pet_scale(&self) -> f32 {
        pet_scale(self.k, self.prefs.size)
    }
    fn move_pet(&mut self, p: POINT) -> Result<()> {
        let s = self.pet_scale();
        let w = px(184, s);
        let h = px(179, s);
        let area = work(POINT {
            x: p.x + w / 2,
            y: p.y + h / 2,
        });
        let p = POINT {
            x: p.x.clamp(area.left, (area.right - w).max(area.left)),
            y: p.y.clamp(area.top, (area.bottom - h).max(area.top)),
        };
        pos(self.pet, p, w, h, self.prefs.pin);
        if self.placement.is_some() {
            self.position_result(false)?
        }
        Ok(())
    }
    fn park_pet(&mut self) -> Result<()> {
        let r = window(self.pet);
        let area = work(POINT {
            x: (r.left + r.right) / 2,
            y: (r.top + r.bottom) / 2,
        });
        let edge = Edge::nearest(r, area, px(14, self.k));
        if let Some(side) = edge {
            self.move_pet(side.align(r, area, r.right - r.left, r.bottom - r.top))?;
        }
        self.dock.park(edge, Instant::now(), cursor());
        Ok(())
    }
    fn refit_pet(&mut self) -> Result<()> {
        let r = window(self.pet);
        let k = self.pet_scale();
        let p = if let Some(edge) = self.dock.edge {
            let area = work(POINT {
                x: (r.left + r.right) / 2,
                y: (r.top + r.bottom) / 2,
            });
            edge.align(r, area, px(184, k), px(179, k))
        } else {
            POINT {
                x: r.left,
                y: r.top,
            }
        };
        self.move_pet(p)?;
        if self.motion.is_some() {
            self.paint_pet()?;
        }
        Ok(())
    }
    fn stop_motion(&mut self) {
        self.motion = None;
        self.set_motion_timer(0);
        if self.drag.take().is_some() {
            unsafe {
                if GetCapture() == self.pet {
                    ReleaseCapture();
                }
            }
        }
    }
    fn set_motion_timer(&mut self, ms: u32) {
        if ms == self.motion_interval {
            return;
        }
        unsafe {
            if ms == 0 {
                KillTimer(self.pet, MOTION_TIMER);
            } else if SetTimer(self.pet, MOTION_TIMER, ms, None) == 0 {
                return;
            }
        }
        self.motion_interval = ms;
    }
    fn sample_motion(&mut self) -> bool {
        let Some(motion) = &mut self.motion else {
            return false;
        };
        let now = Instant::now();
        let idle = self.job.is_none() && self.ocr.is_none() && self.placement.is_none();
        let old_amount = self.dock.amount;
        let dock_ms = self
            .dock
            .sample(now, idle && self.drag.is_none(), motion.enabled());
        if self.dock.amount > 0. {
            self.set_motion_timer(dock_ms);
            return old_amount != self.dock.amount;
        }
        let previous = motion.pose;
        let ms = motion.sample(now, idle, self.drag.as_ref().is_some_and(|d| d.moved));
        let changed = motion.pose != previous || old_amount > 0.;
        self.set_motion_timer(match (ms, dock_ms) {
            (0, n) | (n, 0) => n,
            (a, b) => a.min(b),
        });
        changed
    }
    fn animate(&mut self) -> Result<()> {
        if self.sample_motion() {
            self.draw_pet()?;
        }
        Ok(())
    }
    fn paint_pet(&mut self) -> Result<()> {
        self.sample_motion();
        self.draw_pet()
    }
    fn draw_pet(&self) -> Result<()> {
        let state = if let Some(stage) = self.chat {
            match stage {
                ChatStage::Question if self.processing => Pet::Processing,
                ChatStage::Question if self.begin.is_none() => Pet::Opening,
                ChatStage::Question => Pet::Question,
                ChatStage::Thinking => Pet::Thinking,
                ChatStage::Music(i, n, label) => Pet::Music(i, n, label),
                ChatStage::Synthesizing => Pet::Synthesizing,
                ChatStage::Speaking => Pet::Speaking,
                ChatStage::Answered | ChatStage::NoAudio(_) => Pet::Answered,
                ChatStage::Failed if self.v.auth == Auth::Rejected => Pet::CheckKey,
                ChatStage::Failed => Pet::Idle,
            }
        } else if self.processing {
            Pet::Processing
        } else if self.begin.is_some() {
            Pet::Recording
        } else if self.job.is_some() {
            Pet::Opening
        } else if self.is_standalone() {
            Pet::TextTranslation
        } else if self.placement.is_some() {
            self.feedback.pet()
        } else {
            Pet::Idle
        };
        let elapsed = self.begin.unwrap_or(self.started).elapsed();
        let pose = self.motion.as_ref().map(|m| m.pose).unwrap_or_default();
        let c = if let Some(edge) = self.dock.edge
            && self.dock.amount > 0.
            && state == Pet::Idle
        {
            Pet::peek(&self.art, self.pet_scale(), edge, self.dock.amount)
        } else {
            state.paint(&self.art, self.pet_scale(), elapsed, self.demo, pose)
        }
        .ok_or(FAILURE)?;
        if !c.finish().ok_or(FAILURE)?.layered(self.pet) {
            return Err(FAILURE);
        }
        Ok(())
    }
    fn begin_popup(&mut self) {
        if !self.motion.as_ref().is_some_and(Motion::enabled) {
            return;
        }
        unsafe {
            if SetTimer(self.bubble, POPUP_TIMER, 16, None) == 0 {
                return;
            }
            let style = GetWindowLongW(self.bubble, GWL_EXSTYLE);
            SetWindowLongW(self.bubble, GWL_EXSTYLE, style | WS_EX_LAYERED as i32);
        }
        self.popup = Some(Instant::now());
        self.advance_popup();
    }
    fn advance_popup(&mut self) {
        let (Some(start), Some(p)) = (self.popup, self.placement) else {
            return;
        };
        let ms = start.elapsed().as_millis() as u64;
        if ms >= POPUP_MS {
            self.end_popup();
            return;
        }
        let (offset, alpha) = popup_frame(ms);
        let dy = (offset * self.k).round() as i32;
        unsafe {
            if SetLayeredWindowAttributes(self.bubble, 0, alpha, LWA_ALPHA) == 0 {
                self.end_popup();
                return;
            }
            SetWindowPos(
                self.bubble,
                null_mut(),
                p.x,
                p.y + if p.layout.below { -dy } else { dy },
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    fn end_popup(&mut self) {
        if self.popup.take().is_none() {
            return;
        }
        unsafe {
            KillTimer(self.bubble, POPUP_TIMER);
            let style = GetWindowLongW(self.bubble, GWL_EXSTYLE);
            SetWindowLongW(self.bubble, GWL_EXSTYLE, style & !(WS_EX_LAYERED as i32));
            if let Some(p) = self.placement {
                SetWindowPos(
                    self.bubble,
                    null_mut(),
                    p.x,
                    p.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            RedrawWindow(
                self.bubble,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME,
            );
        }
    }
    fn position_document(&mut self, refresh: bool) -> Result<()> {
        let mut area = RECT::default();
        unsafe {
            GetClientRect(self.bubble, &mut area);
        }
        let w = (area.right as f32 / self.k).ceil() as i32;
        let h = (area.bottom as f32 / self.k).ceil() as i32;
        if w < 300 || h < 156 {
            return Ok(());
        }
        let layout = Bubble {
            width: w,
            editor_height: h - 132,
            below: false,
            document: true,
            truncated: self.truncated,
        };
        let next = Placement {
            layout,
            x: 0,
            y: 0,
            tip: 0,
        };
        let resize = self.placement != Some(next);
        self.placement = Some(next);
        if resize {
            let [x, y, w, h] = layout.editor().map(|n| px(n, self.k));
            unsafe {
                MoveWindow(self.editor, x, y, w, h, 1);
            }
        }
        if resize || refresh {
            self.result_view(true)?;
        }
        Ok(())
    }
    fn position_result(&mut self, refresh: bool) -> Result<()> {
        if self.in_document {
            return self.position_document(refresh);
        }
        self.end_popup();
        let pet = window(self.pet);
        let area = work(POINT {
            x: (pet.left + pet.right) / 2,
            y: (pet.top + pet.bottom) / 2,
        });
        let k = self.k;
        let previous = self.placement;
        let width = Placement::width(area, k);
        // Set the native wrapping width before asking EDIT how many rows it needs.
        if previous.is_none_or(|p| p.layout.width != width) {
            unsafe {
                MoveWindow(
                    self.editor,
                    px(29, k),
                    px(61, k),
                    px(width - 58, k),
                    px(48, k),
                    0,
                );
            }
        }
        let count = || unsafe { SendMessageW(self.editor, EM_GETLINECOUNT, 0, 0) as i32 };
        let lines = count();
        let mut next = Placement::fit(pet, area, k, lines, self.line_height);
        let overflow = lines * self.line_height > px(next.layout.editor_height, k);
        let scrollbar = unsafe { GetWindowLongW(self.editor, GWL_STYLE) as u32 & WS_VSCROLL != 0 };
        if overflow != scrollbar {
            unsafe {
                ShowScrollBar(self.editor, SB_VERT, overflow as _);
            }
            // Toggling the scrollbar changes the available line width.
            next = Placement::fit(pet, area, k, count(), self.line_height);
        }
        next.layout.truncated = self.truncated;
        let b = next.layout;
        let resize = previous.is_none_or(|p| p.layout != b);
        self.placement = Some(next);
        if previous != Some(next) {
            pos(
                self.bubble,
                POINT {
                    x: next.x,
                    y: next.y,
                },
                px(b.width, k),
                px(b.height(), k),
                self.prefs.pin,
            );
        }
        if resize || previous.is_some_and(|p| p.tip != next.tip) {
            next.shape(self.bubble, k)?;
        }
        if resize {
            let [x, y, w, h] = b.editor().map(|n| px(n, k));
            unsafe {
                MoveWindow(self.editor, x, y, w, h, 1);
                SendMessageW(self.editor, EM_SCROLLCARET, 0, 0);
            }
        }
        if resize || refresh {
            // A one-line translation can add tabs without changing the bubble size.
            let new_tabs = self
                .translation
                .as_ref()
                .is_some_and(|t| t.output.is_some())
                && action(self.bubble, Original as usize).is_none();
            self.result_view(resize || new_tabs)?;
        }
        Ok(())
    }
    fn result_view(&self, reset: bool) -> Result<()> {
        let Some(p) = self.placement else {
            return Ok(());
        };
        render(
            self.bubble,
            Layout::bubble(
                self.k,
                self.hover,
                p.layout,
                self.feedback,
                self.translation.as_ref().map(Translation::view),
                self.chat,
            )
            .ok_or(FAILURE)?,
            self.k,
            reset,
        )
    }
    fn finish(&mut self, result: std::result::Result<String, String>) -> Result<()> {
        let music = matches!(self.chat, Some(ChatStage::Music(..)));
        self.job = None;
        self.begin = None;
        self.processing = false;
        self.timer();
        if let Some(stage) = self.chat {
            if matches!(stage, ChatStage::Speaking | ChatStage::Synthesizing) {
                self.chat = Some(match result {
                    _ if self.feedback == Feedback::MusicError => ChatStage::Failed,
                    Ok(_) => ChatStage::Answered,
                    Err(_) if self.v.auth == Auth::Rejected => {
                        ChatStage::NoAudio("合成失败，请检查 API Key")
                    }
                    Err(_) if stage == ChatStage::Speaking => {
                        ChatStage::NoAudio("播放失败，请检查输出设备")
                    }
                    Err(e) if e.contains("402") => ChatStage::NoAudio("余额不足，未能合成语音"),
                    Err(_) => ChatStage::NoAudio("语音合成失败，已保留文字"),
                });
                self.result_view(false)?;
                return self.paint_pet();
            }
            self.chat = Some(if result.is_ok() {
                ChatStage::Answered
            } else {
                ChatStage::Failed
            });
        }
        self.feedback = match &result {
            Err(_) if music => Feedback::MusicError,
            Err(_) if self.v.auth == Auth::Rejected => Feedback::Rejected,
            Err(_) if self.kind != Kind::Speech => Feedback::OcrError,
            Err(_) => Feedback::Error,
            Ok(_) => Feedback::Ready,
        };
        let msg = editor_text(&result.unwrap_or_else(|e| e));
        if self.chat.is_none()
            && !self.feedback.error()
            && self.prefs.auto_copy(self.kind)
            && !self.demo
            && !self.truncated
        {
            if let Some(rec) = CopyRecord::write(self.home, &msg) {
                log::info!("clipboard auto_copy ok");
                self.feedback = Feedback::Automatic;
                self.clipboard = self.prefs.erase.then_some(rec)
            } else {
                log::warn!("clipboard auto_copy failed");
                self.feedback = Feedback::Failed;
            }
        }
        if !self.feedback.error() && self.kind == Kind::Document {
            self.swap_pane();
        }
        self.open_bubble(Some(msg))
    }
    fn is_standalone(&self) -> bool {
        self.translation.as_ref().is_some_and(|t| t.standalone)
    }
    fn open_bubble(&mut self, recognized: Option<String>) -> Result<()> {
        let standalone = recognized.is_none();
        set_text(
            self.bubble,
            if self.in_document {
                "DictaPet · 文件识别"
            } else if self.chat.is_some() {
                "DictaPet · 语音聊天"
            } else if standalone {
                "DictaPet · 文字翻译"
            } else {
                "DictaPet · 识别结果"
            },
        );
        unsafe {
            SendMessageW(
                self.editor,
                EM_SETREADONLY,
                (self.feedback.error() || self.chat.is_some()) as _,
                0,
            );
        }
        set_text(self.editor, recognized.as_deref().unwrap_or_default());
        self.translation = if self.feedback.error() || self.chat.is_some() {
            None
        } else {
            Translation::for_bubble(&self.prefs, self.kind, recognized)
        };
        unsafe {
            SendMessageW(self.editor, EM_SETSEL, 0, 0);
        }
        self.hover = None;
        self.position_result(true)?;
        if let Some(motion) = &mut self.motion {
            motion.result(Instant::now(), !standalone && !self.feedback.error());
        }
        self.paint_pet()?;
        show(self.editor, true);
        if self.in_document {
            unsafe {
                ShowWindow(self.bubble, SW_RESTORE);
                SetForegroundWindow(self.bubble);
                SetFocus(self.editor);
            }
        } else {
            self.begin_popup();
            show(self.bubble, true);
        }
        Ok(())
    }
    fn clicked(&mut self) -> Result<()> {
        self.record(false)
    }
    fn chat_pressed(&mut self) -> Result<()> {
        if !self.chat_prefs.enabled
            || self.motion.is_none()
            || self.drag.is_some()
            || (self.job.is_some() && self.chat.is_none())
        {
            log::info!(
                "chat ignored enabled={} awake={} dragging={} busy={}",
                self.chat_prefs.enabled,
                self.motion.is_some(),
                self.drag.is_some(),
                self.job.is_some()
            );
            return Ok(());
        }
        self.record(true)
    }
    fn record(&mut self, chat: bool) -> Result<()> {
        if self.v.auth == Auth::Rejected && self.job.is_none() {
            log::warn!("recording blocked reason=auth_rejected");
            return self.launcher(true);
        }
        if self.processing {
            log::info!("recording ignored reason=processing");
            return Ok(());
        }
        if !chat && self.placement.is_some() && self.feedback == Feedback::OcrError {
            return self.start_ocr(self.kind);
        }
        if let Some(motion) = &mut self.motion {
            motion.tap(Instant::now());
        }
        if let Some(job) = self.job.as_mut() {
            job.stop();
            self.processing = true
        } else {
            self.dismiss();
            self.started = Instant::now();
            self.chat = chat.then_some(ChatStage::Question);
            let trace = chat && std::mem::take(&mut self.trace_next_chat);
            match Job::start(self.demo, chat, self.chat_prefs.clone(), trace) {
                Ok(job) => self.job = Some(job),
                Err(e) => {
                    log::error!("recording spawn_failed kind={:?}", e.kind());
                    return self.finish(Err("录音任务启动失败，请重试。".into()));
                }
            }
            self.timer();
        }
        self.paint_pet()
    }
    fn standalone_translation(&mut self) -> Result<()> {
        if self.job.is_some() || self.processing {
            return Ok(());
        }
        if !self
            .translation
            .as_ref()
            .is_some_and(Translation::should_resume)
        {
            self.dismiss();
            self.feedback = Feedback::Ready;
            self.open_bubble(None)?;
        }
        unsafe {
            SetForegroundWindow(self.bubble);
            SetFocus(self.editor);
        }
        Ok(())
    }
    fn show_translation_tab(&mut self) -> Result<()> {
        let Some(t) = &self.translation else {
            return Ok(());
        };
        self.timer();
        if text(self.editor) != t.current() {
            set_text(self.editor, t.current());
            unsafe {
                SendMessageW(self.editor, EM_SETSEL, 0, 0);
            }
        }
        self.feedback = Feedback::Ready;
        self.position_result(true)
    }
    fn tick(&mut self) -> Result<()> {
        if let Some(t) = &mut self.translation
            && let Some(request) = &t.pending
        {
            let result = match request.result.try_recv() {
                Ok(reply) => Some(reply),
                Err(TryRecvError::Disconnected) => Some(Err(Error::Cancelled)),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(reply) = result {
                // A native edit can arrive before its posted EDITOR_CHANGED.
                if t.edit(text(self.editor)) {
                    self.feedback = Feedback::Edited;
                    self.timer();
                    self.position_result(true)?;
                } else {
                    t.finish(reply);
                    self.show_translation_tab()?;
                }
            }
        }
        if let Some(probe) = &self.probe {
            let done = match probe.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(dictapet_rust::Error::Network(
                    "连接测试中断，请重试。".into(),
                ))),
            };
            if let Some(result) = done {
                self.stop_probe();
                if self.v.page == Page::Tools {
                    self.v.good = result.is_ok();
                    self.v.notice = match result {
                        Ok(()) => "洛雪已连接，已检测到点歌和搜索协议。".into(),
                        Err(e) => e.user_message().into(),
                    };
                    return self.refresh(false);
                }
                let status = if self.v.editing {
                    &mut self.v.draft_auth
                } else {
                    &mut self.v.auth
                };
                self.v.good = result.is_ok();
                self.v.notice = match result {
                    Ok(()) => {
                        *status = Auth::Verified;
                        if self.v.editing {
                            "新 Key 验证通过，请点击「保存设置」。".into()
                        } else {
                            "连接成功，当前 Key 已通过认证。".into()
                        }
                    }
                    Err(e) => {
                        *status = if e == dictapet_rust::Error::Unauthorized {
                            Auth::Rejected
                        } else {
                            Auth::Unknown
                        };
                        e.user_message().into()
                    }
                };
                self.refresh(false)?;
            }
        }
        if let Some(keys) = &self.keys {
            let key = match keys.try_recv() {
                Ok(k) => Some(k),
                Err(TryRecvError::Empty) => None,
                Err(_) => Some(Key::Failed),
            };
            if let Some(key) = key {
                self.v.key = key;
                self.keys = None;
                self.timer();
                if self.autostart {
                    if key.ready() {
                        self.wake()?;
                    } else {
                        self.launcher(true)?;
                    }
                    self.autostart = false;
                } else {
                    self.refresh(false)?
                }
            }
        }
        if let Some(request) = &self.ocr {
            let result = match request.result.try_recv() {
                Ok(r) => r,
                Err(TryRecvError::Empty) => return self.paint_pet(),
                Err(TryRecvError::Disconnected) => Err(Error::Ocr("识别任务中断，请重试。")),
            };
            self.ocr = None;
            match result {
                Ok(recognition) => {
                    if !self.demo {
                        self.v.auth = Auth::Verified;
                    }
                    self.truncated = recognition.truncated;
                    return self.finish(Ok(recognition.text));
                }
                Err(error) => {
                    if matches!(error, Error::Unauthorized | Error::Credential) {
                        self.v.auth = Auth::Rejected;
                    }
                    return self.finish(Err(error.user_message().into()));
                }
            }
        }
        while let Some(job) = &self.job {
            match job.events.try_recv() {
                Ok(Event::Ready) => {
                    self.begin = Some(Instant::now());
                }
                Ok(Event::Processing) => {
                    self.processing = true;
                }
                Ok(Event::Thinking) => self.chat = Some(ChatStage::Thinking),
                Ok(Event::Music(i, n, label)) => self.chat = Some(ChatStage::Music(i, n, label)),
                Ok(Event::Answer(reply)) => {
                    self.chat = Some(ChatStage::Synthesizing);
                    self.feedback = if reply.is_err() {
                        Feedback::MusicError
                    } else {
                        Feedback::Ready
                    };
                    self.open_bubble(Some(reply.unwrap_or_else(|reason| reason)))?;
                }
                Ok(Event::Speaking) => {
                    self.chat = Some(ChatStage::Speaking);
                    self.result_view(false)?;
                }
                Ok(Event::Authenticated(ok)) => {
                    self.v.auth = if ok { Auth::Verified } else { Auth::Rejected }
                }
                Ok(Event::Done(result)) => return self.finish(result),
                Err(TryRecvError::Disconnected) => {
                    log::error!("session disconnected");
                    return self.finish(Err("任务意外结束，请重试。".into()));
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if self.job.is_some() {
            self.paint_pet()?
        }
        Ok(())
    }

    fn stop_probe(&mut self) {
        if self.v.testing {
            self.v.notice.clear();
        }
        self.probe = None;
        self.v.testing = false;
        self.timer();
    }
    fn music_port(&self) -> Result<std::num::NonZeroU16> {
        let raw = text(self.port);
        raw.parse()
            .ok()
            .filter(|_| raw.len() <= 5 && raw.bytes().all(|c| c.is_ascii_digit()))
            .ok_or("请在工具中心输入 1 至 65535 之间的端口号。")
    }
    fn check_music(&mut self) -> Result<()> {
        if self.probe.is_some() {
            return Ok(());
        }
        self.v.good = false;
        self.v.notice = match self.music_port().and_then(|port| {
            if self.demo {
                return Err("离线演示不会访问洛雪音乐。");
            }
            Request::start("dictapet-lx-probe", crate::lxmusic::probe(port))
                .map_err(|_| "无法启动连接检查，请稍后重试。")
        }) {
            Ok(probe) => {
                self.probe = Some(probe);
                self.v.testing = true;
                self.timer();
                "正在读取洛雪播放状态…".into()
            }
            Err(message) => message.into(),
        };
        self.refresh(false)
    }
    fn test_key(&mut self) -> Result<()> {
        if self.probe.is_some() {
            return Ok(());
        }
        self.v.good = false;
        let raw = text(self.entry);
        let key = if self.demo {
            Err("离线演示不会联网或访问凭据。")
        } else if self.v.clear {
            Err("已选择清除，请先撤销再测试。")
        } else {
            entry_value(&raw).and_then(|s| {
                if !s.is_empty() {
                    return Ok(s.to_owned());
                }
                match store::resolve() {
                    Ok((source, key)) => {
                        self.keys = None;
                        self.timer();
                        if source != self.v.key {
                            self.v.auth = Auth::Unknown;
                        }
                        self.v.key = source;
                        if source == Key::Missing {
                            Err("请先输入 DeepSeek API Key。")
                        } else {
                            Ok(key)
                        }
                    }
                    Err(_) => {
                        self.keys = None;
                        self.timer();
                        self.v.key = Key::Failed;
                        self.v.auth = Auth::Unknown;
                        Err("无法读取凭据管理器，请稍后重试。")
                    }
                }
            })
        };
        self.v.notice = match key.and_then(|key| {
            Request::start("dictapet-key-test", async move {
                dictapet_rust::test_connection(&key).await
            })
            .map_err(|_| "无法启动连接测试，请稍后重试。")
        }) {
            Ok(probe) => {
                self.probe = Some(probe);
                self.v.testing = true;
                self.timer();
                "正在验证 API Key，不会上传录音。".into()
            }
            Err(msg) => msg.into(),
        };
        self.refresh(false)
    }
    fn register(&self, id: i32, s: Shortcut) -> bool {
        let registered =
            unsafe { RegisterHotKey(self.pet, id, s.modifiers | MOD_NOREPEAT, s.key) != 0 };
        if !registered {
            let code = unsafe { GetLastError() };
            log::warn!(
                "hotkey registration_failed chat={} code={code}",
                id == CHAT_HOTKEY
            );
        }
        registered
    }
    fn release_key(&mut self) {
        if self.chat_hotkey {
            unsafe {
                UnregisterHotKey(self.pet, CHAT_HOTKEY);
            }
            self.chat_hotkey = false;
        }
        if self.hotkey {
            unsafe {
                UnregisterHotKey(self.pet, HOTKEY);
            }
            self.hotkey = false;
        }
    }
    fn key_input(&mut self, key: u16) -> Result<()> {
        if matches!(key, VK_CONTROL | VK_MENU | VK_SHIFT) {
            return Ok(());
        }
        if key == VK_ESCAPE || key == VK_TAB {
            self.v.record_key = false;
            self.v.notice.clear();
            return self.refresh(false);
        }
        let down = |vk: u16| unsafe { GetKeyState(vk as i32) < 0 };
        let modifiers = ((down(VK_CONTROL) as u32) * MOD_CONTROL)
            | ((down(VK_MENU) as u32) * MOD_ALT)
            | ((down(VK_SHIFT) as u32) * MOD_SHIFT);
        self.v.notice = if let Some(s) = Shortcut::new(modifiers, key as u32) {
            self.v.record_key = false;
            if self.v.page == Page::Chat {
                self.v.chat.shortcut = Some(s);
            } else {
                self.v.draft.shortcut = Some(s);
            }
            match (s.modifiers, s.key) {
                (MOD_CONTROL, 84) => "Ctrl+T 会占用浏览器的新建标签页快捷键。",
                (MOD_CONTROL, 82) => "Ctrl+R 会占用浏览器的刷新快捷键。",
                _ => "保存后在桌宠唤醒时生效，可能覆盖其他软件的快捷键。",
            }
        } else {
            "请按 Ctrl 或 Alt 加字母、数字，或使用功能键。Esc 取消。"
        }
        .into();
        self.refresh(false)
    }
    fn start_ocr(&mut self, kind: Kind) -> Result<()> {
        if self.motion.is_none() || self.job.is_some() || self.processing || self.drag.is_some() {
            return Ok(());
        }
        if self.v.auth == Auth::Rejected || !self.v.key.ready() {
            return self.launcher(true);
        }
        self.end_popup();
        log::info!("ocr selecting kind={kind:?}");
        let source = match kind {
            Kind::Speech => return Ok(()),
            Kind::Screenshot => {
                show(self.bubble, false);
                show(self.pet, false);
                let result = snip::screenshot(self.demo);
                show(self.pet, true);
                if self.placement.is_some() && !matches!(result, Ok(Some(_))) {
                    show(self.bubble, true);
                }
                result
            }
            Kind::Document => snip::pick(self.pet, false, self.demo).map(|p| p.map(Source::File)),
        };
        let source = match source {
            Ok(Some(input)) => input,
            Ok(None) => {
                log::info!("ocr selection_cancelled");
                return Ok(());
            }
            Err(e) => {
                log::warn!("ocr selection_failed kind={kind:?} reason={e}");
                unsafe {
                    MessageBoxW(
                        self.pet,
                        wide(e).as_ptr(),
                        wide("DictaPet").as_ptr(),
                        MB_ICONWARNING,
                    );
                }
                return Ok(());
            }
        };
        self.dismiss();
        self.kind = kind;
        self.processing = true;
        self.started = Instant::now();
        let demo = self.demo;
        let task = async move {
            if demo {
                let text = match source {
                    Source::Region(pixels) => format!(
                        "【离线演示 · 截图识别】{} × {} 像素\nThe quick brown fox jumps over the lazy dog.",
                        pixels.width(),
                        pixels.height()
                    ),
                    Source::File(_) => {
                        "【离线演示 · 文件识别】\n第一页示例文字。\n\n第二页示例文字。".into()
                    }
                };
                tokio::time::sleep(std::time::Duration::from_millis(550)).await;
                return Ok(Recognition {
                    text,
                    truncated: false,
                });
            }
            let (_, key) = store::resolve().map_err(|_| Error::Credential)?;
            ocr::recognize(&key, source).await
        };
        match Request::start("dictapet-ocr", task) {
            Ok(request) => self.ocr = Some(request),
            Err(_) => return self.finish(Err("无法启动识别，请稍后重试。".into())),
        }
        self.timer();
        self.paint_pet()
    }
    fn save(&mut self) -> Result<()> {
        self.v.good = false;
        self.stop_probe();
        self.v.chat.style = text(self.style).trim().to_owned();
        match self.music_port() {
            Ok(port) => self.v.chat.tools.port = port,
            Err(message) => {
                log::warn!("settings invalid_port");
                self.v.notice = message.into();
                return self.refresh(false);
            }
        }
        let chat_key = self.v.chat.active_key();
        if chat_key.is_some() && chat_key == self.v.draft.shortcut {
            log::warn!("settings duplicate_shortcut");
            self.v.notice = "聊天与识别快捷键重复，请更换或清空其中一个。".into();
            return self.refresh(false);
        }
        let mut unavailable = Vec::new();
        for (id, shortcut, old, label) in [
            (HOTKEY, self.v.draft.shortcut, self.prefs.shortcut, "识别"),
            (CHAT_HOTKEY, chat_key, self.chat_prefs.active_key(), "聊天"),
        ] {
            let Some(s) = shortcut else { continue };
            if self.register(id, s) {
                unsafe {
                    UnregisterHotKey(self.pet, id);
                }
            } else if shortcut != old {
                self.v.notice = format!("{label}快捷键已被占用或无法注册，请更换或清空。");
                return self.refresh(false);
            } else {
                unavailable.push(format!("{label}键 {}", s.label()));
            }
        }
        let warning = (!unavailable.is_empty())
            .then(|| format!("{} 被占用，可改键或使用右键菜单。", unavailable.join("、")));
        if self.demo {
            self.chat_prefs = self.v.chat.clone();
            self.prefs.shortcut = self.v.draft.shortcut;
            self.prefs.file_shortcut = self.v.draft.file_shortcut;
            self.prefs.auto = self.v.draft.auto;
            self.prefs.translation = self.v.draft.translation;
            self.prefs.language = self.v.draft.language;
            self.v.notice =
                warning.unwrap_or_else(|| "设置仅本次演示有效，演示不会访问洛雪。".into());
            return self.refresh(false);
        }
        if self.v.chat != self.chat_prefs {
            if let Err(e) = self.v.chat.save() {
                log::warn!("settings chat_save_failed kind={:?}", e.kind());
                self.v.notice = format!(
                    "聊天和工具偏好保存失败（{}），请检查文件权限。",
                    store::short_error(&e)
                );
                return self.refresh(false);
            }
            self.chat_prefs = self.v.chat.clone();
            if !self.chat_prefs.enabled || !self.chat_prefs.tools.allows_music() {
                self.trace_next_chat = false;
            }
            log::info!(
                "settings chat={} tools={} lxmusic={} recording={:?}",
                self.chat_prefs.enabled,
                self.chat_prefs.tools.enabled,
                self.chat_prefs.tools.lxmusic,
                self.chat_prefs.tools.recording
            );
        }
        self.keys = None;
        self.timer();
        let raw = text(self.entry);
        let clear = self.v.clear;
        // Persist independently. Neither a registry failure nor a bad key blocks the other.
        let key_result = if clear { Ok("") } else { entry_value(&raw) }
            .map_err(|_| "新 Key 未保存，请检查长度或无效字符".to_owned())
            .and_then(|key| {
                store::change(key, clear)
                    .map_err(|e| format!("无法确认密钥更改（{}）", store::short_error(&e)))
            });
        let prefs_result = self.v.draft.save();
        let autostart_result =
            if prefs_result.is_ok() && self.v.draft.autostart != self.prefs.autostart {
                autostart::set_enabled(self.v.draft.autostart)
            } else {
                Ok(())
            };
        if prefs_result.is_ok() {
            let resized = self.prefs.size != self.v.draft.size;
            if resized {
                self.art = pet_art(pet_scale(self.k, self.v.draft.size))?;
            }
            if autostart_result.is_err() {
                self.v.draft.autostart = self.prefs.autostart;
            }
            self.prefs = self.v.draft;
            self.refit_pet()?;
            if resized && self.dock.edge.is_some() {
                let r = window(self.pet);
                store::save_position(r.left, r.top);
            }
        }
        let key_ok = key_result.is_ok();
        let msg = match key_result {
            Err(msg) => {
                let current = Key::check();
                if current != self.v.key || clear || entry_value(&raw).is_ok() {
                    self.v.auth = Auth::Unknown;
                }
                self.v.key = current;
                msg
            }
            Ok(source) => {
                let message = if clear {
                    self.v.auth = Auth::Unknown;
                    if source == Key::Env {
                        "已清除本机 Key，现使用环境变量"
                    } else {
                        "已清除本机 Key"
                    }
                } else if !raw.is_empty() {
                    self.v.auth = self.v.draft_auth;
                    match self.v.auth {
                        Auth::Verified => "新 Key 已保存并通过认证",
                        Auth::Rejected => "Key 已保存，但认证失败（401）",
                        Auth::Unknown => "Key 已保存，尚未验证",
                    }
                } else if source == Key::Missing {
                    self.v.auth = Auth::Unknown;
                    "尚未配置 API Key"
                } else {
                    if source != self.v.key {
                        self.v.auth = Auth::Unknown;
                    }
                    "已沿用当前 Key"
                };
                self.v.key = source;
                self.v.editing = false;
                self.v.draft_auth = Auth::Unknown;
                self.v.clear = false;
                self.v.reveal = false;
                set_text(self.entry, "");
                unsafe {
                    EnableWindow(self.entry, 1);
                    SendMessageW(self.entry, EM_SETPASSWORDCHAR, 0x25cf, 0);
                }
                message.to_owned()
            }
        };
        if !self.v.key.ready() || self.v.auth == Auth::Rejected {
            self.v.running = false;
        }
        let prefs_ok = prefs_result.is_ok() && autostart_result.is_ok();
        let level = if key_ok && prefs_ok {
            log::Level::Info
        } else {
            log::Level::Warn
        };
        log::log!(
            level,
            "settings save credential_ok={key_ok} preferences_ok={} autostart_ok={}",
            prefs_result.is_ok(),
            autostart_result.is_ok()
        );
        self.v.good =
            key_ok && prefs_ok && self.v.auth != Auth::Rejected && (clear || self.v.key.ready());
        self.v.notice = match (prefs_result, autostart_result) {
            (Ok(()), Ok(())) => format!("{msg}。偏好已保存。"),
            (Err(e), _) => format!("{msg}。\n偏好未保存（{}）。", store::short_error(&e)),
            (_, Err(e)) => format!(
                "{msg}。\n偏好已保存，但开机自启动未更新（{}）。",
                store::short_error(&e)
            ),
        };
        if let Some(warning) = warning
            && prefs_ok
        {
            self.v.good = false;
            self.v.notice.push('\n');
            self.v.notice.push_str(&warning);
        }
        self.refresh(true)
    }
    fn stop_slide(&mut self) {
        if self.v.slide.take().is_some() {
            unsafe {
                KillTimer(self.home, SWITCH_TIMER);
            }
        }
    }
    fn do_action(&mut self, id: Action) -> Result<()> {
        self.v.record_key = false;
        match id {
            GeneralTab | ChatTab | ToolsTab => {
                self.stop_slide();
                self.stop_probe();
                self.v.page = match id {
                    ChatTab => Page::Chat,
                    ToolsTab => Page::Tools,
                    _ => Page::General,
                };
                self.v.notice.clear();
                self.hover = None;
                self.refresh(true)?;
                unsafe {
                    SetFocus(GetDlgItem(self.home, id as i32));
                }
                return Ok(());
            }
            EnableChat => self.v.chat.enabled ^= true,
            EnableTools => self.v.chat.tools.enabled ^= true,
            EnableMusic => self.v.chat.tools.lxmusic ^= true,
            LaunchMusic => self.v.chat.tools.auto_launch ^= true,
            SpeakMusic => self.v.chat.tools.speak ^= true,
            CheckMusic => return self.check_music(),
            RecordIgnore => self.v.chat.tools.recording = Recording::Ignore,
            RecordLower => self.v.chat.tools.recording = Recording::Lower,
            RecordPause => self.v.chat.tools.recording = Recording::Pause,
            Stella => self.v.chat.voice = Voice::Stella,
            Tide => self.v.chat.voice = Voice::Tide,
            StylePreset => {
                if let Some(s) = choose_style(self.home, &text(self.style)) {
                    set_text(self.style, s);
                    unsafe {
                        SetFocus(self.style);
                        SendMessageW(self.style, EM_SETSEL, s.encode_utf16().count(), -1);
                    }
                }
            }
            EditPrompt => {
                self.v.good = false;
                self.v.notice = if self.demo {
                    "离线演示不会创建提示词文件。".into()
                } else if let Err(e) = store::edit_prompt() {
                    log::warn!("prompt open_failed kind={:?}", e.kind());
                    format!("无法打开提示词（{}）。", store::short_error(&e))
                } else {
                    self.v.good = true;
                    "请用 UTF-8 保存，删除文件可恢复内置提示词。".into()
                };
                return self.refresh(false);
            }
            RecordKey => {
                self.stop_probe();
                self.v.record_key = true;
                self.v.good = false;
                self.v.notice = "按下组合键，Esc 取消。保存设置后生效。".into();
                unsafe {
                    SetFocus(GetDlgItem(self.home, RecordKey as i32));
                }
                return self.refresh(false);
            }
            ClearKey if self.v.page == Page::Chat => self.v.chat.shortcut = None,
            ClearKey => self.v.draft.shortcut = None,
            AutoKind | TranslateKind | ShortcutTarget => {
                self.stop_slide();
                let current = match id {
                    AutoKind => self.v.auto_kind,
                    TranslateKind => self.v.translate_kind,
                    _ => self.v.draft.shortcut_kind(),
                };
                if let Some(kind) = choose_kind(self.home, id, current) {
                    match id {
                        AutoKind => self.v.auto_kind = kind,
                        TranslateKind => self.v.translate_kind = kind,
                        _ => self.v.draft.file_shortcut = kind == Kind::Document,
                    }
                }
            }
            Export => {
                if !self.in_document {
                    return Ok(());
                }
                let result = snip::pick(self.bubble, true, self.demo).and_then(|path| {
                    if let Some(path) = path {
                        std::fs::write(path, text(self.editor))
                            .map_err(|_| "导出失败，请检查文件路径及写入权限。")?;
                        log::info!("document exported");
                    } else {
                        log::info!("document export_cancelled");
                    }
                    Ok(())
                });
                if let Err(e) = result {
                    log::warn!("document export_failed");
                    unsafe {
                        MessageBoxW(
                            self.bubble,
                            wide(e).as_ptr(),
                            wide("DictaPet").as_ptr(),
                            MB_ICONWARNING,
                        );
                    }
                }
                return Ok(());
            }
            Start => {
                if self.v.auth == Auth::Rejected {
                    return self.launcher(true);
                }
                return match self.v.key {
                    Key::Pending => Ok(()),
                    Key::Failed => {
                        self.check();
                        self.refresh(false)
                    }
                    Key::Missing => self.launcher(true),
                    _ => self.wake(),
                };
            }
            Settings | Options | Back => {
                self.v.notice.clear();
                return self.launcher(!self.v.settings);
            }
            Hide => {
                self.v.running = false;
                return self.launcher(false);
            }
            Minimize => unsafe {
                self.cancel();
                ShowWindow(self.home, SW_MINIMIZE);
                return Ok(());
            },
            Close => {
                if self.v.running && self.v.key.ready() {
                    return self.wake();
                }
                unsafe { PostQuitMessage(0) }
                return Ok(());
            }
            Reveal => {
                self.v.reveal = !self.v.reveal;
                unsafe {
                    SendMessageW(
                        self.entry,
                        EM_SETPASSWORDCHAR,
                        if self.v.reveal { 0 } else { 0x25cf },
                        0,
                    );
                }
                invalidate(self.entry)
            }
            Clear => {
                self.stop_probe();
                self.v.clear = !self.v.clear;
                unsafe {
                    EnableWindow(self.entry, (!self.v.clear) as _);
                }
            }
            Small | Medium | Large => self.v.draft.size = id as usize - Small as usize,
            Pin => self.v.draft.pin ^= true,
            Autostart => self.v.draft.autostart ^= true,
            Auto => self.v.draft.toggle_auto(self.v.auto_kind),
            Erase => self.v.draft.erase ^= true,
            EnableTranslation => self.v.draft.toggle_translation(self.v.translate_kind),
            ChooseLanguage if self.v.settings => {
                if let Some(language) = choose_language(self.home, self.v.draft.language) {
                    self.v.draft.language = language;
                }
            }
            ChooseLanguage | Translate | Original | Translated => {
                let Some(t) = &mut self.translation else {
                    return Ok(());
                };
                t.edit(text(self.editor));
                match id {
                    ChooseLanguage => {
                        if let Some(language) = choose_language(self.bubble, t.language) {
                            t.change_language(language);
                        }
                    }
                    Translate => t.start(self.demo),
                    Original | Translated if t.output.is_some() => {
                        t.show_output = id == Translated;
                        return self.show_translation_tab();
                    }
                    _ => return Ok(()),
                }
                self.timer();
                return self.result_view(false);
            }
            Save => return self.save(),
            Test => return self.test_key(),
            Dismiss => {
                self.dismiss();
                self.dock.leave(Instant::now(), cursor());
                return self.paint_pet();
            }
            Copy => {
                if self.placement.is_none() || self.feedback.error() {
                    return Ok(());
                }
                let content = text(self.editor);
                self.feedback = if content.is_empty() {
                    Feedback::Empty
                } else if self.demo {
                    Feedback::Demo
                } else if CopyRecord::write(self.home, &content).is_some() {
                    self.clipboard = None;
                    Feedback::Copied
                } else {
                    Feedback::Failed
                };
                log::info!("clipboard manual_copy result={:?}", self.feedback);
                return self.result_view(false);
            }
        }
        self.v.notice.clear();
        if matches!(
            id,
            Pin | Autostart
                | Auto
                | Erase
                | EnableTranslation
                | EnableChat
                | EnableTools
                | EnableMusic
                | LaunchMusic
                | SpeakMusic
        ) {
            // The visual transition must never reschedule the audio or connection poll.
            if unsafe { SetTimer(self.home, SWITCH_TIMER, 16, None) } != 0 {
                self.v.slide = Some((id, Instant::now()));
            }
        }
        self.refresh(false)
    }
    fn menu(&mut self) -> Result<()> {
        unsafe {
            let p = cursor();
            let m = CreatePopupMenu();
            if m.is_null() {
                return Ok(());
            }
            let busy = self.job.is_some() || self.processing;
            let label = |kind: Kind| {
                let mut s = kind.label().to_string();
                if kind == Kind::Document {
                    s.push('…');
                }
                if kind == self.prefs.shortcut_kind()
                    && let Some(key) = self.prefs.shortcut
                {
                    s.push('\t');
                    s.push_str(&key.label());
                    if !self.hotkey {
                        s.push_str("（不可用）");
                    }
                }
                s
            };
            let screenshot = label(Kind::Screenshot);
            let document = label(Kind::Document);
            let mut chat_label = match (self.chat, self.processing) {
                (Some(_), true) => "取消语音聊天",
                (Some(ChatStage::Question), false) => "停止录音并发送",
                _ => "语音聊天",
            }
            .to_owned();
            if !self.processing
                && let Some(s) = self.chat_prefs.active_key()
            {
                chat_label.push('\t');
                chat_label.push_str(&s.label());
                if !self.chat_hotkey {
                    chat_label.push_str("（不可用）");
                }
            }
            for (id, s) in [
                (
                    5,
                    if busy {
                        "文字翻译（任务中不可用）"
                    } else {
                        "文字翻译"
                    },
                ),
                (8, chat_label.as_str()),
                (6, screenshot.as_str()),
                (7, document.as_str()),
                (1, "打开启动台"),
                (
                    2,
                    if busy {
                        "设置（任务中不可用）"
                    } else {
                        "设置…"
                    },
                ),
                (3, "收起桌宠"),
                (9, "打开日志文件夹"),
                (
                    10,
                    if self.trace_next_chat {
                        "取消下次聊天详细日志"
                    } else {
                        "仅记录下次聊天详情…"
                    },
                ),
                (4, "退出 DictaPet"),
            ] {
                if id == 8 && !self.chat_prefs.enabled {
                    continue;
                }
                if id == 10
                    && (self.demo
                        || !self.chat_prefs.enabled
                        || !self.chat_prefs.tools.allows_music())
                {
                    continue;
                }
                if id == 1 || id == 4 {
                    AppendMenuW(m, MF_SEPARATOR, 0, null());
                }
                AppendMenuW(
                    m,
                    if (matches!(id, 2 | 5..=7) || (id == 8 && self.chat.is_none())) && busy {
                        MF_GRAYED
                    } else {
                        MF_STRING
                    },
                    id,
                    wide(s).as_ptr(),
                );
            }
            SetForegroundWindow(self.pet);
            let id = TrackPopupMenu(
                m,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                p.x,
                p.y,
                0,
                self.pet,
                null(),
            );
            DestroyMenu(m);
            match id {
                5 => self.standalone_translation(),
                6 => self.start_ocr(Kind::Screenshot),
                7 => self.start_ocr(Kind::Document),
                8 if self.processing => self.do_action(Dismiss),
                8 => self.chat_pressed(),
                1 => self.launcher(false),
                2 => self.launcher(true),
                3 => self.do_action(Hide),
                10 => {
                    self.trace_next_chat = !self.trace_next_chat && MessageBoxW(
                        self.pet,
                        wide("下一次语音聊天的识别原文和音乐指令参数会写入本机日志，可能包含私人内容。记录一次后自动关闭，已写入的内容会保留到日志轮换或手动删除。是否开启？").as_ptr(),
                        wide("DictaPet · 单次详细日志").as_ptr(),
                        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                    ) == IDYES;
                    Ok(())
                }
                9 => {
                    if !diagnostics::open_folder(self.pet) {
                        MessageBoxW(
                            self.pet,
                            wide("无法打开日志文件夹，请检查本机目录权限。").as_ptr(),
                            wide("DictaPet").as_ptr(),
                            MB_ICONWARNING,
                        );
                    }
                    Ok(())
                }
                4 => {
                    PostQuitMessage(0);
                    Ok(())
                }
                _ => Ok(()),
            }
        }
    }
    fn pet_event(&mut self, m: &MSG) -> Result<bool> {
        unsafe {
            match m.message {
                WM_LBUTTONDOWN => {
                    let r = window(self.pet);
                    self.drag = Some(PetDrag {
                        start: mouse_position(m),
                        origin: POINT {
                            x: r.left,
                            y: r.top,
                        },
                        moved: false,
                    });
                    SetCapture(self.pet);
                    self.animate()?;
                }
                WM_TIMER if m.wParam == MOTION_TIMER => self.animate()?,
                CAPTURE_LOST => {
                    if GetCapture() != self.pet && self.drag.take().is_some() {
                        self.park_pet()?;
                        self.paint_pet()?
                    }
                }
                WM_MOUSELEAVE => {
                    self.dock.leave(Instant::now(), cursor());
                    if let Some(motion) = &mut self.motion {
                        motion.hovered = false;
                        self.animate()?;
                    }
                }
                WM_MOUSEMOVE => {
                    let reveal = self.drag.is_none() && self.dock.hover(mouse_position(m));
                    if let Some(motion) = &mut self.motion
                        && !motion.hovered
                    {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as _,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.pet,
                            dwHoverTime: 0,
                        };
                        motion.hovered = TrackMouseEvent(&mut track) != 0;
                        if !motion.hovered {
                            self.dock.leave(Instant::now(), cursor());
                        }
                        self.animate()?;
                    } else if reveal {
                        self.animate()?;
                    }
                    if let Some(d) = &mut self.drag {
                        let p = mouse_position(m);
                        let dx = p.x - d.start.x;
                        let dy = p.y - d.start.y;
                        d.moved |= dx.abs() + dy.abs() > 5;
                        if d.moved {
                            let p = POINT {
                                x: d.origin.x + dx,
                                y: d.origin.y + dy,
                            };
                            if let Some(motion) = &mut self.motion {
                                motion.drag(dx as f32 / pet_scale(self.k, self.prefs.size));
                            }
                            self.move_pet(p)?;
                            // Move the window immediately, but coalesce rapid tilt changes.
                            if self.motion_interval != TRANSITION_MS {
                                self.animate()?;
                            }
                        }
                    }
                }
                WM_LBUTTONUP => {
                    if let Some(d) = self.drag.take() {
                        ReleaseCapture();
                        if !d.moved {
                            self.clicked()?
                        } else {
                            self.park_pet()?;
                            self.paint_pet()?;
                            if !self.demo {
                                let r = window(self.pet);
                                store::save_position(r.left, r.top)
                            }
                        }
                    }
                }
                WM_RBUTTONUP => self.menu()?,
                WM_KEYDOWN if m.lParam & (1 << 30) == 0 => match m.wParam as u16 {
                    VK_RETURN | VK_SPACE => self.clicked()?,
                    VK_APPS => self.menu()?,
                    VK_ESCAPE if self.placement.is_some() || self.chat.is_some() => {
                        self.do_action(Dismiss)?
                    }
                    VK_ESCAPE => self.launcher(false)?,
                    _ => return Ok(false),
                },
                _ => return Ok(false),
            }
            Ok(true)
        }
    }
    fn handle(&mut self, m: &MSG) -> Result<bool> {
        unsafe {
            let h = m.hwnd;
            if h == self.other_pane.0 && matches!(m.message, QUIT | COMMAND) {
                return Ok(true);
            }
            if self.v.record_key {
                if GetFocus() != GetDlgItem(self.home, RecordKey as i32)
                    || m.message == WM_LBUTTONDOWN
                {
                    self.v.record_key = false;
                    self.v.notice.clear();
                    self.refresh(false)?;
                } else if matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    self.key_input(m.wParam as u16)?;
                    return Ok(true);
                }
            }
            if self.popup.is_some()
                && matches!(
                    m.message,
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_KEYDOWN | WM_MOUSEWHEEL | COMMAND
                )
                && (h == self.pet || GetAncestor(h, GA_ROOT) == self.bubble)
            {
                self.end_popup();
            }
            if h == self.pet && self.pet_event(m)? {
                return Ok(true);
            }
            match m.message {
                WM_HOTKEY
                    if h == self.pet && self.chat_hotkey && m.wParam == CHAT_HOTKEY as usize =>
                {
                    self.chat_pressed()?;
                }
                WM_HOTKEY if h == self.pet && self.hotkey && m.wParam == HOTKEY as usize => {
                    self.start_ocr(self.prefs.shortcut_kind())?;
                }
                RESIZE_DOCUMENT if h == self.bubble && self.in_document && IsIconic(h) == 0 => {
                    self.position_document(false)?;
                }
                EDITOR_CHANGED
                    if h == self.bubble
                        && self.chat.is_none()
                        && self.placement.is_some()
                        && !self.feedback.error() =>
                {
                    let mut status_changed = false;
                    if let Some(t) = &mut self.translation {
                        let before = t.view();
                        if !t.edit(text(self.editor)) {
                            return Ok(true);
                        }
                        status_changed = before != t.view();
                        if before.busy {
                            self.timer();
                        }
                    }
                    let prior = self.feedback;
                    self.feedback = if GetWindowTextLengthW(self.editor) == 0 {
                        Feedback::Empty
                    } else {
                        Feedback::Edited
                    };
                    self.position_result(prior != self.feedback || status_changed)?;
                }
                ENTRY_FOCUS if h == self.home && self.v.settings => {
                    self.v.focused = GetFocus() == self.entry;
                    self.refresh(false)?;
                }
                PORT_CHANGED if h == self.home && self.v.page == Page::Tools => {
                    self.stop_probe();
                    self.v.good = false;
                    self.v.notice.clear();
                    self.refresh(false)?;
                }
                STYLE_CHANGED if h == self.home && self.v.page == Page::Chat => {
                    self.v.good = false;
                    self.v.notice.clear();
                    self.refresh(false)?;
                }
                ENTRY_CHANGED if h == self.home && self.v.settings => {
                    // Ignore the reset sent by SetWindowText after a successful save.
                    let editing = GetWindowTextLengthW(self.entry) > 0;
                    if editing || self.v.editing {
                        self.stop_probe();
                        self.v.editing = editing;
                        self.v.draft_auth = Auth::Unknown;
                        self.v.notice.clear();
                        self.refresh(false)?;
                    }
                }
                COMMAND => {
                    if let Some(id) = action(h, m.wParam) {
                        self.do_action(id)?
                    }
                }
                QUIT => {
                    if h == self.bubble {
                        self.do_action(Dismiss)?
                    } else if h == self.home {
                        self.do_action(Close)?
                    } else {
                        PostQuitMessage(0)
                    }
                }
                WAKE => {
                    self.autostart = false;
                    if self.job.is_some()
                        || self.ocr.is_some()
                        || self
                            .translation
                            .as_ref()
                            .is_some_and(|t| t.pending.is_some())
                    {
                        SetForegroundWindow(self.pet);
                    } else if IsWindowVisible(self.home) != 0 {
                        ShowWindow(self.home, SW_RESTORE);
                        SetForegroundWindow(self.home);
                    } else {
                        self.launcher(false)?
                    }
                }
                CANCEL => {
                    if h == self.home {
                        self.cancel();
                        self.refresh(false)?
                    }
                }
                SCREEN => {
                    self.refit_pet()?;
                    let r = window(self.home);
                    if IsIconic(self.home) == 0 {
                        let w = r.right - r.left;
                        let height = r.bottom - r.top;
                        pos(
                            self.home,
                            clamp(
                                POINT {
                                    x: r.left,
                                    y: r.top,
                                },
                                w,
                                height,
                            ),
                            w,
                            height,
                            false,
                        )
                    }
                }
                WM_TIMER if h == self.bubble && m.wParam == POPUP_TIMER => self.advance_popup(),
                WM_TIMER if h == self.home && m.wParam == SWITCH_TIMER => {
                    if self.v.slide.is_some() {
                        if !self.v.sliding() {
                            self.stop_slide()
                        }
                        self.refresh(false)?;
                    }
                }
                WM_TIMER if h == self.home && m.wParam == 1 => self.tick()?,
                WM_MOUSEMOVE => {
                    let next = action(GetParent(h), GetDlgCtrlID(h) as usize);
                    if next != self.hover {
                        self.hover = next;
                        if IsWindowVisible(self.home) != 0 {
                            self.refresh(false)?
                        }
                        if self.placement.is_some() {
                            self.result_view(false)?
                        }
                    }
                    if next.is_some() {
                        SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                    }
                    return Ok(false);
                }
                WM_KEYDOWN => {
                    let root = GetAncestor(h, GA_ROOT);
                    let key = m.wParam as u16;
                    if key == VK_ESCAPE {
                        if root == self.bubble {
                            self.do_action(Dismiss)?
                        } else if root == self.home && self.v.settings {
                            self.do_action(Back)?
                        }
                    } else if key == VK_RETURN
                        && h == self.editor
                        && self.translation.is_some()
                        && GetKeyState(VK_CONTROL as i32) < 0
                    {
                        if m.lParam & (1 << 30) == 0 {
                            self.do_action(Translate)?;
                        }
                    } else if key == VK_RETURN && h != self.editor {
                        if m.lParam & (1 << 30) == 0 {
                            if h == self.entry || h == self.style || h == self.port {
                                self.save()?
                            } else if let Some(id) = action(root, GetDlgCtrlID(h) as _) {
                                self.do_action(id)?
                            } else if h == self.home {
                                self.do_action(if self.v.settings { Save } else { Start })?
                            }
                        }
                    } else if key == VK_TAB {
                        let next = GetNextDlgTabItem(
                            root,
                            if root == h { null_mut() } else { h },
                            (GetKeyState(VK_SHIFT as i32) < 0) as _,
                        );
                        if !next.is_null() {
                            SetFocus(next);
                        }
                    } else if key == 65
                        && GetKeyState(VK_CONTROL as i32) < 0
                        && (h == self.entry
                            || h == self.editor
                            || h == self.style
                            || h == self.port)
                    {
                        SendMessageW(h, EM_SETSEL, 0, -1);
                    } else {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            }
            Ok(true)
        }
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.release_key();
        self.stop_motion();
        self.cancel();
        Job::wait_for_restore();
        unsafe {
            for h in [self.bubble, self.other_pane.0, self.pet, self.home] {
                DestroyWindow(h);
            }
            DeleteObject(self.font);
        }
        FRAMES.with_borrow_mut(Vec::clear);
    }
}
struct Guard(HANDLE);
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
pub fn run(demo: bool, autostart_requested: bool) -> Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        let class = wide(if demo {
            "DictaPet.Demo"
        } else {
            "DictaPet.Main"
        });
        let name = wide(if demo {
            r"Local\DictaPet.Demo"
        } else {
            r"Local\DictaPet.Main"
        });
        let instance = Guard(CreateMutexW(null(), 0, name.as_ptr()));
        if instance.0.is_null() {
            return Err("无法初始化单实例保护。");
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            log::info!("another_instance active");
            if autostart_requested && !demo {
                return Ok(());
            }
            for _ in 0..20 {
                let h = FindWindowW(class.as_ptr(), wide("DictaPet").as_ptr());
                if !h.is_null() {
                    PostMessageW(h, WAKE, 0, 0);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(40))
            }
            return Ok(());
        }
        let module = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc),
            hInstance: module,
            hIcon: LoadIconW(module, 1 as _),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(FAILURE);
        }
        // CS_DROPSHADOW would outline the transparent part of the sprite.
        let pet_class = wide("DictaPet.TransparentSprite");
        if RegisterClassW(&WNDCLASSW {
            style: 0,
            lpszClassName: pet_class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            ..wc
        }) == 0
        {
            return Err(FAILURE);
        }
        let mut app = App::create(&class, demo, autostart_requested)?;
        log::info!("windows ready");
        let mut m = MSG::default();
        loop {
            match GetMessageW(&mut m, null_mut(), 0, 0) {
                -1 => return Err("无法读取窗口消息。"),
                0 => break,
                _ => {}
            }
            if !app.handle(&m)? {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standalone_translation_uses_saved_language_even_with_speech_translation_off() {
        let mut prefs = Prefs {
            language: Language::from_index(3).unwrap(),
            ..Default::default()
        };
        for enabled in [false, true] {
            prefs.translation[Kind::Speech as usize] = enabled;
            let speech = Translation::for_bubble(&prefs, Kind::Speech, Some("识别内容".into()));
            assert_eq!(speech.is_some(), enabled);
            if let Some(t) = speech {
                assert!(!t.view().standalone);
                assert_eq!(t.current(), "识别内容");
            }
            let mut t = Translation::for_bubble(&prefs, Kind::Speech, None).unwrap();
            assert!(t.view().standalone && t.should_resume());
            assert_eq!(t.current(), "");
            assert_eq!(t.language, prefs.language);
            assert!(!t.view().busy && !t.view().has_output);
            t.start(true);
            assert_eq!(t.warning, Some("请先填写原文"));
            assert!(t.pending.is_none());
            t.edit("请稍等".into());
            assert!(t.should_resume() && t.warning.is_none());
            t.finish(Ok("少々お待ちください".into()));
            assert!(t.view().standalone && t.view().show_output && t.should_resume());
            assert_eq!(t.source, "请稍等");
        }
    }
    #[test]
    fn ocr_and_speech_use_independent_translation_flags() {
        let mut prefs = Prefs::default();
        for (kind, expected) in [
            (Kind::Speech, false),
            (Kind::Screenshot, true),
            (Kind::Document, true),
        ] {
            let enabled =
                |p: &Prefs| Translation::for_bubble(p, kind, Some("example".into())).is_some();
            assert_eq!(enabled(&prefs), expected);
            prefs.toggle_translation(kind);
            assert_eq!(enabled(&prefs), !expected);
        }
    }
    #[test]
    fn opening_text_translation_preserves_ongoing_or_completed_translations() {
        let mut t = Translation {
            source: "原文".into(),
            ..Default::default()
        };
        assert!(!t.should_resume());
        t.start(true);
        assert!(t.should_resume());
        t.finish(Ok("Translation".into()));
        t.show_output = false;
        t.edit("新原文".into());
        assert!(t.should_resume());
    }
    #[test]
    fn translation_uses_corrected_source_and_preserves_both_edits() {
        let mut t = Translation::default();
        t.start(true);
        assert!(t.warning.is_some() && t.pending.is_none());
        t.edit("下午两点".into());
        t.edit("下午三点".into());
        assert!(t.pending.is_none());
        t.start(true);
        let reply = t
            .pending
            .as_ref()
            .unwrap()
            .result
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        t.finish(reply);
        assert_eq!(t.current(), "【离线演示 · 英语】\r\n下午三点");
        t.edit("3 PM".into());
        t.show_output = false;
        assert_eq!(t.current(), "下午三点");
        t.edit("明天下午三点".into());
        assert!(t.stale);
        t.show_output = true;
        assert_eq!(t.current(), "3 PM");
        t.finish(Err(Error::Unauthorized));
        assert_eq!(t.current(), "明天下午三点");
        assert_eq!(t.output.as_deref(), Some("3 PM"));
        assert!(t.view().warning.is_some());
        t.finish(Ok("Tomorrow\nat 3 PM".into()));
        assert_eq!(t.current(), "Tomorrow\r\nat 3 PM");
        assert!(t.view().warning.is_none());
    }
    #[test]
    fn edits_and_language_changes_discard_inflight_requests() {
        let mut t = Translation::default();
        t.edit("原文".into());
        let (tx, result) = mpsc::channel();
        let (_cancel, _abort) = tokio::sync::oneshot::channel();
        t.pending = Some(Request { result, _cancel });
        t.start(true);
        tx.send(Ok("first".into())).unwrap(); // Duplicate click kept the same receiver.
        t.edit("修改".into());
        assert!(tx.send(Ok("late".into())).is_err());
        assert!(t.pending.is_none() && t.output.is_none());
        t.start(true);
        assert!(t.view().busy);
        t.change_language(Language::from_index(3).unwrap());
        assert!(!t.view().busy);
        assert_eq!(t.current(), "修改");
    }
    #[test]
    fn translation_controls_fit_the_bubble() {
        for width in [300, 349, 350, 438] {
            for (standalone, has_output) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let panel = TranslationView {
                    language: Language::from_index(7).unwrap(),
                    standalone,
                    has_output,
                    show_output: has_output,
                    ..Default::default()
                };
                let b = Bubble {
                    width,
                    editor_height: 48,
                    below: false,
                    document: false,
                    truncated: false,
                };
                for state in [Feedback::Ready, Feedback::Error] {
                    let ui = Layout::bubble(1., None, b, state, Some(panel), None).unwrap();
                    let has = |id| ui.buttons.iter().any(|btn| btn.0 == id);
                    for id in [Translate, ChooseLanguage, Copy] {
                        assert_eq!(has(id), !state.error());
                    }
                    for id in [Original, Translated] {
                        assert_eq!(has(id), !state.error() && has_output);
                    }
                    let mut rects = vec![b.editor()];
                    for Button(_, [x, y, w, h], _) in ui.buttons {
                        assert!(x >= 0 && y >= 0 && x + w <= width && y + h <= b.height());
                        for [a, c, d, e] in &rects {
                            assert!(x + w <= *a || a + d <= x || y + h <= *c || c + e <= y);
                        }
                        rects.push([x, y, w, h]);
                    }
                    if !state.error() && (width == 300 || width == 438) {
                        let mode = if standalone {
                            "standalone"
                        } else {
                            "translate"
                        };
                        ui.paint
                            .finish()
                            .unwrap()
                            .export(&format!("target/{mode}-{width}-{has_output}.png"));
                    }
                }
            }
        }
    }
    #[test]
    fn result_tracks_pet_at_screen_edges() {
        for k in [0.5, 1., 1.25, 1.5, 2., 3.] {
            let area = RECT {
                left: -px(960, k),
                top: -20,
                right: 0,
                bottom: px(600, k) - 20,
            };
            for size in [0.84, 1., 1.2] {
                let (w, h) = (px(184, k * size), px(179, k * size));
                for left in [area.left, area.right - w] {
                    for top in [area.top, area.bottom - h] {
                        let pet = RECT {
                            left,
                            top,
                            right: left + w,
                            bottom: top + h,
                        };
                        let p = Placement::fit(pet, area, k, 100, px(21, k));
                        assert_eq!(p.layout.below, top == area.top);
                        assert_eq!(p.tip + p.x, (pet.left + pet.right) / 2);
                        assert!(p.x >= area.left && p.x + px(p.layout.width, k) <= area.right);
                        assert!(p.y >= area.top && p.y + px(p.layout.height(), k) <= area.bottom);
                        assert!(p.y + px(p.layout.height(), k) <= pet.top || p.y >= pet.bottom);
                    }
                }
            }
        }
    }
    #[test]
    fn result_grows_until_it_needs_scrolling() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 800,
        };
        let mut pet = RECT {
            left: 100,
            top: 600,
            right: 284,
            bottom: 779,
        };
        let height = |lines| {
            Placement::fit(pet, area, 1., lines, 21)
                .layout
                .editor_height
        };
        assert_eq!(height(0), height(1));
        assert!(height(1) < height(2) && height(2) < height(7));
        assert_eq!(height(7), height(100));
        pet.top = 300;
        pet.bottom = 479;
        let p = Placement::fit(
            pet,
            RECT {
                bottom: 707,
                ..area
            },
            1.,
            10,
            24,
        );
        assert_eq!(p.layout.width, 400);
        assert!(p.y >= 0 && p.y + p.layout.height() < pet.top);
        assert!(p.layout.editor_height < 7 * 24);
    }
    #[test]
    fn result_controls_follow_content_and_feedback() {
        for feedback in [
            Feedback::Ready,
            Feedback::Automatic,
            Feedback::Copied,
            Feedback::Edited,
            Feedback::Failed,
            Feedback::Demo,
            Feedback::Empty,
            Feedback::Error,
            Feedback::MusicError,
            Feedback::Rejected,
        ] {
            for below in [false, true] {
                for (width, editor_height) in [(300, 23), (438, 149)] {
                    let b = Bubble {
                        width,
                        editor_height,
                        below,
                        document: false,
                        truncated: false,
                    };
                    let [_, top, _, h] = b.editor();
                    let chat = (feedback == Feedback::MusicError).then_some(ChatStage::Failed);
                    let ui = Layout::bubble(1., None, b, feedback, None, chat).unwrap();
                    let copy = ui.buttons.iter().find(|btn| btn.0 == Copy);
                    assert_eq!(copy.is_none(), feedback.error());
                    if let Some(Button(_, [_, y, _, _], name)) = copy {
                        assert!(*y > top + h);
                        assert_eq!(
                            *name == "已复制",
                            matches!(feedback, Feedback::Automatic | Feedback::Copied)
                        );
                    }
                    for Button(id, [x, y, w, h], _) in ui.buttons {
                        assert!(x >= 0 && x + w <= width && y >= 0 && y + h <= b.height());
                        if id == Dismiss {
                            assert!(y + h < top);
                        }
                    }
                }
            }
        }
        assert_eq!(Feedback::Rejected.pet(), Pet::CheckKey);
        assert_eq!(Feedback::Error.pet(), Pet::Retry);
        assert_eq!(Feedback::MusicError.pet(), Pet::Retry);
        assert_eq!(Feedback::Failed.pet(), Pet::Complete);
    }
    #[test]
    fn edge_peeks_leave_a_small_visible_target_and_transparent_center() {
        for k in [0.42, 0.84, 1., 1.2, 1.5, 2., 3.6] {
            let art = pet_art(k).unwrap();
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                let frame = Pet::peek(&art, k, edge, 1.).unwrap();
                let w = frame.img.width() as usize;
                let h = frame.img.height() as usize;
                let mut visible = 0;
                let mut contact = 0;
                for (i, p) in frame.img.pixels().iter().enumerate() {
                    if p.alpha() < 128 {
                        continue;
                    }
                    visible += 1;
                    let x = i % w;
                    let y = i / w;
                    let distance = match edge {
                        Edge::Left => x,
                        Edge::Right => w - 1 - x,
                        Edge::Top => y,
                        Edge::Bottom => h - 1 - y,
                    };
                    if distance == 0 {
                        contact += 1;
                    }
                    assert!(distance < px(68, k) as usize);
                }
                assert!(
                    visible > w * h / 14 && visible < w * h / 5,
                    "{edge:?} {k} {visible}"
                );
                assert!(contact > px(30, k) as usize);
            }
        }
    }

    #[test]
    fn pet_motion_preserves_the_badge_and_frame_edges() {
        use crate::motion::{Eyes, Pose};
        for k in [0.42, 0.84, 1., 1.2, 1.5, 2., 3.6] {
            let art = pet_art(k).unwrap();
            let mut badge = None;
            for (name, eyes, lift, tilt, sparkle) in [
                ("open", Eyes::Open, 0., 0., 0.),
                ("half", Eyes::Half, 1., 0., 0.),
                ("closed", Eyes::Closed, 1., 0., 0.),
                ("hover", Eyes::Open, 4., 0., 1.),
                ("left", Eyes::Open, 0., -6., 0.),
                ("right", Eyes::Open, 0., 6., 0.),
            ] {
                let frame = Pet::Idle
                    .paint(
                        &art,
                        k,
                        Default::default(),
                        false,
                        Pose {
                            eyes,
                            lift,
                            tilt,
                            sparkle,
                        },
                    )
                    .unwrap();
                let w = frame.img.width() as usize;
                for row in frame.img.data().chunks_exact(w * 4) {
                    assert!(
                        row[3] < 18 && row[w * 4 - 1] < 18,
                        "side clipping {name} {k}"
                    );
                }
                let strip = frame
                    .img
                    .data()
                    .chunks_exact(w * 4)
                    .skip(px(145, k) as usize)
                    .take(px(18, k) as usize)
                    .flat_map(|row| {
                        row[px(45, k) as usize * 4..px(139, k) as usize * 4]
                            .iter()
                            .copied()
                    })
                    .collect::<Vec<_>>();
                assert!(
                    &strip == badge.get_or_insert_with(|| strip.clone()),
                    "badge shifted {name} {k}"
                );
                if k == 1.5 {
                    frame
                        .finish()
                        .unwrap()
                        .export(&format!("target/motion-{name}.png"));
                }
            }
        }
    }
    #[test]
    fn feedback_keeps_status_visible_and_smiles_only_on_success() {
        use crate::motion::{Eyes, Pose};
        for k in [0.42, 0.84, 1., 1.2, 1.5, 2., 3.6] {
            let art = pet_art(k).unwrap();
            for state in [
                Pet::Opening,
                Pet::Recording,
                Pet::Processing,
                Pet::Music(3, 6, "取消收藏"),
                Pet::TextTranslation,
                Pet::Complete,
                Pet::Retry,
                Pet::CheckKey,
            ] {
                let render = |eyes, lift| {
                    state
                        .paint(
                            &art,
                            k,
                            Default::default(),
                            false,
                            Pose {
                                eyes,
                                lift,
                                ..Default::default()
                            },
                        )
                        .unwrap()
                        .img
                };
                let normal = render(Eyes::Open, 0.);
                let smile = render(Eyes::Happy, 0.);
                assert_eq!(normal.data() != smile.data(), state == Pet::Complete);
                let w = normal.width() as usize;
                let badge = |img: &Pixmap| {
                    img.data()
                        .chunks_exact(w * 4)
                        .skip(px(146, k) as usize)
                        .take(px(16, k) as usize)
                        .flat_map(|row| {
                            row[px(45, k) as usize * 4..px(139, k) as usize * 4]
                                .iter()
                                .copied()
                        })
                        .collect::<Vec<_>>()
                };
                if matches!(state, Pet::Opening | Pet::Recording | Pet::Processing) {
                    for lift in [-6., 2.] {
                        let frame = render(Eyes::Open, lift);
                        assert!(badge(&normal) == badge(&frame));
                        assert!(
                            frame.data()[..w * 4]
                                .iter()
                                .skip(3)
                                .step_by(4)
                                .all(|a| *a < 32),
                            "top clipped {k} {state:?} {lift}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn pet_frames_render_at_all_sizes() {
        for k in [0.42, 0.84, 1., 1.2, 1.5, 2., 3.6] {
            let art = pet_art(k).unwrap();
            for state in [
                Pet::Idle,
                Pet::Opening,
                Pet::Recording,
                Pet::Processing,
                Pet::Music(3, 6, "取消收藏"),
                Pet::TextTranslation,
                Pet::Complete,
                Pet::Retry,
                Pet::CheckKey,
            ] {
                let frame = state
                    .paint(
                        &art,
                        k,
                        std::time::Duration::from_millis(12600),
                        false,
                        Default::default(),
                    )
                    .unwrap()
                    .finish()
                    .unwrap();
                if k == 1. || k == 1.5 {
                    let name = match state {
                        Pet::Music(..) => "Music".to_owned(),
                        _ => format!("{state:?}"),
                    };
                    frame.export(&format!("target/pet-{name}-{k}.png"));
                }
            }
        }
    }
    #[test]
    fn key_entry_distinguishes_blank_from_invalid() {
        assert_eq!(entry_value(""), Ok(""));
        assert_eq!(entry_value("  dummy-token\r\n"), Ok("dummy-token"));
        for bad in [" ", "a b", "中", "x\ny", &"a".repeat(1281)] {
            assert!(entry_value(bad).is_err());
        }
    }
    #[test]
    fn preview() {
        std::fs::create_dir_all("target").unwrap();
        for (settings, bytes, file) in [
            (
                false,
                include_bytes!("../assets/home.png").as_slice(),
                "target/launcher.png",
            ),
            (
                true,
                include_bytes!("../assets/settings.png").as_slice(),
                "target/settings.png",
            ),
        ] {
            let v = View {
                settings,
                auto_kind: Kind::Screenshot,
                translate_kind: Kind::Screenshot,
                key: Key::Missing,
                ..Default::default()
            };
            let portrait = image(include_bytes!("../assets/portrait.png")).unwrap();
            let layout = Layout::launcher(&bg(bytes, 1.).unwrap(), &portrait, 1., &v, None);
            for (i, b) in layout.buttons.iter().enumerate() {
                assert!(!layout.buttons[..i].iter().any(|x| x.0 == b.0));
            }
            layout.paint.finish().unwrap().export(file);
        }
    }
    #[test]
    fn launcher_controls_fit_at_supported_scales() {
        fn separated([x, y, w, h]: Box2, [a, b, c, d]: Box2) -> bool {
            x + w <= a || a + c <= x || y + h <= b || b + d <= y
        }
        let portrait = image(include_bytes!("../assets/portrait.png")).unwrap();
        for (settings, translation, page) in [
            (false, false, Page::General),
            (true, false, Page::General),
            (true, true, Page::General),
            (true, false, Page::Chat),
            (true, false, Page::Tools),
        ] {
            let background = if settings {
                include_bytes!("../assets/settings.png").as_slice()
            } else {
                include_bytes!("../assets/home.png").as_slice()
            };
            let state = View {
                settings,
                page,
                chat: ChatPrefs {
                    enabled: true,
                    ..Default::default()
                },
                key: Key::Env,
                focused: settings,
                draft: Prefs {
                    translation: [translation, true, true],
                    ..Default::default()
                },
                running: !settings,
                notice: "已沿用当前 Key。偏好已保存。".into(),
                good: true,
                ..Default::default()
            };
            for k in [0.5, 1., 1.25, 1.5, 2., 3.] {
                let layout = Layout::launcher(
                    &bg(background, k).unwrap(),
                    &portrait,
                    k,
                    &state,
                    Some(Save),
                );
                let scale = |rect: Box2| rect.map(|p| px(p, k));
                let mut rects = vec![];
                assert_eq!(
                    layout.buttons.iter().any(|btn| btn.0 == ChooseLanguage),
                    settings && page == Page::General
                );
                if page == Page::Tools {
                    rects.push(scale(PORT_RECT));
                } else if page == Page::Chat {
                    for id in [
                        EnableChat,
                        RecordKey,
                        ClearKey,
                        Stella,
                        Tide,
                        StylePreset,
                        EditPrompt,
                        Save,
                    ] {
                        assert_eq!(layout.buttons.iter().filter(|btn| btn.0 == id).count(), 1);
                    }
                    rects.push(scale(STYLE_RECT))
                } else if settings {
                    rects.push(scale(ENTRY_RECT))
                }
                for Button(id, b, _) in layout.buttons {
                    let rect = scale(b);
                    let [x, y, w, h] = rect;
                    assert!(
                        x >= 0
                            && y >= 0
                            && w > 0
                            && h > 0
                            && x + w <= px(760, k)
                            && y + h <= px(528, k),
                        "{id:?} at {k}"
                    );
                    assert!(
                        rects.iter().all(|r| separated(*r, rect)),
                        "overlap at {id:?}, {k}"
                    );
                    rects.push(rect);
                }
                let frame = layout.paint.finish().unwrap();
                if page == Page::Tools {
                    if k == 1. {
                        frame.export("target/tools-settings.png")
                    }
                    continue;
                }
                if page == Page::Chat {
                    if k == 1. {
                        frame.export("target/chat-settings.png")
                    }
                    continue;
                }
                if translation && k == 1. {
                    frame.export("target/translation-settings.png")
                }
                if settings && !translation && k == 1.25 {
                    frame.export("target/settings-125.png")
                }
                if settings && !translation && k == 1. {
                    frame.export("target/settings-saved.png")
                }
            }
        }
    }
}
