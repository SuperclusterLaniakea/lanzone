//! 与单个 peer 的对话窗口：文字、表情、截图、文件/文件夹投送、语音/视频通话、举手提示。

use std::path::PathBuf;

use gpui::{
    App, Context, DragMoveEvent, Entity, ExternalPaths, Focusable, InteractiveElement, MouseButton,
    ParentElement, SharedString, Window, div, prelude::*, px, rgb,
};
use tokio::sync::mpsc;

use lanzone_ui_api::UiCommand;

use crate::{call::CallWindow, text_input::TextInput, theme};

pub const EMOJIS: &[&str] = &[
    "😀", "😄", "😊", "😍", "🤩", "😎", "🤔", "😅", "😂", "🥹", "😭", "😡",
    "👍", "👎", "👏", "🙌", "🤝", "🙏", "💪", "🎉", "❤️", "🔥", "✨", "💡",
    "📁", "📄", "🖼️", "📷", "🎥", "🎙️", "⏰", "✅", "❌", "⚠️", "🚀", "🌈",
];

#[derive(Debug, Clone)]
pub enum ChatMessageKind {
    Text,
    Image {
        name: String,
        data_b64: String,
        mime: Option<String>,
    },
    File {
        name: String,
        path: String,
        size: u64,
        is_dir: bool,
    },
}

impl ChatMessageKind {
    pub fn text_from_attachment(att: &lanzone_core::protocol::ChatAttachment) -> Self {
        match att.kind.as_str() {
            "image" if att.data_b64.is_some() => Self::Image {
                name: att.name.clone(),
                data_b64: att.data_b64.clone().unwrap_or_default(),
                mime: att.mime.clone(),
            },
            "folder" => Self::File {
                name: att.name.clone(),
                path: att.remote_path.clone().unwrap_or_default(),
                size: att.size,
                is_dir: true,
            },
            _ => Self::File {
                name: att.name.clone(),
                path: att.remote_path.clone().unwrap_or_default(),
                size: att.size,
                is_dir: att.kind == "folder",
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    #[allow(dead_code)]
    pub from: String,
    pub nickname: String,
    pub text: String,
    pub ts: i64,
    pub outgoing: bool,
    pub kind: ChatMessageKind,
}

pub struct ChatWindow {
    pub peer_id: String,
    pub nickname: String,
    pub avatar_path: Option<PathBuf>,
    pub color: u32,
    pub status: String,
    pub signature: String,
    pub dark: bool,
    pub cmd_tx: mpsc::Sender<UiCommand>,
    pub input: Entity<TextInput>,
    pub messages: Vec<ChatMessage>,
    pub drop_highlight: bool,
    pub session_id: Option<String>,
    /// 与同一邻居的语音/视频通话面板内嵌在此窗口，不再弹独立通话窗（QQ / 飞秋式）
    pub call: Option<Entity<CallWindow>>,
    pub notice: Option<String>,
    pub show_emoji: bool,
    /// 双击图片后的全屏预览（name, data_b64, mime）
    pub fullscreen_image: Option<(String, String, Option<String>)>,
    /// true=下方最新（QQ 式默认），false=上方最新
    pub newest_at_bottom: bool,
    pub on_close: Option<Box<dyn Fn(&mut App) + 'static>>,
}

impl ChatWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        peer_id: String,
        nickname: String,
        avatar_path: Option<PathBuf>,
        color: u32,
        status: String,
        signature: String,
        dark: bool,
        cmd_tx: mpsc::Sender<UiCommand>,
        on_close: impl Fn(&mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new("输入消息，回车发送...", cx));
        let peer_for_enter = peer_id.clone();
        let cmd_for_enter = cmd_tx.clone();
        let this = cx.entity();
        input.update(cx, |input, _cx| {
            input.set_on_enter(move |text, window: &mut Window, cx: &mut App| {
                let text = text.trim().to_string();
                if text.is_empty() {
                    return;
                }
                let _ = this.update(cx, |this, cx| {
                    this.messages.push(ChatMessage {
                        from: String::new(),
                        nickname: "我".into(),
                        text: text.clone(),
                        ts: chrono::Utc::now().timestamp(),
                        outgoing: true,
                        kind: ChatMessageKind::Text,
                    });
                    this.input.update(cx, |input, cx| input.reset(window, cx));
                    cx.notify();
                });
                let _ = cmd_for_enter.try_send(UiCommand::SendText {
                    peer: peer_for_enter.clone(),
                    text,
                });
            });
        });
        Self {
            peer_id,
            nickname,
            avatar_path,
            color,
            status,
            signature,
            dark,
            cmd_tx,
            input,
            messages: Vec::new(),
            drop_highlight: false,
            session_id: None,
            call: None,
            notice: None,
            show_emoji: false,
            fullscreen_image: None,
            newest_at_bottom: true,
            on_close: Some(Box::new(on_close)),
        }
    }

    pub fn set_session_id(&mut self, session_id: Option<String>, cx: &mut Context<Self>) {
        let ending = session_id.is_none();
        self.session_id = session_id;
        if ending {
            self.call = None;
        }
        cx.notify();
    }

    /// 将音视频通话面板嵌入当前聊天窗口（同一邻居始终只有一个窗口）。
    #[allow(clippy::too_many_arguments)]
    pub fn attach_call(
        &mut self,
        session_id: String,
        video: bool,
        screen_share: bool,
        incoming: bool,
        dark: bool,
        local_seed: u32,
        cx: &mut Context<Self>,
    ) -> Entity<CallWindow> {
        if let Some(existing) = &self.call {
            return existing.clone();
        }
        let this = cx.entity();
        let peer = self.peer_id.clone();
        let nick = self.nickname.clone();
        let avatar = self.avatar_path.clone();
        let color = self.color;
        let cmd_tx = self.cmd_tx.clone();
        let call = cx.new(|cx| {
            CallWindow::new(
                peer,
                nick,
                session_id.clone(),
                video,
                screen_share,
                incoming,
                dark,
                avatar,
                color,
                local_seed,
                cmd_tx,
                move |app| {
                    let _ = this.update(app, |chat, cx| {
                        chat.call = None;
                        chat.session_id = None;
                        chat.set_notice(String::new(), cx);
                    });
                },
                cx,
            )
        });
        self.session_id = Some(session_id);
        self.call = Some(call.clone());
        cx.notify();
        call
    }

    pub fn detach_call(&mut self, cx: &mut Context<Self>) {
        self.call = None;
        self.session_id = None;
        cx.notify();
    }

    pub fn set_notice(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        cx.notify();
    }

    pub fn push_message(&mut self, msg: ChatMessage, cx: &mut Context<Self>) {
        self.messages.push(msg);
        if self.messages.len() > 500 {
            self.messages.remove(0);
        }
        cx.notify();
    }

    pub fn set_chat_order(&mut self, newest_at_bottom: bool, cx: &mut Context<Self>) {
        self.newest_at_bottom = newest_at_bottom;
        cx.notify();
    }

    fn send_current_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.messages.push(ChatMessage {
            from: String::new(),
            nickname: "我".into(),
            text: text.clone(),
            ts: chrono::Utc::now().timestamp(),
            outgoing: true,
            kind: ChatMessageKind::Text,
        });
        let _ = self.cmd_tx.try_send(UiCommand::SendText {
            peer: self.peer_id.clone(),
            text,
        });
        self.input.update(cx, |input, cx| input.reset(window, cx));
        cx.notify();
    }

    fn send_path(&self, path: PathBuf) {
        let _ = self.cmd_tx.try_send(UiCommand::SendPath {
            peer: self.peer_id.clone(),
            path,
        });
    }

}

impl Render for ChatWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(self.dark);
        let this = cx.entity();
        let this_send = this.clone();
        let this_emoji = this.clone();
        let cmd_for_file = self.cmd_tx.clone();
        let cmd_for_folder = self.cmd_tx.clone();
        let cmd_for_hangup = self.cmd_tx.clone();
        let peer_for_file = self.peer_id.clone();
        let peer_for_folder = self.peer_id.clone();
        let peer_for_call = self.peer_id.clone();
        let peer_for_hangup = self.peer_id.clone();
        let nick = self.nickname.clone();
        let has_call = self.session_id.is_some();
        let drop_bg = if self.drop_highlight {
            theme::rgba_from_rgb(p.accent, 0.22)
        } else {
            rgb(p.bg)
        };
        let avatar_path = self.avatar_path.clone();
        let color = self.color;
        let status = self.status.clone();
        let signature = self.signature.clone();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(drop_bg)
            .text_color(rgb(p.text))
            .on_drag_move::<ExternalPaths>(cx.listener(|this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                this.drop_highlight = ev.bounds.contains(&ev.event.position);
                cx.notify();
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.drop_highlight = false;
                let peer = this.peer_id.clone();
                for path in paths.paths() {
                    let _ = this.cmd_tx.try_send(UiCommand::SendPath {
                        peer: peer.clone(),
                        path: path.clone(),
                    });
                }
                cx.notify();
            }))
            .on_file_drop_exit(cx.listener(|this, _, _, cx| {
                this.drop_highlight = false;
                cx.notify();
            }))
            .child(
                div()
                    .h(px(62.))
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
                            .gap_3()
                            .child(theme::avatar(avatar_path.as_deref(), &nick, color, 40.0, self.dark))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .text_base()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(nick.clone())
                                            .child(
                                                div()
                                                    .px_1p5()
                                                    .rounded_full()
                                                    .bg(theme::rgba_from_rgb(theme::status_color(&status), 0.2))
                                                    .text_xs()
                                                    .text_color(rgb(theme::status_color(&status)))
                                                    .child(theme::status_label(&status)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(rgb(p.muted))
                                            .child(format!(
                                                "{signature} · ID {}",
                                                &self.peer_id[..self.peer_id.len().min(8)]
                                            )),
                                    ),
                            ),
                    )
                    .child({
                        let this = cx.entity();
                        let cmd = self.cmd_tx.clone();
                        let peer = self.peer_id.clone();
                        theme::btn("chat-close", "关闭", theme::ButtonKind::Ghost, self.dark, move |window, cx| {
                            let _ = this.update(cx, |chat, cx| {
                                if let Some(sid) = chat.session_id.take() {
                                    let _ = cmd.try_send(UiCommand::EndCall { peer: peer.clone(), session_id: sid });
                                }
                                chat.call = None;
                            });
                            let cb = this.update(cx, |chat, _| chat.on_close.take());
                            if let Some(cb) = cb {
                                cb(cx);
                            }
                            window.remove_window();
                        })
                    }),
            )
            .when_some(self.call.clone(), |d, call| d.child(call))
            .when(self.call.is_none(), |d| {
                d.when_some(self.notice.clone(), |d2, notice| {
                    d2.child(
                        div()
                            .flex_none()
                            .px_4()
                            .py_1p5()
                            .bg(theme::rgba_from_rgb(p.accent, 0.14))
                            .border_b_1()
                            .border_color(theme::rgba_from_rgb(p.accent, 0.3))
                            .text_xs()
                            .text_color(rgb(p.accent))
                            .child(notice),
                    )
                })
            })
            .child(
                div()
                    .id("chat-messages")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children({
                        let ordered: Vec<(usize, &ChatMessage)> = if self.newest_at_bottom {
                            self.messages.iter().enumerate().collect()
                        } else {
                            self.messages.iter().enumerate().rev().collect()
                        };
                        let save_this = cx.entity();
                        let dark = self.dark;
                        ordered.into_iter().map(move |(idx, m)| {
                            let bubble = if m.outgoing { p.accent } else { p.panel_light };
                            let fg = if m.outgoing { 0xffffff } else { p.text };
                            let save_name = match &m.kind {
                                ChatMessageKind::Image { name, .. } => name.clone(),
                                ChatMessageKind::File { name, .. } => name.clone(),
                                ChatMessageKind::Text => String::new(),
                            };
                            let save_kind = m.kind.clone();
                            let save_id = format!("chat-save-{idx}");
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .when(m.outgoing, |d| d.flex_row_reverse())
                                .child(theme::avatar(
                                    if m.outgoing { None } else { avatar_path.as_deref() },
                                    &m.nickname,
                                    if m.outgoing { p.accent } else { color },
                                    28.0,
                                    dark,
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .when(m.outgoing, |d| d.items_end())
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(p.muted))
                                                .child(format!("{} · {}", m.nickname, format_ts(m.ts))),
                                        )
                                        .child(
                                            div()
                                                .max_w(px(400.))
                                                .px_3()
                                                .py_2()
                                                .rounded_xl()
                                                .bg(rgb(bubble))
                                                .text_sm()
                                                .text_color(rgb(fg))
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .child(match &m.kind {
                                                    ChatMessageKind::Text => div().child(m.text.clone()),
                                                    ChatMessageKind::Image { data_b64, mime, .. } => {
                                                        use base64::Engine as _;
                                                        match base64::engine::general_purpose::STANDARD.decode(data_b64) {
                                                            Ok(bytes) => {
                                                                let fmt = image_format(mime.as_deref(), &save_name);
                                                                let right_this = save_this.clone();
                                                                let right_kind = save_kind.clone();
                                                                let right_name = save_name.clone();
                                                                let dbl_this = save_this.clone();
                                                                let dbl_name = save_name.clone();
                                                                let dbl_data = data_b64.clone();
                                                                let dbl_mime = mime.clone();
                                                                div()
                                                                    .cursor_pointer()
                                                                    .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                                                                        // 右键直接下载/另存为图片
                                                                        let _ = right_this.update(cx, |c, cx| {
                                                                            match save_chat_attachment(&right_kind, &right_name) {
                                                                                Ok(path) => c.set_notice(format!("图片已下载：{path}"), cx),
                                                                                Err(e) => c.set_notice(format!("下载失败：{e}"), cx),
                                                                            }
                                                                        });
                                                                    })
                                                                    .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                                                                        if event.click_count >= 2 {
                                                                            let _ = dbl_this.update(cx, |c, cx| {
                                                                                c.fullscreen_image = Some((dbl_name.clone(), dbl_data.clone(), dbl_mime.clone()));
                                                                                cx.notify();
                                                                            });
                                                                        }
                                                                    })
                                                                    .child(theme::bitmap(bytes, fmt).max_w(px(320.)).max_h(px(240.)))
                                                            }
                                                            Err(_) => div().child(format!("[图片] {save_name}（数据损坏）")),
                                                        }
                                                    }
                                                    ChatMessageKind::File { is_dir, size, .. } => div()
                                                        .child(format!(
                                                            "{} {}\n{}",
                                                            if *is_dir { "📁" } else { "📄" },
                                                            save_name,
                                                            format_size(*size, *is_dir),
                                                        )),
                                                })
                                                .when(!save_name.is_empty(), |d| {
                                                    let save_this = save_this.clone();
                                                    d.child(theme::btn(
                                                        &save_id,
                                                        "💾 另存为",
                                                        theme::ButtonKind::Ghost,
                                                        dark,
                                                        move |_, cx| {
                                                            let msg = save_kind.clone();
                                                            let name = save_name.clone();
                                                            let _ = save_this.update(cx, |c, cx| {
                                                                match save_chat_attachment(&msg, &name) {
                                                                    Ok(path) => c.set_notice(format!("已另存为：{path}"), cx),
                                                                    Err(e) => c.set_notice(format!("另存为失败：{e}"), cx),
                                                                }
                                                            });
                                                        },
                                                    ))
                                                }),
                                        ),
                                )
                                .id(SharedString::from(format!("msg-{idx}")))
                        })
                    }),
            )
            .when(self.show_emoji, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .bg(rgb(p.panel))
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(EMOJIS.iter().enumerate().map(|(idx, e)| {
                            let this_e = this_emoji.clone();
                            let emoji = (*e).to_string();
                            div()
                                .id(SharedString::from(format!("emoji-{idx}")))
                                .size(px(28.))
                                .rounded_md()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(p.hover)))
                                .child(emoji.clone())
                                .on_click(move |_, window, cx| {
                                    let _ = this_e.update(cx, |chat, cx| {
                                        let input = chat.input.clone();
                                        let text = input.read(cx).text() + &emoji;
                                        input.update(cx, |inp, cx| inp.set_text(text, window, cx));
                                        cx.notify();
                                    });
                                })
                        })),
                )
            })
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .bg(rgb(p.panel))
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.input.clone())
                            .child(theme::btn("chat-emoji", "表情", theme::ButtonKind::Secondary, self.dark, move |_, cx| {
                                let _ = this_emoji.update(cx, |c, cx| {
                                    c.show_emoji = !c.show_emoji;
                                    cx.notify();
                                });
                            }))
                            .child(theme::btn("chat-send", "发送", theme::ButtonKind::Primary, self.dark, move |window, cx| {
                                let _ = this_send.update(cx, |this, cx| this.send_current_input(window, cx));
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_1p5()
                            .child(theme::btn("chat-file", "📁 文件", theme::ButtonKind::Secondary, self.dark, move |_, _| {
                                if let Some(path) = lanzone_platform::pick_file() {
                                    let _ = cmd_for_file.try_send(UiCommand::SendPath {
                                        peer: peer_for_file.clone(),
                                        path,
                                    });
                                }
                            }))
                            .child(theme::btn("chat-folder", "📂 文件夹", theme::ButtonKind::Secondary, self.dark, move |_, _| {
                                if let Some(path) = lanzone_platform::pick_folder() {
                                    let _ = cmd_for_folder.try_send(UiCommand::SendPath {
                                        peer: peer_for_folder.clone(),
                                        path,
                                    });
                                }
                            }))
                            .child(theme::btn("chat-shot", "📷 截图", theme::ButtonKind::Secondary, self.dark, {
                                let this_shot = this.clone();
                                move |_, cx| {
                                    let dir = lanzone_ui_api::AppSettings::base_dir().join("screenshots");
                                    match lanzone_platform::screen::capture_screenshot_file(&dir) {
                                        Ok(path) => {
                                            let _ = this_shot.update(cx, |c, cx| {
                                                c.set_notice("已截图，正在发送给对方…", cx);
                                                c.send_path(path);
                                            });
                                        }
                                        Err(e) => {
                                            let _ = this_shot.update(cx, |c, cx| {
                                                c.set_notice(format!("截图失败: {e}"), cx);
                                            });
                                        }
                                    }
                                }
                            }))
                            .child(theme::btn("chat-audio", "🎙️ 语音", theme::ButtonKind::Secondary, self.dark, {
                                let peer = peer_for_call.clone();
                                let cmd = cmd_for_hangup.clone();
                                move |_, _| {
                                    let _ = cmd.try_send(UiCommand::StartCall {
                                        peer: peer.clone(),
                                        video: false,
                                        screen_share: false,
                                    });
                                }
                            }))
                            .child(theme::btn("chat-video", "🎥 视频", theme::ButtonKind::Secondary, self.dark, {
                                let peer = peer_for_call.clone();
                                let cmd = cmd_for_hangup.clone();
                                move |_, _| {
                                    let _ = cmd.try_send(UiCommand::StartCall {
                                        peer: peer.clone(),
                                        video: true,
                                        screen_share: false,
                                    });
                                }
                            }))
                            .child(theme::btn("chat-hand", "✋ 举手", theme::ButtonKind::Secondary, self.dark, {
                                let peer = peer_for_call.clone();
                                let cmd = self.cmd_tx.clone();
                                let sid = self.session_id.clone();
                                let this_hand = this.clone();
                                move |_, cx| {
                                    if let Some(sid) = sid.clone() {
                                        let _ = cmd.try_send(UiCommand::SendMediaSignal {
                                            peer: peer.clone(),
                                            signal: lanzone_media::MediaSignal::HandRaise {
                                                session_id: sid,
                                                raised: true,
                                            },
                                        });
                                        let _ = this_hand.update(cx, |c, cx| c.set_notice("已举手，等待对方回应", cx));
                                    } else {
                                        let _ = this_hand.update(cx, |c, cx| c.set_notice("请先发起语音/视频通话，或在通话窗口举手", cx));
                                    }
                                }
                            }))
                            .when(has_call, |d| {
                                d.child(theme::btn("chat-hangup", "📵 挂断", theme::ButtonKind::Danger, self.dark, {
                                    let this_end = this.clone();
                                    let cmd = cmd_for_hangup.clone();
                                    move |_, cx| {
                                        let sid = this_end.read(cx).session_id.clone().unwrap_or_default();
                                        let _ = cmd.try_send(UiCommand::EndCall {
                                            peer: peer_for_hangup.clone(),
                                            session_id: sid,
                                        });
                                        let _ = this_end.update(cx, |c, cx| c.set_notice("通话已挂断", cx));
                                    }
                                }))
                            }),
                    ),
            )
            .when_some(self.fullscreen_image.clone(), |d, (name, data_b64, mime)| {
                use base64::Engine as _;
                let this_close = cx.entity();
                let this_save = cx.entity();
                let save_kind = ChatMessageKind::Image { name: name.clone(), data_b64: data_b64.clone(), mime: mime.clone() };
                let save_name = name.clone();
                let fmt_name = name.clone();
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(rgb(0xCC0B1020))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(div().text_sm().text_color(rgb(0xFFFFFF)).child(name))
                                .child(theme::btn("img-full-save", "💾 下载图片", theme::ButtonKind::Secondary, self.dark, move |_, cx| {
                                    let _ = this_save.update(cx, |c, cx| {
                                        match save_chat_attachment(&save_kind, &save_name) {
                                            Ok(path) => c.set_notice(format!("图片已下载：{path}"), cx),
                                            Err(e) => c.set_notice(format!("下载失败：{e}"), cx),
                                        }
                                    });
                                }))
                                .child(theme::btn("img-full-close", "✕ 关闭", theme::ButtonKind::Ghost, self.dark, move |_, cx| {
                                    let _ = this_close.update(cx, |c, cx| {
                                        c.fullscreen_image = None;
                                        cx.notify();
                                    });
                                })),
                        )
                        .child(match base64::engine::general_purpose::STANDARD.decode(&data_b64) {
                            Ok(bytes) => {
                                let fmt = image_format(mime.as_deref(), &fmt_name);
                                div().child(theme::bitmap(bytes, fmt).max_w(px(960.)).max_h(px(680.)))
                            }
                            Err(_) => div().text_sm().text_color(rgb(0xFFFFFF)).child("图片数据损坏"),
                        })
                )
            })
    }
}

impl Focusable for ChatWindow {
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

fn format_ts(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

fn image_format(mime: Option<&str>, name: &str) -> gpui::ImageFormat {
    let hint = mime.unwrap_or("").to_ascii_lowercase();
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let tag = if hint.contains("png") { "png" }
        else if hint.contains("jpeg") || hint.contains("jpg") { "jpg" }
        else if hint.contains("webp") { "webp" }
        else if hint.contains("gif") { "gif" }
        else if hint.contains("bmp") { "bmp" }
        else if hint.contains("svg") { "svg" }
        else { ext.as_str() };
    match tag {
        "jpg" | "jpeg" => gpui::ImageFormat::Jpeg,
        "webp" => gpui::ImageFormat::Webp,
        "gif" => gpui::ImageFormat::Gif,
        "bmp" => gpui::ImageFormat::Bmp,
        "svg" => gpui::ImageFormat::Svg,
        _ => gpui::ImageFormat::Png,
    }
}

fn format_size(size: u64, is_dir: bool) -> String {
    if is_dir {
        "文件夹".into()
    } else if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect()
}

fn existing_received_file(name: &str) -> Option<PathBuf> {
    let root = lanzone_ui_api::AppSettings::base_dir().join("received");
    let entries = std::fs::read_dir(&root).ok()?;
    for peer_dir in entries.flatten() {
        let path = peer_dir.path().join(name);
        if path.is_file() {
            return Some(path);
        }
        if let Ok(sub) = std::fs::read_dir(peer_dir.path()) {
            for item in sub.flatten() {
                let candidate = item.path().join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn save_chat_attachment(kind: &ChatMessageKind, name: &str) -> Result<String, String> {
    let dir = lanzone_platform::pick_save_dir().ok_or("已取消选择保存位置")?;
    let target = dir.join(sanitize_name(name));
    match kind {
        ChatMessageKind::Image { data_b64, .. } => {
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data_b64)
                .map_err(|_| "图片数据损坏".to_string())?;
            std::fs::write(&target, bytes).map_err(|e| e.to_string())?;
        }
        ChatMessageKind::File { path, .. } => {
            let src = PathBuf::from(path);
            let src = if src.is_file() { Some(src) } else { existing_received_file(name) };
            let src = src.ok_or("文件尚未下载到本地，请先在接收目录查看")?;
            std::fs::copy(&src, &target).map_err(|e| e.to_string())?;
        }
        ChatMessageKind::Text => return Err("文本消息无需另存为".into()),
    }
    Ok(target.to_string_lossy().to_string())
}
