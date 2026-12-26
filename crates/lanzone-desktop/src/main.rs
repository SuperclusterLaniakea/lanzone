//! LanZone 桌面端（Rust + GPUI）：无服务器 P2P 浮动小球界面。

// Windows GUI 子系统：不附加控制台黑窗口（CLI 仍保留控制台）。
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod board;
mod call;
mod chat;
mod meeting;
mod panel;
mod sidebar;
mod text_input;
mod theme;
mod whiteboard;

use std::sync::{Arc, Mutex};

use gpui::{
    App, AppContext, Bounds, Entity, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowHandle, WindowOptions, px, size,
};
use gpui_platform::application;

use lanzone_platform::system::{TrayAction, start_tray};
use lanzone_ui_api::{AppSettings, UiCommand, start_controller};

use crate::board::OrbBoard;

async fn open_main_window(
    cx: &gpui::AsyncApp,
    settings: AppSettings,
    path: std::path::PathBuf,
    cmd_tx: tokio::sync::mpsc::Sender<UiCommand>,
) -> Option<WindowHandle<OrbBoard>> {
    let task = cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(1080.0), px(700.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("LanZone".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                is_resizable: true,
                is_minimizable: true,
                ..Default::default()
            },
            move |_, cx| {
                cx.new(|cx| OrbBoard::new(settings.clone(), path.clone(), cmd_tx.clone(), cx))
            },
        )
    });
    task.await.ok()
}

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "lanzone=info".into()),
        )
        .try_init();

    let path = AppSettings::settings_path();
    let settings = AppSettings::load(&path);
    let (cmd_tx, mut evt_rx) = start_controller(settings.clone());
    let (tray_tx, mut tray_rx) = tokio::sync::mpsc::unbounded_channel::<TrayAction>();
    let main_window: Arc<Mutex<Option<WindowHandle<OrbBoard>>>> = Arc::new(Mutex::new(None));
    let window_for_tray = main_window.clone();
    let tray = start_tray(move |action| {
        let _ = tray_tx.send(action);
    })
    .ok();

    application().run(move |cx: &mut App| {
        text_input::bind_input_keys(cx);

        let show_settings = settings.clone();
        let show_path = path.clone();
        let show_cmd = cmd_tx.clone();
        let window_for_show = window_for_tray.clone();
        let window_for_hide = window_for_tray.clone();
        let tray = tray;

        cx.spawn(async move |cx| {
            let mut root: Option<Entity<OrbBoard>> = None;

            // 窗口按需创建/销毁：隐藏到托盘时移除 GPUI 窗口，释放 GPU 表面与字体缓存，
            // 仅保留核心服务与托盘常驻；点击托盘再即时重建。
            // 设置「开机启动后最小化到托盘」时，启动阶段不创建窗口。
            if !show_settings.start_minimized {
                let window = open_main_window(cx, show_settings.clone(), show_path.clone(), show_cmd.clone()).await;
                if let Some(window) = window {
                    *window_for_show.lock().unwrap() = Some(window.clone());
                    root = cx.update(|cx| window.update(cx, |_, _, cx| cx.entity()).ok());
                }
            }
            if let Some(t) = &tray {
                t.set_status(&AppSettings::load(&AppSettings::settings_path()).online_status);
            }

            loop {
                tokio::select! {
                    Some(ev) = evt_rx.recv() => {
                        if let lanzone_ui_api::UiEvent::StatusChanged { status } = &ev {
                            if let Some(t) = &tray {
                                t.set_status(status);
                            }
                        }
                        if let Some(root) = &root {
                            let _ = root.update(cx, |board, cx| board.on_ui_event(ev, cx));
                        }
                    }
                    Some(action) = tray_rx.recv() => {
                        let is_version = matches!(action, TrayAction::ShowVersion);
                        match action {
                        TrayAction::Show => {
                            let existing = window_for_show.lock().unwrap().clone();
                            if let Some(handle) = existing {
                                let _ = handle.update(cx, |_, window, app| {
                                    window.activate_window();
                                    app.activate(true);
                                });
                                let _ = cx.update(|app: &mut App| app.activate(true));
                            } else {
                                let p = AppSettings::settings_path();
                                let s = AppSettings::load(&p);
                                if let Some(handle) = open_main_window(cx, s, p, show_cmd.clone()).await {
                                    *window_for_show.lock().unwrap() = Some(handle.clone());
                                    root = cx.update(|cx| handle.update(cx, |_, _, cx| cx.entity()).ok());
                                    let _ = cx.update(|app: &mut App| app.activate(true));
                                }
                            }
                        }
                        TrayAction::Hide => {
                            if let Some(handle) = window_for_hide.lock().unwrap().take() {
                                let _ = handle.update(cx, |_, window, _| window.remove_window());
                                root = None;
                            }
                        }
                        TrayAction::SetStatus(status) => {
                            let p = AppSettings::settings_path();
                            let s = AppSettings::load(&p);
                            let _ = show_cmd.send(UiCommand::UpdateProfile {
                                signature: s.signature,
                                status: status.clone(),
                                avatar_b64: None,
                            });
                            if let Some(t) = &tray {
                                t.set_status(&status);
                            }
                            if let Some(root) = &root {
                                let _ = root.update(cx, |board, cx| board.apply_status(&status, cx));
                            }
                        }
                        TrayAction::OpenSettings | TrayAction::ShowVersion => {
                            let is_version = is_version;
                            let existing = window_for_show.lock().unwrap().clone();
                            if let Some(handle) = existing {
                                let _ = handle.update(cx, |board, window, app| {
                                    board.show_settings = !is_version;
                                    board.show_version = is_version;
                                    board.show_panel = None;
                                    board.show_meetings = false;
                                    board.context_menu = None;
                                    board.profile_menu = None;
                                    window.activate_window();
                                    app.activate(true);
                                    app.notify();
                                });
                                let _ = cx.update(|app: &mut App| app.activate(true));
                            } else {
                                let p = AppSettings::settings_path();
                                let s = AppSettings::load(&p);
                                if let Some(handle) = open_main_window(cx, s, p, show_cmd.clone()).await {
                                    *window_for_show.lock().unwrap() = Some(handle.clone());
                                    root = cx.update(|cx| handle.update(cx, |_, _, cx| cx.entity()).ok());
                                    let _ = handle.update(cx, |board, _, cx| {
                                        board.show_settings = !is_version;
                                        board.show_version = is_version;
                                        board.show_panel = None;
                                        cx.notify();
                                    });
                                    let _ = cx.update(|app: &mut App| app.activate(true));
                                }
                            }
                        }
                        TrayAction::Logout => {
                            let _ = show_cmd.try_send(UiCommand::Shutdown);
                            std::process::exit(0);
                        }
                        TrayAction::Quit => std::process::exit(0),
                        }
                    }
                    else => break,
                }
            }
        })
        .detach();

        cx.activate(true);
    });
}
