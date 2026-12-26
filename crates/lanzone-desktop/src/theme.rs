//! LanZone 桌面端视觉系统：深色/浅色双主题、卡片、按钮、头像与状态色。
//! 设计参考飞秋 / 飞书 / Slack：左侧导航 + 中央浮动邻居画布 + 清晰的信息层级。

use gpui::{App, Div, IntoElement, InteractiveElement, ParentElement, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage, div, prelude::FluentBuilder, px, rgb, rgba};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: u32,
    pub canvas: u32,
    pub panel: u32,
    pub panel_light: u32,
    pub hover: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_soft: u32,
    pub green: u32,
    pub amber: u32,
    pub red: u32,
}

pub const DARK: Palette = Palette {
    bg: 0x0b1020,
    canvas: 0x101830,
    panel: 0x151d33,
    panel_light: 0x1e2944,
    hover: 0x27355a,
    border: 0x2a3856,
    text: 0xeef3ff,
    muted: 0x94a3c4,
    accent: 0x4f7cff,
    accent_soft: 0x243e80,
    green: 0x2dd4a8,
    amber: 0xffb647,
    red: 0xff6376,
};

pub const LIGHT: Palette = Palette {
    bg: 0xf4f7fd,
    canvas: 0xeaf0fb,
    panel: 0xffffff,
    panel_light: 0xeef3fc,
    hover: 0xe2eafb,
    border: 0xd7e0f0,
    text: 0x1b2740,
    muted: 0x64748b,
    accent: 0x3b6ef5,
    accent_soft: 0xdbe6ff,
    green: 0x0ea672,
    amber: 0xe58a0b,
    red: 0xdc3545,
};

use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

static ACCENT_COLOR: AtomicU32 = AtomicU32::new(DARK.accent);
static ACCENT_SOFT_COLOR: AtomicU32 = AtomicU32::new(DARK.accent_soft);

/// 设置全局主题强调色（blue/teal/violet/green/orange），所有 `palette()` 调用即时生效。
pub fn set_accent(name: &str) {
    let (accent, soft) = match name {
        "teal" => (0x2dd4a8, 0x124e46),
        "violet" => (0xa972ff, 0x3d276b),
        "green" => (0x4ade80, 0x1a4d2e),
        "orange" => (0xff8a65, 0x63301f),
        _ => (0x4f7cff, 0x243e80),
    };
    ACCENT_COLOR.store(accent, AtomicOrdering::SeqCst);
    ACCENT_SOFT_COLOR.store(soft, AtomicOrdering::SeqCst);
}

pub fn palette(dark: bool) -> Palette {
    let mut p = if dark { DARK } else { LIGHT };
    p.accent = ACCENT_COLOR.load(AtomicOrdering::SeqCst);
    if dark {
        p.accent_soft = ACCENT_SOFT_COLOR.load(AtomicOrdering::SeqCst);
    }
    p
}

// 兼容旧常量引用
#[allow(dead_code)]
pub const BG: u32 = DARK.bg;
#[allow(dead_code)]
pub const PANEL: u32 = DARK.panel;
pub const PANEL_LIGHT: u32 = DARK.panel_light;
pub const BORDER: u32 = DARK.border;
pub const TEXT: u32 = DARK.text;
pub const MUTED: u32 = DARK.muted;
pub const ACCENT: u32 = DARK.accent;
pub const GREEN: u32 = DARK.green;
pub const AMBER: u32 = DARK.amber;
pub const RED: u32 = DARK.red;

pub fn rgba_from_rgb(rgb_value: u32, alpha: f32) -> Rgba {
    let a = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
    rgba((rgb_value << 8) | a)
}

pub fn orb_color(index: usize) -> u32 {
    const PALETTE: [u32; 8] = [
        0x4f7cff, 0x2dd4a8, 0xff8a65, 0xa972ff, 0xffc857, 0x38bdf8, 0xf472b6, 0x84cc16,
    ];
    PALETTE[index % PALETTE.len()]
}

pub fn status_color(status: &str) -> u32 {
    match status {
        "busy" => DARK.red,
        "away" => DARK.amber,
        "dnd" => 0xa972ff,
        _ => DARK.green,
    }
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "busy" => "忙碌",
        "away" => "离开",
        "dnd" => "勿扰",
        _ => "在线",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
    Active,
}

/// 统一样式按钮；`id` 必须在同一窗口内唯一，避免 GPUI 元素 ID 冲突。
pub fn btn(
    id: &str,
    label: &str,
    kind: ButtonKind,
    dark: bool,
    on_click: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = palette(dark);
    let (bg, fg, border) = match kind {
        ButtonKind::Primary => (p.accent, 0xffffff, p.accent),
        ButtonKind::Active => (p.accent_soft, p.accent, p.accent),
        ButtonKind::Danger => (p.red, 0xffffff, p.red),
        ButtonKind::Ghost => (p.bg, p.muted, p.bg),
        ButtonKind::Secondary => (p.panel_light, p.text, p.border),
    };
    let hover_bg = match kind {
        ButtonKind::Primary => p.accent,
        ButtonKind::Danger => p.red,
        ButtonKind::Ghost => p.hover,
        _ => p.hover,
    };
    div()
        .id(SharedString::from(id.to_string()))
        .flex_none()
        .px_3()
        .py_1p5()
        .rounded_lg()
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(fg))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover_bg)))
        .active(|s| s.opacity(0.85))
        .child(label.to_string())
        .on_click(move |_, window, cx| on_click(window, cx))
}

#[allow(dead_code)]
pub fn button(
    label: &str,
    on_click: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    btn(&format!("btn-{label}"), label, ButtonKind::Secondary, true, on_click)
}

/// 统一的应用卡片容器。
pub fn card(p: Palette) -> Div {
    div()
        .rounded_xl()
        .bg(rgb(p.panel))
        .border_1()
        .border_color(rgb(p.border))
        .shadow_md()
}

/// 从内存字节创建真彩色图像元素（PNG / JPEG / SVG）。
///
/// GPUI 的 `svg()` 被渲染为单色 alpha mask，无法呈现二维码、白板、屏享 JPEG
/// 等彩色内容；`img(ImageSource::Image)` 走完整图像解码器，可正确显示真彩色。
pub fn bitmap(bytes: Vec<u8>, format: gpui::ImageFormat) -> gpui::Img {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    gpui::img(std::sync::Arc::new(gpui::Image {
        format,
        bytes,
        id: hasher.finish(),
    }))
}

/// 头像元素：优先显示自定义 PNG，否则显示首字彩色圆形。
pub fn avatar(
    image_path: Option<&std::path::Path>,
    name: &str,
    color: u32,
    size: f32,
    dark: bool,
) -> Div {
    let p = palette(dark);
    let letter = name.chars().next().map(|c| c.to_string()).unwrap_or_else(|| "?".into());
    let mut d = div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .overflow_hidden()
        .bg(rgb(color))
        .border_1()
        .border_color(rgba_from_rgb(p.text, 0.14))
        .flex()
        .items_center()
        .justify_center();
    if let Some(path) = image_path {
        if let Ok(bytes) = std::fs::read(path) {
            let fallback_letter = letter.clone();
            d = d.child(
                bitmap(bytes, gpui::ImageFormat::Png)
                    .size_full()
                    .with_fallback(move || {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(0xffffff))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(fallback_letter.clone())
                            .into_any_element()
                    }),
            );
        } else {
            d = d.child(letter).text_color(rgb(0xffffff)).font_weight(gpui::FontWeight::SEMIBOLD);
        }
    } else {
        let font = if size >= 72.0 {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::MEDIUM
        };
        d = d
            .child(letter)
            .text_color(rgb(0xffffff))
            .font_weight(font)
            .when(size >= 72.0, |d| d.text_3xl())
            .when((40.0..72.0).contains(&size), |d| d.text_lg())
            .when(size < 40.0, |d| d.text_sm());
    }
    d
}

/// 在主画布上叠加的柔和径向光晕（用大圆低透明度模拟，避免 GPUI 缺少 CSS 渐变）。
pub fn ambient_glows(p: Palette, win_w: f32, win_h: f32) -> Div {
    div()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .size_full()
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left(px(win_w * 0.12))
                .top(px(win_h * 0.10))
                .size(px(340.))
                .rounded_full()
                .bg(rgba_from_rgb(p.accent, 0.10)),
        )
        .child(
            div()
                .absolute()
                .right(px(win_w * 0.08))
                .bottom(px(win_h * 0.08))
                .size(px(300.))
                .rounded_full()
                .bg(rgba_from_rgb(p.green, 0.08)),
        )
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes)
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
