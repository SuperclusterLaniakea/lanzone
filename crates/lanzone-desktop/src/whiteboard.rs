//! 协同白板：归一化矢量笔画、调色板、粗细与橡皮擦。
//!
//! 坐标使用 0..1 归一化值，绘制阶段按画布实际尺寸实时投影到 GPUI Path，
//! 因此窗口缩放、不同分辨率下都能正确显示，也不受 SVG sprite 缓存影响。

use std::sync::{Arc, Mutex};

use gpui::{App, Bounds, PathBuilder, Pixels, Point, Window, point, px, rgb};

/// 共享画布实际绘制边界：输入归一化与 stroke 绘制必须共用同一份 bounds。
/// GPUI 的 `canvas` 回调能拿到真实窗口坐标；内嵌在聊天窗中的通话面板带有父容器偏移，
/// 若用硬编码窗口坐标换算鼠标位置，就会出现「鼠标与笔迹错位」「笔画塌缩成一条」。
pub type WbBoundsCell = Arc<Mutex<Option<Bounds<Pixels>>>>;

pub fn wb_bounds_cell() -> WbBoundsCell {
    Arc::new(Mutex::new(None))
}

pub fn norm_from_event(
    ev_position: Point<Pixels>,
    cell: &WbBoundsCell,
    fallback: Bounds<Pixels>,
) -> (f32, f32) {
    let b = cell.lock().ok().and_then(|g| *g).unwrap_or(fallback);
    let x = ((ev_position.x - b.origin.x) / b.size.width.max(px(1.0))).clamp(0.0, 1.0);
    let y = ((ev_position.y - b.origin.y) / b.size.height.max(px(1.0))).clamp(0.0, 1.0);
    (x, y)
}

/// 绘制全部累积笔画，并把本次实际 bounds 写回共享单元。
pub fn paint_strokes(
    strokes: &[Stroke],
    bounds: Bounds<Pixels>,
    cell: &WbBoundsCell,
    window: &mut Window,
    cx: &App,
) {
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(bounds);
    }
    for st in strokes {
        paint_stroke(st, bounds, window, cx);
    }
}

/// 白板固定白底，保证两端与深色主题下的橡皮擦效果一致。
pub const WB_BG: u32 = 0xFFFFFF;

pub const WB_COLORS: &[(u32, &str)] = &[
    (0x1E293B, "墨黑"),
    (0xEF4444, "朱红"),
    (0x3B82F6, "湖蓝"),
    (0x10B981, "松绿"),
    (0xF59E0B, "琥珀"),
    (0x8B5CF6, "紫罗兰"),
    (0xEC4899, "樱粉"),
    (0x06B6D4, "青蓝"),
];

/// 归一化线宽（相对画布宽度），使窗口缩放时线条粗细等比变化。
pub const WB_WIDTHS: &[(f32, &str)] = &[
    (0.0035, "细"),
    (0.006, "中"),
    (0.012, "粗"),
    (0.024, "特粗"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WbTool {
    Pen,
    Eraser,
}

#[derive(Debug, Clone)]
pub struct Stroke {
    pub from_x: f32,
    pub from_y: f32,
    pub to_x: f32,
    pub to_y: f32,
    pub color: u32,
    pub width: f32,
}

#[derive(Clone)]
pub struct Whiteboard {
    pub strokes: Vec<Stroke>,
    pub drawing: Option<(f32, f32)>,
    pub tool: WbTool,
    pub color: u32,
    pub width: f32,
    pub visible: bool,
}

impl Whiteboard {
    /// `seed` 用于让两端默认笔色不同（例如各自 node_id 或 peer_id 的哈希）。
    pub fn new(seed: u32) -> Self {
        Self {
            strokes: Vec::new(),
            drawing: None,
            tool: WbTool::Pen,
            color: WB_COLORS[(seed as usize) % WB_COLORS.len()].0,
            width: WB_WIDTHS[1].0,
            visible: false,
        }
    }

    pub fn effective_color(&self) -> u32 {
        if self.tool == WbTool::Eraser { WB_BG } else { self.color }
    }

    pub fn effective_width(&self) -> f32 {
        if self.tool == WbTool::Eraser { self.width * 3.0 } else { self.width }
    }

    pub fn push(&mut self, stroke: Stroke) {
        self.strokes.push(stroke);
        if self.strokes.len() > 3000 {
            self.strokes.remove(0);
        }
    }

    pub fn clear(&mut self) {
        self.strokes.clear();
        self.drawing = None;
    }

    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &App) {
        for st in &self.strokes {
            paint_stroke(st, bounds, window, cx);
        }
    }
}

pub fn paint_stroke(st: &Stroke, bounds: Bounds<Pixels>, window: &mut Window, cx: &App) {
    let width = (st.width * bounds.size.width).max(px(1.0));
    let mut path = PathBuilder::stroke(width);
    path.move_to(point(
        bounds.origin.x + bounds.size.width * st.from_x,
        bounds.origin.y + bounds.size.height * st.from_y,
    ));
    path.line_to(point(
        bounds.origin.x + bounds.size.width * st.to_x,
        bounds.origin.y + bounds.size.height * st.to_y,
    ));
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(st.color));
    }
}

pub fn color_name(color: u32) -> &'static str {
    WB_COLORS.iter().find(|(c, _)| *c == color).map(|(_, n)| *n).unwrap_or("自定义")
}

pub fn width_name(width: f32) -> &'static str {
    WB_WIDTHS.iter().find(|(w, _)| (*w - width).abs() < 0.0001).map(|(_, n)| *n).unwrap_or("中")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn normalized_coords_follow_actual_canvas_bounds() {
        let cell = wb_bounds_cell();
        // 内嵌通话面板的真实画布带有父容器偏移，而不是窗口左上角
        let real = Bounds {
            origin: point(px(24.0), px(186.0)),
            size: size(px(600.0), px(190.0)),
        };
        *cell.lock().unwrap() = Some(real);
        let fallback = Bounds {
            origin: point(px(16.0), px(128.0)),
            size: size(px(600.0), px(190.0)),
        };
        let (x, y) = norm_from_event(point(px(324.0), px(281.0)), &cell, fallback);
        assert!((x - 0.5).abs() < 0.001, "x={x}");
        assert!((y - 0.5).abs() < 0.001, "y={y}");
        // 与 paint_stroke 的投影严格互逆
        let px_x = real.origin.x + real.size.width * x;
        let px_y = real.origin.y + real.size.height * y;
        assert!((px_x - px(324.0)).abs() < px(0.1));
        assert!((px_y - px(281.0)).abs() < px(0.1));
    }

    #[test]
    fn whiteboard_accumulates_strokes_until_clear() {
        let mut wb = Whiteboard::new(7);
        for i in 0..64 {
            wb.push(Stroke {
                from_x: 0.1,
                from_y: 0.1,
                to_x: 0.1 + i as f32 * 0.01,
                to_y: 0.2,
                color: wb.color,
                width: wb.width,
            });
        }
        assert_eq!(wb.strokes.len(), 64);
        wb.clear();
        assert!(wb.strokes.is_empty());
    }
}
