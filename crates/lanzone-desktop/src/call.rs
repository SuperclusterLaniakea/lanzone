//! 通话窗口：来电接听/拒绝、音视频状态提示、摄像头/屏幕共享、举手与协同白板。

use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, App, Context, ElementId, FontWeight, InteractiveElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    SharedString, Styled, Window, canvas, div, ease_in_out, prelude::*, px, rgb,
};
use tokio::sync::mpsc;

use lanzone_media::MediaSignal;
use lanzone_ui_api::UiCommand;

use crate::theme;
use crate::whiteboard::{
    Stroke, WbBoundsCell, WbTool, WB_BG, WB_COLORS, WB_WIDTHS, Whiteboard,
    norm_from_event, paint_strokes, wb_bounds_cell,
};

/// 内嵌在聊天窗口顶部时的固定布局，保证鼠标坐标与画布视觉严格一致：
/// ChatWindow 顶栏 62 + CallWindow 状态条 38 + 提示条 28
pub const EMBED_CANVAS_TOP: f32 = 128.0;
pub const EMBED_CANVAS_MARGIN_X: f32 = 16.0;
pub const EMBED_CANVAS_HEIGHT: f32 = 190.0;

pub struct CallWindow {
    pub peer_id: String,
    pub nickname: String,
    pub session_id: String,
    pub video: bool,
    pub screen_share: bool,
    pub incoming: bool,
    pub connected: bool,
    /// 对方已接听（可能媒体协商尚未完成），UI 不应继续显示「连接中」
    pub accepted: bool,
    pub audio_muted: bool,
    pub remote_audio_muted: bool,
    pub hand_raised: bool,
    pub remote_hand_raised: bool,
    pub wb: Whiteboard,
    /// 画布真实绘制边界（由 canvas prepaint/paint 回写），供鼠标坐标归一化使用
    pub wb_bounds: WbBoundsCell,
    pub screen_sharing: bool,
    pub remote_sharing: bool,
    pub camera_on: bool,
    pub remote_camera: bool,
    pub screen_frame_b64: Option<String>,
    pub camera_frame_b64: Option<String>,
    pub status: String,
    pub banner: String,
    pub dark: bool,
    pub avatar_path: Option<std::path::PathBuf>,
    pub color: u32,
    /// 远程鼠标移动节流（约 30Hz），避免信令队列堆积导致鼠标迟滞
    pub last_remote_move: Option<Instant>,
    /// 对方请求远程协助，等待我授权
    pub remote_request_pending: bool,
    /// 远程协助会话进行中
    pub remote_control_active: bool,
    /// true = 我在控制对方；false = 对方在控制我（需执行输入注入）
    pub remote_controlling: bool,
    pub cmd_tx: mpsc::Sender<UiCommand>,
    pub on_close: Option<Box<dyn Fn(&mut App) + 'static>>,
}

impl CallWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        peer_id: String,
        nickname: String,
        session_id: String,
        video: bool,
        screen_share: bool,
        incoming: bool,
        dark: bool,
        avatar_path: Option<std::path::PathBuf>,
        color: u32,
        local_seed: u32,
        cmd_tx: mpsc::Sender<UiCommand>,
        on_close: impl Fn(&mut App) + 'static,
        _cx: &mut Context<Self>,
    ) -> Self {
        let peer_seed: u32 = peer_id.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
        Self {
            peer_id,
            nickname,
            session_id,
            video,
            screen_share,
            incoming,
            connected: false,
            accepted: false,
            audio_muted: false,
            remote_audio_muted: false,
            hand_raised: false,
            remote_hand_raised: false,
            wb: Whiteboard::new(peer_seed ^ local_seed),
            wb_bounds: wb_bounds_cell(),
            screen_sharing: false,
            remote_sharing: false,
            camera_on: false,
            remote_camera: false,
            screen_frame_b64: None,
            camera_frame_b64: None,
            status: if incoming {
                "来电呼入，请接听".into()
            } else {
                "正在呼叫对方…".into()
            },
            banner: if incoming {
                "对方邀请你加入通话".into()
            } else {
                "等待对方接听；无音频设备时仍可通话并使用白板/屏幕共享".into()
            },
            dark,
            avatar_path,
            color,
            last_remote_move: None,
            remote_request_pending: false,
            remote_control_active: false,
            remote_controlling: false,
            cmd_tx,
            on_close: Some(Box::new(on_close)),
        }
    }

    pub fn set_connected(&mut self, connected: bool, cx: &mut Context<Self>) {
        self.connected = connected;
        self.accepted = connected;
        self.incoming = false;
        self.status = if connected { "通话已连接" } else { "通话已断开" }.into();
        if connected {
            self.banner = "可使用下方按钮静音、举手、共享屏幕或打开白板".into();
        }
        cx.notify();
    }

    /// 对方已接听或我方已接听：立即切换「连接中」状态，露出通话工具栏。
    pub fn set_accepted(&mut self, cx: &mut Context<Self>) {
        self.incoming = false;
        self.accepted = true;
        self.status = "对方已接听 · 通话中".into();
        self.banner = "已接听，可使用白板 / 屏幕共享 / 远程控制".into();
        cx.notify();
    }

    pub fn request_remote_control(&mut self, cx: &mut Context<Self>) {
        let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
            peer: self.peer_id.clone(),
            signal: MediaSignal::RemoteControlRequest {
                session_id: self.session_id.clone(),
            },
        });
        self.banner = "已请求远程协助授权，等待对方确认…".into();
        cx.notify();
    }

    pub fn set_remote_request(&mut self, cx: &mut Context<Self>) {
        self.remote_request_pending = true;
        self.banner = "对方请求远程协助，请在下方选择允许或拒绝".into();
        cx.notify();
    }

    pub fn decide_remote_request(&mut self, allowed: bool, cx: &mut Context<Self>) {
        self.remote_request_pending = false;
        let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
            peer: self.peer_id.clone(),
            signal: MediaSignal::RemoteControlAuthorize {
                session_id: self.session_id.clone(),
                allowed,
            },
        });
        if allowed {
            self.remote_control_active = true;
            self.remote_controlling = false;
            self.screen_sharing = true;
            let _ = self.cmd_tx.try_send(UiCommand::StartScreenShare {
                peer: self.peer_id.clone(),
                session_id: self.session_id.clone(),
            });
            self.banner = "已授权对方远程协助并共享屏幕，可随时点击「结束远程」收回权限".into();
        } else {
            self.banner = "已拒绝远程协助请求".into();
        }
        cx.notify();
    }

    pub fn set_remote_authorized(&mut self, controlling: bool, cx: &mut Context<Self>) {
        self.remote_control_active = true;
        self.remote_controlling = controlling;
        self.remote_request_pending = false;
        self.banner = if controlling {
            "远程协助已开启，可在对方屏幕上移动/点击操作".into()
        } else {
            "对方已授权远程协助".into()
        };
        cx.notify();
    }

    pub fn set_remote_stopped(&mut self, cx: &mut Context<Self>) {
        self.remote_control_active = false;
        self.remote_controlling = false;
        self.remote_request_pending = false;
        self.banner = "远程协助已结束".into();
        cx.notify();
    }

    pub fn stop_remote_control(&mut self, cx: &mut Context<Self>) {
        let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
            peer: self.peer_id.clone(),
            signal: MediaSignal::RemoteControlStop {
                session_id: self.session_id.clone(),
            },
        });
        self.set_remote_stopped(cx);
    }

    pub fn apply_remote_input(&mut self, payload: &str, cx: &mut Context<Self>) {
        if !self.remote_control_active || self.remote_controlling {
            return;
        }
        if let Err(e) = lanzone_platform::input::apply_remote_event(payload) {
            self.banner = format!("远程输入失败: {e}");
            cx.notify();
        }
    }

    pub fn emit_remote_input(
        &mut self,
        kind: &str,
        x: f32,
        y: f32,
        button: Option<&str>,
        delta: Option<f64>,
    ) {
        if !self.remote_control_active || !self.remote_controlling {
            return;
        }
        // 鼠标移动按 30Hz 节流，避免每像素一次加密信令造成接收端光标滞后、发飘
        if kind == "move" {
            let now = Instant::now();
            if self.last_remote_move.is_some_and(|t| now.duration_since(t) < Duration::from_millis(33)) {
                return;
            }
            self.last_remote_move = Some(now);
        }
        let mut obj = serde_json::json!({ "type": kind, "x": x, "y": y });
        if let Some(b) = button {
            obj["button"] = serde_json::json!(b);
        }
        if let Some(d) = delta {
            obj["delta"] = serde_json::json!(d);
        }
        let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
            peer: self.peer_id.clone(),
            signal: MediaSignal::RemoteControlInput {
                session_id: self.session_id.clone(),
                payload: obj.to_string(),
            },
        });
    }

    pub fn set_banner(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.banner = text.into();
        cx.notify();
    }

    pub fn set_local_mute(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.audio_muted = muted;
        self.banner = if muted { "你已静音" } else { "已取消静音" }.into();
        cx.notify();
    }

    pub fn set_remote_mute(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.remote_audio_muted = muted;
        cx.notify();
    }

    pub fn set_hand_raised(&mut self, raised: bool, cx: &mut Context<Self>) {
        self.hand_raised = raised;
        self.banner = if raised { "你已举手" } else { "已放下手" }.into();
        cx.notify();
    }

    pub fn set_remote_hand_raised(&mut self, raised: bool, cx: &mut Context<Self>) {
        self.remote_hand_raised = raised;
        cx.notify();
    }

    pub fn push_stroke(&mut self, stroke: Stroke, cx: &mut Context<Self>) {
        // 对方一落笔就自动展开白板，避免出现「两边画不出来」的假象
        self.wb.visible = true;
        self.wb.push(stroke);
        cx.notify();
    }

    pub fn clear_whiteboard(&mut self, cx: &mut Context<Self>) {
        self.wb.clear();
        cx.notify();
    }

    pub fn show_whiteboard(&mut self, show: bool, cx: &mut Context<Self>) {
        self.wb.visible = show;
        if show {
            self.wb.drawing = None;
        }
        cx.notify();
    }

    pub fn set_screen_sharing(&mut self, active: bool, cx: &mut Context<Self>) {
        self.screen_sharing = active;
        cx.notify();
    }

    pub fn set_remote_sharing(&mut self, active: bool, cx: &mut Context<Self>) {
        self.remote_sharing = active;
        if !active {
            self.screen_frame_b64 = None;
        }
        cx.notify();
    }

    pub fn set_screen_frame(&mut self, jpeg_b64: String, cx: &mut Context<Self>) {
        self.remote_sharing = true;
        self.screen_frame_b64 = Some(jpeg_b64);
        cx.notify();
    }

    pub fn set_camera_frame(&mut self, jpeg_b64: String, cx: &mut Context<Self>) {
        self.remote_camera = true;
        self.camera_frame_b64 = Some(jpeg_b64);
        cx.notify();
    }

    pub fn emit_stroke(&self, from: (f32, f32), to: (f32, f32), end: bool, color: u32, width: f32) {
        let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
            peer: self.peer_id.clone(),
            signal: MediaSignal::WhiteboardStroke {
                session_id: self.session_id.clone(),
                from_x: from.0,
                from_y: from.1,
                to_x: to.0,
                to_y: to.1,
                color,
                width,
                end,
            },
        });
    }

    fn close_window(&self, _window: &mut Window, cx: &mut App) {
        // 按 QQ 逻辑：关闭通话面板即结束本次通话/视频。
        // 尚未接听的来电关闭或点「拒绝」都统一走 RejectCall，
        // 由 ui-api 层停铃、清理页面提示并向对端发送 CallReject。
        // 通话面板内嵌在聊天窗口中，不调用 remove_window，由 on_close 移除面板。
        if self.incoming && !self.accepted {
            let _ = self.cmd_tx.try_send(UiCommand::RejectCall {
                peer: self.peer_id.clone(),
                session_id: self.session_id.clone(),
                reason: "用户拒绝".into(),
            });
        } else {
            let _ = self.cmd_tx.try_send(UiCommand::EndCall {
                peer: self.peer_id.clone(),
                session_id: self.session_id.clone(),
            });
        }
        if self.screen_sharing {
            let _ = self.cmd_tx.try_send(UiCommand::StopScreenShare {
                peer: self.peer_id.clone(),
                session_id: self.session_id.clone(),
            });
        }
        if self.camera_on {
            let _ = self.cmd_tx.try_send(UiCommand::StopCamera);
        }
        if self.remote_control_active {
            let _ = self.cmd_tx.try_send(UiCommand::SendMediaSignal {
                peer: self.peer_id.clone(),
                signal: MediaSignal::RemoteControlStop {
                    session_id: self.session_id.clone(),
                },
            });
        }
        if let Some(cb) = self.on_close.as_ref() {
            cb(cx);
        }
    }

    /// 内嵌画布在窗口中的几何位置（与 render 中的布局严格对应）。
    fn canvas_bounds(&self, window: &Window) -> gpui::Bounds<Pixels> {
        let win = window.bounds().size;
        let w = (win.width - px(EMBED_CANVAS_MARGIN_X * 2.0)).max(px(120.0));
        gpui::Bounds {
            origin: gpui::point(px(EMBED_CANVAS_MARGIN_X), px(EMBED_CANVAS_TOP)),
            size: gpui::size(w, px(EMBED_CANVAS_HEIGHT)),
        }
    }

    fn canvas_norm(&self, ev_position: gpui::Point<Pixels>, window: &Window) -> (f32, f32) {
        norm_from_event(ev_position, &self.wb_bounds, self.canvas_bounds(window))
    }
}

impl Render for CallWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(self.dark);
        let this = cx.entity();
        let this_down = this.clone();
        let status = self.status.clone();
        let banner = self.banner.clone();
        let nick = self.nickname.clone();
        let incoming = self.incoming;
        let connected = self.connected || self.accepted;
        let show_wb = self.wb.visible;
        let wb_tool = self.wb.tool;
        let wb_color = self.wb.color;
        let wb_width = self.wb.width;
        let show_canvas = show_wb
            || self.remote_sharing
            || (self.remote_camera && self.camera_frame_b64.is_some())
            || (self.remote_control_active && self.remote_controlling);
        let avatar_path = self.avatar_path.clone();
        let color = self.color;
        let canvas_rect = self.canvas_bounds(window);
        let frame = if self.remote_sharing {
            self.screen_frame_b64.as_deref().and_then(decode_jpeg)
        } else if self.remote_camera {
            self.camera_frame_b64.as_deref().and_then(decode_jpeg)
        } else {
            None
        };
        let wb_strokes = if show_wb { self.wb.strokes.clone() } else { Vec::new() };
        let wb_bounds_pre = self.wb_bounds.clone();
        let wb_bounds_paint = self.wb_bounds.clone();
        let ring = Animation::new(Duration::from_millis(1400))
            .repeat()
            .with_easing(ease_in_out)
            .with_max_fps(30.0);

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .child(
                div()
                    .h(px(38.))
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(p.panel))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(8.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(rgb(if connected { p.green } else { p.amber })),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{} · {}", if incoming { "来电" } else { "音视频通话" }, nick)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(p.muted))
                                    .child(format!("{status} · {}", &self.session_id[..self.session_id.len().min(8)])),
                            ),
                    )
                    .child(theme::btn("call-close", "结束通话", theme::ButtonKind::Ghost, self.dark, {
                        let this_close = this_down.clone();
                        move |window, cx| {
                            let _ = this_close.update(cx, |call, cx| call.close_window(window, cx));
                        }
                    })),
            )
            .child(
                div()
                    .h(px(28.))
                    .flex_none()
                    .px_4()
                    .bg(theme::rgba_from_rgb(p.accent, 0.12))
                    .border_b_1()
                    .border_color(theme::rgba_from_rgb(p.accent, 0.25))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(rgb(p.accent))
                            .child(banner.clone()),
                    ),
            )
            .when(self.remote_request_pending, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(EMBED_CANVAS_MARGIN_X))
                        .right(px(EMBED_CANVAS_MARGIN_X))
                        .top(px(EMBED_CANVAS_TOP))
                        .rounded_xl()
                        .px_5()
                        .py_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .bg(theme::rgba_from_rgb(p.amber, 0.15))
                        .border_b_1()
                        .border_color(rgb(p.amber))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.amber))
                                .child(format!("⚠️ {nick} 请求远程控制你的电脑")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(theme::btn("rc-allow", "✅ 允许", theme::ButtonKind::Primary, self.dark, {
                                    let this_rc = this_down.clone();
                                    move |_, cx| {
                                        let _ = this_rc.update(cx, |c, cx| c.decide_remote_request(true, cx));
                                    }
                                }))
                                .child(theme::btn("rc-deny", "❌ 拒绝", theme::ButtonKind::Danger, self.dark, {
                                    let this_rc = this_down.clone();
                                    move |_, cx| {
                                        let _ = this_rc.update(cx, |c, cx| c.decide_remote_request(false, cx));
                                    }
                                })),
                        ),
                )
            })
            .child(
                div()
                    .h(px(EMBED_CANVAS_HEIGHT + 16.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .when(!show_canvas, |d| {
                        d.child(
                            div()
                                .relative()
                                .size(px(64.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(incoming || !connected, |ring_d| {
                                    ring_d.child(
                                        div()
                                            .absolute()
                                            .size(px(72.))
                                            .rounded_full()
                                            .bg(theme::rgba_from_rgb(if incoming { p.amber } else { p.accent }, 0.30))
                                            .with_animation(
                                                ElementId::Name(SharedString::from("call-ring")),
                                                ring,
                                                move |d, t| {
                                                    let w = (t * std::f32::consts::PI * 2.0).sin().abs();
                                                    d.opacity(0.25 + 0.65 * w)
                                                        .size(px(64. + 14.0 * w))
                                                },
                                            ),
                                    )
                                })
                                .child(theme::avatar(avatar_path.as_deref(), &nick, color, 56.0, self.dark)),
                        )
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!(
                                "{} · {}",
                                if self.video { "视频通话" } else { "语音通话" },
                                if self.screen_share { "含屏幕共享" } else { "端到端加密" }
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded_full()
                                    .bg(theme::rgba_from_rgb(if connected { p.green } else { p.amber }, 0.18))
                                    .text_xs()
                                    .text_color(rgb(if connected { p.green } else { p.amber }))
                                    .child(status.clone()),
                            )
                            .when(self.remote_audio_muted, |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded_full()
                                        .bg(theme::rgba_from_rgb(p.amber, 0.18))
                                        .text_xs()
                                        .text_color(rgb(p.amber))
                                        .child("对方已静音"),
                                )
                            })
                            .when(self.remote_hand_raised, |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded_full()
                                        .bg(theme::rgba_from_rgb(p.accent, 0.18))
                                        .text_xs()
                                        .text_color(rgb(p.accent))
                                        .child("✋ 对方举手"),
                                )
                            })
                            .when(self.hand_raised, |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded_full()
                                        .bg(theme::rgba_from_rgb(p.amber, 0.18))
                                        .text_xs()
                                        .text_color(rgb(p.amber))
                                        .child("✋ 我已举手"),
                                )
                            }),
                    ),
            )
            .when(show_canvas, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(canvas_rect.origin.x)
                        .top(canvas_rect.origin.y)
                        .w(canvas_rect.size.width)
                        .h(canvas_rect.size.height)
                        .rounded_xl()
                        .border_1()
                        .border_color(rgb(p.border))
                        .overflow_hidden()
                        .when(show_wb, |d| d.bg(rgb(WB_BG)))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            let (x, y) = this.canvas_norm(ev.position, window);
                            if this.remote_control_active && this.remote_controlling {
                                this.emit_remote_input("down", x, y, Some("left"), None);
                                return;
                            }
                            if !this.wb.visible {
                                return;
                            }
                            this.wb.drawing = Some((x, y));
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, window, _cx| {
                            if this.remote_control_active && this.remote_controlling {
                                let (x, y) = this.canvas_norm(ev.position, window);
                                this.emit_remote_input("down", x, y, Some("right"), None);
                            }
                        }))
                        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                            let (x, y) = this.canvas_norm(ev.position, window);
                            if this.remote_control_active && this.remote_controlling {
                                this.emit_remote_input("move", x, y, None, None);
                            }
                            if let Some(from) = this.wb.drawing {
                                let color = this.wb.effective_color();
                                let width = this.wb.effective_width();
                                let st = Stroke {
                                    from_x: from.0,
                                    from_y: from.1,
                                    to_x: x,
                                    to_y: y,
                                    color,
                                    width,
                                };
                                this.wb.push(st);
                                this.emit_stroke(from, (x, y), false, color, width);
                                this.wb.drawing = Some((x, y));
                                cx.notify();
                            }
                        }))
                        .on_mouse_up(MouseButton::Left, cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                            let (x, y) = this.canvas_norm(ev.position, window);
                            if this.remote_control_active && this.remote_controlling {
                                this.emit_remote_input("up", x, y, Some("left"), None);
                                return;
                            }
                            if let Some(from) = this.wb.drawing.take() {
                                let color = this.wb.effective_color();
                                let width = this.wb.effective_width();
                                this.emit_stroke(from, (x, y), true, color, width);
                            }
                            cx.notify();
                        }))
                        .on_mouse_up(MouseButton::Right, cx.listener(move |this, ev: &MouseUpEvent, window, _cx| {
                            if this.remote_control_active && this.remote_controlling {
                                let (x, y) = this.canvas_norm(ev.position, window);
                                this.emit_remote_input("up", x, y, Some("right"), None);
                            }
                        }))
                        .when_some(frame, |d, bytes| {
                            d.child(theme::bitmap(bytes, gpui::ImageFormat::Jpeg).size_full())
                        })
                        .when(show_wb, |d| {
                            d.child(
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
                            )
                        }),
                )
            })
            .when(show_wb, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_3()
                        .py_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .flex_wrap()
                        .border_t_1()
                        .border_color(rgb(0xE2E8F0))
                        .bg(rgb(WB_BG))
                        .child(div().text_xs().text_color(rgb(0x334155)).child("笔色"))
                        .children(WB_COLORS.iter().enumerate().map(|(idx, (c, name))| {
                            let this_c = this_down.clone();
                            let color = *c;
                            div()
                                .id(SharedString::from(format!("wb-color-{idx}")))
                                .size(px(18.))
                                .rounded_full()
                                .bg(rgb(color))
                                .border_2()
                                .border_color(rgb(if wb_color == color && wb_tool == WbTool::Pen { 0x0F172A } else { 0xE2E8F0 }))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    let _ = this_c.update(cx, |c, cx| {
                                        c.wb.color = color;
                                        c.wb.tool = WbTool::Pen;
                                        c.banner = format!("{}画笔 · {}", name, crate::whiteboard::width_name(c.wb.width));
                                        cx.notify();
                                    });
                                })
                        }))
                        .child(div().text_xs().text_color(rgb(0x334155)).child("粗细"))
                        .children(WB_WIDTHS.iter().enumerate().map(|(idx, (w, label))| {
                            let this_w = this_down.clone();
                            let width = *w;
                            div()
                                .id(SharedString::from(format!("wb-width-{idx}")))
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(rgb(if (wb_width - width).abs() < 0.0001 && wb_tool == WbTool::Pen { 0xDBEAFE } else { 0xF1F5F9 }))
                                .cursor_pointer()
                                .child(div().text_xs().text_color(rgb(0x1E293B)).child(*label))
                                .on_click(move |_, _, cx| {
                                    let _ = this_w.update(cx, |c, cx| {
                                        c.wb.width = width;
                                        c.wb.tool = WbTool::Pen;
                                        c.banner = format!("{} · 笔粗 {}", crate::whiteboard::color_name(c.wb.color), label);
                                        cx.notify();
                                    });
                                })
                        }))
                        .child(theme::btn("wb-eraser", if wb_tool == WbTool::Eraser { "🧽 橡皮擦 ✓" } else { "🧽 橡皮擦" },
                            if wb_tool == WbTool::Eraser { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.dark, {
                            let this_e = this_down.clone();
                            move |_, cx| {
                                let _ = this_e.update(cx, |c, cx| {
                                    c.wb.tool = if c.wb.tool == WbTool::Eraser { WbTool::Pen } else { WbTool::Eraser };
                                    c.banner = if c.wb.tool == WbTool::Eraser { "橡皮擦已启用，按住左键擦除".into() } else { "已切换回画笔".into() };
                                    cx.notify();
                                });
                            }
                        }))
                        .child(theme::btn("call-wb-clear", "清屏", theme::ButtonKind::Secondary, self.dark, {
                            let peer = self.peer_id.clone();
                            let sid = self.session_id.clone();
                            let cmd = self.cmd_tx.clone();
                            let this_clear = this_down.clone();
                            move |_, cx| {
                                let _ = this_clear.update(cx, |c, cx| c.clear_whiteboard(cx));
                                let _ = cmd.try_send(UiCommand::SendMediaSignal {
                                    peer: peer.clone(),
                                    signal: MediaSignal::WhiteboardClear {
                                        session_id: sid.clone(),
                                    },
                                });
                            }
                        })),
                )
            })
            .child(
                div()
                    .h(px(58.))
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
                    .when(incoming, |d| {
                        d.child(theme::btn("call-accept", "✅ 接听", theme::ButtonKind::Primary, self.dark, {
                            let peer = self.peer_id.clone();
                            let sid = self.session_id.clone();
                            let cmd = self.cmd_tx.clone();
                            move |_, cx| {
                                let _ = cmd.try_send(UiCommand::AcceptCall {
                                    peer: peer.clone(),
                                    session_id: sid.clone(),
                                });
                                let _ = this.update(cx, |c, cx| {
                                    c.set_banner("已接听，正在建立媒体连接…", cx);
                                });
                            }
                        }))
                        .child(theme::btn("call-reject", "❌ 拒绝", theme::ButtonKind::Danger, self.dark, {
                            let this_reject = this_down.clone();
                            move |window, cx| {
                                let _ = this_reject.update(cx, |this, cx| {
                                    this.close_window(window, cx);
                                });
                            }
                        }))
                    })
                    .when(!incoming, |d| {
                        d.child(theme::btn("call-mute", if self.audio_muted { "🔊 取消静音" } else { "🔇 静音" },
                            if self.audio_muted { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.dark, {
                            let peer = self.peer_id.clone();
                            let sid = self.session_id.clone();
                            let cmd = self.cmd_tx.clone();
                            let this_mute = this_down.clone();
                            move |_, cx| {
                                let next = !this_mute.read(cx).audio_muted;
                                let _ = this_mute.update(cx, |c, cx| c.set_local_mute(next, cx));
                                let _ = cmd.try_send(UiCommand::SendMediaSignal {
                                    peer: peer.clone(),
                                    signal: MediaSignal::MuteState {
                                        session_id: sid.clone(),
                                        audio_muted: next,
                                        video_muted: false,
                                    },
                                });
                            }
                        }))
                        .child(theme::btn("call-camera", if self.camera_on { "📷 关闭摄像头" } else { "📷 摄像头" },
                            if self.camera_on { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.dark, {
                            let peer = self.peer_id.clone();
                            let sid = self.session_id.clone();
                            let cmd = self.cmd_tx.clone();
                            let this_cam = this_down.clone();
                            move |_, cx| {
                                let next = !this_cam.read(cx).camera_on;
                                let _ = this_cam.update(cx, |c, cx| {
                                    c.camera_on = next;
                                    c.set_banner(if next { "正在开启摄像头…" } else { "摄像头已关闭" }, cx);
                                });
                                if next {
                                    let _ = cmd.try_send(UiCommand::StartCamera {
                                        peer: peer.clone(),
                                        session_id: sid.clone(),
                                    });
                                } else {
                                    let _ = cmd.try_send(UiCommand::StopCamera);
                                }
                            }
                        }))
                        .when(lanzone_platform::camera::list_cameras().len() > 1, |d| {
                            let peer = self.peer_id.clone();
                            let sid = self.session_id.clone();
                            let cmd = self.cmd_tx.clone();
                            d.child(theme::btn("call-switch-cam", "🔄 切换摄像头", theme::ButtonKind::Secondary, self.dark, move |_, _| {
                                let _ = cmd.try_send(UiCommand::SwitchCamera {
                                    peer: peer.clone(),
                                    session_id: sid.clone(),
                                });
                            }))
                        })
                        .child(theme::btn("call-hand", if self.hand_raised { "✋ 放下手" } else { "✋ 举手" },
                            if self.hand_raised { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.dark, {
                            let peer = self.peer_id.clone();
                            let sid = self.session_id.clone();
                            let cmd = self.cmd_tx.clone();
                            let this_hand = this_down.clone();
                            move |_, cx| {
                                let next = !this_hand.read(cx).hand_raised;
                                let _ = this_hand.update(cx, |c, cx| c.set_hand_raised(next, cx));
                                let _ = cmd.try_send(UiCommand::SendMediaSignal {
                                    peer: peer.clone(),
                                    signal: MediaSignal::HandRaise {
                                        session_id: sid.clone(),
                                        raised: next,
                                    },
                                });
                            }
                        }))
                        .child(theme::btn("call-share", if self.screen_sharing { "🖥️ 停止共享" } else { "🖥️ 共享屏幕" },
                            if self.screen_sharing { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.dark, {
                            let peer = self.peer_id.clone();
                            let sid = self.session_id.clone();
                            let cmd = self.cmd_tx.clone();
                            let this_share = this_down.clone();
                            move |_, cx| {
                                let next = !this_share.read(cx).screen_sharing;
                                let _ = this_share.update(cx, |c, cx| {
                                    c.set_screen_sharing(next, cx);
                                    if next {
                                        c.set_banner("正在启动屏幕共享（失败会自动回退 GDI）…", cx);
                                    }
                                });
                                let command = if next {
                                    UiCommand::StartScreenShare {
                                        peer: peer.clone(),
                                        session_id: sid.clone(),
                                    }
                                } else {
                                    UiCommand::StopScreenShare {
                                        peer: peer.clone(),
                                        session_id: sid.clone(),
                                    }
                                };
                                let _ = cmd.try_send(command);
                            }
                        }))
                        .child(theme::btn("call-wb", if show_wb { "📝 收起白板" } else { "📝 白板" },
                            if show_wb { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.dark, {
                            let this_wb = this_down.clone();
                            move |_, cx| {
                                let _ = this_wb.update(cx, |c, cx| {
                                    let next = !c.wb.visible;
                                    c.show_whiteboard(next, cx);
                                    c.banner = if next {
                                        "白板已打开：可选笔色/粗细/橡皮擦，按住左键书写，双端实时同步".into()
                                    } else {
                                        "白板已收起".into()
                                    };
                                    cx.notify();
                                });
                            }
                        }))
                        .child(theme::btn("call-remote",
                            if self.remote_control_active { "🛑 结束远程" } else { "🖱️ 远程协助" },
                            if self.remote_control_active { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.dark, {
                            let this_rc = this_down.clone();
                            let active = self.remote_control_active;
                            move |_, cx| {
                                let _ = this_rc.update(cx, |c, cx| {
                                    if active {
                                        c.stop_remote_control(cx);
                                    } else {
                                        c.request_remote_control(cx);
                                    }
                                });
                            }
                        }))
                        .child(theme::btn("call-hangup", "📵 挂断", theme::ButtonKind::Danger, self.dark, {
                            let this_end = this_down.clone();
                            move |window, cx| {
                                let _ = this_end.update(cx, |c, cx| c.close_window(window, cx));
                            }
                        }))
                    }),
            )
    }
}

fn decode_jpeg(b64: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}
