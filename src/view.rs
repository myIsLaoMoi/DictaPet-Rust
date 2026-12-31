use crate::{
    draw::*,
    store::{ChatPrefs, Key, Kind, Prefs, Shortcut},
};
use dictapet_rust::tools::Recording;
use tiny_skia::Pixmap;
mod floating;
pub use floating::{Artwork, Bubble, ChatStage, Feedback, Pet, TranslationView};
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
    Autostart,
    Auto,
    Erase,
    Save,
    Copy,
    Dismiss,
    Hide,
    Test,
    EnableTranslation,
    ChooseLanguage,
    Translate,
    Original,
    Translated,
    RecordKey,
    ClearKey,
    ShortcutTarget,
    AutoKind,
    TranslateKind,
    Export,
    GeneralTab,
    ChatTab,
    ToolsTab,
    EnableTools,
    EnableMusic,
    CheckMusic,
    LaunchMusic,
    SpeakMusic,
    RecordIgnore,
    RecordLower,
    RecordPause,
    EnableChat,
    Stella,
    Tide,
    StylePreset,
    EditPrompt,
}
use Action::*;
pub struct Button(pub Action, pub Box2, pub String);
pub struct Layout {
    pub paint: Canvas,
    pub buttons: Vec<Button>,
    pub hover: Option<Action>,
}
pub const ENTRY_RECT: Box2 = [64, 139, 418, 23];
pub const STYLE_RECT: Box2 = [167, 308, 401, 23];
pub const PORT_RECT: Box2 = [168, 174, 75, 23];
const ACCENT: u32 = 0x465ffa;
const INK: u32 = 0x152c58;
const SECONDARY: u32 = 0x506689;
const SWITCH_MS: f32 = 155.;
enum Icon {
    Options,
    Return,
    Minimize,
    Close,
    Eye { revealed: bool },
}

#[derive(Clone, Copy)]
enum SettingIcon {
    Autostart,
    Translation,
    Pin,
    Copy,
    Erase,
}
#[derive(Clone, Copy)]
struct SettingRow {
    id: Action,
    title: &'static str,
    hint: &'static str,
    value: f32,
    icon: SettingIcon,
}

fn sliders(c: &mut Canvas, x: i32, y: i32, ink: u32) {
    for (dy, dx) in [(-4, -3), (4, 3)] {
        c.line(&[(x - 7, y + dy), (x + 7, y + dy)], ink, 1.6);
        c.rect([x + dx - 3, y + dy - 3, 6, 6], 3, ink);
        c.rect([x + dx - 1, y + dy - 1, 2, 2], 1, WHITE);
    }
}
fn arrow(c: &mut Canvas, x: i32, y: i32, direction: i32, ink: u32) {
    let tip = x + 7 * direction;
    c.line(&[(x - 7 * direction, y), (tip, y)], ink, 1.9);
    c.line(
        &[(x + direction, y - 6), (tip, y), (x + direction, y + 6)],
        ink,
        1.9,
    );
}
fn checkmark(c: &mut Canvas, x: i32, y: i32, ink: u32) {
    c.line(&[(x - 6, y), (x - 2, y + 4), (x + 7, y - 5)], ink, 2.);
}
fn setting_icon(c: &mut Canvas, kind: SettingIcon, x: i32, y: i32, ink: u32) {
    match kind {
        SettingIcon::Translation => {
            c.left([x - 9, y, 20], "译", 16, true, ink);
        }
        SettingIcon::Pin => {
            c.line(&[(x - 5, y - 5), (x + 5, y + 5)], ink, 1.8);
            c.line(&[(x - 7, y - 3), (x - 3, y - 7), (x + 6, y + 2)], ink, 1.8);
            c.line(&[(x - 5, y + 5), (x - 1, y + 1)], ink, 1.8);
            c.line(&[(x - 5, y + 5), (x - 8, y + 8)], ink, 1.8);
        }
        SettingIcon::Autostart => {
            c.line(&[(x - 1, y - 8), (x - 1, y + 4)], ink, 1.8);
            c.line(&[(x - 5, y), (x - 1, y + 4), (x + 3, y)], ink, 1.8);
            c.line(
                &[
                    (x + 6, y - 5),
                    (x + 8, y - 2),
                    (x + 8, y + 5),
                    (x + 5, y + 8),
                    (x - 5, y + 8),
                ],
                ink,
                1.8,
            );
        }
        SettingIcon::Copy => {
            c.line(
                &[
                    (x - 5, y - 7),
                    (x + 4, y - 7),
                    (x + 8, y - 3),
                    (x + 8, y + 6),
                    (x + 5, y + 9),
                    (x - 4, y + 9),
                    (x - 7, y + 6),
                    (x - 7, y - 4),
                ],
                ink,
                1.8,
            );
            c.line(
                &[
                    (x - 8, y + 4),
                    (x - 10, y + 2),
                    (x - 10, y - 6),
                    (x - 6, y - 10),
                    (x + 3, y - 10),
                ],
                ink,
                1.8,
            );
        }
        SettingIcon::Erase => {
            c.line(
                &[
                    (x - 7, y + 4),
                    (x - 2, y - 7),
                    (x + 2, y - 9),
                    (x + 8, y - 3),
                    (x + 7, y + 1),
                    (x + 2, y + 6),
                    (x - 7, y + 6),
                    (x - 7, y + 4),
                ],
                ink,
                1.8,
            );
            c.line(&[(x - 2, y - 7), (x + 7, y + 1)], ink, 1.8);
            c.line(&[(x - 9, y + 9), (x + 7, y + 9)], ink, 1.8);
        }
    }
}
impl Layout {
    fn language_button(&mut self, rect: Box2, language: dictapet_rust::Language) {
        self.dropdown(ChooseLanguage, rect, language.name());
    }
    fn dropdown(&mut self, id: Action, rect: Box2, name: &'static str) {
        let [x, y, w, h] = rect;
        let hot = self.hover == Some(id);
        let ink = if hot { ACCENT } else { INK };
        self.buttons.push(Button(id, rect, name.into()));
        self.paint
            .rect(rect, 9, if hot { 0xe2eaff } else { 0xeff3fc });
        self.paint
            .label([x + 2, y, w - 22, h], name, 14, true, ink, true);
        let (cx, cy) = (x + w - 15, y + h / 2);
        self.paint.line(
            &[(cx - 4, cy - 2), (cx, cy + 2), (cx + 4, cy - 2)],
            ink,
            1.6,
        );
    }
    fn button(&mut self, id: Action, b: Box2, name: &str) {
        let hot = self.hover == Some(id);
        self.buttons.push(Button(id, b, name.into()));
        let c = &mut self.paint;
        let [x, y, w, h] = b;
        let cy = y + h / 2;
        let r = if h >= 48 || id == Save { 14 } else { 11 };
        let primary = matches!(id, Start | Save);
        let ink = if primary {
            let (a, z) = if hot {
                (0x285de9, 0x5335ed)
            } else {
                (0x357afb, 0x6a50f6)
            };
            c.shade(b, r, a, z);
            WHITE
        } else if id == Back {
            if hot {
                c.rect(b, r, 0xf7faff)
            }
            if hot { ACCENT } else { 0x40577f }
        } else {
            let (border, fill, ink) = match (id, hot) {
                (Clear, true) => (0xefbcce, 0xfff5f8, 0xb82748),
                (Test | Translate, true) => (0xb1c6fa, 0xe2eaff, 0x304adb),
                (Test | Translate, false) => (0xdbe5ff, 0xeef3ff, 0x3955e7),
                (_, true) => (0x98b4fa, WHITE, ACCENT),
                _ => (0xcbdaf6, 0xfdfdff, 0x344d81),
            };
            c.rect(b, r, border);
            c.rect([x + 1, y + 1, w - 2, h - 2], r - 1, fill);
            ink
        };
        let offset = match id {
            Start => {
                arrow(c, x + w - if hot { 29 } else { 32 }, cy, 1, ink);
                -14
            }
            Options => {
                sliders(c, x + 27, cy, ink);
                14
            }
            Back => {
                arrow(c, x + 17, cy, -1, ink);
                14
            }
            Save => {
                checkmark(c, x + 34, cy, ink);
                14
            }
            _ => 0,
        };
        let size = match id {
            Start => 16,
            Options | Hide | Save => 15,
            _ => 14,
        };
        c.label([x + offset, y, w, h], name, size, true, ink, true);
    }
    fn icon(&mut self, id: Action, b: Box2, glyph: Icon) {
        let name = match glyph {
            Icon::Options => "打开设置",
            Icon::Return => "返回首页",
            Icon::Minimize => "最小化",
            Icon::Close if id == Dismiss => "关闭气泡",
            Icon::Close => "关闭",
            Icon::Eye { revealed: true } => "隐藏密钥",
            Icon::Eye { revealed: false } => "显示密钥",
        };
        self.buttons.push(Button(id, b, name.into()));
        let [x, y, w, h] = b;
        let (a, d) = (x + w / 2, y + h / 2);
        let c = &mut self.paint;
        let hot = self.hover == Some(id);
        let cross = matches!(id, Close | Dismiss);
        if hot {
            c.rect(b, 10, if cross { 0xffe0e6 } else { WHITE })
        }
        let ink = match (hot, cross) {
            (true, true) => 0xc0324c,
            (true, false) => ACCENT,
            _ => 0x334c78,
        };
        match glyph {
            Icon::Close => {
                c.line(&[(a - 5, d - 5), (a + 5, d + 5)], ink, 1.7);
                c.line(&[(a + 5, d - 5), (a - 5, d + 5)], ink, 1.7)
            }
            Icon::Minimize => c.line(&[(a - 6, d), (a + 6, d)], ink, 1.7),
            Icon::Return => arrow(c, a, d, -1, ink),
            Icon::Eye { revealed } => {
                c.line(
                    &[
                        (a - 8, d),
                        (a - 5, d - 3),
                        (a - 2, d - 5),
                        (a + 2, d - 5),
                        (a + 5, d - 3),
                        (a + 8, d),
                        (a + 5, d + 3),
                        (a + 2, d + 5),
                        (a - 2, d + 5),
                        (a - 5, d + 3),
                        (a - 8, d),
                    ],
                    ink,
                    1.45,
                );
                c.rect([a - 2, d - 2, 4, 4], 2, ink);
                if revealed {
                    c.line(&[(a - 7, d - 7), (a + 7, d + 7)], ink, 1.7)
                }
            }
            Icon::Options => sliders(c, a, d, ink),
        }
    }
    fn toggle(&mut self, row: SettingRow, y: i32, x: i32) {
        self.buttons
            .push(Button(row.id, [x - 6, y - 15, 56, 30], row.title.into()));
        let c = &mut self.paint;
        let hot = self.hover == Some(row.id);
        let left = if row.id == Pin {
            350
        } else if row.id == Autostart {
            535
        } else {
            61
        };
        setting_icon(c, row.icon, left, y, if hot { ACCENT } else { INK });
        c.left(
            [left + 19, y, if left == 61 { 180 } else { 84 }],
            row.title,
            14,
            true,
            if hot { ACCENT } else { INK },
        );
        if !row.hint.is_empty() {
            c.left([264, y, 382], row.hint, 13, false, SECONDARY);
        }
        self.draw_switch(x, y, row.value, hot);
    }
    fn switch(&mut self, id: Action, title: &str, x: i32, y: i32, value: f32) {
        self.buttons
            .push(Button(id, [x - 6, y - 15, 56, 30], title.into()));
        self.draw_switch(x, y, value, self.hover == Some(id));
    }
    fn draw_switch(&mut self, x: i32, y: i32, value: f32, hot: bool) {
        let c = &mut self.paint;
        let (off, on) = if hot {
            (0xa9badb, 0x344ae1)
        } else {
            (0xc4d0e6, ACCENT)
        };
        c.shade(
            [x, y - 12, 44, 24],
            12,
            mix(off, 0x487ffc, value),
            mix(off, on, value),
        );
        let x = x + 3 + (20. * value).round() as i32;
        c.rect([x, y - 9, 18, 18], 9, WHITE);
    }
    pub fn launcher(
        bg: &Pixmap,
        portrait: &Pixmap,
        k: f32,
        v: &View,
        hover: Option<Action>,
    ) -> Self {
        let mut ui = Self {
            paint: Canvas::from(bg, k),
            buttons: vec![],
            hover,
        };
        let c = &mut ui.paint;
        c.left([72, 34, 112], "DictaPet", 21, true, INK);
        let (badge, ink, fill) = v.badge();
        let w = if badge.chars().count() == 3 { 82 } else { 95 };
        let x = 603 - w;
        let dot = match ink {
            WARN => 0xf39a32,
            TEAL => 0x1bb793,
            _ => ink,
        };
        c.rect([x, 21, w, 28], 14, fill);
        c.rect([x + 13, 32, 6, 6], 3, dot);
        c.label([x + 20, 21, w - 28, 28], badge, 13, true, ink, true);
        c.line(&[(659, 27), (659, 43)], 0xb8c8ea, 1.);
        if v.settings {
            ui.segment(
                [187, 17, 304, 36],
                [
                    (GeneralTab, "常规设置"),
                    (ChatTab, "语音聊天"),
                    (ToolsTab, "工具中心"),
                ],
                match v.page {
                    Page::General => GeneralTab,
                    Page::Chat => ChatTab,
                    Page::Tools => ToolsTab,
                },
            );
            match v.page {
                Page::General => ui.preferences(v, portrait),
                Page::Chat => ui.chat_preferences(v),
                Page::Tools => ui.tool_preferences(v),
            }
            ui.settings_footer(v);
        } else {
            ui.home(v)
        }
        ui.icon(
            Settings,
            [617, 18, 34, 34],
            if v.settings {
                Icon::Return
            } else {
                Icon::Options
            },
        );
        ui.icon(Minimize, [668, 18, 34, 34], Icon::Minimize);
        ui.icon(Close, [706, 18, 34, 34], Icon::Close);
        ui
    }
    fn home(&mut self, v: &View) {
        let c = &mut self.paint;
        c.left([48, 120, 308], "你好，我是你的", 34, true, INK);
        c.gradient_title([46, 142, 268, 64], "语音小助手", 52, 0x2c78fb, 0x7554f6);
        c.left(
            [48, 238, 340],
            if v.chat.enabled {
                "点击录音，右键可聊天、识别或翻译。"
            } else {
                "点击录音，右键可截图、识别文件或翻译。"
            },
            16,
            false,
            0x455d85,
        );
        for (x, title, hint) in [
            (112, "点击录音", "再点一次结束"),
            (342, "语音转写", "由 DeepSeek 识别"),
            (600, "编辑与复制", "在气泡中修改文字"),
        ] {
            c.left([x, 405, 128], title, 16, true, INK);
            c.left([x, 429, 128], hint, 13, false, SECONDARY);
        }
        if v.notice.is_empty() {
            c.line(
                &[
                    (146, 488),
                    (153, 491),
                    (153, 496),
                    (151, 501),
                    (146, 505),
                    (141, 501),
                    (139, 496),
                    (139, 491),
                    (146, 488),
                ],
                SECONDARY,
                1.5,
            );
            c.line(&[(143, 496), (145, 498), (149, 494)], SECONDARY, 1.6);
            c.label(
                [160, 478, 466, 36],
                if v.chat.enabled {
                    "录音、文字、截图或文件将发送至 DeepSeek，本应用不保存历史。"
                } else {
                    "录音、截图选区或所选文件将发送至 DeepSeek 识别，本应用不保存历史。"
                },
                13,
                false,
                SECONDARY,
                true,
            );
        } else {
            c.label(
                [16, 478, 728, 36],
                &v.notice,
                13,
                false,
                if v.key == Key::Demo { SECONDARY } else { WARN },
                true,
            );
        }
        let primary = if v.auth == Auth::Rejected {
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
        };
        self.button(Start, [48, 279, 173, 48], primary);
        let (id, name) = if v.running {
            (Hide, "收起桌宠")
        } else {
            (Options, "偏好设置")
        };
        self.button(id, [235, 279, 126, 48], name);
    }
    fn segment<const N: usize>(
        &mut self,
        [x, y, w, h]: Box2,
        options: [(Action, &str); N],
        active: Action,
    ) {
        self.paint.rect([x, y, w, h], 12, 0xe1e9fd);
        let width = (w - 4) / N as i32 - 2;
        for (i, (id, label)) in options.into_iter().enumerate() {
            let rect = [x + 3 + i as i32 * (width + 2), y + 3, width, h - 6];
            let selected = id == active;
            self.buttons.push(Button(id, rect, label.into()));
            if selected || self.hover == Some(id) {
                self.paint.rect(rect, 9, WHITE);
            }
            self.paint.label(
                rect,
                label,
                14,
                true,
                if selected { ACCENT } else { SECONDARY },
                true,
            );
        }
    }
    fn shortcut_input(&mut self, v: &View, key: Option<Shortcut>, x: i32, y: i32) {
        let label = if v.record_key {
            "请按组合键…".into()
        } else {
            key.map(Shortcut::label).unwrap_or_else(|| "未设置".into())
        };
        self.button(RecordKey, [x, y, 165, 32], &label);
        self.button(ClearKey, [x + 173, y, 58, 32], "清空");
    }
    fn chat_preferences(&mut self, v: &View) {
        let c = &mut self.paint;
        c.rect([44, 87, 400, 35], 0, WHITE);
        c.rect([50, 91, 28, 28], 9, 0xeaf0ff);
        for (i, h) in [3, 6, 9, 5, 3].into_iter().enumerate() {
            c.rect([55 + i as i32 * 4, 105 - h, 2, h * 2], 1, ACCENT);
        }
        c.left([88, 104, 150], "启用语音聊天", 17, true, INK);
        c.left(
            [244, 105, 410],
            "每次一问一答，回答结束后麦克风保持关闭。",
            14,
            false,
            SECONDARY,
        );
        c.line(&[(49, 128), (711, 128)], 0xdde6f7, 1.);
        c.left([50, 156, 102], "聊天快捷键", 14, true, INK);
        c.left(
            [400, 156, 310],
            "按一次开始录音，再按一次停止并发送。",
            14,
            false,
            SECONDARY,
        );
        c.left(
            [50, 192, 665],
            "也可右键桌宠选择「语音聊天」。录音和文字会发给 DeepSeek，可能产生费用。",
            13,
            false,
            SECONDARY,
        );
        self.switch(
            EnableChat,
            "启用语音聊天",
            667,
            105,
            v.level(EnableChat, v.chat.enabled),
        );
        self.shortcut_input(v, v.chat.shortcut, 154, 140);

        let c = &mut self.paint;
        c.rect([45, 242, 670, 207], 12, WHITE);
        c.left([50, 267, 96], "朗读音色", 14, true, INK);
        c.left(
            [446, 267, 265],
            "每次回答最多朗读 50 字，含标点。",
            13,
            false,
            SECONDARY,
        );
        c.left([50, 319, 100], "风格与性格", 14, true, INK);
        c.rect([154, 299, 428, 40], 10, 0xcfdbf3);
        c.rect([155, 300, 426, 38], 9, 0xf8faff);
        c.left(
            [154, 358, 556],
            "可选预设或直接输入。风格影响回答的措辞，留空使用默认风格。",
            13,
            false,
            SECONDARY,
        );
        c.line(&[(49, 382), (711, 382)], 0xdde6f7, 1.);
        c.left([50, 418, 100], "助手提示词", 14, true, INK);
        c.left(
            [154, 418, 416],
            "内置简短回答规则。编辑后保存文件，下次提问生效。",
            13,
            false,
            SECONDARY,
        );
        self.segment(
            [154, 248, 264, 38],
            [(Stella, "海星 · 女声"), (Tide, "暗潮 · 男声")],
            if v.chat.voice == dictapet_rust::chat::Voice::Tide {
                Tide
            } else {
                Stella
            },
        );
        self.dropdown(StylePreset, [594, 299, 116, 40], "选择预设");
        self.button(EditPrompt, [594, 399, 116, 38], "编辑提示词");
    }
    fn tool_preferences(&mut self, v: &View) {
        let tools = v.chat.tools;
        let c = &mut self.paint;
        c.rect([44, 87, 400, 35], 0, WHITE);
        c.rect([50, 91, 28, 28], 9, 0xeaf0ff);
        sliders(c, 64, 105, ACCENT);
        c.left([88, 104, 146], "AI 工具调用", 17, true, INK);
        c.left(
            [231, 105, 420],
            "语音聊天中可说「先调低音量，再点歌」，最多 6 步。",
            14,
            false,
            SECONDARY,
        );
        c.line(&[(49, 127), (711, 127)], 0xdde6f7, 1.);
        c.left([50, 148, 157], "启用洛雪音乐", 15, true, INK);
        c.left(
            [231, 148, 420],
            "请先在洛雪桌面版中开启开放 API 服务。",
            14,
            false,
            SECONDARY,
        );
        c.left([50, 185, 100], "本机端口", 14, true, INK);
        c.rect([154, 167, 102, 36], 10, 0xcfdbf3);
        c.rect([155, 168, 100, 34], 9, 0xf8faff);
        c.left(
            [392, 185, 320],
            "仅检查播放状态和点歌协议，不控制播放器。",
            13,
            false,
            SECONDARY,
        );
        c.rect([45, 242, 670, 207], 12, WHITE);
        c.left([50, 263, 218], "点歌、搜索时自动唤起洛雪", 14, true, INK);
        c.left([414, 263, 228], "朗读音乐操作结果", 14, true, INK);
        c.line(&[(49, 287), (711, 287)], 0xdde6f7, 1.);
        c.left([50, 315, 100], "录音时", 14, true, INK);
        c.left([490, 315, 221], "转写与语音聊天共用", 13, false, SECONDARY);
        c.left(
            [50, 350, 660],
            match tools.recording {
                Recording::Ignore => "录音时保持音乐原样。可单独启用洛雪音乐并选择降低音量或暂停。",
                Recording::Lower => {
                    "启用洛雪后，录音时音量最多保留 15%，停录时若未手动调节则恢复。"
                }
                Recording::Pause => {
                    "启用洛雪后，仅暂停正在播放的歌曲，停录时若仍停在原曲则继续播放。"
                }
            },
            13,
            false,
            SECONDARY,
        );
        c.line(&[(49, 373), (711, 373)], 0xdde6f7, 1.);
        c.left([50, 398, 100], "可用工具", 14, true, INK);
        c.left(
            [154, 398, 556],
            "点歌、搜索、暂停、继续、下一首、上一首、设置或增减音量",
            14,
            false,
            SECONDARY,
        );
        c.left(
            [154, 427, 556],
            "静音或取消静音、跳转进度、收藏或取消收藏、查询播放信息",
            14,
            false,
            SECONDARY,
        );
        for (id, title, x, y, enabled) in [
            (EnableTools, "AI 工具调用", 667, 105, tools.enabled),
            (EnableMusic, "启用洛雪音乐", 667, 148, tools.lxmusic),
            (LaunchMusic, "自动唤起洛雪", 310, 263, tools.auto_launch),
            (SpeakMusic, "朗读音乐操作结果", 667, 263, tools.speak),
        ] {
            self.switch(id, title, x, y, v.level(id, enabled));
        }
        self.button(
            CheckMusic,
            [270, 167, 104, 36],
            if v.testing {
                "检查中…"
            } else {
                "检查连接"
            },
        );
        self.segment(
            [154, 296, 310, 38],
            [
                (RecordIgnore, "不处理"),
                (RecordLower, "降低音量"),
                (RecordPause, "暂停"),
            ],
            match tools.recording {
                Recording::Ignore => RecordIgnore,
                Recording::Lower => RecordLower,
                Recording::Pause => RecordPause,
            },
        );
    }
    fn preferences(&mut self, v: &View, portrait: &Pixmap) {
        {
            let c = &mut self.paint;
            c.left([81, 103, 164], "DeepSeek API Key", 17, true, INK);
            c.line(&[(245, 96), (245, 111)], 0xd8e1f4, 1.);
            let (label, ink) = v.key_label();
            c.left([258, 104, 449], &label, 13, false, ink);
            if v.focused && !v.clear {
                c.rect([47, 125, 486, 48], 14, 0xe6ebff);
            }
            let edge = if v.clear {
                0xf0bfaa
            } else if v.focused {
                ACCENT
            } else {
                0xcfdbf3
            };
            c.rect([50, 128, 480, 42], 11, edge);
            c.rect([51, 129, 478, 40], 10, 0xf8faff);
            c.left(
                [50, 188, 660],
                if v.clear {
                    "保存后将清除本机 Key，环境变量不受影响。"
                } else {
                    "保存后替换原密钥，留空则沿用当前配置。"
                },
                13,
                false,
                if v.clear { WARN } else { SECONDARY },
            );
            c.rect([49, 247, 662, 208], 13, WHITE);
        }
        let draft = v.draft;
        for y in [281, 334, 375, 416] {
            self.paint.line(&[(49, y), (711, y)], 0xdde6f7, 1.);
        }
        self.toggle(
            SettingRow {
                id: Pin,
                title: "始终置顶",
                hint: "",
                value: v.level(Pin, draft.pin),
                icon: SettingIcon::Pin,
            },
            258,
            457,
        );
        self.toggle(
            SettingRow {
                id: Autostart,
                title: "开机自启动",
                hint: "",
                value: v.level(Autostart, draft.autostart),
                icon: SettingIcon::Autostart,
            },
            258,
            667,
        );
        self.toggle(
            SettingRow {
                id: Auto,
                title: "识别后自动复制",
                hint: "",
                value: v.level(Auto, draft.auto_copy(v.auto_kind)),
                icon: SettingIcon::Copy,
            },
            355,
            667,
        );
        self.toggle(
            SettingRow {
                id: EnableTranslation,
                title: "识别后显示翻译",
                hint: "",
                value: v.level(EnableTranslation, draft.shows_translation(v.translate_kind)),
                icon: SettingIcon::Translation,
            },
            395,
            667,
        );
        self.toggle(
            SettingRow {
                id: Erase,
                title: "关闭时清理自动复制",
                hint: "只清理本应用自动复制且未改动的文字",
                value: v.level(Erase, draft.erase),
                icon: SettingIcon::Erase,
            },
            436,
            667,
        );
        self.dropdown(AutoKind, [264, 341, 122, 28], v.auto_kind.label());
        self.dropdown(TranslateKind, [264, 381, 122, 28], v.translate_kind.label());
        self.language_button([513, 381, 122, 28], draft.language);
        self.paint
            .left([437, 395, 76], "默认语言", 13, false, SECONDARY);
        self.paint.left(
            [411, 355, 230],
            "语音、截图、文件分别保存",
            13,
            false,
            SECONDARY,
        );
        self.paint.left([50, 307, 98], "全局快捷键", 14, true, INK);
        self.shortcut_input(v, draft.shortcut, 150, 291);
        self.paint
            .left([425, 307, 104], "按下时执行", 14, false, SECONDARY);
        self.dropdown(
            ShortcutTarget,
            [536, 291, 175, 32],
            draft.shortcut_kind().label(),
        );
        let c = &mut self.paint;
        c.image(portrait, [48, 247, 26, 22]);
        c.left([80, 258, 70], "桌宠大小", 14, true, INK);
        c.rect([150, 241, 164, 34], 11, 0xeff3fc);
        for (i, (id, name)) in [(Small, "小巧"), (Medium, "标准"), (Large, "较大")]
            .into_iter()
            .enumerate()
        {
            let x = 153 + i as i32 * 53;
            let b = [x, 244, 52, 28];
            self.buttons.push(Button(id, b, name.into()));
            let selected = draft.size == i;
            if selected || self.hover == Some(id) {
                c.rect(b, 8, WHITE);
            }
            c.label(
                b,
                name,
                13,
                true,
                if selected { ACCENT } else { SECONDARY },
                true,
            );
        }
        self.icon(Reveal, [488, 132, 34, 34], Icon::Eye { revealed: v.reveal });
        self.button(
            Test,
            [540, 128, 94, 42],
            if v.testing {
                "测试中…"
            } else {
                "测试连接"
            },
        );
        self.button(
            Clear,
            [644, 128, 66, 42],
            if v.clear { "撤销" } else { "清除" },
        );
    }
    fn settings_footer(&mut self, v: &View) {
        self.button(Back, [26, 474, 100, 42], "返回首页");
        self.button(Save, [594, 474, 140, 42], "保存设置");
        let notice_ink = if v.testing {
            ACCENT
        } else if v.good {
            TEAL
        } else if v.key == Key::Demo {
            SECONDARY
        } else {
            WARN
        };
        if v.notice.is_empty() && v.page == Page::Tools {
            self.paint.label(
                [132, 471, 456, 48],
                "语音控制需同时启用语音聊天、AI 工具调用和洛雪音乐",
                13,
                false,
                SECONDARY,
                true,
            );
        } else if v.notice.is_empty() && v.page == Page::Chat {
            self.paint.label(
                [132, 471, 456, 48],
                "与常规设置共用 API Key，保存后唤醒桌宠即可使用",
                13,
                false,
                SECONDARY,
                true,
            );
        } else if v.notice.is_empty() && v.draft.shortcut == Some(Shortcut::DEFAULT) {
            self.paint.label(
                [132, 471, 456, 48],
                "桌宠唤醒时，Ctrl+T 会占用浏览器的新建标签页快捷键",
                13,
                false,
                WARN,
                true,
            );
        } else if let Some((key, prefs)) = v.notice.split_once('\n') {
            self.paint
                .label([132, 470, 456, 23], key, 14, false, notice_ink, true);
            self.paint
                .label([132, 493, 456, 23], prefs, 13, false, notice_ink, true);
        } else if !v.notice.is_empty() {
            let success;
            let message = if v.good {
                success = format!("✓  {}", v.notice);
                &success
            } else {
                &v.notice
            };
            self.paint
                .label([132, 471, 456, 48], message, 14, false, notice_ink, true);
        }
    }
}
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub enum Auth {
    #[default]
    Unknown,
    Verified,
    Rejected,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    General,
    Chat,
    Tools,
}
#[derive(Default)]
pub struct View {
    pub page: Page,
    pub chat: ChatPrefs,
    pub focused: bool,
    pub slide: Option<(Action, std::time::Instant)>,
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
    pub record_key: bool,
    pub auto_kind: Kind,
    pub translate_kind: Kind,
    pub notice: String,
    pub good: bool,
}
impl View {
    pub fn sliding(&self) -> bool {
        self.slide
            .is_some_and(|(_, start)| start.elapsed().as_secs_f32() * 1000. < SWITCH_MS)
    }
    fn level(&self, id: Action, on: bool) -> f32 {
        let progress = match self.slide {
            Some((button, start)) if button == id => {
                let t = (start.elapsed().as_secs_f32() * 1000. / SWITCH_MS).min(1.);
                t * t * (3. - 2. * t)
            }
            _ => 1.,
        };
        if on { progress } else { 1. - progress }
    }
    fn badge(&self) -> (&'static str, u32, u32) {
        if self.settings && (self.editing || self.clear) && self.key != Key::Demo {
            ("待保存", BLUE, 0xf1f5ff)
        } else if self.auth == Auth::Rejected {
            ("认证失败", WARN, 0xffeddc)
        } else if self.running {
            ("运行中", TEAL, 0xd9f7ef)
        } else {
            match self.key {
                Key::Demo => ("离线演示", BLUE, 0xf1f5ff),
                Key::Stored | Key::Env if self.auth == Auth::Verified => ("已验证", TEAL, 0xd9f7ef),
                Key::Stored | Key::Env => ("已配置", BLUE, 0xf1f5ff),
                Key::Missing => ("待配置", WARN, 0xfff5e5),
                Key::Failed => ("读取失败", WARN, 0xffeddc),
                Key::Pending => ("检查中", MUTED, 0xf3f6ff),
            }
        }
    }
    fn key_label(&self) -> (String, u32) {
        if self.key == Key::Missing && !self.editing && !self.clear && !self.testing {
            return ("尚未配置".into(), SECONDARY);
        }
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
fn switch_motion_finishes_at_the_saved_side() {
    let v = View {
        slide: Some((
            Pin,
            std::time::Instant::now() - std::time::Duration::from_secs(1),
        )),
        ..Default::default()
    };
    assert!(!v.sliding());
    for id in [Pin, Auto, Erase] {
        assert_eq!(v.level(id, true), 1.);
        assert_eq!(v.level(id, false), 0.);
    }
}
#[test]
fn launcher_states_keep_their_actions() {
    let portrait = Pixmap::new(1, 1).unwrap();
    let bg = Pixmap::new(760, 528).unwrap();
    for (key, auth, running, title, secondary) in [
        (Key::Missing, Auth::Unknown, false, "设置 API Key", Options),
        (Key::Stored, Auth::Unknown, false, "唤醒桌宠", Options),
        (Key::Env, Auth::Rejected, false, "更新 API Key", Options),
        (Key::Failed, Auth::Unknown, false, "重新检查", Options),
        (Key::Stored, Auth::Verified, true, "回到桌宠", Hide),
    ] {
        let v = View {
            key,
            auth,
            running,
            ..Default::default()
        };
        let layout = Layout::launcher(&bg, &portrait, 1., &v, None);
        assert!(layout.buttons.iter().any(|b| b.0 == Start && b.2 == title));
        assert!(layout.buttons.iter().any(|b| b.0 == secondary));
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
