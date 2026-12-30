//! A frozen virtual desktop, with an independent dimmed preview. Only the crop
//! of the original DIB leaves the UI thread.
use crate::draw::{Surface, font, wide};
use dictapet_rust::ocr::Source;
use std::{
    cell::RefCell,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmFlush, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::Dialogs::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const FAIL: &str = "截图失败，请检查显示器或可用内存后重试。";
const ABORT: u32 = WM_APP + 21;
struct Preview {
    original: Surface,
    dim: Surface,
    width: i32,
    height: i32,
    start: Option<POINT>,
    area: RECT,
    hint: RECT,
    demo: bool,
}
thread_local! {static PREVIEW:RefCell<Option<Preview>>=const{RefCell::new(None)};}

fn bounds(a: POINT, b: POINT, w: i32, h: i32) -> RECT {
    RECT {
        left: a.x.min(b.x).clamp(0, w),
        top: a.y.min(b.y).clamp(0, h),
        right: a.x.max(b.x).clamp(0, w),
        bottom: a.y.max(b.y).clamp(0, h),
    }
}
impl Preview {
    fn paint(&self, dc: HDC) {
        self.dim.blit(dc, 0, 0, self.width, self.height);
        unsafe {
            if self.start.is_some() {
                let mut area = self.area;
                self.original.reveal(dc, area);
                let brush = GetStockObject(DC_BRUSH);
                SetDCBrushColor(dc, 0x00efce32);
                for _ in 0..2 {
                    InflateRect(&mut area, 1, 1);
                    FrameRect(dc, &area, brush);
                }
            } else {
                let mut hint = self.hint;
                SetDCBrushColor(dc, 0x00432618);
                FillRect(dc, &hint, GetStockObject(DC_BRUSH));
                SetBkMode(dc, TRANSPARENT as _);
                SetTextColor(dc, 0xffffff);
                let f = font((hint.bottom - hint.top) / 3, true);
                let old = SelectObject(dc, f);
                let label = if self.demo {
                    "离线演示 · 拖动框选，不上传　 Esc / 右键取消"
                } else {
                    "拖动框选，松开上传至 DeepSeek　 Esc / 右键取消"
                };
                DrawTextW(
                    dc,
                    wide(label).as_ptr(),
                    -1,
                    &mut hint,
                    DT_VCENTER | DT_SINGLELINE | DT_CENTER | DT_NOPREFIX,
                );
                SelectObject(dc, old);
                DeleteObject(f);
            }
        }
    }
}
unsafe extern "system" fn overlay(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                PREVIEW.with_borrow(|s| {
                    if let Some(p) = s {
                        p.paint(dc)
                    }
                });
                EndPaint(h, &ps);
                0
            }
            WM_CLOSE | WM_KILLFOCUS | WM_CAPTURECHANGED | WM_CANCELMODE | WM_DISPLAYCHANGE => {
                PostMessageW(h, ABORT, 0, 0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

struct DpiGuard(DPI_AWARENESS_CONTEXT);
impl Drop for DpiGuard {
    fn drop(&mut self) {
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}
pub fn screenshot(demo: bool) -> Result<Option<Source>, &'static str> {
    unsafe {
        let _dpi = DpiGuard(SetThreadDpiAwarenessContext(
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        ));
        let (x, y, w, h) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        );
        if w <= 0 || h <= 0 || w > 32767 || h > 32767 || i64::from(w) * i64::from(h) > 80_000_000 {
            return Err(FAIL);
        }
        let module = GetModuleHandleW(null());
        let class = wide("DictaPet.Selection");
        if RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(overlay),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_CROSS),
            ..Default::default()
        }) == 0
            && GetLastError() != ERROR_CLASS_ALREADY_EXISTS
        {
            return Err(FAIL);
        }
        DwmFlush();
        let original = Surface::desktop(x, y, w, h).ok_or(FAIL)?;
        let dim = original.dimmed().ok_or(FAIL)?;
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            wide("DictaPet · 截图识别").as_ptr(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        if window.is_null() {
            return Err(FAIL);
        }
        let mut point = POINT::default();
        GetCursorPos(&mut point);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info);
        let monitor = info.rcMonitor;
        let mid = (monitor.left + monitor.right) / 2 - x;
        let size = (GetDpiForWindow(window) as i32 / 2).clamp(40, 112);
        let top = monitor.top - y + size / 2;
        let half = (size * 5).min((monitor.right - monitor.left) / 2);
        let hint = RECT {
            left: mid - half,
            top,
            right: mid + half,
            bottom: top + size,
        };
        PREVIEW.set(Some(Preview {
            original,
            dim,
            width: w,
            height: h,
            start: None,
            area: RECT::default(),
            hint,
            demo,
        }));
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
        SetFocus(window);
        UpdateWindow(window);
        let result = if GetForegroundWindow() == window {
            select(window)
        } else {
            Ok(None)
        };
        if GetCapture() == window {
            ReleaseCapture();
        }
        DestroyWindow(window);
        PREVIEW.set(None);
        result
    }
}
fn select(window: HWND) -> Result<Option<Source>, &'static str> {
    unsafe {
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err(FAIL),
                0 => {
                    PostQuitMessage(msg.wParam as i32);
                    return Ok(None);
                }
                _ => {}
            }
            if msg.hwnd == window {
                let point = POINT {
                    x: msg.lParam as i16 as i32,
                    y: (msg.lParam >> 16) as i16 as i32,
                };
                match msg.message {
                    WM_RBUTTONDOWN | ABORT => return Ok(None),
                    WM_KEYDOWN | WM_SYSKEYDOWN if msg.wParam == VK_ESCAPE as usize => {
                        return Ok(None);
                    }
                    WM_LBUTTONDOWN => {
                        SetCapture(window);
                        if GetCapture() != window {
                            return Ok(None);
                        }
                        PREVIEW.with_borrow_mut(|s| {
                            let p = s.as_mut().unwrap();
                            p.start = Some(point);
                            p.area = bounds(point, point, p.width, p.height);
                        });
                        InvalidateRect(window, null(), 0);
                        continue;
                    }
                    WM_MOUSEMOVE | WM_LBUTTONUP => {
                        if GetCapture() != window {
                            continue;
                        }
                        if GetForegroundWindow() != window {
                            return Ok(None);
                        }
                        let done = PREVIEW.with_borrow_mut(|s| {
                            let p = s.as_mut().unwrap();
                            let start = p.start?;
                            p.area = bounds(start, point, p.width, p.height);
                            if msg.message != WM_LBUTTONUP {
                                return None;
                            }
                            if p.area.right - p.area.left < 3 || p.area.bottom - p.area.top < 3 {
                                return Some(Ok(None));
                            }
                            Some(
                                p.original
                                    .region(p.area)
                                    .map(|img| Some(Source::Region(img)))
                                    .ok_or(FAIL),
                            )
                        });
                        if let Some(out) = done {
                            return out;
                        }
                        InvalidateRect(window, null(), 0);
                        continue;
                    }
                    _ => {}
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn pick(owner: HWND, save: bool, demo: bool) -> Result<Option<PathBuf>, &'static str> {
    let mut path = vec![0u16; 32768];
    let (filter, title, flags) = if save {
        let name = wide("识别结果.txt");
        path[..name.len()].copy_from_slice(&name);
        (
            "文本文件 (*.txt)\0*.txt\0",
            "导出当前文字",
            OFN_OVERWRITEPROMPT,
        )
    } else {
        (
            "支持的文档和图片\0*.pdf;*.doc;*.docx;*.ppt;*.pptx;*.png;*.jpg;*.jpeg;*.webp;*.gif;*.bmp;*.tif;*.tiff\0PDF、Word、PowerPoint\0*.pdf;*.doc;*.docx;*.ppt;*.pptx\0图片\0*.png;*.jpg;*.jpeg;*.webp;*.gif;*.bmp;*.tif;*.tiff\0",
            if demo {
                "离线演示 · 选择文件（不上传）"
            } else {
                "打开后上传至 DeepSeek 识别 · 最大 100 MiB / 1,000 页"
            },
            OFN_FILEMUSTEXIST,
        )
    };
    let (filter, title, ext) = (wide(filter), wide(title), wide("txt"));
    let mut options = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        lpstrTitle: title.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrDefExt: if save { ext.as_ptr() } else { null() },
        nFilterIndex: 1,
        Flags: flags
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_DONTADDTORECENT
            | OFN_EXPLORER
            | OFN_HIDEREADONLY,
        ..Default::default()
    };
    unsafe {
        let ok = if save {
            GetSaveFileNameW(&mut options)
        } else {
            GetOpenFileNameW(&mut options)
        };
        if ok == 0 {
            return if CommDlgExtendedError() == 0 {
                Ok(None)
            } else {
                Err("无法打开文件选择窗口，请重试。")
            };
        }
    }
    let end = path.iter().position(|v| *v == 0).ok_or("文件路径过长。")?;
    Ok(Some(OsString::from_wide(&path[..end]).into()))
}

#[test]
fn reverse_drag_and_outside_capture_are_clamped() {
    let r = bounds(POINT { x: 150, y: 90 }, POINT { x: -10, y: 17 }, 120, 80);
    assert_eq!((r.left, r.top, r.right, r.bottom), (0, 17, 120, 80));
}
