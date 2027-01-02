//! 侧滑扩展面板：Zone 群聊、媒体库、二维码访客通道、诊断与限速。

use gpui::{
    Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, rgb,
};

use lanzone_ui_api::{MediaListItem, UiCommand};

use crate::board::{OrbBoard, ToastTone};
use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtrasPanel {
    GroupChat,
    Broadcast,
    Media,
    Guest,
    Diagnostics,
}

impl OrbBoard {
    pub fn render_extras_panel(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let kind = self.show_panel?;
        let p = theme::palette(self.settings.theme_mode != "light");
        let board = cx.entity();
        let cmd = self.cmd_tx.clone();
        let mut panel = div()
            .id("extras-panel")
            .absolute()
            .right(px(18.))
            .top(px(16.))
            .w(px(380.))
            .max_h(px(580.))
            .overflow_y_scroll()
            .p_4()
            .rounded_2xl()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.border))
            .shadow_xl()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(match kind {
                                ExtrasPanel::GroupChat => "💬 群聊管理（指定成员）",
                                ExtrasPanel::Broadcast => "📢 全员广播",
                                ExtrasPanel::Media => "🗂️ 媒体库",
                                ExtrasPanel::Guest => "📱 访客二维码上传",
                                ExtrasPanel::Diagnostics => "🛠️ 诊断与限速",
                            }),
                    )
                    .child(theme::btn("panel-close", "✕", theme::ButtonKind::Ghost, self.settings.theme_mode != "light", {
                        let board = board.clone();
                        move |_, cx| {
                            let _ = board.update(cx, |b, cx| {
                                b.show_panel = None;
                                cx.notify();
                            });
                        }
                    })),
            );

        match kind {
            ExtrasPanel::GroupChat => {
                let dark = self.settings.theme_mode != "light";
                let active = self.active_group.clone();
                let groups = self.group_chats.clone();
                let name_input = self.group_name_input.clone();
                panel = panel.child(
                    div().flex().flex_wrap().gap_1().items_center()
                        .children(groups.iter().map(|g| {
                            let board = board.clone();
                            let name_input = name_input.clone();
                            let gid = g.id.clone();
                            let selected = active.as_deref() == Some(gid.as_str());
                            let label = if g.unread > 0 {
                                format!("💬 {} ({})", g.name, g.unread)
                            } else {
                                format!("💬 {}", g.name)
                            };
                            theme::btn(&format!("group-tab-{gid}"), &label,
                                if selected { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark,
                                move |_, cx| {
                                    let _ = board.update(cx, |b, cx| {
                                        b.active_group = Some(gid.clone());
                                        if let Some(cur) = b.group_chats.iter().find(|x| x.id == gid) {
                                            let _ = name_input.update(cx, |inp, cx| inp.set_text_silent(cur.name.clone(), cx));
                                        }
                                        if let Some(cur) = b.group_chats.iter_mut().find(|x| x.id == gid) {
                                            cur.unread = 0;
                                        }
                                        cx.notify();
                                    });
                                })
                        }))
                        .child(theme::btn("group-tab-new", "＋ 新建群", theme::ButtonKind::Secondary, dark, {
                            let board = board.clone();
                            let name_input = name_input.clone();
                            move |_, cx| {
                                let _ = board.update(cx, |b, cx| {
                                    b.active_group = Some("__new__".into());
                                    let _ = name_input.update(cx, |inp, cx| inp.set_text_silent("", cx));
                                    cx.notify();
                                });
                            }
                        })),
                );

                let messages: Vec<_> = groups.iter()
                    .find(|g| Some(g.id.as_str()) == active.as_deref())
                    .map(|g| g.messages.clone())
                    .unwrap_or_default();
                panel = panel
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.muted))
                            .child("仅群内成员可收到消息，不广播给整个 Zone"),
                    );

                if let Some(g) = groups.iter().find(|g| Some(g.id.as_str()) == active.as_deref()) {
                    panel = panel
                        .child(
                            div().flex().items_center().gap_1()
                                .child(self.group_name_input.clone())
                                .child(theme::btn("group-rename", "改名", theme::ButtonKind::Secondary, dark, {
                                    let board = board.clone();
                                    move |_, cx| {
                                        let _ = board.update(cx, |b, cx| {
                                            b.ensure_active_group(cx);
                                            b.notify("群名称已保存", ToastTone::Success);
                                            cx.notify();
                                        });
                                    }
                                }))
                                .child(theme::btn("group-delete", "解散", theme::ButtonKind::Danger, dark, {
                                    let board = board.clone();
                                    move |_, cx| {
                                        let _ = board.update(cx, |b, cx| {
                                            b.delete_active_group();
                                            cx.notify();
                                        });
                                    }
                                })),
                        )
                        .child(
                            div().flex().flex_wrap().gap_1()
                                .child(div().text_xs().text_color(rgb(p.muted)).child(format!("成员 {} 人：", g.members.len())))
                                .children(g.members.iter().map(|m| {
                                    let nick = if m == &self.my_id {
                                        "我".into()
                                    } else {
                                        self.peers.iter().find(|x| &x.node_id == m)
                                            .map(|x| x.nickname.clone())
                                            .unwrap_or_else(|| "离线成员".into())
                                    };
                                    let mid = m.clone();
                                    div().flex().items_center().gap_1().px_2().py_1().rounded_full()
                                        .bg(rgb(p.canvas)).text_xs().child(nick)
                                        .when(m != &self.my_id, |d| {
                                            let board = board.clone();
                                            let mid = mid.clone();
                                            d.child(theme::btn(&format!("group-remove-{mid}"), "✕", theme::ButtonKind::Ghost, dark, move |_, cx| {
                                                let _ = board.update(cx, |b, cx| {
                                                    b.remove_peer_from_group(&mid);
                                                    cx.notify();
                                                });
                                            }))
                                        })
                                })),
                        )
                        .child(
                            div().flex().flex_wrap().gap_1().items_center()
                                .child(div().text_xs().text_color(rgb(p.muted)).child("＋ 添加在线邻居："))
                                .children(self.peers.iter()
                                    .filter(|peer| !g.members.contains(&peer.node_id))
                                    .map(|peer| {
                                        let board = board.clone();
                                        let pid = peer.node_id.clone();
                                        let label = format!("＋ {}", peer.nickname);
                                        theme::btn(&format!("group-add-{pid}"), &label,
                                            theme::ButtonKind::Secondary, dark, move |_, cx| {
                                                let _ = board.update(cx, |b, cx| b.add_peer_to_group(&pid, cx));
                                            })
                                    })),
                        )
                        .child(
                            div().text_xs().text_color(rgb(p.muted))
                                .child("💡 也可把邻居小球拖到画布左下角投放区，连续加入多个邻居"),
                        );
                } else if active.is_some() {
                    panel = panel.child(
                        div().p_3().rounded_xl().bg(rgb(p.canvas))
                            .text_sm().text_color(rgb(p.muted))
                            .child("拖入第一个邻居小球到画布左下角投放区，即可创建群聊；也可先给群起名"),
                    );
                }

                panel = panel
                    .child(
                        div()
                            .id("group-messages")
                            .h(px(260.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded_xl()
                            .bg(rgb(p.canvas))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(messages.iter().map(|m| {
                                let bubble = if m.outgoing { p.accent } else { p.panel_light };
                                let fg = if m.outgoing { 0xffffff } else { p.text };
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .when(m.outgoing, |d| d.items_end())
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(p.muted))
                                            .child(format!("{} · {}", m.nickname, format_ts(m.ts))),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(300.))
                                            .px_3()
                                            .py_2()
                                            .rounded_xl()
                                            .bg(rgb(bubble))
                                            .text_sm()
                                            .text_color(rgb(fg))
                                            .child(m.text.clone()),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.group_input.clone())
                            .child(theme::btn("group-send", "发送",
                                theme::ButtonKind::Primary, dark, {
                                    let board = board.clone();
                                    move |window, cx| {
                                        let _ = board.update(cx, |b, cx| b.send_group(window, cx));
                                    }
                                })),
                    );
            }
            ExtrasPanel::Broadcast => {
                let dark = self.settings.theme_mode != "light";
                panel = panel
                    .child(
                        div().text_xs().text_color(rgb(p.muted))
                            .child(format!("当前 {} 个邻居在线，消息经加密链路逐条广播", self.peers.len())),
                    )
                    .child(
                        div()
                            .id("broadcast-messages")
                            .h(px(260.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded_xl()
                            .bg(rgb(p.canvas))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(self.group_messages.iter().map(|m| {
                                let bubble = if m.outgoing { p.accent } else { p.panel_light };
                                let fg = if m.outgoing { 0xffffff } else { p.text };
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .when(m.outgoing, |d| d.items_end())
                                    .child(
                                        div().text_xs().text_color(rgb(p.muted))
                                            .child(format!("{} · {}", m.nickname, format_ts(m.ts))),
                                    )
                                    .child(
                                        div().max_w(px(300.)).px_3().py_2().rounded_xl()
                                            .bg(rgb(bubble)).text_sm().text_color(rgb(fg))
                                            .child(m.text.clone()),
                                    )
                            })),
                    )
                    .child(
                        div().flex().items_center().gap_2()
                            .child(self.group_input.clone())
                            .child(theme::btn("broadcast-send", "📢 广播", theme::ButtonKind::Primary, dark, {
                                let board = board.clone();
                                move |window, cx| {
                                    let _ = board.update(cx, |b, cx| {
                                        let text = b.group_input.read(cx).text().trim().to_string();
                                        b.send_group_text(window, text, cx);
                                    });
                                }
                            })),
                    )
                    .when(!self.settings.custom_groups.is_empty(), |d| {
                        d.child(
                            div().flex().flex_wrap().gap_1().pt_1()
                                .child(div().text_xs().text_color(rgb(p.muted)).child("分组群发："))
                                .children(self.settings.custom_groups.clone().into_iter().map(|g| {
                                    let board = board.clone();
                                    let group = g.clone();
                                    let label = format!("📢 {g}");
                                    theme::btn(&format!("group-send-{g}"), &label, theme::ButtonKind::Secondary, dark, move |_, cx| {
                                        let text = board.read(cx).group_input.read(cx).text().trim().to_string();
                                        if text.is_empty() { return; }
                                        let peers: Vec<String> = board.read(cx).peers.iter()
                                            .filter(|p| board.read(cx).settings.peer_groups.get(&p.node_id).map(|s| s.as_str()) == Some(group.as_str()))
                                            .map(|p| p.node_id.clone())
                                            .collect();
                                        let _ = board.update(cx, |b, cx| {
                                            let _ = b.cmd_tx.try_send(UiCommand::SendGroupTextTo { peers, text });
                                            b.notify("已向分组群发", ToastTone::Success);
                                            cx.notify();
                                        });
                                    })
                                })),
                        )
                    });
            }
            ExtrasPanel::Media => {
                let dark = self.settings.theme_mode != "light";
                panel = panel
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1p5()
                            .child(theme::btn("media-share-add-file", "➕ 共享文件", theme::ButtonKind::Primary, dark, {
                                let board = board.clone();
                                move |_, cx| {
                                    if let Some(path) = lanzone_platform::pick_file() {
                                        let _ = board.update(cx, |b, cx| {
                                            b.add_share_paths(vec![path], cx);
                                        });
                                    }
                                }
                            }))
                            .child(theme::btn("media-share-add-dir", "➕ 共享文件夹", theme::ButtonKind::Secondary, dark, {
                                let board = board.clone();
                                move |_, cx| {
                                    if let Some(path) = lanzone_platform::pick_folder() {
                                        let _ = board.update(cx, |b, cx| {
                                            b.add_share_paths(vec![path], cx);
                                        });
                                    }
                                }
                            }))
                            .child(theme::btn("media-share-edit", "✏️ 编辑共享", theme::ButtonKind::Secondary, dark, {
                                let board = board.clone();
                                move |_, cx| {
                                    let _ = board.update(cx, |b, cx| {
                                        b.show_share_editor = true;
                                        cx.notify();
                                    });
                                }
                            }))
                            .child(theme::btn("media-rescan", "重新扫描", theme::ButtonKind::Ghost, dark, {
                                let cmd = cmd.clone();
                                move |_, _| {
                                    let _ = cmd.try_send(UiCommand::RescanMedia);
                                }
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child(format!("📤 我的共享（{} 项）", self.shared_items.len())),
                    );
                if self.shared_items.is_empty() {
                    panel = panel.child(
                        div().text_xs().text_color(rgb(p.muted))
                            .child("尚未共享内容；点击上方按钮添加文件后，邻居可在媒体库中查看并下载。"),
                    );
                }
                for (idx, item) in self.shared_items.iter().enumerate() {
                    let board = board.clone();
                    let label = format!("{} · {} · {}", item.category, item.name, theme::format_bytes(item.size));
                    panel = panel.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .child(label)
                            .child(theme::btn(&format!("share-del-{idx}"), "移除", theme::ButtonKind::Ghost, dark, move |_, cx| {
                                let _ = board.update(cx, |b, cx| {
                                    if idx < b.shared_items.len() { b.shared_items.remove(idx); }
                                    b.publish_shares();
                                    cx.notify();
                                });
                            })),
                    );
                }
                panel = panel
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child("📥 邻居共享"),
                    );
                if self.neighbor_shares.is_empty() {
                    panel = panel.child(
                        div().text_xs().text_color(rgb(p.muted))
                            .child("暂无邻居共享内容"),
                    );
                }
                for (peer_id, (nick, items)) in self.neighbor_shares.clone() {
                    panel = panel.child(
                        div().text_xs().font_weight(FontWeight::MEDIUM).child(format!("👤 {nick}")),
                    );
                    for (idx, item) in items.iter().enumerate() {
                        let peer = peer_id.clone();
                        let path = item.path.clone();
                        let cmd = cmd.clone();
                        let board = board.clone();
                        let is_dir = item.category == "文件夹";
                        let label = format!(
                            "{} {} · {}",
                            if is_dir { "📁" } else { "📄" },
                            item.name,
                            theme::format_bytes(item.size)
                        );
                        let mut row = div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .child(label);
                        if is_dir {
                            let peer_b = peer.clone();
                            let path_b = path.clone();
                            let cmd_b = cmd.clone();
                            let board_b = board.clone();
                            row = row.child(theme::btn(
                                &format!("share-browse-{peer}-{idx}"),
                                "📂 浏览",
                                theme::ButtonKind::Ghost,
                                dark,
                                move |_, cx| {
                                    let _ = cmd_b.try_send(UiCommand::ListDir {
                                        peer: peer_b.clone(),
                                        path: path_b.clone(),
                                    });
                                    let _ = board_b.update(cx, |b, cx| {
                                        b.browse_history.clear();
                                        b.browse_history.push((peer_b.clone(), path_b.clone()));
                                        b.neighbor_browse = None;
                                        cx.notify();
                                    });
                                },
                            ));
                        }
                        row = row.child(theme::btn(
                            &format!("share-dl-{peer}-{idx}"),
                            "⬇️ 下载",
                            theme::ButtonKind::Secondary,
                            dark,
                            move |_, cx| {
                                let _ = cmd.try_send(UiCommand::RequestFile {
                                    peer: peer.clone(),
                                    path: path.clone(),
                                });
                                let _ = board.update(cx, |b, cx| {
                                    b.notify("已请求对端发送，文件到达后自动接收", ToastTone::Info);
                                    cx.notify();
                                });
                            },
                        ));
                        panel = panel.child(row);
                    }
                }
                if let Some((peer, cur_path, entries)) = self.neighbor_browse.clone() {
                    let nick = self.neighbor_shares.get(&peer)
                        .map(|(n, _)| n.clone())
                        .unwrap_or_else(|| peer.chars().take(8).collect::<String>());
                    let dir_name = std::path::Path::new(&cur_path)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| cur_path.clone());
                    panel = panel
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .pt_2()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.accent))
                                .child(format!("📂 {nick} / {dir_name}（{} 项）", entries.len())),
                        );
                    let back_cmd = cmd.clone();
                    let back_board = board.clone();
                    panel = panel.child(theme::btn(
                        "browse-back",
                        "⬆️ 返回上一级",
                        theme::ButtonKind::Ghost,
                        dark,
                        move |_, cx| {
                            let prev = back_board.update(cx, |b, cx| {
                                if b.browse_history.len() > 1 {
                                    b.browse_history.pop();
                                    b.browse_history.last().cloned()
                                } else {
                                    b.browse_history.clear();
                                    b.neighbor_browse = None;
                                    cx.notify();
                                    None
                                }
                            });
                            if let Some((p, path)) = prev {
                                let _ = back_cmd.try_send(UiCommand::ListDir { peer: p, path });
                            }
                        },
                    ));
                    if entries.is_empty() {
                        panel = panel.child(
                            div().text_xs().text_color(rgb(p.muted)).child("此目录为空"),
                        );
                    }
                    for (idx, item) in entries.iter().enumerate() {
                        let is_dir = item.category == "文件夹";
                        let entry_path = item.path.clone();
                        let entry_peer = peer.clone();
                        let cmd = cmd.clone();
                        let board = board.clone();
                        let label = format!(
                            "{} {} · {}",
                            if is_dir { "📁" } else { "📄" },
                            item.name,
                            theme::format_bytes(item.size)
                        );
                        let mut row = div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .child(label);
                        if is_dir {
                            let p = entry_peer.clone();
                            let ep = entry_path.clone();
                            let c = cmd.clone();
                            let b = board.clone();
                            row = row.child(theme::btn(
                                &format!("browse-enter-{idx}"),
                                "📂 进入",
                                theme::ButtonKind::Ghost,
                                dark,
                                move |_, cx| {
                                    let _ = c.try_send(UiCommand::ListDir { peer: p.clone(), path: ep.clone() });
                                    let _ = b.update(cx, |b, cx| {
                                        b.browse_history.push((p.clone(), ep.clone()));
                                        cx.notify();
                                    });
                                },
                            ));
                        } else {
                            let p = entry_peer.clone();
                            let ep = entry_path.clone();
                            let c = cmd.clone();
                            let b = board.clone();
                            row = row.child(theme::btn(
                                &format!("browse-dl-{idx}"),
                                "⬇️ 下载",
                                theme::ButtonKind::Secondary,
                                dark,
                                move |_, cx| {
                                    let _ = c.try_send(UiCommand::RequestFile { peer: p.clone(), path: ep.clone() });
                                    let _ = b.update(cx, |b, cx| {
                                        b.notify("已请求对端发送，文件到达后自动接收", ToastTone::Info);
                                        cx.notify();
                                    });
                                },
                            ));
                        }
                        panel = panel.child(row);
                    }
                }
                panel = panel
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.muted))
                            .child(format!("🗂️ 本地媒体库（共 {} 项）", self.media_items.len())),
                    );
                let items: Vec<MediaListItem> = self.media_items.clone();
                for (idx, item) in items.iter().take(60).enumerate() {
                    let path = item.path.clone();
                    let label = format!(
                        "[{}] {} · {}",
                        item.category,
                        item.name,
                        theme::format_bytes(item.size)
                    );
                    panel = panel.child(
                        div()
                            .id(SharedString::from(format!("media-item-{idx}")))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .child(label)
                            .child(theme::btn(&format!("media-open-{idx}"), "打开", theme::ButtonKind::Secondary, self.settings.theme_mode != "light", {
                                let cmd = cmd.clone();
                                move |_, _| {
                                    let _ = cmd.try_send(UiCommand::OpenMedia {
                                        path: path.clone(),
                                    });
                                }
                            })),
                    );
                }
            }
            ExtrasPanel::Guest => {
                if let Some((url, qr_svg)) = self.guest.clone() {
                    let copy_url = url.clone();
                    panel = panel
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.muted))
                                .child("手机与电脑连同一 Wi-Fi，扫码后在浏览器上传文件；通道限时 5 分钟。"),
                        )
                        .child(
                            div()
                                .w(px(264.))
                                .h(px(264.))
                                .bg(rgb(0xFFFFFF))
                                .p_2()
                                .rounded_md()
                                .child(theme::bitmap(qr_svg.as_bytes().to_vec(), gpui::ImageFormat::Svg).size_full()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.muted))
                                .child(url.clone()),
                        )
                        .child(
                            div().flex().gap_2().items_center()
                                .child(theme::btn("guest-copy-url", "复制网址", theme::ButtonKind::Secondary, self.settings.theme_mode != "light", move |_, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_url.clone()));
                                }))
                                .child(theme::btn("guest-stop", "关闭通道", theme::ButtonKind::Danger, self.settings.theme_mode != "light", move |_, _| {
                                    let _ = cmd.try_send(UiCommand::StopGuestChannel);
                                })),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.muted))
                                .child("若扫码无反应：可手动在手机浏览器输入上方网址；仍打不开请允许 lanzone-desktop 通过 Windows 防火墙，并检查手机 Wi-Fi 是否开启 AP 隔离 / 是否连了访客网络。"),
                        );
                } else {
                    panel = panel
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.muted))
                                .child("临时开启二维码上传通道，访客无需 networktoken。"),
                        )
                        .child(theme::btn("guest-start", "开启 5 分钟访客通道", theme::ButtonKind::Primary, self.settings.theme_mode != "light", move |_, _| {
                            let _ = cmd.try_send(UiCommand::StartGuestChannel {
                                ttl_secs: 300,
                                max_bytes: 100 * 1024 * 1024,
                            });
                        }));
                }
            }
            ExtrasPanel::Diagnostics => {
                let rate = self.settings.rate_limit_kbps;
                let rates: Vec<(&str, Option<u64>)> = vec![
                    ("不限速", None),
                    ("200 KB/s", Some(200)),
                    ("1 MB/s", Some(1024)),
                    ("暂停", Some(0)),
                ];
                panel = panel
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("传输限速"))
                    .children(rates.into_iter().enumerate().map(|(idx, (label, kbps))| {
                        let active = rate == kbps;
                        let cmd = cmd.clone();
                        theme::btn(&format!("rate-{idx}"), label,
                            if active { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                            self.settings.theme_mode != "light",
                            move |_, _| {
                                let _ = cmd.try_send(UiCommand::SetRateLimit(
                                    kbps.map(|k| k.saturating_mul(1024)),
                                ));
                            })
                    }))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("会议录制"))
                    .child(if self.recording_path.is_some() {
                        let cmd = cmd.clone();
                        theme::btn("rec-stop", "停止录制", theme::ButtonKind::Danger, self.settings.theme_mode != "light", move |_, _| {
                            let _ = cmd.try_send(UiCommand::StopRecording);
                        })
                    } else {
                        theme::btn("rec-start", "开始录制 (Ogg Opus)", theme::ButtonKind::Primary, self.settings.theme_mode != "light", {
                            let cmd = cmd.clone();
                            move |_, _| {
                                let path = lanzone_ui_api::AppSettings::base_dir()
                                    .join("recordings")
                                    .join(format!("call-{}.opus", chrono::Local::now().format("%Y%m%d-%H%M%S")));
                                let _ = cmd.try_send(UiCommand::StartRecording { path });
                            }
                        })
                    })
                    .child(theme::btn("diag-refresh", "刷新诊断报告", theme::ButtonKind::Secondary, self.settings.theme_mode != "light", move |_, _| {
                        let _ = cmd.try_send(UiCommand::Diagnostics);
                    }))
                    .when_some(self.diagnostics.clone(), |d, json| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.muted))
                                .child(json.chars().take(1800).collect::<String>()),
                        )
                    })
                    .when(!self.upgrade_notices.is_empty(), |d| {
                        d.child(div().font_weight(FontWeight::SEMIBOLD).child("升级通知"))
                            .children(
                                self.upgrade_notices
                                    .iter()
                                    .map(|(nick, mf)| {
                                        div().text_xs()
                                            .child(format!("{nick}: v{} · {}", mf.version, mf.filename))
                                    })
                                    .collect::<Vec<_>>(),
                            )
                    });
            }
        }
        Some(panel)
    }

    pub fn add_share_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            let size = if path.is_dir() {
                dir_size(&path, 0)
            } else {
                std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0)
            };
            let category = if path.is_dir() {
                "文件夹".into()
            } else {
                lanzone_core::fsutil::share_category(&path)
            };
            let key = path.to_string_lossy().into_owned();
            if !self.shared_items.iter().any(|i| i.path == key) {
                self.shared_items.push(lanzone_ui_api::SharedItem {
                    name,
                    path: key,
                    size,
                    category,
                });
            }
        }
        self.publish_shares();
        cx.notify();
    }

    pub fn render_share_editor(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.show_share_editor {
            return None;
        }
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let board = cx.entity();
        let items = self.shared_items.clone();

        Some(
            div()
                .id("share-editor")
                .absolute()
                .right(px(18.))
                .top(px(16.))
                .w(px(460.))
                .max_h(px(620.))
                .overflow_y_scroll()
                .p_4()
                .rounded_2xl()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.accent))
                .shadow_xl()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("✏️ 编辑我的共享"))
                        .child(theme::btn("share-editor-close", "✕", theme::ButtonKind::Ghost, dark, {
                            let board = board.clone();
                            move |_, cx| {
                                let _ = board.update(cx, |b, cx| {
                                    b.show_share_editor = false;
                                    cx.notify();
                                });
                            }
                        })),
                )
                .child(
                    div().text_xs().text_color(rgb(p.muted))
                        .child("所选文件/文件夹会生成共享清单同步给在线邻居；邻居点击「下载」时由本机发起加密文件传输。"),
                )
                .child(
                    div().flex().gap_2()
                        .child(theme::btn("share-ed-add-file", "➕ 添加文件", theme::ButtonKind::Primary, dark, {
                            let board = board.clone();
                            move |_, cx| {
                                if let Some(path) = lanzone_platform::pick_file() {
                                    let _ = board.update(cx, |b, cx| b.add_share_paths(vec![path], cx));
                                }
                            }
                        }))
                        .child(theme::btn("share-ed-add-dir", "➕ 添加文件夹", theme::ButtonKind::Secondary, dark, {
                            let board = board.clone();
                            move |_, cx| {
                                if let Some(path) = lanzone_platform::pick_folder() {
                                    let _ = board.update(cx, |b, cx| b.add_share_paths(vec![path], cx));
                                }
                            }
                        }))
                        .child(theme::btn("share-ed-clear", "清空", theme::ButtonKind::Danger, dark, {
                            let board = board.clone();
                            move |_, cx| {
                                let _ = board.update(cx, |b, cx| {
                                    b.shared_items.clear();
                                    b.publish_shares();
                                    cx.notify();
                                });
                            }
                        })),
                )
                .children(items.iter().enumerate().map(|(idx, item)| {
                    let board = board.clone();
                    let label = format!("[{}] {} · {}\n{}", item.category, item.name, theme::format_bytes(item.size), item.path);
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_lg()
                        .bg(rgb(p.canvas))
                        .text_xs()
                        .child(label)
                        .child(theme::btn(&format!("share-ed-del-{idx}"), "删除", theme::ButtonKind::Ghost, dark, move |_, cx| {
                            let _ = board.update(cx, |b, cx| {
                                if idx < b.shared_items.len() { b.shared_items.remove(idx); }
                                b.publish_shares();
                                cx.notify();
                            });
                        }))
                })),
        )
    }
}

fn dir_size(path: &std::path::Path, depth: u32) -> u64 {
    if depth > 4 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    let mut total = 0;
    for entry in entries.take(2000).flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            total += dir_size(&entry.path(), depth + 1);
        } else {
            total += meta.len();
        }
    }
    total
}

fn format_ts(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}
