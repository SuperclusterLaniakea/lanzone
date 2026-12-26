//! 版本说明与版次管理：程序内「关于 / 更新日志」与 P2P 升级清单共用同一版本号。

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "LanZone";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_CODE: &str = "20261226b";

/// 单个版次的发布说明。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseNote {
    pub version: String,
    pub date: String,
    pub title: String,
    pub changes: Vec<String>,
}

/// 全部历史版次（新版本在前）。
pub fn release_history() -> Vec<ReleaseNote> {
    vec![
        ReleaseNote {
            version: "0.6.1".into(),
            date: "2026-12-26".into(),
            title: "会议语音握手修复 · Android 14+ 投屏加固 · 界面自适应".into(),
            changes: vec![
                "修复多人会议默认语音不生效：成员自动接听改到登记来电之后再执行（此前顺序颠倒导致 accept_call 永远失败，媒体会话停在邀请态，会议没有声音）".into(),
                "修复会议中成员互相同时邀请的碰撞：按节点 ID 决胜（ID 较大的一方放弃主叫改接对方邀请），避免双方都清掉主叫导致 CallAccept 无人匹配；会议握手不再误触发普通通话「已接听/已挂断」提示".into(),
                "修复 Android 14+ 屏幕共享选完手机即失败/退出：createVirtualDisplay 之前注册 MediaProjection.Callback，系统结束投屏时清理资源并通知主持人停止共享".into(),
                "Android 白板工具条改紧凑胶囊按钮并支持横向滚动，窄屏下橡皮擦/清屏/收起不再被挤出屏幕".into(),
                "Android 会议页去掉重复的状态栏/导航栏 insets 与浅色外边距，深色会议区铺满内容区，摄像头网格与共享画面更宽敞".into(),
                "工作区、Android 与版次说明统一升至 0.6.1".into(),
            ],
        },
        ReleaseNote {
            version: "0.6.0".into(),
            date: "2026-12-26".into(),
            title: "Android 权限自检加固 · 白板坐标与笔画修复".into(),
            changes: vec![
                "Android 启动即申请麦克风与相机权限，通话、接听、会议与开摄像头入口二次校验，避免无声或无画面".into(),
                "权限请求改为串行队列，修复多入口并发弹窗导致授权回调被覆盖、通话动作丢失".into(),
                "权限管理面板与通话/会议页新增权限自检条：显示缺失项，一键授权或跳转系统设置解除「不再询问」".into(),
                "修复协同白板鼠标与笔迹错位、笔画塌缩为一条：输入归一化与矢量绘制共用画布真实 bounds，适配内嵌聊天窗偏移与窗口缩放".into(),
                "修复 Android 白板本地落笔不显示：本地笔画即时写入并随加密 CONTROL 帧同步到对端".into(),
                "全工作区、Android versionName 与版次说明统一升至 0.6.0".into(),
            ],
        },
        ReleaseNote {
            version: "0.5.0".into(),
            date: "2026-12-23".into(),
            title: "全端提示音 · Android 稳定性与音频/图片修复".into(),
            changes: vec![
                "全端提示音：来消息、语音/视频来电（循环铃）、传输/下载完成，内置代码合成 WAV 并在设置中调节开关与音量".into(),
                "修复 Android 多弹窗互相叠加：改为单槽模态 + 优先级事件队列，聊天页/通话面板与弹窗互斥".into(),
                "修复 Android 语音无声：显式向 ndk_context 注入 JavaVM 与 Context，cpal/Oboe 才能打开麦克风与扬声器；音频降级状态可见".into(),
                "修复 Android 图片发送失败：按文件魔数识别图片、补全扩展名、超 3MB 自动缩放压缩为 JPEG".into(),
                "修复 Android Zone 名称/Token 重启后恢复默认：持久化入网参数并在启动时自动加入；常驻 ⚙️ 设置入口，修改后可真正重启生效".into(),
                "全工作区版本统一升至 0.5.0".into(),
                "Windows 托盘改为自建 Win32 消息窗口 + Shell_NotifyIcon，右键菜单稳定响应；桌面端取消控制台黑窗口".into(),
                "修复语音被拒后仍响铃、无提示、通话窗不关闭：停止循环铃、显示拒接提示并销毁通话窗；Android 新增拒接回调".into(),
                "会议默认自带语音（自动建立加密媒体会话），不再弹独立语音窗口；桌面支持多摄像头切换".into(),
                "全端图片/截图改为内联消息（按魔数识别并自动压缩），支持右键下载、双击全屏查看与时间戳".into(),
                "修复 Android 上下栏溢出与设置弹窗越界：关闭 decor 预占、透明系统栏、弹窗内容可滚动".into(),
                "Android 通话改为微信/QQ 式全屏通话页，支持前后摄像头切换与手机屏幕共享，双端挂断均明确提示".into(),
                "重做清新明亮品牌图标（冰蓝薄荷青 P2P 星环），同步 Windows exe/托盘与 Android 启动图标".into(),
                "拒接来电后彻底停止铃声并关闭来电窗口/页面提醒，不再残留提示；对方明确显示「对方拒绝」，再次发起才重新提示".into(),
                "按 QQ 逻辑：关闭通话/会议窗口一律终止语音、视频与屏幕共享，拉黑用户同时结束会话并停止其全部提醒".into(),
                "Android 补齐黑名单（会话列表 🚫 与设置面板管理），来电改为全屏主界面接听页".into(),
                "协同白板改用 GPUI 矢量实时绘制（PathBuilder::stroke + paint_path），修复缩放错位与双端画不出来；双方默认笔色不同，支持 8 色、4 档粗细、橡皮擦与清屏".into(),
                "同一邻居的聊天窗口与音视频窗口合并为单一窗口，通话面板内嵌在聊天窗口中，不再弹出一堆窗口".into(),
                "会议邀请必须显式同意或拒绝（桌面确认条 + Android 全屏会议邀请页），未同意不建立媒体会话；拒绝后铃声停止并提示邀请人".into(),
                "会议界面按 Teams / 腾讯会议重构：成员摄像头网格、本地摄像头实时画面、共享屏幕大画布、静音/摄像头/共享手机屏幕/白板/离开；新增会议协同白板".into(),
                "Android 补齐聊天表情面板；前后摄像头按机型自适应分辨率与运行时权限，开启摄像头显示本地实时画面；修复手机共享屏幕选择手机后崩溃（前台服务 mediaProjection + RGBA stride 安全解包）".into(),
                "Windows 托盘消息窗口改为临时显示 + AttachThreadInput 取得前台权限后再弹右键菜单，避免前台锁导致菜单弹出即消失".into(),
                "Android 接收文件传输形式的图片时自动解码压缩并在对话框内联显示（兼容旧版发送方与超限图片），消息列表改为可观察列表即时刷新".into(),
            ],
        },
        ReleaseNote {
            version: "0.2.0".into(),
            date: "2026-12-23".into(),
            title: "多人会议 · QQ 式布局 · 矢量白板 · 高清屏享".into(),
            changes: vec![
                "修复语音接听后界面仍显示「连接中」的问题".into(),
                "修复指定成员群聊拉人与消息投递失败：发送前主动建连，群内消息可靠送达".into(),
                "白板改为 GPUI 矢量画布（paint_svg 按窗口尺寸超采样重绘），缩放无损".into(),
                "屏享与远程画布保持 16:9 自适应，新增 720P/1080P/1440P/2K 与 15/30 帧预设（默认 1080P 30帧）".into(),
                "屏享帧合并与按需重绘，消除画面闪烁；远程鼠标 30Hz 节流，操作更跟手".into(),
                "新增多人音视频会议（Teams 式），支持一名成员共享屏幕给全体参会者".into(),
                "按 QQ IM 重构三栏布局：图标导航 + 最近联系人/群聊会话 + 内容区；群聊与全员广播分离".into(),
                "修复托盘右键菜单：即时事件处理器 + 前台权限；新增版本说明入口".into(),
                "侧边栏移除「我的状态」「开机自启」，状态归到头像与设置；新增「开机最小化到托盘」".into(),
                "程序内增加版本说明与版次管理，支持 P2P 升级清单校验".into(),
                "Android 客户端同步 UniFFI 接口与多人会议、群聊与全员广播、版本说明".into(),
                "修复访客二维码：加 4 模块静区与显式物理尺寸、简化入口 URL、GET /u/... 返回上传页、自动优选局域网网卡；新增复制网址与排障提示".into(),
                "修复 Windows 托盘右键：改用 Win32 CreatePopupMenu + TrackPopupMenu(TPM_RETURNCMD) 同步派发，绕开前台锁".into(),
                "修复直接关闭通话窗口未挂断导致下次无法通话：关窗即发 EndCall，并对残留会话自愈清理".into(),
                "修复 Android 闪退：原生库加载异常防护、UniFFI 回调统一切主线程、崩溃堆栈落盘".into(),
                "修复共享文件夹/文件无法下载：改为拉取式下载（RequestFile），文件拥有方主动加密发送，请求方自动接收".into(),
                "新增共享目录逐级浏览（ListDir/DirListing），严格限定在已发布共享根目录内，防止越权读取".into(),
                "桌面端与 Android 同步共享浏览与下载入口".into(),
                "修复 Android 原生库加载失败（__cxa_pure_virtual 等 libc++ 符号缺失）：显式链接并随 APK 打包 NDK libc++_shared.so".into(),
                "修复 Android 底部导航栏不显示：内容区改用 fillMaxWidth().weight(1f)，避免 fillMaxSize 挤出导航栏".into(),
                "修复 Android 麦克风/声音权限：按通话场景运行时申请 RECORD_AUDIO/CAMERA，切换通信音频模式并申请音频焦点，PC 通话可正常收音".into(),
                "聊天对话框 QQ 式升级：图片/截图内联显示并支持另存为，文件/文件夹显示传输卡片；文本/图片/文件均带小字发送时间".into(),
                "聊天消息顺序默认下方最新（上方最旧），设置中可切换为上方最新；桌面与 Android 同步".into(),
                "Zone 名称与 Token 双重校验加固：HELLO 增加 zone_id（HKDF 派生标识），任一不匹配在握手前即丢弃，不再出现异 Zone 邻居".into(),
                "Android 界面仿 QQ 重构：蓝白主题、顶部栏、可拖动小球 + 最近会话列表、全屏聊天页、底部四栏导航与权限管理面板".into(),
                "新增全端提示音：来消息、语音/视频来电（循环铃）、传输/下载完成，内置代码合成 WAV 并在设置中调节开关与音量".into(),
            ],
        },
        ReleaseNote {
            version: "0.1.0".into(),
            date: "2026-12-22".into(),
            title: "Phase 0–7 基础版：无服务器 P2P 协作".into(),
            changes: vec![
                "Zone 名称 + Token 派生密钥，UDP 发现 + QUIC/TCP 加密传输".into(),
                "GPUI 浮动小球、右键菜单、多网卡选择、拖动定位".into(),
                "文字/图片/文件/文件夹传输、离线消息、接收策略与限速".into(),
                "语音/视频/白板/屏享/远程协助、媒体库共享、访客二维码".into(),
                "程序文件夹 LanZoneData 加密 SQLite（默认密码 LanZone）与按对方昵称归档".into(),
                "系统托盘、开机自启、隐身状态、设备身份跨机绑定".into(),
            ],
        },
    ]
}

/// 当前版本说明文本（用于程序内弹窗与日志）。
pub fn version_notes_text() -> String {
    let mut s = format!("{APP_NAME} v{APP_VERSION} (build {BUILD_CODE})\n\n");
    for note in release_history() {
        s.push_str(&format!("【v{} · {}】{}\n", note.version, note.date, note.title));
        for change in &note.changes {
            s.push_str(&format!("  • {change}\n"));
        }
        s.push('\n');
    }
    s
}

/// 供 P2P 升级分发使用的版次清单（对应 lanzone_core::upgrade::UpgradeManifest 的 notes 字段）。
pub fn upgrade_notes() -> String {
    release_history()
        .first()
        .map(|n| format!("v{} {}\n{}", n.version, n.title, n.changes.join("\n")))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_history_contains_current_version() {
        assert_eq!(APP_VERSION, "0.6.1");
        let notes = release_history();
        assert!(notes.iter().any(|n| n.version == APP_VERSION));
        assert!(version_notes_text().contains("多人会议"));
        assert!(upgrade_notes().contains("0.6.1"));
    }
}
