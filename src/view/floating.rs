//! The pet is a layered bitmap. The speech bubble hosts a native text editor.
use super::*;
use crate::dock::Edge;
use crate::motion::{Eyes, Pose};
use std::time::Duration;
use tiny_skia::{FilterQuality, PixmapPaint, Transform};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pet {
    Idle,
    Opening,
    Recording,
    Question,
    Thinking,
    Music(usize, usize, &'static str),
    Synthesizing,
    Speaking,
    Answered,
    Processing,
    TextTranslation,
    Complete,
    Retry,
    CheckKey,
}

fn warning(c: &mut Canvas, x: i32, y: i32, ink: u32) {
    c.line(&[(x, y - 6), (x, y + 1)], ink, 2.4);
    c.rect([x - 1, y + 4, 3, 3], 1, ink);
}

pub struct Artwork {
    pub open: Pixmap,
    pub half: Pixmap,
    pub closed: Pixmap,
    pub smile: Pixmap,
    pub speaking: Pixmap,
}

fn sparkle(c: &mut Canvas, x: i32, y: i32, r: i32, ink: u32) {
    if r < 2 {
        return;
    }
    let d = (r / 4).max(1);
    let points = [
        (x, y - r),
        (x + d, y - d),
        (x + r, y),
        (x + d, y + d),
        (x, y + r),
        (x - d, y + d),
        (x - r, y),
        (x - d, y - d),
        (x, y - r),
    ];
    c.line(&points, WHITE, 3.4);
    c.line(&points, ink, 1.4);
    c.line(&[(x, y - r + 1), (x, y + r - 1)], ink, 1.5);
    c.line(&[(x - r + 1, y), (x + r - 1, y)], ink, 1.5);
}

impl Pet {
    pub fn peek(art: &Artwork, k: f32, edge: Edge, amount: f32) -> Option<Canvas> {
        // Pivot in the head. Bring the eyes just inside the edge, leaving
        // the microphone, body and status badge out of the way.
        let (x, y, angle) = match edge {
            Edge::Left => (17., 89., 76.),
            Edge::Right => (167., 89., -76.),
            Edge::Top => (92., 17., 180.),
            Edge::Bottom => (92., 162., 0.),
        };
        let t = amount * amount * (3. - 2. * amount);
        let scale = 1. - 0.47 * t;
        let matrix = Transform::from_translate(-92. * k, -79. * k)
            .post_scale(scale, scale)
            .post_rotate(angle * t)
            .post_translate((92. + (x - 92.) * t) * k, (79. + (y - 79.) * t) * k);
        let mut c = Canvas::new(184, 179, k)?;
        c.img.draw_pixmap(
            0,
            0,
            art.open.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bicubic,
                ..Default::default()
            },
            matrix,
            None,
        );
        Some(c)
    }
    // Cache the scaled artwork once per size. Halving in steps averages adjacent
    // pixels instead of skipping over fine outlines on small sprites.
    pub fn sprite(source: &Pixmap, k: f32, top: i32) -> Option<Pixmap> {
        let w = px(184, k);
        let h = px(159 - top, k);
        let mut factor = 1;
        while w * factor * 2 <= source.width() as i32 {
            factor *= 2;
        }
        let mut layer = Canvas::new(w * factor, h * factor, 1.)?;
        layer.image(source, [0, 0, w * factor, h * factor]);
        while factor > 1 {
            factor /= 2;
            let mut half = Canvas::new(w * factor, h * factor, 1.)?;
            half.img.draw_pixmap(
                0,
                0,
                layer.img.as_ref(),
                &tiny_skia::PixmapPaint {
                    quality: tiny_skia::FilterQuality::Bilinear,
                    ..Default::default()
                },
                tiny_skia::Transform::from_scale(0.5, 0.5),
                None,
            );
            layer = half;
        }
        let mut base = Canvas::new(184, 179, k)?;
        let start = (px(top, k) * w * 4) as usize;
        base.img.data_mut()[start..start + layer.img.data().len()]
            .copy_from_slice(layer.img.data());
        Some(base.img)
    }
    pub fn paint(
        self,
        art: &Artwork,
        k: f32,
        elapsed: Duration,
        demo: bool,
        pose: Pose,
    ) -> Option<Canvas> {
        let source = match (self, pose.eyes) {
            (Self::Recording | Self::Question | Self::Speaking, _) => &art.speaking,
            (Self::Idle, Eyes::Half) => &art.half,
            (Self::Idle, Eyes::Closed) => &art.closed,
            (Self::Complete, Eyes::Happy) => &art.smile,
            _ => &art.open,
        };
        let mut c = if pose.lift == 0. && pose.tilt == 0. {
            Canvas::from(source, k)
        } else {
            let mut frame = Canvas::new(184, 179, k)?;
            // Anchor the torso just behind the badge. Rotate near the chin
            // so that the hair and headdress stay inside the native window.
            let stretch =
                Transform::from_scale(1., 1. + pose.lift / 150.).post_translate(0., -pose.lift * k);
            let rotation = Transform::from_rotate_at(pose.tilt, 92. * k, 106. * k);
            frame.img.draw_pixmap(
                0,
                0,
                source.as_ref(),
                &PixmapPaint {
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                },
                stretch.post_concat(rotation),
                None,
            );
            frame
        };
        if pose.sparkle > 0. {
            sparkle(&mut c, 22, 46, (pose.sparkle * 9.).round() as i32, 0xffb734);
            sparkle(&mut c, 32, 32, (pose.sparkle * 4.).round() as i32, 0xffd45a);
            sparkle(
                &mut c,
                160,
                55,
                (pose.sparkle * 6.).round() as i32,
                0x8796ff,
            );
        }
        let step_label;
        let (w, start, end, label) = match self {
            Self::Idle => (112, 0x306df4, 0x6446ed, "点击说话"),
            Self::Opening => (
                136,
                0x4069e5,
                0x6251da,
                if demo {
                    "准备演示"
                } else {
                    "打开麦克风"
                },
            ),
            Self::Recording => (
                158,
                0xe54365,
                0xcc2b56,
                if demo { "演示中" } else { "录音中" },
            ),
            Self::Processing => (124, 0x6650e9, 0x8a3ed5, "正在识别"),
            Self::Question => (158, 0xe54365, 0xcc2b56, "提问中"),
            Self::Thinking => (124, 0x6650e9, 0x8a3ed5, "正在思考"),
            Self::Music(index, total, action) => {
                step_label = if total > 1 {
                    format!("{index}/{total}  {action}")
                } else {
                    format!("洛雪 · {action}")
                };
                (158, 0x6650e9, 0x8a3ed5, step_label.as_str())
            }
            Self::Synthesizing => (124, 0x6650e9, 0x8a3ed5, "合成语音"),
            Self::Speaking => (
                124,
                0x3475f8,
                0x6449f2,
                if demo { "模拟朗读" } else { "正在朗读" },
            ),
            Self::Answered => (112, 0x00867d, 0x087965, "回答完成"),
            Self::TextTranslation => (112, 0x3475f8, 0x6449f2, "文字翻译"),
            Self::Complete => (112, 0x00867d, 0x087965, "识别完成"),
            Self::Retry => (112, 0xc75a26, 0xbc421f, "点击重试"),
            Self::CheckKey => (112, 0xc75a26, 0xbc421f, "检查密钥"),
        };
        let x = (184 - w) / 2;
        let y = 154;
        c.rect([x - 3, y - 18, w + 6, 36], 18, WHITE);
        c.shade([x, y - 15, w, 30], 15, start, end);
        let a = x + 20;
        let phase = elapsed.as_secs_f32();
        match self {
            Self::Idle => {
                c.rect([a - 3, y - 8, 6, 10], 3, WHITE);
                c.line(
                    &[
                        (a - 6, y - 2),
                        (a - 6, y + 1),
                        (a - 4, y + 4),
                        (a, y + 5),
                        (a + 4, y + 4),
                        (a + 6, y + 1),
                        (a + 6, y - 2),
                    ],
                    WHITE,
                    1.5,
                );
                c.line(&[(a, y + 5), (a, y + 8)], WHITE, 1.6);
            }
            Self::Recording | Self::Question => {
                // Activity indicator only. The capture process still owns all audio.
                for i in 0..5 {
                    let h = 2
                        + ((phase * 10. + i as f32 * 1.25).sin().abs()
                            * (6 - (i - 2_i32).abs()) as f32)
                            .round() as i32;
                    c.rect([x + 12 + i * 5, y - h, 3, 2 * h], 1, WHITE);
                }
                let t = elapsed.as_secs();
                c.label([x + 39, y - 15, 49, 30], label, 14, true, WHITE, true);
                c.rect([x + 93, y - 7, 1, 14], 0, 0xff9eb5);
                c.label(
                    [x + 97, y - 15, 55, 30],
                    &format!("{:02}:{:02}", t / 60, t % 60),
                    14,
                    true,
                    WHITE,
                    true,
                );
                return Some(c);
            }
            Self::Opening
            | Self::Processing
            | Self::Thinking
            | Self::Music(..)
            | Self::Synthesizing
            | Self::Speaking => {
                for i in 0..3 {
                    let dy = ((phase * 7. - i as f32 * 1.4).sin() * 3.).round() as i32;
                    c.rect([a - 7 + i * 6, y - 2 + dy, 4, 4], 2, WHITE);
                }
            }
            Self::Complete | Self::Answered => checkmark(&mut c, a, y, WHITE),
            Self::TextTranslation => {
                setting_icon(&mut c, SettingIcon::Translation, a, y, WHITE);
            }
            Self::CheckKey | Self::Retry => warning(&mut c, a, y, WHITE),
        }
        c.label([x + 29, y - 15, w - 39, 30], label, 14, true, WHITE, true);
        Some(c)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatStage {
    Question,
    Thinking,
    Music(usize, usize, &'static str),
    Synthesizing,
    Speaking,
    Answered,
    NoAudio(&'static str),
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    Ready,
    Automatic,
    Copied,
    Edited,
    Empty,
    Failed,
    Demo,
    Error,
    MusicError,
    OcrError,
    Rejected,
}
impl Feedback {
    pub fn error(self) -> bool {
        matches!(
            self,
            Self::Error | Self::MusicError | Self::OcrError | Self::Rejected
        )
    }
    pub fn pet(self) -> Pet {
        match self {
            Self::Rejected => Pet::CheckKey,
            Self::Error | Self::MusicError | Self::OcrError => Pet::Retry,
            _ => Pet::Complete,
        }
    }
    fn hint(self) -> (&'static str, u32) {
        match self {
            Self::Ready => ("可直接编辑文字，按 Esc 关闭", SECONDARY),
            Self::Automatic => ("已自动复制，修改后请重新复制", TEAL),
            Self::Copied => ("已复制到剪贴板", TEAL),
            Self::Edited => ("已编辑，点击复制最新文字", BLUE),
            Self::Empty => ("请先输入要复制的文字", WARN),
            Self::Failed => ("复制失败，请重试", WARN),
            Self::Demo => ("离线演示不会改写剪贴板", SECONDARY),
            Self::Error => ("点击桌宠可重新录音", WARN),
            Self::MusicError => ("请核对播放器状态后再试", WARN),
            Self::OcrError => ("点击桌宠可重新选择识别内容", WARN),
            Self::Rejected => ("点击桌宠打开设置，检查 API Key", WARN),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bubble {
    pub width: i32,
    pub editor_height: i32,
    pub below: bool,
    pub document: bool,
    pub truncated: bool,
}
impl Bubble {
    pub const TAIL: i32 = 11;
    const FRAME: i32 = 132;
    pub fn height(self) -> i32 {
        Self::FRAME + self.editor_height + if self.document { 0 } else { Self::TAIL }
    }
    pub fn editor(self) -> Box2 {
        [29, self.top() + 61, self.width - 58, self.editor_height]
    }
    fn top(self) -> i32 {
        if self.below { Self::TAIL } else { 0 }
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct TranslationView {
    pub language: dictapet_rust::Language,
    pub has_output: bool,
    pub show_output: bool,
    pub busy: bool,
    pub warning: Option<&'static str>,
    pub standalone: bool,
}

impl Layout {
    pub fn bubble(
        k: f32,
        hover: Option<Action>,
        b: Bubble,
        state: Feedback,
        translation: Option<TranslationView>,
        chat: Option<ChatStage>,
    ) -> Option<Self> {
        let mut ui = Self {
            paint: Canvas::new(b.width, b.height(), k)?,
            buttons: vec![],
            hover,
        };
        let c = &mut ui.paint;
        let err = state.error();
        let translation = translation.filter(|_| !err);
        let standalone = translation.is_some_and(|t| t.standalone);
        let w = b.width;
        let y = b.top();
        let footer = y + 102 + b.editor_height;
        let (accent, tint, edge) = if err {
            (0xc45a26, 0xfff0e6, 0xf9dfcb)
        } else if standalone {
            (ACCENT, 0xeff3ff, 0xd9e4fc)
        } else {
            (TEAL, 0xe0f8f1, 0xd9e4fc)
        };
        // The window region clips the white background to the body and pointer.
        c.img.fill(color(WHITE));
        if let Some(t) = translation.filter(|t| t.has_output) {
            c.rect([16, y + 10, 116, 32], 10, 0xeff3fc);
            for (id, title, x, active) in [
                (Original, "原文", 18, !t.show_output),
                (Translated, "译文", 75, t.show_output),
            ] {
                let rect = [x, y + 12, 55, 28];
                ui.buttons.push(Button(id, rect, title.into()));
                if active {
                    c.rect(rect, 8, WHITE);
                }
                c.label(
                    rect,
                    title,
                    14,
                    true,
                    if active || hover == Some(id) {
                        ACCENT
                    } else {
                        SECONDARY
                    },
                    true,
                );
            }
        } else {
            c.rect([18, y + 13, 26, 26], 13, tint);
            if err {
                warning(c, 31, y + 26, accent)
            } else if standalone {
                setting_icon(c, SettingIcon::Translation, 31, y + 26, accent)
            } else {
                checkmark(c, 31, y + 26, accent)
            }
            c.left(
                [53, y + 26, w - 112],
                if chat.is_some() {
                    if state == Feedback::MusicError {
                        "音乐操作未完成"
                    } else if err {
                        "语音聊天失败"
                    } else {
                        "语音聊天"
                    }
                } else if err {
                    "暂时无法识别"
                } else if b.document {
                    "文件识别"
                } else if standalone {
                    "文字翻译"
                } else {
                    "识别结果"
                },
                17,
                true,
                INK,
            );
        }
        c.rect([16, y + 49, w - 32, b.editor_height + 24], 13, edge);
        c.rect([17, y + 50, w - 34, b.editor_height + 22], 12, WHITE);
        let (info, ink) = match (chat, state) {
            (Some(ChatStage::NoAudio(reason)), _) => (reason, WARN),
            (Some(ChatStage::Failed), Feedback::Error) => ("请用聊天快捷键或右键重新提问", WARN),
            (Some(ChatStage::Synthesizing), Feedback::Ready) => ("正在合成语音…", BLUE),
            (Some(ChatStage::Speaking), Feedback::Ready) => ("关闭气泡可停止朗读", BLUE),
            (Some(ChatStage::Answered), Feedback::Ready) => ("本轮已结束，麦克风已关闭", TEAL),
            _ => state.hint(),
        };
        if b.document {
            ui.button(Export, [w - 129, y + 10, 111, 32], "导出 TXT");
        } else {
            ui.icon(Dismiss, [w - 48, y + 9, 34, 34], Icon::Close);
        }
        let c = &mut ui.paint;
        if let Some(t) = translation {
            let (msg, color) = if let Some(message) = t.warning {
                (message, WARN)
            } else if t.busy {
                ("正在翻译…", BLUE)
            } else {
                match state {
                    Feedback::Ready if t.show_output => ("可编辑译文", TEAL),
                    Feedback::Ready | Feedback::Empty if standalone && !t.has_output => {
                        ("请输入或粘贴原文", SECONDARY)
                    }
                    Feedback::Edited if standalone && !t.has_output => ("Ctrl+Enter 翻译", BLUE),
                    Feedback::Ready => ("可先校对原文", SECONDARY),
                    Feedback::Edited => ("已编辑", BLUE),
                    Feedback::Empty => ("内容为空", WARN),
                    Feedback::Demo => ("演示模式未复制", SECONDARY),
                    Feedback::Automatic => ("已自动复制", TEAL),
                    _ => (info, ink),
                }
            };
            c.left(
                [143, y + 26, w - if b.document { 280 } else { 194 }],
                msg,
                13,
                false,
                color,
            );
        } else {
            c.left(
                [21, footer, if err { w - 42 } else { w - 154 }],
                info,
                13,
                false,
                ink,
            );
        }
        if !err {
            let done = matches!(state, Feedback::Automatic | Feedback::Copied);
            let hot = hover == Some(Copy);
            let compact = translation.is_some() && w < 350;
            let width = if compact { 78 } else { 110 };
            let x = w - 17 - width;
            let rect = [x, footer - 17, width, 34];
            let (a, z, label) = match (done, hot) {
                (true, true) => (0x007267, 0x006352, "已复制"),
                (true, false) => (0x00897d, 0x087760, "已复制"),
                (false, true) => (0x265adf, 0x5538e7, "复制"),
                (false, false) => (0x3475f8, 0x6449f2, "复制"),
            };
            c.shade(rect, 11, a, z);
            if compact {
                c.label(rect, label, 14, true, WHITE, true);
            } else if done {
                checkmark(c, x + 24, footer, WHITE)
            } else {
                c.line(
                    &[
                        (x + 26, footer + 3),
                        (x + 23, footer + 3),
                        (x + 23, footer - 7),
                        (x + 32, footer - 7),
                        (x + 32, footer - 4),
                    ],
                    WHITE,
                    1.5,
                );
                c.line(
                    &[
                        (x + 27, footer - 3),
                        (x + 36, footer - 3),
                        (x + 36, footer + 7),
                        (x + 27, footer + 7),
                        (x + 27, footer - 3),
                    ],
                    WHITE,
                    1.5,
                );
            }
            if !compact {
                c.label([x + 37, footer - 17, 56, 34], label, 14, true, WHITE, true);
            }
            ui.buttons.push(Button(Copy, rect, label.into()));
            if let Some(t) = translation {
                let tw = if compact { 82 } else { 96 };
                let tx = x - tw - 8;
                ui.language_button([17, footer - 17, (tx - 25).min(126), 34], t.language);
                let label = if t.busy {
                    "翻译中…"
                } else if t.has_output {
                    "重新翻译"
                } else {
                    "翻译"
                };
                ui.button(Translate, [tx, footer - 17, tw, 34], label);
            }
        }
        if b.truncated {
            ui.paint.rect([16, y + 44, w - 32, 16], 5, 0xfff0e6);
            ui.paint.label(
                [16, y + 44, w - 32, 16],
                "部分页面已截断，请缩小选区或拆分文件",
                12,
                true,
                WARN,
                true,
            );
        }
        Some(ui)
    }
}
