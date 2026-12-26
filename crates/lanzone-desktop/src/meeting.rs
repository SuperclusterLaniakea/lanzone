//! 多人音视频会议窗口（Teams / 腾讯会议式布局）：成员网格、本地与远端摄像头、
//! 一人共享屏幕给全体、会议协同白板、静音与离会。

use std::collections::HashMap;

use gpui::{
    App, Context, FontWeight, InteractiveElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, SharedString, Styled, Window, canvas, div, prelude::*,
    px, rgb,
};
use tokio::sync::mpsc;

use lanzone_media::MediaSignal;
use lanzone_ui_api::UiCommand;

use crate::theme;
use crate::whiteboard::{
    Stroke, WbBoundsCell, WbTool, WB_BG, WB_COLORS, WB_WIDTHS, Whiteboard,
    norm_from_event, paint_strokes, wb_bounds_cell,
};

const TOP_H: f32 = 52.0;
const WB_TOOL_H: f32 = 42.0;
const BOTTOM_H: f32 = 62.0;
const CANVAS_PAD_X: f32 = 16.0;

pub struct MeetingWindow {
    pub meeting_id: String,
    pub title: String,
    pub host: String,
    pub members: Vec<String>,
    pub screen_sharer: Option<String>,
    pub active_speaker: String,
    pub names: HashMap<String, String>,
    pub cameras: HashMap<String, Vec<u8>>,
    pub screen_frame: Option<Vec<u8>>,
    pub muted: HashMap<String, bool>,
    pub self_id: String,
    pub self_muted: bool,
    pub camera_on: bool,
    pub sharing: bool,
    pub voice_connected: bool,
    pub wb: Whiteboard,
    /// 画布真实绘制边界（由 canvas prepaint/paint 回写），供鼠标坐标归一化使用
    pub wb_bounds: WbBoundsCell,
    pub dark: bool,
    pub cmd_tx: mpsc::Sender<UiCommand>,
    pub on_close: Option<Box<dyn Fn(&mut App) + 'static>>,
}

impl MeetingWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        meeting_id: String,
        title: String,
        host: String,
        members: Vec<String>,
        screen_sharer: Option<String>,
        active_speaker: String,
        names: HashMap<String, String>,
        self_id: String,
        dark: bool,
        cmd_tx: mpsc::Sender<UiCommand>,
        on_close: impl Fn(&mut App) + 'static,
        _cx: &mut Context<Self>,
    ) -> Self {
        let seed: u32 = self_id.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
        Self {
            meeting_id,
            title,
            host,
            members,
            screen_sharer,
            active_speaker,
            names,
            cameras: HashMap::new(),
            screen_frame: None,
            muted: HashMap::new(),
            self_id,
            self_muted: false,
            camera_on: false,
            sharing: false,
            voice_connected: true,
            wb: Whiteboard::new(seed),
            wb_bounds: wb_bounds_cell(),
            dark,
            cmd_tx,
            on_close: Some(Box::new(on_close)),
        }
    }

    pub fn set_names(&mut self, names: HashMap<String, String>, cx: &mut Context<Self>) {
        self.names = names;
        cx.notify();
    }

    pub fn update_state(
        &mut self,
        title: String,
        host: String,
        members: Vec<String>,
        screen_sharer: Option<String>,
        active_speaker: String,
        cx: &mut Context<Self>,
    ) {
        self.title = title;
        self.host = host;
        self.members = members;
        self.screen_sharer = screen_sharer.clone();
        self.active_speaker = active_speaker;
        if screen_sharer.is_none() {
            self.screen_frame = None;
        }
        if self.sharing && screen_sharer.as_deref() != Some(self.self_id.as_str()) {
            self.sharing = false;
        }
        cx.notify();
    }

    pub fn set_screen_frame(&mut self, from: &str, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.screen_sharer.as_deref() != Some(from) {
            self.screen_sharer = Some(from.to_string());
        }
        if !bytes.is_empty() {
            self.screen_frame = Some(bytes);
        }
        cx.notify();
    }

    pub fn set_camera_frame(&mut self, from: &str, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() {
            self.cameras.remove(from);
        } else {
            self.cameras.insert(from.to_string(), bytes);
        }
        cx.notify();
    }

    pub fn set_mute(&mut self, from: &str, muted: bool, cx: &mut Context<Self>) {
        self.muted.insert(from.to_string(), muted);
        cx.notify();
    }

    pub fn push_stroke(&mut self, stroke: Stroke, cx: &mut Context<Self>) {
        self.wb.visible = true;
        self.wb.push(stroke);
        cx.notify();
    }

    pub fn clear_whiteboard(&mut self, cx: &mut Context<Self>) {
        self.wb.clear();
        cx.notify();
    }

    fn nick(&self, id: &str) -> String {
        if id == self.self_id {
            "我".into()
        } else {
            self.names.get(id).cloned().unwrap_or_else(|| {
                format!("成员 {}", &id[..id.len().min(6)])
            })
        }
    }

    fn canvas_bounds(&self, window: &Window) -> gpui::Bounds<Pixels> {
        let win = window.bounds().size;
        let top = TOP_H + if self.wb.visible { WB_TOOL_H } else { 0.0 };
        let h = (win.height - px(top + BOTTOM_H + 16.0)).max(px(100.0));
        let w = (win.width - px(CANVAS_PAD_X * 2.0)).max(px(120.0));
        gpui::Bounds {
            origin: gpui::point(px(CANVAS_PAD_X), px(top)),
            size: gpui::size(w, h),
        }
    }

    fn canvas_norm(&self, ev_position: gpui::Point<Pixels>, window: &Window) -> (f32, f32) {
        norm_from_event(ev_position, &self.wb_bounds, self.canvas_bounds(window))
    }

    fn emit_stroke(&self, from: (f32, f32), to: (f32, f32), color: u32, width: f32) {
        for peer in self.members.iter().filter(|p| *p != &self.self_id) {
            let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
                peer: peer.clone(),
                signal: MediaSignal::WhiteboardStroke {
                    session_id: self.meeting_id.clone(),
                    from_x: from.0,
                    from_y: from.1,
                    to_x: to.0,
                    to_y: to.1,
                    color,
                    width,
                    end: true,
                },
            });
        }
    }

    fn broadcast_clear(&self) {
        for peer in self.members.iter().filter(|p| *p != &self.self_id) {
            let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
                peer: peer.clone(),
                signal: MediaSignal::WhiteboardClear {
                    session_id: self.meeting_id.clone(),
                },
            });
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut App) {
        let _ = self.cmd_tx.try_send(UiCommand::MeetingSetScreenShare {
            meeting_id: self.meeting_id.clone(),
            active: false,
        });
        let _ = self.cmd_tx.try_send(UiCommand::MeetingSetCamera {
            meeting_id: self.meeting_id.clone(),
            active: false,
        });
        let _ = self.cmd_tx.try_send(UiCommand::LeaveMeeting {
            meeting_id: self.meeting_id.clone(),
        });
        if let Some(cb) = self.on_close.as_ref() {
            cb(cx);
        }
        window.remove_window();
    }
}

impl Render for MeetingWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(self.dark);
        let dark = self.dark;
        let this = cx.entity();
        let this_down = this.clone();
        let show_wb = self.wb.visible;
        let wb_tool = self.wb.tool;
        let wb_color = self.wb.color;
        let wb_width = self.wb.width;
        let wb_strokes = if show_wb { self.wb.strokes.clone() } else { Vec::new() };
        let wb_bounds_pre = self.wb_bounds.clone();
        let wb_bounds_paint = self.wb_bounds.clone();
        let canvas_rect = self.canvas_bounds(window);
        let sharing_screen = self.screen_sharer.is_some() && self.screen_frame.is_some();
        let members = self.members.clone();
        let frame = self.screen_frame.clone();
        let sharer_name = self.screen_sharer.as_deref().map(|id| self.nick(id)).unwrap_or_default();

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .child(
                div()
                    .h(px(TOP_H))
                    .flex_none()
                    .px_5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(p.panel))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div().flex().items_center().gap_3()
                            .child(div().text_base().font_weight(FontWeight::SEMIBOLD)
                                .child(format!("📞 {} · {} 人", self.title, members.len())))
                            .child(div().text_xs().text_color(rgb(p.muted))
                                .child(format!("主持人: {} · 发言人: {}", self.nick(&self.host), self.nick(&self.active_speaker)))),
                    )
                    .child(theme::btn("meeting-close", "✕", theme::ButtonKind::Ghost, dark, {
                        let this_close = this_down.clone();
                        move |window, cx| {
                            let _ = this_close.update(cx, |m, cx| m.leave(window, cx));
                        }
                    })),
            )
            .when(show_wb, |d| {
                d.child(
                    div()
                        .h(px(WB_TOOL_H))
                        .flex_none()
                        .px_3()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .flex_wrap()
                        .border_b_1()
                        .border_color(rgb(0xE2E8F0))
                        .bg(rgb(WB_BG))
                        .child(div().text_xs().text_color(rgb(0x334155)).child("笔色"))
                        .children(WB_COLORS.iter().enumerate().map(|(idx, (c, name))| {
                            let this_c = this_down.clone();
                            let color = *c;
                            div()
                                .id(SharedString::from(format!("mtg-wb-color-{idx}")))
                                .size(px(16.))
                                .rounded_full()
                                .bg(rgb(color))
                                .border_2()
                                .border_color(rgb(if wb_color == color && wb_tool == WbTool::Pen { 0x0F172A } else { 0xE2E8F0 }))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    let _ = this_c.update(cx, |m, cx| {
                                        m.wb.color = color;
                                        m.wb.tool = WbTool::Pen;
                                        cx.notify();
                                    });
                                })
                        }))
                        .child(div().text_xs().text_color(rgb(0x334155)).child("粗细"))
                        .children(WB_WIDTHS.iter().enumerate().map(|(idx, (w, label))| {
                            let this_w = this_down.clone();
                            let width = *w;
                            div()
                                .id(SharedString::from(format!("mtg-wb-width-{idx}")))
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(rgb(if (wb_width - width).abs() < 0.0001 && wb_tool == WbTool::Pen { 0xDBEAFE } else { 0xF1F5F9 }))
                                .cursor_pointer()
                                .child(div().text_xs().text_color(rgb(0x1E293B)).child(*label))
                                .on_click(move |_, _, cx| {
                                    let _ = this_w.update(cx, |m, cx| {
                                        m.wb.width = width;
                                        m.wb.tool = WbTool::Pen;
                                        cx.notify();
                                    });
                                })
                        }))
                        .child(theme::btn("mtg-wb-eraser", if wb_tool == WbTool::Eraser { "🧽 橡皮擦 ✓" } else { "🧽 橡皮擦" },
                            if wb_tool == WbTool::Eraser { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary }, dark, {
                            let this_e = this_down.clone();
                            move |_, cx| {
                                let _ = this_e.update(cx, |m, cx| {
                                    m.wb.tool = if m.wb.tool == WbTool::Eraser { WbTool::Pen } else { WbTool::Eraser };
                                    cx.notify();
                                });
                            }
                        }))
                        .child(theme::btn("mtg-wb-clear", "清屏", theme::ButtonKind::Secondary, dark, {
                            let this_clear = this_down.clone();
                            move |_, cx| {
                                let _ = this_clear.update(cx, |m, cx| {
                                    m.clear_whiteboard(cx);
                                    m.broadcast_clear();
                                });
                            }
                        })),
                )
            })
            .when(show_wb, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(canvas_rect.origin.x)
                        .top(canvas_rect.origin.y)
                        .w(canvas_rect.size.width)
                        .h(canvas_rect.size.height)
                        .rounded_xl()
                        .border_1()
                        .border_color(rgb(0xCBD5E1))
                        .bg(rgb(WB_BG))
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            let (x, y) = this.canvas_norm(ev.position, window);
                            this.wb.drawing = Some((x, y));
                            cx.notify();
                        }))
                        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                            let (x, y) = this.canvas_norm(ev.position, window);
                            if let Some(from) = this.wb.drawing {
                                let color = this.wb.effective_color();
                                let width = this.wb.effective_width();
                                this.wb.push(Stroke { from_x: from.0, from_y: from.1, to_x: x, to_y: y, color, width });
                                this.emit_stroke(from, (x, y), color, width);
                                this.wb.drawing = Some((x, y));
                                cx.notify();
                            }
                        }))
                        .on_mouse_up(MouseButton::Left, cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                            let (x, y) = this.canvas_norm(ev.position, window);
                            this.wb.drawing = None;
                            cx.notify();
                            let _ = (x, y);
                        }))
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    if let Ok(mut guard) = wb_bounds_pre.lock() {
                                        *guard = Some(bounds);
                                    }
                                    wb_strokes.clone()
                                },
                                move |bounds, strokes, window, cx| {
                                    paint_strokes(&strokes, bounds, &wb_bounds_paint, window, cx);
                                },
                            )
                            .size_full(),
                        ),
                )
            })
            .when(!show_wb, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .when(sharing_screen, |d| {
                            d.child(
                                div()
                                    .flex_1()
                                    .min_h(px(120.))
                                    .rounded_xl()
                                    .border_1()
                                    .border_color(rgb(p.accent))
                                    .bg(rgb(0x0b1020))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div().px_3().py_1().text_xs().text_color(rgb(p.accent))
                                            .child(format!("🖥️ {} 正在共享屏幕", sharer_name)),
                                    )
                                    .when_some(frame, |d2, bytes| {
                                        d2.child(theme::bitmap(bytes, gpui::ImageFormat::Jpeg).flex_1().size_full())
                                    }),
                            )
                        })
                        .child(
                            div()
                                .id("meeting-grid")
                                .flex()
                                .flex_wrap()
                                .gap_3()
                                .justify_center()
                                .overflow_y_scroll()
                                .when(sharing_screen, |d| d.h(px(130.)))
                                .when(!sharing_screen, |d| d.flex_1())
                                .children(members.iter().map(|id| {
                                    let nick = self.nick(id);
                                    let muted = self.muted.get(id).copied().unwrap_or(false);
                                    let is_speaker = id == &self.active_speaker;
                                    let cam = self.cameras.get(id).cloned();
                                    let has_cam = cam.is_some();
                                    let size = if sharing_screen { 100.0 } else { 176.0 };
                                    div()
                                        .w(px(size))
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div()
                                                .w(px(size))
                                                .h(px(size * 0.68))
                                                .rounded_xl()
                                                .border_2()
                                                .border_color(rgb(if is_speaker { p.green } else { p.border }))
                                                .bg(rgb(p.canvas))
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .when_some(cam, |d2, bytes| {
                                                    d2.child(theme::bitmap(bytes, gpui::ImageFormat::Jpeg).size_full())
                                                })
                                                .when(!has_cam, |d2| {
                                                    d2.child(theme::avatar(None, &nick, p.accent, size * 0.40, dark))
                                                }),
                                        )
                                        .child(
                                            div().flex().items_center().gap_1()
                                                .child(div().text_xs().truncate().child(nick))
                                                .when(muted, |d2| d2.child(div().text_xs().child("🔇")))
                                                .when(is_speaker, |d2| {
                                                    d2.child(div().text_xs().text_color(rgb(p.green)).child("🎙️"))
                                                }),
                                        )
                                })),
                        ),
                )
            })
            .child(
                div()
                    .h(px(BOTTOM_H))
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .flex_wrap()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.panel))
                    .child(theme::btn("mtg-mute", if self.self_muted { "🔊 取消静音" } else { "🔇 静音" },
                        if self.self_muted { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary }, dark, {
                            let this_btn = this_down.clone();
                            let mid = self.meeting_id.clone();
                            let cmd = self.cmd_tx.clone();
                            move |_, cx| {
                                let _ = this_btn.update(cx, |m, cx| {
                                    m.self_muted = !m.self_muted;
                                    let _ = cmd.try_send(UiCommand::MeetingSetMute {
                                        meeting_id: mid.clone(),
                                        muted: m.self_muted,
                                    });
                                    cx.notify();
                                });
                            }
                        }))
                    .child(theme::btn("mtg-camera", if self.camera_on { "📷 关闭摄像头" } else { "📷 摄像头" },
                        if self.camera_on { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary }, dark, {
                            let this_btn = this_down.clone();
                            let mid = self.meeting_id.clone();
                            let cmd = self.cmd_tx.clone();
                            move |_, cx| {
                                let _ = this_btn.update(cx, |m, cx| {
                                    m.camera_on = !m.camera_on;
                                    if !m.camera_on {
                                        m.cameras.remove(&m.self_id.clone());
                                    }
                                    let _ = cmd.try_send(UiCommand::MeetingSetCamera {
                                        meeting_id: mid.clone(),
                                        active: m.camera_on,
                                    });
                                    cx.notify();
                                });
                            }
                        }))
                    .child(theme::btn("mtg-share", if self.sharing { "🖥️ 停止共享" } else { "🖥️ 共享屏幕" },
                        if self.sharing { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary }, dark, {
                            let this_btn = this_down.clone();
                            let mid = self.meeting_id.clone();
                            let cmd = self.cmd_tx.clone();
                            move |_, cx| {
                                let _ = this_btn.update(cx, |m, cx| {
                                    m.sharing = !m.sharing;
                                    let _ = cmd.try_send(UiCommand::MeetingSetScreenShare {
                                        meeting_id: mid.clone(),
                                        active: m.sharing,
                                    });
                                    cx.notify();
                                });
                            }
                        }))
                    .child(theme::btn("mtg-wb", if show_wb { "📝 收起白板" } else { "📝 白板" },
                        if show_wb { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary }, dark, {
                            let this_btn = this_down.clone();
                            move |_, cx| {
                                let _ = this_btn.update(cx, |m, cx| {
                                    let next = !m.wb.visible;
                                    m.wb.visible = next;
                                    m.wb.drawing = None;
                                    cx.notify();
                                });
                            }
                        }))
                    .child(theme::btn("mtg-leave", "🚪 离开会议", theme::ButtonKind::Danger, dark, {
                        let this_leave = this_down.clone();
                        move |window, cx| {
                            let _ = this_leave.update(cx, |m, cx| m.leave(window, cx));
                        }
                    })),
            )
    }
}
