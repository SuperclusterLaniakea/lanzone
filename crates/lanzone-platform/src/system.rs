//! 系统托盘与开机自启（Phase 6）。
//!
//! Windows/Linux 托盘由 `tray-icon` 提供；开机自启 Windows 写 HKCU Run，
//! Linux 写 XDG autostart .desktop 文件。均无需管理员权限。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    /// 隐藏窗口到托盘，释放 GPUI 窗口与 GPU 资源，仅保留核心服务与托盘常驻。
    Hide,
    /// 切换在线状态（online / away / busy / dnd / invisible）。
    SetStatus(String),
    /// 显示主窗口并打开设置面板。
    OpenSettings,
    /// 显示主窗口并打开版本说明。
    ShowVersion,
    /// 登出：立即离线并退出程序，保留 Zone 配置以便下次登录。
    Logout,
    Quit,
}

#[cfg(all(feature = "tray", not(windows)))]
fn tray_action_from_menu_id(id: &str) -> Option<TrayAction> {
    match id {
        "lanzone-show" => Some(TrayAction::Show),
        "lanzone-hide" => Some(TrayAction::Hide),
        "lanzone-settings" => Some(TrayAction::OpenSettings),
        "lanzone-version" => Some(TrayAction::ShowVersion),
        "lanzone-logout" => Some(TrayAction::Logout),
        "lanzone-quit" => Some(TrayAction::Quit),
        _ => id.strip_prefix("lanzone-status-").map(|s| TrayAction::SetStatus(s.to_string())),
    }
}

pub struct TrayHandle {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    status_tx: Option<std::sync::mpsc::Sender<String>>,
    #[cfg(all(feature = "tray", windows))]
    status_shared: Option<Arc<std::sync::Mutex<String>>>,
}

impl TrayHandle {
    /// 同步托盘状态菜单勾选，使主界面「我的状态」与托盘保持一致。
    pub fn set_status(&self, status: &str) {
        if let Some(tx) = &self.status_tx {
            let _ = tx.send(status.to_string());
        }
        #[cfg(all(feature = "tray", windows))]
        if let Some(shared) = &self.status_shared {
            if let Ok(mut guard) = shared.lock() {
                *guard = status.to_string();
            }
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(all(feature = "tray", windows))]
        win32_tray::post_stop();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

#[cfg(all(feature = "tray", windows))]
const TRAY_STATUSES: [(&str, &str); 5] = [
    ("online", "🟢 在线"),
    ("away", "🟡 离开"),
    ("busy", "🔴 忙碌"),
    ("dnd", "🟣 勿扰"),
    ("invisible", "👻 隐身（别人看不到我）"),
];

#[cfg(all(feature = "tray", windows))]
const ID_SHOW: u32 = 1001;
#[cfg(all(feature = "tray", windows))]
const ID_HIDE: u32 = 1002;
#[cfg(all(feature = "tray", windows))]
const ID_SETTINGS: u32 = 1003;
#[cfg(all(feature = "tray", windows))]
const ID_VERSION: u32 = 1004;
#[cfg(all(feature = "tray", windows))]
const ID_LOGOUT: u32 = 1005;
#[cfg(all(feature = "tray", windows))]
const ID_QUIT: u32 = 1006;
#[cfg(all(feature = "tray", windows))]
const ID_STATUS_BASE: u32 = 2000;

/// Windows 托盘右键菜单不使用 muda / tray-icon 内置菜单：
/// 内置菜单依赖隐藏托盘窗口取得前台权限，主窗口隐藏或进程不在前台时
/// SetForegroundWindow 会被系统前台锁拒绝，菜单弹出即消失或点击无响应。
/// 这里自建 Win32 消息窗口 + Shell_NotifyIcon，并在 WM_RBUTTONUP 中同步
/// CreatePopupMenu + TrackPopupMenu(TPM_RETURNCMD)，完全掌握消息与焦点时机。
#[cfg(all(feature = "tray", windows))]
mod win32_tray {
    use super::*;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
        DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        GetForegroundWindow, GetWindowThreadProcessId, LoadImageW,
        PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, ShowWindow,
        TrackPopupMenuEx, AppendMenuW, CS_HREDRAW, CS_VREDRAW, HICON, IMAGE_ICON,
        LR_LOADFROMFILE, MENU_ITEM_FLAGS, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
        MF_STRING, MF_UNCHECKED, MSG, SW_HIDE, SW_SHOWNOACTIVATE, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_CLOSE, WM_DESTROY, WM_NULL, WM_USER,
        WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    pub const WM_TRAYICON: u32 = WM_USER + 1;
    pub const WM_TRAY_STOP: u32 = WM_USER + 2;

    static ACTION: std::sync::OnceLock<Arc<dyn Fn(TrayAction) + Send + Sync>> = std::sync::OnceLock::new();
    static STATUS: std::sync::OnceLock<Arc<std::sync::Mutex<String>>> = std::sync::OnceLock::new();
    static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

    pub fn set_action(action: Arc<dyn Fn(TrayAction) + Send + Sync>) {
        let _ = ACTION.set(action);
    }
    pub fn set_status_shared(status: Arc<std::sync::Mutex<String>>) {
        let _ = STATUS.set(status);
    }
    pub fn post_stop() {
        let hwnd = TRAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_TRAY_STOP, WPARAM(0), LPARAM(0));
            }
        }
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_TRAYICON => {
                match lparam.0 as u32 {
                    windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP => {
                        let mut pt = POINT { x: 0, y: 0 };
                        if GetCursorPos(&mut pt).is_ok() {
                            let status = STATUS.get()
                                .and_then(|s| s.lock().ok().map(|g| g.clone()))
                                .unwrap_or_default();
                            let chosen = show_menu(hwnd, pt.x, pt.y, &status);
                            if let Some(action) = win32_action(chosen) {
                                if let Some(cb) = ACTION.get() {
                                    cb(action);
                                }
                            }
                        }
                    }
                    windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP
                    | windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDBLCLK => {
                        if let Some(cb) = ACTION.get() {
                            cb(TrayAction::Show);
                        }
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_TRAY_STOP | WM_CLOSE => {
                let mut nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    ..std::mem::zeroed()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
                TRAY_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn show_menu(hwnd: HWND, x: i32, y: i32, status: &str) -> u32 {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        let add = |flags: MENU_ITEM_FLAGS, id: usize, label: &str| {
            let text = HSTRING::from(label);
            let _ = AppendMenuW(menu, flags, id, PCWSTR(text.as_ptr()));
        };
        add(MF_STRING, ID_SHOW as usize, "显示主窗口");
        add(MF_STRING, ID_HIDE as usize, "隐藏到托盘（省内存）");

        if let Ok(sub) = CreatePopupMenu() {
            for (i, (key, label)) in TRAY_STATUSES.iter().enumerate() {
                let flags = MF_STRING | if *key == status { MF_CHECKED } else { MF_UNCHECKED };
                let text = HSTRING::from(*label);
                let _ = AppendMenuW(
                    sub, flags, (ID_STATUS_BASE + i as u32) as usize, PCWSTR(text.as_ptr()),
                );
            }
            let text = HSTRING::from("我的状态");
            let _ = AppendMenuW(
                menu, MF_POPUP | MF_STRING, sub.0 as usize, PCWSTR(text.as_ptr()),
            );
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(MF_STRING, ID_SETTINGS as usize, "⚙️ 打开设置");
        add(MF_STRING, ID_VERSION as usize, "ℹ️ 版本说明");
        add(MF_STRING, ID_LOGOUT as usize, "🚪 登出并退出");
        add(MF_STRING, ID_QUIT as usize, "❌ 退出程序");

        // 标准 Win32 托盘菜单流程：托盘消息窗口是 WS_POPUP 且从未 ShowWindow，
        // 直接 SetForegroundWindow 会被 Windows 前台锁拒绝，菜单弹出即消失或点击无响应。
        // 先临时显示窗口并附加当前前台线程输入取得前台权限，再弹菜单，结束后恢复。
        let fg = GetForegroundWindow();
        let fg_tid = if fg.0.is_null() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let cur_tid = GetCurrentThreadId();
        let attached = fg_tid != 0 && fg_tid != cur_tid
            && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(hwnd);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let chosen = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0,
            x,
            y,
            hwnd,
            None,
        );
        let _ = ShowWindow(hwnd, SW_HIDE);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
        let _ = DestroyMenu(menu);
        chosen.0 as u32
    }

    fn load_tray_icon() -> Option<HANDLE> {
        let path = std::env::temp_dir().join(format!("lanzone-tray-{}.ico", std::process::id()));
        std::fs::write(&path, include_bytes!("../../../assets/icon/lanzone.ico")).ok()?;
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let icon = unsafe {
            LoadImageW(None, PCWSTR(wide.as_ptr()), IMAGE_ICON, 32, 32, LR_LOADFROMFILE).ok()
        };
        let _ = std::fs::remove_file(&path);
        icon
    }

    pub unsafe fn run_tray_loop() -> Result<(), String> {
        let class_name: Vec<u16> = "LanZoneTrayClass".encode_utf16().chain(std::iter::once(0)).collect();
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&wc) == 0 {
            // 重复注册（多次启停）可忽略
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0, 0, 0, 0,
            None, None, Some(HINSTANCE(instance.0)), None,
        ).map_err(|e| e.to_string())?;
        TRAY_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);

        let hicon = load_tray_icon().map(|h| HICON(h.0)).unwrap_or_default();
        let mut tip: [u16; 128] = [0; 128];
        for (i, ch) in "LanZone · 无服务器局域网协作".encode_utf16().take(127).enumerate() {
            tip[i] = ch;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: hicon,
            szTip: tip,
            ..std::mem::zeroed()
        };
        if !Shell_NotifyIconW(NIM_ADD, &mut nid).as_bool() {
            return Err("Shell_NotifyIconW(NIM_ADD) 失败".into());
        }
        tracing::info!("系统托盘与 Win32 右键菜单已就绪");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = DispatchMessageW(&msg);
        }
        Ok(())
    }
}

#[cfg(all(feature = "tray", windows))]
fn win32_action(id: u32) -> Option<TrayAction> {
    match id {
        ID_SHOW => Some(TrayAction::Show),
        ID_HIDE => Some(TrayAction::Hide),
        ID_SETTINGS => Some(TrayAction::OpenSettings),
        ID_VERSION => Some(TrayAction::ShowVersion),
        ID_LOGOUT => Some(TrayAction::Logout),
        ID_QUIT => Some(TrayAction::Quit),
        n if n >= ID_STATUS_BASE && n < ID_STATUS_BASE + TRAY_STATUSES.len() as u32 =>
            Some(TrayAction::SetStatus(TRAY_STATUSES[(n - ID_STATUS_BASE) as usize].0.to_string())),
        _ => None,
    }
}

#[cfg(all(feature = "tray", windows))]
pub fn start_tray(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<TrayHandle, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let status_shared = Arc::new(std::sync::Mutex::new("online".to_string()));
    win32_tray::set_action(Arc::new(on_action));
    win32_tray::set_status_shared(status_shared.clone());

    let thread = std::thread::Builder::new()
        .name("lanzone-tray".into())
        .spawn(|| {
            if let Err(e) = unsafe { win32_tray::run_tray_loop() } {
                tracing::warn!("系统托盘初始化失败: {e}");
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(TrayHandle {
        stop,
        thread: Some(thread),
        status_tx: None,
        status_shared: Some(status_shared),
    })
}

#[cfg(all(feature = "tray", not(windows)))]
pub fn start_tray(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<TrayHandle, String> {
    use std::collections::HashMap;
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, Submenu};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    const SHOW_ID: &str = "lanzone-show";
    const HIDE_ID: &str = "lanzone-hide";
    const SETTINGS_ID: &str = "lanzone-settings";
    const VERSION_ID: &str = "lanzone-version";
    const LOGOUT_ID: &str = "lanzone-logout";
    const QUIT_ID: &str = "lanzone-quit";
    const STATUS_PREFIX: &str = "lanzone-status-";
    const STATUSES: [(&str, &str); 5] = [
        ("online", "🟢 在线"),
        ("away", "🟡 离开"),
        ("busy", "🔴 忙碌"),
        ("dnd", "🟣 勿扰"),
        ("invisible", "👻 隐身（别人看不到我）"),
    ];

    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let (status_tx, status_rx) = std::sync::mpsc::channel::<String>();
    let on_action = Arc::new(on_action);
    let action_for_handler = on_action.clone();
    MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
        if let Some(action) = tray_action_from_menu_id(&ev.id.0) {
            action_for_handler(action);
        }
    }));
    let thread = std::thread::Builder::new()
        .name("lanzone-tray".into())
        .spawn(move || {
            let show = MenuItem::with_id(SHOW_ID, "显示主窗口", true, None);
            let hide = MenuItem::with_id(HIDE_ID, "隐藏到托盘（省内存）", true, None);
            let settings = MenuItem::with_id(SETTINGS_ID, "⚙️ 打开设置", true, None);
            let version = MenuItem::with_id(VERSION_ID, "ℹ️ 版本说明", true, None);
            let logout = MenuItem::with_id(LOGOUT_ID, "🚪 登出并退出", true, None);
            let quit = MenuItem::with_id(QUIT_ID, "❌ 退出程序", true, None);

            let mut status_items: HashMap<String, CheckMenuItem> = HashMap::new();
            let mut status_refs: Vec<&dyn tray_icon::menu::IsMenuItem> = Vec::new();
            for (key, label) in &STATUSES {
                let item = CheckMenuItem::with_id(
                    format!("{STATUS_PREFIX}{key}"),
                    *label,
                    true,
                    *key == "online",
                    None,
                );
                status_items.insert((*key).to_string(), item);
            }
            for (key, _) in &STATUSES {
                status_refs.push(status_items.get(*key).unwrap());
            }
            let Ok(status_menu) = Submenu::with_items("我的状态", true, &status_refs) else {
                tracing::warn!("创建托盘状态子菜单失败");
                return;
            };

            let menu = Menu::new();
            let _ = menu.append_items(&[
                &show as &dyn tray_icon::menu::IsMenuItem,
                &hide,
                &status_menu,
                &settings,
                &version,
                &logout,
                &quit,
            ]);

            let icon = make_icon();
            let Ok(_tray) = TrayIconBuilder::new()
                .with_tooltip("LanZone · 无服务器局域网协作")
                .with_menu(Box::new(menu))
                .with_icon(icon)
                .with_menu_on_left_click(false)
                .build()
            else {
                tracing::warn!("系统托盘初始化失败");
                return;
            };
            tracing::info!("系统托盘与右键菜单已就绪");

            while !stop_thread.load(Ordering::SeqCst) {
                while let Ok(status) = status_rx.try_recv() {
                    for (key, item) in &status_items {
                        item.set_checked(key == &status);
                    }
                }
                while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                    match ev {
                        TrayIconEvent::DoubleClick { .. } => on_action(TrayAction::Show),
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } => on_action(TrayAction::Show),
                        _ => {}
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(TrayHandle {
        stop,
        thread: Some(thread),
        status_tx: Some(status_tx),
    })
}

#[cfg(not(feature = "tray"))]
pub fn start_tray(_on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<TrayHandle, String> {
    Err("当前构建未启用 tray 特性".into())
}


#[cfg(feature = "tray")]
fn make_icon() -> tray_icon::Icon {
    // 与桌面/Android 同源的品牌图标；由 scripts/gen_icons.py 生成
    static TRAY_PNG: &[u8] = include_bytes!("../../../assets/icon/tray-32.png");
    let img = image::load_from_memory(TRAY_PNG).expect("读取托盘图标失败").to_rgba8();
    let (w, h) = (img.width(), img.height());
    tray_icon::Icon::from_rgba(img.into_raw(), w, h).expect("生成托盘图标失败")
}

/// 设置开机自启（写入当前用户配置，不提权）。
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .map_err(|e| e.to_string())?;
        if enabled {
            let cmd = format!("\"{}\"", exe.to_string_lossy());
            key.set_value("LanZone", &cmd).map_err(|e| e.to_string())?;
        } else {
            let _ = key.delete_value("LanZone");
        }
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let dir = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .ok_or_else(|| "未找到 HOME".to_string())?
            .join(".config/autostart");
        let file = dir.join("lanzone.desktop");
        if enabled {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=LanZone\nExec={}\nX-GNOME-Autostart-enabled=true\n",
                exe.to_string_lossy()
            );
            std::fs::write(&file, content).map_err(|e| e.to_string())?;
        } else {
            let _ = std::fs::remove_file(&file);
        }
        return Ok(());
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = enabled;
        Err("当前平台暂不支持开机自启".into())
    }
}

pub fn is_autostart() -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        return RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .and_then(|key| key.get_value::<String, _>("LanZone"))
            .is_ok();
    }
    #[cfg(target_os = "linux")]
    {
        return std::env::var_os("HOME")
            .map(|h| std::path::PathBuf::from(h).join(".config/autostart/lanzone.desktop").exists())
            .unwrap_or(false);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    false
}
