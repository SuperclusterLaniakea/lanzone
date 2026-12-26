# LanZone 媒体层 PoC 与选型结论（Phase 4.1）

日期：2026-12-22

## 1. 候选库对比

| 维度 | `str0m 0.25` | `webrtc-rs 0.21` |
|---|---|---|
| 架构 | Sans-IO 状态机，无内部线程 | 自带异步运行时与线程 |
| 内存/CPU 开销 | 低，适合常驻低内存客户端 | 较高 |
| 局域网 host candidate | 可直接注入，无需 STUN/TURN | 支持但配置复杂 |
| 与现有 QUIC/TCP 传输层共存 | 独立 UDP socket，不冲突 | 需额外管理 |
| 自定义 SFU / 数据通道 | 一等公民 `MediaData` / `Writer` / `Channel` | 支持但 API 层级更深 |
| 编译复杂度 | 中等（aws-lc-rs 加密后端） | 较高 |

**结论：选用 `str0m 0.25`。** 理由：无服务器局域网场景中 Sans-IO 状态机内存可控、host candidate 注入直接、数据通道与媒体轨道 API 清晰，与 Rust + GPUI 低内存目标一致。

## 2. 已验证 PoC

测试：`crates/lanzone-media/src/lib.rs::tests::webrtc_offer_answer_and_data_channel`

- 双方仅注入本机 LAN IP 与回环 host candidate，无 STUN/TURN、无信令服务器。
- SDP Offer/Answer 经 `lanzone-core` 的 `0x01 CONTROL` 加密帧交换。
- 验证 `Event::Connected` 与 `ChannelOpen` 双向成立，数据通道 `ping/pong` 往返成功。
- 验收脚本：`python scripts/media_e2e_test.py`，双 CLI 进程完整跑通 `CallInvite → CallAccept → Offer → Answer → Connected → DataChannelOpen`。

### 关键实现约束

1. **SDP candidate 不得写 `0.0.0.0`**：socket 绑定 `0.0.0.0:0`，但注入的 candidate 必须是 `local_ip_address::local_ip()` 与 `127.0.0.1` 的真实地址，否则 `SdpOffer::from_sdp_string` 报 `ICE bad candidate: invalid ip 0.0.0.0`。
2. **Windows WASAPI `cpal::Stream` 非 Send**：含 `PhantomData<*mut ()>`，不能跨线程移动。用 `thread_local!` 在 tokio 运行时线程保活输入/输出流，仅向 `MediaSession` 暴露 `Send` 的 Opus channel。
3. **音频设备缺失时优雅降级**：`AudioDevices::start()` 失败时仅记录 warn，会话以纯数据通道模式运行，保证无音频设备的 CI/服务器环境可通过验收。

## 3. 能力矩阵与当前边界

| 能力 | 状态 | 实现位置 |
|---|---|---|
| 加密信令（邀请/接听/拒绝/挂断/Offer/Answer/ICE） | 已实现 | `lanzone_media::MediaSignal`、`lanzone_core::MessageBody::MediaSignal` |
| 语音通话（cpal + Opus 48kHz/24kbps + RTP） | 已实现 | `lanzone_media::audio`、`MediaSession::send_opus` |
| 数据通道（白板/举手/静音/会议控制） | 已实现 | `MediaSession::send_data`、`lanzone_ui_api::media` |
| 协同白板（归一化坐标 SVG 实时同步） | 已实现 | `lanzone-desktop/src/call.rs` |
| 举手/静音/会议聊天 | 已实现 | `MediaSignal::{MuteState,HandRaise}` + 对话窗 |
| Mesh 拓扑（≤4 人） | 已实现 | `topology_for` + `MediaCoordinator` 多会话 |
| 选举式中继控制（>4 人） | 部分实现 | `elect_relay` / `RelayElected` 广播；媒体仍走局域网 Mesh 直连 |
| 屏幕共享（Windows WGC） | 已实现 | `lanzone_platform::screen` + `MediaSignal::ScreenFrame` + 接收端 SVG 显示 |
| 摄像头视频轨道 | 待实现 | 见下文 |

## 4. 已知限制与后续路线

- **选举式中继目前承担会议控制与白板广播，不转发 RTP 媒体**：局域网内所有客户端可直连，全 Mesh 延迟最低；跨子网/防火墙隔离场景需要真正 SFU 转发，留待 Phase 7 评估。中继节点退出后 `elect_relay` 按 `node_id` 字典序确定性重选，会议不中断。
- **屏幕共享**：Windows 使用 WGC 采集 10fps / 960x540 / JPEG 55，经加密 `CONTROL` 帧传输并在通话窗口显示；Linux PipeWire/X11 后端待补齐。
- **摄像头视频轨道**：当前通话界面支持"视频通话"发起标志，尚未接入摄像头采集与视频 RTP 轨道；将复用屏幕帧通道或按标准 VP8/H.264 RTP 轨道接入 `openh264`/`libvpx`，并在 Phase 5 Android 端通过 CameraX 补齐移动端视频。
