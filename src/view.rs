use crate::{
    draw::*,
    store::{Key, Prefs},
};
use tiny_skia::Pixmap;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Action {
    Start = 10,
    Options,
    Settings,
    Minimize,
    Close,
    Back,
    Reveal,
    Clear,
    Small,
    Medium,
    Large,
    Pin,
    Auto,
    Erase,
    Save,
    Copy,
    Dismiss,
    Hide,
    Test,
}
use Action::*;
pub struct Button(pub Action, pub Box2, pub &'static str);
pub struct Layout {
    pub paint: Canvas,
    pub buttons: Vec<Button>,
    pub hover: Option<Action>,
}
impl Layout {
    fn button(&mut self, id: Action, b: Box2, name: &'static str, primary: bool) {
        let hot = self.hover == Some(id);
        self.buttons.push(Button(id, b, name));
        let c = &mut self.paint;
        let [x, y, w, h] = b;
        let r = if h > 42 { 14 } else { 11 };
        if primary {
            c.rect([x + 1, y + 3, w - 2, h], r, 0xc3d2fa);
            if hot {
                c.shade(b, r, 0x3257df, 0x4538de)
            } else {
                c.shade(b, r, 0x3976fb, 0x5449ed)
            }
        } else {
            c.rect(b, r, 0xc6d6f5);
            c.rect(
                [x + 1, y + 1, w - 2, h - 2],
                r - 1,
                if hot { 0xe8efff } else { 0xfcfdff },
            );
        }
        let color = if primary { WHITE } else { 0x324a79 };
        let arrow = id == Start;
        c.label(
            [x - if arrow { 12 } else { 0 }, y, w, h],
            name,
            if h > 42 { 16 } else { 14 },
            true,
            color,
            true,
        );
        if arrow {
            let x = x + w - 33;
            let y = y + h / 2;
            c.line(&[(x - 7, y), (x + 6, y)], WHITE, 2.);
            c.line(&[(x, y - 6), (x + 6, y), (x, y + 6)], WHITE, 2.)
        }
    }
    fn icon(&mut self, id: Action, b: Box2, name: &'static str) {
        self.buttons.push(Button(id, b, name));
        let [x, y, w, h] = b;
        let a = x + w / 2;
        let d = y + h / 2;
        let c = &mut self.paint;
        let hot = self.hover == Some(id);
        let cross = matches!(id, Close | Dismiss);
        if hot {
            c.rect(b, 10, if cross { 0xffe0e6 } else { WHITE })
        }
        let col = if hot && cross { 0xc0324c } else { 0x364c74 };
        if cross {
            c.line(&[(a - 5, d - 5), (a + 5, d + 5)], col, 1.8);
            c.line(&[(a + 5, d - 5), (a - 5, d + 5)], col, 1.8)
        } else if id == Minimize {
            c.line(&[(a - 6, d), (a + 6, d)], col, 1.8)
        } else {
            for (yy, xx) in [(-5, -3), (4, 3)] {
                c.line(&[(a - 8, d + yy), (a + 8, d + yy)], col, 1.8);
                c.rect([a + xx - 3, d + yy - 3, 6, 6], 3, col);
                c.rect([a + xx - 1, d + yy - 1, 2, 2], 1, WHITE)
            }
        }
    }
    fn toggle(&mut self, id: Action, y: i32, title: &'static str, hint: &str, on: bool) {
        self.buttons.push(Button(id, [48, y - 22, 662, 44], title));
        let c = &mut self.paint;
        c.left([51, y, 207], title, 15, true, NAVY);
        c.left([268, y, 380], hint, 13, false, MUTED);
        c.rect(
            [658, y - 12, 46, 24],
            12,
            match (on, self.hover == Some(id)) {
                (true, true) => 0x2e44d6,
                (true, false) => BLUE,
                (false, true) => 0x95abd7,
                _ => 0xc2cee2,
            },
        );
        c.rect([if on { 683 } else { 661 }, y - 9, 18, 18], 9, WHITE);
    }
    pub fn launcher(bg: &Pixmap, k: f32, v: &View, hover: Option<Action>) -> Self {
        let mut ui = Self {
            paint: Canvas::from(bg, k),
            buttons: vec![],
            hover,
        };
        let c = &mut ui.paint;
        c.left([72, 35, 132], "VoicePet", 21, true, NAVY);
        let (badge, ink, bg) = if v.settings && (v.editing || v.clear) && v.key != Key::Demo {
            ("待保存", BLUE, 0xf1f5ff)
        } else if v.auth == Auth::Rejected {
            ("认证失败", WARN, 0xffeddc)
        } else if v.running {
            ("运行中", TEAL, 0xd9f7ef)
        } else {
            match v.key {
                Key::Demo => ("离线演示", BLUE, 0xf1f5ff),
                Key::Stored | Key::Env if v.auth == Auth::Verified => ("已验证", TEAL, 0xd9f7ef),
                Key::Stored | Key::Env => ("已配置", BLUE, 0xf1f5ff),
                Key::Missing => ("待配置", WARN, 0xfff3df),
                Key::Failed => ("读取失败", WARN, 0xffeddc),
                Key::Pending => ("检查中", MUTED, 0xf3f6ff),
            }
        };
        c.rect([514, 22, 95, 28], 14, bg);
        c.rect([527, 33, 6, 6], 3, ink);
        c.label([534, 22, 70, 28], badge, 13, true, ink, true);
        c.line(&[(658, 27), (658, 45)], 0xaec5ed, 1.);
        if v.settings {
            c.left([187, 36, 100], "/   设置", 16, true, MUTED);
            c.left([51, 110, 192], "DeepSeek API Key", 18, true, NAVY);
            let (label, ink) = v.key_label();
            c.left([246, 111, 346], &label, 13, false, ink);
            c.left(
                [51, 202, 650],
                if v.clear {
                    "保存后将清除本机 Key，环境变量不受影响。"
                } else {
                    "输入新 Key 后点击「保存设置」替换原密钥。留空沿用当前配置。"
                },
                13,
                false,
                if v.clear { WARN } else { MUTED },
            );
            c.left([51, 270, 182], "桌宠大小", 15, true, NAVY);
            c.rect([464, 251, 240, 38], 12, 0xeff3fc);
            for (i, (id, name)) in [(Small, "小巧"), (Medium, "标准"), (Large, "较大")]
                .into_iter()
                .enumerate()
            {
                let b = [468 + i as i32 * 78, 254, 76, 32];
                ui.buttons.push(Button(id, b, name));
                let selected = v.draft.size == i;
                if selected || hover == Some(id) {
                    c.rect(b, 9, if selected { BLUE } else { WHITE })
                }
                c.label(
                    b,
                    name,
                    14,
                    true,
                    if selected { WHITE } else { MUTED },
                    true,
                )
            }
            ui.toggle(
                Pin,
                321,
                "始终置顶",
                "让桌宠显示在其他窗口上方",
                v.draft.pin,
            );
            ui.toggle(
                Auto,
                369,
                "识别后自动复制",
                "系统剪贴板可能保留或同步识别内容",
                v.draft.auto,
            );
            ui.toggle(
                Erase,
                418,
                "关闭时清理自动复制",
                "只清理本应用自动复制且未被改动的文字",
                v.draft.erase,
            );
            ui.button(Back, [28, 463, 108, 42], "返回首页", false);
            ui.button(Save, [590, 463, 142, 42], "保存设置", true);
            ui.button(
                Test,
                [602, 94, 103, 33],
                if v.testing {
                    "测试中…"
                } else {
                    "测试连接"
                },
                false,
            );
            ui.button(
                Reveal,
                [545, 139, 70, 42],
                if v.reveal { "隐藏" } else { "显示" },
                false,
            );
            ui.button(
                Clear,
                [625, 139, 80, 42],
                if v.clear { "撤销" } else { "清除" },
                false,
            );
            let ink = if v.testing {
                BLUE
            } else if v.good {
                TEAL
            } else {
                WARN
            };
            if let Some((key, prefs)) = v.notice.split_once('\n') {
                ui.paint
                    .label([145, 461, 438, 23], key, 14, false, ink, true);
                ui.paint
                    .label([145, 484, 438, 23], prefs, 13, false, ink, true);
            } else {
                ui.paint
                    .label([145, 460, 438, 48], &v.notice, 14, false, ink, true);
            }
        } else {
            c.left([47, 122, 339], "你好，我是你的", 40, true, NAVY);
            c.left([46, 179, 322], "语音小助手", 47, true, 0x3959ef);
            c.left(
                [49, 235, 361],
                "点一下说话，再点一下，语音就变成文字。",
                16,
                false,
                MUTED,
            );
            for (x, h, s) in [
                (104, "单击录音", "再次点击结束录音"),
                (338, "语音识别", "由 DeepSeek 转写"),
                (572, "编辑与复制", "在气泡中修改文字"),
            ] {
                c.left([x, 401, 162], h, 16, true, NAVY);
                c.left([x, 426, 162], s, 13, false, MUTED);
            }
            let info = if !v.notice.is_empty() {
                &v.notice
            } else {
                "录音仅在内存中处理，停止后发送至 DeepSeek 识别。本应用不保存历史记录。"
            };
            c.label(
                [16, 478, 728, 36],
                info,
                13,
                false,
                if v.notice.is_empty() { MUTED } else { WARN },
                true,
            );
            ui.button(
                Start,
                [49, 276, 181, 50],
                if v.auth == Auth::Rejected {
                    "更新 API Key"
                } else if v.running {
                    "回到桌宠"
                } else {
                    match v.key {
                        Key::Pending => "检查中",
                        Key::Missing => "设置 API Key",
                        Key::Failed => "重新检查",
                        _ => "唤醒桌宠",
                    }
                },
                true,
            );
            if v.running {
                ui.button(Hide, [244, 276, 112, 50], "收起桌宠", false)
            } else {
                ui.button(Options, [244, 276, 105, 50], "偏好设置", false)
            }
        }
        if v.settings {
            ui.paint.line(&[(640, 30), (633, 36), (640, 42)], NAVY, 1.8);
            ui.buttons
                .push(Button(Settings, [617, 18, 36, 36], "返回首页"))
        } else {
            ui.icon(Action::Settings, [617, 18, 36, 36], "打开设置")
        }
        ui.icon(Minimize, [667, 18, 35, 36], "最小化");
        ui.icon(Close, [705, 18, 35, 36], "关闭");
        ui
    }
    pub fn bubble(k: f32, hover: Option<Action>, error: bool, info: &str) -> Option<Self> {
        let mut ui = Self {
            paint: Canvas::new(438, 205, k)?,
            buttons: vec![],
            hover,
        };
        let c = &mut ui.paint;
        c.img.fill(color(0xc4d6fa));
        c.shade([1, 1, 436, 203], 20, WHITE, 0xf2f7ff);
        c.rect([19, 21, 8, 8], 4, if error { 0xe58844 } else { BLUE });
        c.left(
            [36, 25, 340],
            if error {
                "暂时无法识别"
            } else {
                "识别结果"
            },
            16,
            true,
            NAVY,
        );
        c.rect([15, 48, 408, 96], 12, WHITE);
        c.left([22, 173, 286], info, 13, false, MUTED);
        ui.icon(Dismiss, [389, 8, 34, 34], "关闭气泡");
        if !error {
            ui.button(Copy, [319, 155, 101, 35], "复制", true)
        }
        Some(ui)
    }
}
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub enum Auth {
    #[default]
    Unknown,
    Verified,
    Rejected,
}
#[derive(Default)]
pub struct View {
    pub settings: bool,
    pub key: Key,
    pub auth: Auth,
    pub editing: bool,
    pub draft_auth: Auth,
    pub testing: bool,
    pub running: bool,
    pub reveal: bool,
    pub clear: bool,
    pub draft: Prefs,
    pub notice: String,
    pub good: bool,
}
impl View {
    fn key_label(&self) -> (String, u32) {
        if self.key == Key::Demo {
            return (self.key.label().into(), MUTED);
        }
        if self.clear {
            return ("待清除 · 尚未保存".into(), WARN);
        }
        if self.testing {
            return ("正在连接 DeepSeek…".into(), BLUE);
        }
        let (source, auth) = if self.editing {
            ("新 Key 尚未保存", self.draft_auth)
        } else if self.key.ready() {
            (self.key.label(), self.auth)
        } else {
            return (self.key.label().into(), MUTED);
        };
        let (state, ink) = match auth {
            Auth::Unknown => ("未验证", MUTED),
            Auth::Verified => ("已验证", TEAL),
            Auth::Rejected => ("认证失败", WARN),
        };
        (format!("{source} · {state}"), ink)
    }
}
#[test]
fn local_storage_and_auth_are_independent() {
    let mut v = View {
        key: Key::Stored,
        ..Default::default()
    };
    assert!(v.key_label().0.contains("未验证"));
    v.auth = Auth::Rejected;
    assert!(v.key_label().0.contains("认证失败"));
    v.editing = true;
    v.draft_auth = Auth::Verified;
    let label = v.key_label().0;
    assert!(label.contains("尚未保存") && label.contains("已验证"));
    v.editing = false;
    assert!(v.key_label().0.contains("认证失败"));
}
