//! 远程协助输入注入：仅在对方显式授权后，由 UI 层调用。
//!
//! 事件采用归一化坐标（0..1），JSON 格式：
//! - `{"type":"move","x":0.5,"y":0.5}`
//! - `{"type":"down"|"up","button":"left"|"right"|"middle"}`
//! - `{"type":"click","button":"left","x":0.5,"y":0.5}`
//! - `{"type":"scroll","delta":120}`
//! - `{"type":"key","vk":65}`

use serde_json::Value;

pub fn apply_remote_event(payload: &str) -> Result<(), String> {
    let v: Value = serde_json::from_str(payload).map_err(|e| format!("无效远程事件: {e}"))?;
    let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match kind {
        "move" => {
            let x = v.get("x").and_then(Value::as_f64).ok_or("缺少 x")?;
            let y = v.get("y").and_then(Value::as_f64).ok_or("缺少 y")?;
            move_to(x, y)
        }
        "down" | "up" => mouse_button(
            v.get("button").and_then(Value::as_str).unwrap_or("left"),
            kind == "down",
        ),
        "click" => {
            if let (Some(x), Some(y)) = (
                v.get("x").and_then(Value::as_f64),
                v.get("y").and_then(Value::as_f64),
            ) {
                move_to(x, y)?;
            }
            let button = v.get("button").and_then(Value::as_str).unwrap_or("left");
            mouse_button(button, true)?;
            mouse_button(button, false)
        }
        "scroll" => {
            let delta = v.get("delta").and_then(Value::as_f64).unwrap_or(0.0);
            scroll(delta)
        }
        "key" => {
            let vk = v.get("vk").and_then(Value::as_u64).ok_or("缺少 vk")?;
            send_key(vk as u16)
        }
        _ => Err(format!("未知远程事件类型: {kind}")),
    }
}

#[cfg(windows)]
fn screen_size() -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

#[cfg(windows)]
pub fn move_to(x: f64, y: f64) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
    let (w, h) = screen_size();
    let px = (x.clamp(0.0, 1.0) * w as f64).round() as i32;
    let py = (y.clamp(0.0, 1.0) * h as f64).round() as i32;
    unsafe { SetCursorPos(px, py).map_err(|e| e.to_string()) }
}

#[cfg(windows)]
pub fn mouse_button(button: &str, down: bool) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        mouse_event, MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    };
    let flag: MOUSE_EVENT_FLAGS = match (button, down) {
        ("left", true) => MOUSEEVENTF_LEFTDOWN,
        ("left", false) => MOUSEEVENTF_LEFTUP,
        ("right", true) => MOUSEEVENTF_RIGHTDOWN,
        ("right", false) => MOUSEEVENTF_RIGHTUP,
        ("middle", true) => MOUSEEVENTF_MIDDLEDOWN,
        ("middle", false) => MOUSEEVENTF_MIDDLEUP,
        _ => return Err(format!("未知鼠标按键: {button}")),
    };
    unsafe { mouse_event(flag, 0, 0, 0, 0) };
    Ok(())
}

#[cfg(windows)]
pub fn scroll(delta: f64) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{mouse_event, MOUSEEVENTF_WHEEL};
    unsafe { mouse_event(MOUSEEVENTF_WHEEL, 0, 0, delta.round() as i32, 0) };
    Ok(())
}

#[cfg(windows)]
pub fn send_key(vk: u16) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    };
    let down = KEYBD_EVENT_FLAGS(0);
    unsafe { keybd_event(vk as u8, 0, down, 0) };
    unsafe { keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0) };
    Ok(())
}

#[cfg(target_os = "linux")]
fn xdotool(args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new("xdotool")
        .args(args)
        .status()
        .map_err(|e| format!("远程输入需要 xdotool: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("xdotool 执行失败".into())
    }
}

#[cfg(target_os = "linux")]
pub fn move_to(x: f64, y: f64) -> Result<(), String> {
    xdotool(&["mousemove", "--sync", &format!("{}", (x * 1000.0) as i32), &format!("{}", (y * 1000.0) as i32)])
}

#[cfg(target_os = "linux")]
pub fn mouse_button(button: &str, down: bool) -> Result<(), String> {
    let num = match button { "left" => "1", "right" => "3", "middle" => "2", _ => "1" };
    xdotool(&[if down { "mousedown" } else { "mouseup" }, num])
}

#[cfg(target_os = "linux")]
pub fn scroll(delta: f64) -> Result<(), String> {
    xdotool(&["click", if delta > 0.0 { "4" } else { "5" }])
}

#[cfg(target_os = "linux")]
pub fn send_key(vk: u16) -> Result<(), String> {
    xdotool(&["key", &format!("{vk}")])
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn move_to(_: f64, _: f64) -> Result<(), String> { Err("当前系统暂不支持远程输入注入".into()) }
#[cfg(not(any(windows, target_os = "linux")))]
pub fn mouse_button(_: &str, _: bool) -> Result<(), String> { Err("当前系统暂不支持远程输入注入".into()) }
#[cfg(not(any(windows, target_os = "linux")))]
pub fn scroll(_: f64) -> Result<(), String> { Err("当前系统暂不支持远程输入注入".into()) }
#[cfg(not(any(windows, target_os = "linux")))]
pub fn send_key(_: u16) -> Result<(), String> { Err("当前系统暂不支持远程输入注入".into()) }
