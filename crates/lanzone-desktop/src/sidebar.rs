//! QQ 风格侧边栏：窄图标导航 + 最近会话/群聊列表。

use gpui::{
    App, Context, Div, FontWeight, InteractiveElement, MouseButton, MouseDownEvent, ParentElement,
    Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::*, px, rgb,
};

use lanzone_ui_api::version::APP_VERSION;

use crate::board::{OrbBoard, ToastTone, ViewMode};
use crate::panel::ExtrasPanel;
use crate::theme;

fn nav_btn(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    active: bool,
    dark: bool,
    on_click: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    let p = theme::palette(dark);
    div()
        .id(id)
        .w(px(58.))
        .h(px(56.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_0p5()
        .rounded_xl()
        .cursor_pointer()
        .bg(if active {
            theme::rgba_from_rgb(p.accent, 0.16)
        } else {
            theme::rgba_from_rgb(p.accent, 0.0)
        })
        .hover(|s| s.bg(theme::rgba_from_rgb(p.accent, 0.12)))
        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
            on_click(cx);
        })
        .child(
            div()
                .text_lg()
                .text_color(rgb(if active { p.accent } else { p.text }))
                .child(icon),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(if active { p.accent } else { p.muted }))
                .child(label),
        )
}

pub fn render(board: &OrbBoard, cx: &mut Context<OrbBoard>) -> Div {
    let p = theme::palette(board.settings.theme_mode != "light");
    let dark = board.settings.theme_mode != "light";
    let this = cx.entity();
    let nickname = board.settings.nickname.clone();
    let status = board.settings.online_status.clone();
    let avatar_path = board.settings.avatar_path.clone();

    // 图标导航条：品牌图标 + 头像 + 功能入口
    let mut nav = div()
        .w(px(68.))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .px_1()
        .py_3()
        .bg(rgb(p.panel))
        .border_r_1()
        .border_color(rgb(p.border))
        .child(
            theme::bitmap(
                include_bytes!("../../../assets/icon/tray-32.png").to_vec(),
                gpui::ImageFormat::Png,
            )
            .size(px(36.)),
        )
        .child(
            div()
                .id("nav-avatar")
                .relative()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, {
                    let this = this.clone();
                    move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |b, cx| {
                            b.profile_menu = Some(crate::board::ProfileMenuState { x: px(12.), y: px(84.) });
                            b.context_menu = None;
                            cx.notify();
                        });
                    }
                })
                .child(theme::avatar(avatar_path.as_deref(), &nickname, p.accent, 36.0, dark)),
        );

    let nav_active_messages = !board.show_settings && !board.show_version && !board.show_meetings;
    let nav_active_features = |panel: ExtrasPanel| {
        !board.show_settings && !board.show_version && !board.show_meetings && board.show_panel == Some(panel)
    };

    nav = nav.child(nav_btn("nav-msg", "💬", "消息", nav_active_messages, dark, {
        let this = this.clone();
        move |cx| {
            let _ = this.update(cx, |b, cx| {
                b.show_settings = false;
                b.show_version = false;
                b.show_meetings = false;
                b.show_panel = None;
                cx.notify();
            });
        }
    }));
    nav = nav.child(nav_btn("nav-meeting", "📞", "会议", board.show_meetings, dark, {
        let this = this.clone();
        move |cx| {
            let _ = this.update(cx, |b, cx| {
                b.show_settings = false;
                b.show_version = false;
                b.show_panel = None;
                b.show_meetings = true;
                cx.notify();
            });
        }
    }));
    nav = nav.child(nav_btn("nav-media", "🗂️", "媒体", nav_active_features(ExtrasPanel::Media), dark, {
        let this = this.clone();
        let cmd = board.cmd_tx.clone();
        move |cx| {
            let _ = cmd.try_send(lanzone_ui_api::UiCommand::RescanMedia);
            let _ = this.update(cx, |b, cx| {
                b.show_settings = false;
                b.show_version = false;
                b.show_meetings = false;
                b.show_panel = Some(ExtrasPanel::Media);
                cx.notify();
            });
        }
    }));
    nav = nav.child(nav_btn("nav-guest", "📱", "访客", nav_active_features(ExtrasPanel::Guest), dark, {
        let this = this.clone();
        move |cx| {
            let _ = this.update(cx, |b, cx| {
                b.show_settings = false;
                b.show_version = false;
                b.show_meetings = false;
                b.show_panel = Some(ExtrasPanel::Guest);
                cx.notify();
            });
        }
    }));
    nav = nav.child(nav_btn("nav-diag", "🛠️", "诊断", nav_active_features(ExtrasPanel::Diagnostics), dark, {
        let this = this.clone();
        let cmd = board.cmd_tx.clone();
        move |cx| {
            let _ = cmd.try_send(lanzone_ui_api::UiCommand::Diagnostics);
            let _ = this.update(cx, |b, cx| {
                b.show_settings = false;
                b.show_version = false;
                b.show_meetings = false;
                b.show_panel = Some(ExtrasPanel::Diagnostics);
                cx.notify();
            });
        }
    }));

    nav = nav.child(div().flex_1());
    nav = nav.child(nav_btn("nav-settings", "⚙️", "设置", board.show_settings, dark, {
        let this = this.clone();
        move |cx| {
            let _ = this.update(cx, |b, cx| {
                b.show_settings = !b.show_settings;
                b.show_version = false;
                b.show_meetings = false;
                b.show_panel = None;
                cx.notify();
            });
        }
    }));
    nav = nav.child(nav_btn("nav-version", "ℹ️", "版本", board.show_version, dark, {
        let this = this.clone();
        move |cx| {
            let _ = this.update(cx, |b, cx| {
                b.show_version = true;
                b.show_settings = false;
                b.show_meetings = false;
                b.show_panel = None;
                cx.notify();
            });
        }
    }));

    // 中间会话列表（QQ 式：群聊 + 全员广播 + 最近联系人）
    let mut list = div()
        .w(px(232.))
        .flex_none()
        .flex()
        .flex_col()
        .bg(rgb(p.panel))
        .border_r_1()
        .border_color(rgb(p.border))
        .p_3()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if board.show_meetings { "会议" } else { "消息" }),
                )
                .child(
                    div().text_xs().text_color(rgb(p.muted))
                        .child(format!("v{APP_VERSION} · {}", theme::status_label(&status))),
                ),
        );

    if board.show_meetings {
        list = list
            .child(div().text_xs().text_color(rgb(p.muted)).px_1().child("会议主题"))
            .child(board.meeting_title.clone())
            .child(div().text_xs().text_color(rgb(p.muted)).px_1().pt_2().child("参会成员（点击勾选）"));
        for peer in &board.peers {
            let pid = peer.node_id.clone();
            let nick = board.display_nick(&peer.node_id, &peer.nickname);
            let selected = board.meeting_members.contains(&pid);
            list = list.child(
                div()
                    .id(format!("meeting-pick-{pid}"))
                    .px_2()
                    .py_1p5()
                    .rounded_lg()
                    .cursor_pointer()
                    .bg(if selected {
                        theme::rgba_from_rgb(p.accent, 0.18)
                    } else {
                        theme::rgba_from_rgb(p.accent, 0.0)
                    })
                    .hover(|s| s.bg(theme::rgba_from_rgb(p.accent, 0.10)))
                    .on_mouse_down(MouseButton::Left, {
                        let this = this.clone();
                        let pid = pid.clone();
                        move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                            let _ = this.update(cx, |b, cx| {
                                if let Some(pos) = b.meeting_members.iter().position(|x| x == &pid) {
                                    b.meeting_members.remove(pos);
                                } else {
                                    b.meeting_members.push(pid.clone());
                                }
                                cx.notify();
                            });
                        }
                    })
                    .child(
                        div().flex().items_center().justify_between()
                            .child(div().text_sm().truncate().child(format!(
                                "{} {}",
                                if selected { "☑" } else { "☐" },
                                nick
                            )))
                            .child(div().text_xs().text_color(rgb(p.muted)).child("在线")),
                    ),
            );
        }
        let member_count = board.meeting_members.len();
        let has_peers = !board.peers.is_empty();
        list = list
            .child(theme::btn("meeting-new", "＋ 发起多人会议", theme::ButtonKind::Primary, dark, {
                let this = this.clone();
                move |_, cx| {
                    let _ = this.update(cx, |b, cx| {
                        let title = b.meeting_title.read(cx).text().trim().to_string();
                        let title = if title.is_empty() { "多人会议".to_string() } else { title };
                        let members = b.meeting_members.clone();
                        if members.is_empty() {
                            b.notify("请至少勾选一位在线邻居", ToastTone::Warn);
                            return;
                        }
                        let _ = b.cmd_tx.try_send(lanzone_ui_api::UiCommand::CreateMeeting {
                            title,
                            members,
                            video: true,
                        });
                        b.notify("正在发起多人会议…", ToastTone::Info);
                        cx.notify();
                    });
                }
            }))
            .child(
                div()
                    .p_2()
                    .rounded_lg()
                    .bg(rgb(p.canvas))
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child("会议中任意成员均可共享屏幕，其他人实时可见；支持音视频与静音切换"),
            )
            .child(div().flex_1())
            .child(
                div().text_xs().text_color(rgb(p.muted))
                    .child(if has_peers {
                        format!("已选 {member_count} 人 · 共 {} 位邻居在线", board.peers.len())
                    } else {
                        "当前没有在线邻居，等待发现后即可发起会议".into()
                    }),
            );
        return div().flex().flex_none().child(nav).child(list);
    }

    // 群聊（独立管理，与全员广播分离）
    list = list
        .child(
            div().flex().items_center().justify_between().px_1().pt_1()
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(p.muted))
                    .child(format!("群聊 ({})", board.group_chats.len())))
                .child(theme::btn("list-group-new", "＋", theme::ButtonKind::Ghost, dark, {
                    let this = this.clone();
                    move |_, cx| {
                        let _ = this.update(cx, |b, cx| {
                            b.show_panel = Some(ExtrasPanel::GroupChat);
                            b.show_settings = false;
                            b.show_version = false;
                            b.active_group = Some("__new__".into());
                            cx.notify();
                        });
                    }
                })),
        );
    for g in &board.group_chats {
        let gid = g.id.clone();
        let label = if g.unread > 0 {
            format!("💬 {} ({})", g.name, g.unread)
        } else {
            format!("💬 {}", g.name)
        };
        let active = board.show_panel == Some(ExtrasPanel::GroupChat)
            && board.active_group.as_deref() == Some(gid.as_str());
        list = list.child(
            div()
                .id(format!("session-group-{gid}"))
                .px_2()
                .py_1p5()
                .rounded_lg()
                .cursor_pointer()
                .bg(if active { theme::rgba_from_rgb(p.accent, 0.16) } else { theme::rgba_from_rgb(p.accent, 0.0) })
                .hover(|s| s.bg(theme::rgba_from_rgb(p.accent, 0.10)))
                .on_mouse_down(MouseButton::Left, {
                    let this = this.clone();
                    move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |b, cx| {
                            b.show_panel = Some(ExtrasPanel::GroupChat);
                            b.show_settings = false;
                            b.show_version = false;
                            b.active_group = Some(gid.clone());
                            if let Some(cur) = b.group_chats.iter_mut().find(|x| x.id == gid) {
                                cur.unread = 0;
                            }
                            cx.notify();
                        });
                    }
                })
                .child(
                    div().flex().items_center().justify_between()
                        .child(div().text_sm().truncate().child(label))
                        .child(div().text_xs().text_color(rgb(p.muted))
                            .child(format!("{}人", g.members.len()))),
                ),
        );
    }

    // 全员广播独立入口
    let broadcast_active = board.show_panel == Some(ExtrasPanel::Broadcast);
    list = list.child(
        div()
            .id("session-broadcast")
            .px_2()
            .py_1p5()
            .rounded_lg()
            .cursor_pointer()
            .bg(if broadcast_active { theme::rgba_from_rgb(p.accent, 0.16) } else { theme::rgba_from_rgb(p.accent, 0.0) })
            .hover(|s| s.bg(theme::rgba_from_rgb(p.accent, 0.10)))
            .on_mouse_down(MouseButton::Left, {
                let this = this.clone();
                move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |b, cx| {
                        b.show_panel = Some(ExtrasPanel::Broadcast);
                        b.show_settings = false;
                        b.show_version = false;
                        b.group_unread = 0;
                        cx.notify();
                    });
                }
            })
            .child(
                div().flex().items_center().justify_between()
                    .child(div().text_sm().child(if board.group_unread > 0 {
                        format!("📢 全员广播 ({})", board.group_unread)
                    } else {
                        "📢 全员广播".into()
                    }))
                    .child(div().text_xs().text_color(rgb(p.muted)).child("Zone")),
            ),
    );

    // 最近联系人：按最后聊天时间排序
    let mut recent: Vec<crate::board::PeerOrb> = board.peers.iter().cloned().collect();
    crate::board::sort_peers(
        &mut recent,
        crate::board::ListSort::Recent,
        &board.last_chat,
        &board.settings.peer_notes,
    );
    list = list.child(
        div().flex().items_center().justify_between().px_1().pt_2()
            .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(p.muted))
                .child(format!("最近联系人 ({})", recent.len()))),
    );
    list = list.child(
        div().id("recent-contacts").flex_1().overflow_y_scroll().flex().flex_col().gap_0p5()
            .children(recent.into_iter().map(|peer| {
                let pid = peer.node_id.clone();
                let pid_for_id = pid.clone();
                let pid_for_click = pid.clone();
                let preview = board.chats.get(&pid)
                    .and_then(|v| v.last())
                    .map(|m| m.text.clone())
                    .unwrap_or_else(|| peer.signature.clone());
                let active = board.chat_windows.contains_key(&pid);
                div()
                    .id(format!("session-peer-{pid_for_id}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_lg()
                    .cursor_pointer()
                    .bg(if active { theme::rgba_from_rgb(p.accent, 0.12) } else { theme::rgba_from_rgb(p.accent, 0.0) })
                    .hover(|s| s.bg(theme::rgba_from_rgb(p.accent, 0.10)))
                    .on_mouse_down(MouseButton::Left, {
                        let this = this.clone();
                        move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                            let _ = this.update(cx, |b, cx| b.open_chat(&pid_for_click, cx));
                        }
                    })
                    .child(theme::avatar(peer.avatar_path.as_deref(), &peer.nickname, peer.color, 30.0, dark))
                    .child(
                        div().flex_1().min_w(px(0.)).flex().flex_col().gap_0p5()
                            .child(
                                div().flex().items_center().justify_between()
                                    .child(div().text_sm().truncate().child(board.display_nick(&pid, &peer.nickname)))
                                    .when(peer.unread > 0, |d| {
                                        d.child(
                                            div().px_1().rounded_full().bg(rgb(p.red))
                                                .text_xs().text_color(rgb(0xffffff))
                                                .child(format!("{}", peer.unread)),
                                        )
                                    }),
                            )
                            .child(div().text_xs().truncate().text_color(rgb(p.muted)).child(preview)),
                    )
            })),
    );

    // 底部：视图切换与退出
    list = list
        .child(
            div().flex().gap_1()
                .child(theme::btn("side-orbs", "● 小球",
                    if board.view_mode == ViewMode::Orbs { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                    dark, {
                        let this = this.clone();
                        move |_, cx| {
                            let _ = this.update(cx, |b, cx| { b.view_mode = ViewMode::Orbs; cx.notify(); });
                        }
                    }))
                .child(theme::btn("side-list", "☰ 列表",
                    if board.view_mode == ViewMode::List { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                    dark, {
                        let this = this.clone();
                        move |_, cx| {
                            let _ = this.update(cx, |b, cx| { b.view_mode = ViewMode::List; cx.notify(); });
                        }
                    })),
        )
        .child(theme::btn("app-quit", "退出 LanZone", theme::ButtonKind::Ghost, dark, |_, cx| cx.quit()));

    div().flex().flex_none().child(nav).child(list)
}
