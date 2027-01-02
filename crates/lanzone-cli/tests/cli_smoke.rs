//! CLI 冒烟集成测试：不依赖网络，验证进程能启动、参数被接受、异常参数被拒绝。
//! 完整多进程 E2E 见 scripts/（CI selftest job 执行）。

use std::process::Command;
use std::time::Duration;

fn exe_path() -> std::path::PathBuf {
    // cargo test 会把被测 crate 的二进制放到 target/debug 同级
    let mut p = std::env::current_exe().unwrap();
    p.pop(); // deps/
    if p.ends_with("deps") {
        p.pop();
    }
    let exe = if cfg!(windows) {
        "lanzone-cli.exe"
    } else {
        "lanzone-cli"
    };
    let candidate = p.join(exe);
    if candidate.exists() {
        return candidate;
    }
    // 兜底：workspace 根的 target/debug
    let ws = p.ancestors().find(|a| a.join("target").exists());
    let ws = ws.expect("未找到 target 目录");
    let candidate = ws.join("target").join("debug").join(exe);
    assert!(candidate.exists(), "未找到 CLI 二进制: {}", candidate.display());
    candidate
}

#[test]
fn version_flag_prints_and_exits_zero() {
    let out = Command::new(exe_path())
        .arg("--version")
        .output()
        .expect("启动 CLI 失败");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("lanzone"), "版本输出异常: {stdout}");
}

#[test]
fn add_peer_rejects_unreachable_target_within_wait() {
    // 无对端监听：add-peer 应在 wait 秒内以非零码退出而不是挂死
    let mut cmd = Command::new(exe_path());
    cmd.args([
        "add-peer",
        "--name", "smoke-zone",
        "--token", "smoke-token",
        "--port", "50691",
        "--transport-port", "50692",
        "--nickname", "SmokeClient",
        "--addr", "127.0.0.1:50699",
        "--wait", "2",
    ]);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = cmd.output().expect("启动 CLI 失败");
        let _ = tx.send(out);
    });
    let out = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("add-peer 超时未退出（可能挂死）");
    assert!(
        !out.status.success(),
        "连不上对端却返回成功: {:?}",
        out.status.code()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("超时") || stderr.contains("认证"), "错误信息异常: {stderr}");
}
