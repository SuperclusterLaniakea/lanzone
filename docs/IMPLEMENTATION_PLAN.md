# LanZone 分步实施计划

> 版本：v0.1 · 2026-12-22
> 原则：每个阶段独立可编译、可运行、可验收；先跑通核心链路，再叠加界面与平台能力；不写重复实现，所有公共能力沉淀到 `crates/` 下对应 crate。

---

## 阶段总览

| 阶段 | 名称 | 核心交付 | 验收方式 |
|---|---|---|---|
| Phase 0 | 工程基线 | Cargo workspace、协议 Schema、跨平台构建脚本 | `cargo check --workspace` 全绿；三平台编译脚本可运行 |
| Phase 1 | Zone 发现与认证 | 设备身份、HKDF/HMAC、UDP+mDNS 发现、PeerTable、CLI | 两台设备同 name+token 互见，不同 token 不可见 |
| Phase 2 | 消息与文件传输 | QUIC/TCP、文本/图片、文件夹流式传输、接收策略、SQLite | 文本/图片/文件夹互传成功；三种接收策略生效 |
| Phase 3 | GPUI 浮动小球界面 | 透明覆盖层、小球动效、双击对话、拖文件投送、设置 | 手动完成小球拖动→双击聊天→拖文件发送全流程 |
| Phase 4 | 音视频会议 | WebRTC 信令、语音/视频、Mesh/选举中继、屏享、白板 | 2 人通话 + 4 人会议 + 屏幕共享跑通 |
| Phase 5 | Android 客户端 | UniFFI 绑定、Compose 小球 UI、SAF、前台服务、音视频 | 与桌面端互传文件/文字并通话 |
| Phase 6 | 系统能力与打包 | 托盘、自启、Win/Linux/ARM/Android 安装包 | 各目标平台实机启动、自启、托盘恢复 |
| Phase 7 | 增强与打磨 | 媒体库、二维码访客通道、限速日志、Parallax 评估 | 参考仓库剩余能力合并验收，内存/性能达标 |

---

## Phase 0：工程基线与协议定义

**目标**：建立统一代码骨架与协议契约，避免后续各平台各写一套。

| 步骤 | 任务 | 产出 | 验收标准 |
|---|---|---|---|
| 0.1 | 初始化 Cargo workspace 与 9 个 crate 骨架 | `Cargo.toml`、`crates/*/Cargo.toml`、`src/lib.rs` | `cargo check --workspace` 通过 |
| 0.2 | 锁定依赖版本与 feature 矩阵（quinn、prost、tokio、rusqlite、gpui、webrtc） | `Cargo.lock`、`rust-toolchain.toml` | 无版本冲突，Linux 全量编译通过 |
| 0.3 | 编写 `lanzone-proto`：帧头、Protobuf Schema、常量、版本协商 | `proto/lanzone.proto`、`frame.rs` | 单元测试：序列化/反序列化往返一致 |
| 0.4 | 建立构建与测试脚本 | `scripts/build-win.sh`、`build-linux.sh`、`build-arm.sh`、`build-android.sh`、`scripts/selftest.sh` | 至少 Linux x86_64 产出可执行文件 |
| 0.5 | 建立双机/多机测试环境清单（回环 + 虚拟机 + 物理机） | `tests/README.md` | 可复现地启动 2 个独立实例 |

**风险前置**：本阶段先做一次 GPUI 0.3.x 最小窗口 PoC（透明无边框 + 置顶 + 原生文件拖放），确认能力边界；若拖放事件缺失，立即在 `lanzone-platform` 设计转发层。

---

## Phase 1：Zone 发现与身份认证

**目标**：无服务器条件下，只有相同 `networkname + networktoken` 的客户端能互相发现。

| 步骤 | 任务 | 产出 | 验收标准 |
|---|---|---|---|
| 1.1 | `lanzone-crypto`：Ed25519 设备密钥、持久化、HKDF/HMAC 挑战、TLS 自签证书与指纹 | `identity.rs`、`zone_key.rs` | 单元测试通过；token 错误必然认证失败 |
| 1.2 | `lanzone-discovery`：UDP 广播发送/接收、HELLO/CHALLENGE/ACK 状态机、nonce 防重放 | `udp_beacon.rs`、`handshake.rs` | 单进程双实例可完成握手 |
| 1.3 | `PeerTable`：心跳、超时摘除、能力字段、昵称变更广播 | `peer_table.rs` | 关闭一端 15s 后另一端状态变离线 |
| 1.4 | mDNS 通道补充（`_lanzone._udp.local`） | `mdns_beacon.rs` | 与 UDP 并存不产生重复 peer |
| 1.5 | `lanzone-cli` 验证程序：`lanzone-cli discover --name X --token Y` | `crates/lanzone-cli` | 同 token 互见、异 token 不可见、改名即时同步 |

**阶段验收**：两台物理设备（或一物理一虚拟）在同一局域网，命令行列出对方节点；修改 token 后双方互相消失。

---

## Phase 2：对等消息与文件传输

**目标**：打通文字、图片、文件夹传输与接收策略。

| 步骤 | 任务 | 产出 | 验收标准 |
|---|---|---|---|
| 2.1 | `lanzone-transport`：quinn QUIC 连接管理、TLS 指纹绑定、stream 多路复用 | `quic_transport.rs` | 双向消息可靠送达，断线自动重连 |
| 2.2 | TCP + Noise_IK 回退通道，复用同一传输 Trait | `tcp_transport.rs` | 禁用 UDP 后仍能收发 |
| 2.3 | 文本/图片消息 + SQLite 历史存储（`lanzone-core`） | `message_service.rs`、`history_store.rs` | 重启后历史可查，图片可还原显示 |
| 2.4 | 文件传输：`FileOffer` → `Decision` → 分片流 → SHA-256 校验 | `transfer_service.rs`、`chunk_stream.rs` | 1 GB 文件传输内存占用恒定、哈希一致 |
| 2.5 | 文件夹传输：目录树清单、逐文件流式建目录、`SafeJoin` 防穿越 | `folder_transfer.rs` | 含中文名/深层目录/空目录的文件夹完整还原 |
| 2.6 | 断点续传、暂停/取消、限速 | `resume.rs`、`rate_limiter.rs` | 中断后从 offset 续传，SHA-256 通过 |
| 2.7 | 接收策略引擎：`AutoAccept` / `Ask` / `SaveAsDialog` + 按对端/类型/大小覆盖 | `receive_policy.rs` | 三种模式均按预期弹窗或自动落盘 |
| 2.8 | 归档策略：对端昵称/日期目录、同名不覆盖、可配置保存路径 | `archive.rs` | 同名文件生成 `(1)`，不覆盖原文件 |

**阶段验收**：CLI 完成「文本、图片、多文件、文件夹」四类互传；三种接收策略逐一验证；路径穿越样本被拒绝。

---

## Phase 3：GPUI 浮动小球界面（桌面首发）

**目标**：实现需求 7 的浮动小球交互与可视化传输。

| 步骤 | 任务 | 产出 | 验收标准 |
|---|---|---|---|
| 3.1 | `lanzone-ui-api`：定义 `UiCommand` / `UiEvent` 与 tokio mpsc 双向通道 | `ui_api.rs` | core 与 UI 可独立编译测试 |
| 3.2 | GPUI 应用壳、透明无边框覆盖层、托盘集成 | `main.rs`、`window.rs` | 启动后小球层显示，托盘可隐藏/唤回 |
| 3.3 | `OrbElement`：圆形绘制、呼吸/脉冲/进度环动效、昵称胶囊 | `orb_element.rs` | 60fps 无卡顿，状态变化即时可见 |
| 3.4 | 小球拖动、边界限制、位置持久化、右键菜单 | `orb_interaction.rs` | 重启后位置保持不变 |
| 3.5 | 对话窗：消息气泡、图片预览、文件记录、传输进度条 | `chat_panel.rs` | 双击小球打开对话，收发文字与图片 |
| 3.6 | 文件拖放投送：进入投送圈高亮/吸附，松开发送 | `drop_target.rs` + 平台转发 | 资源管理器拖文件/文件夹到小球发送成功 |
| 3.7 | 接收决策卡片：接受 / 另存为（系统对话框）/ 拒绝 | `incoming_card.rs` | 与 `receive_policy` 三种模式联动 |
| 3.8 | 设置面板：networkname、networktoken、昵称、头像、小球颜色、保存目录、接收策略、自启 | `settings_panel.rs` | 修改后持久化并即时生效 |

**阶段验收**：全流程手动走通「改 zone → 发现小球 → 拖动小球 → 双击聊天 → 拖文件夹投送 → 确认/另存为」。

---

## Phase 4：音视频与会议能力

**目标**：对齐 Jitsi Meet / BigBlueButton / Piik 的核心实时协作能力，且不引入服务器。

| 步骤 | 任务 | 产出 | 验收标准 |
|---|---|---|---|
| 4.1 | WebRTC 库 PoC：`webrtc-rs 0.21` vs `str0m` 在局域网 host candidate 下的音视频互通 | `docs/MEDIA_POC.md` | 选定一个库并说明依据 |
| 4.2 | 信令接入 `0x01 CONTROL`：Offer/Answer/Trickle ICE 加密传输 | `signaling.rs` | 无 STUN/TURN 建立连接 |
| 4.3 | 音频采集播放（cpal）+ 视频采集与显示，1:1 通话 | `media_session.rs`、`av_ui.rs` | 双向语音清晰、视频延迟 < 500ms |
| 4.4 | Mesh 多人会议（≤4 人）+ 静音/关摄像头/参会者列表 | `mesh_room.rs` | 4 人同时音视频正常 |
| 4.5 | 选举式临时中继（>4 人），主控掉线自动重选 | `relay_election.rs`、`sfu_light.rs` | 中继节点退出后会议不中断 |
| 4.6 | 屏幕共享（Windows WGC / Linux PipeWire） | `screen_capture.rs` | 桌面共享流畅，停止后释放采集 |
| 4.7 | 协同白板（复用 LANShare 远程绘图协议，坐标归一化） | `whiteboard.rs` | 两端实时同步画笔/颜色/粗细 |
| 4.8 | 举手、主持人控制、会议聊天 | `room_control.rs` | 权限动作生效并广播 |

**阶段验收**：局域网 2 人语音/视频/屏享 + 4 人会议 + 白板同步；全程无中心服务器进程。

---

## Phase 5：Android 客户端

**目标**：与桌面端同 zone 互通，覆盖移动端发送/接收/通话。

| 步骤 | 任务 | 产出 | 验收标准 |
|---|---|---|---|
| 5.1 | UniFFI 导出 `lanzone-core` 接口，产出 AAR | `android/lanzone-ffi`、`scripts/build-android.sh` | Kotlin 可调用 core 全部服务 |
| 5.2 | Compose 主界面：小球画布、拖动、双击对话、文件投送 | `android/app/.../OrbCanvas.kt` | 交互与桌面保持一致 |
| 5.3 | 前台服务 + MulticastLock + BOOT_COMPLETED 自启 + 权限引导 | `LanZoneService.kt` | 锁屏/切后台后仍可被发现 |
| 5.4 | SAF 文件选择与接收另存为、系统分享菜单接入 | `FilePicker.kt`、`ShareActivity.kt` | 从相册/文件管理器分享到 LanZone |
| 5.5 | Camera2 / AudioTrack / MediaProjection 音视频与屏享 | `AndroidMedia.kt` | 与桌面端双向通话成功 |
| 5.6 | 二维码配对（ZXing），用于组播受限环境 | `QrPairing.kt` | 扫码后可加入 zone |

**阶段验收**：Android 与 Windows/Linux 互传文字/图片/文件夹，并完成一次语音通话。

---

## Phase 6：系统能力、交叉编译与打包

| 步骤 | 任务 | 产出 | 验收标准 |
|---|---|---|---|
| 6.1 | Windows 托盘、HKCU Run 自启、防火墙引导 | `platform_win.rs` | 注销重登自动启动；托盘右键可退出 |
| 6.2 | Linux XDG autostart、AppIndicator / ksni 托盘（兼容 X11 与 Wayland） | `platform_linux.rs` | GNOME/KDE 均显示托盘图标 |
| 6.3 | Ubuntu ARM64 / ARMv7 交叉编译与树莓派实机验证 | `scripts/build-arm.sh` | 树莓派可运行并参与 zone |
| 6.4 | Windows 单文件 EXE / 安装包，Linux deb + AppImage | `scripts/package-*.sh` | 干净环境安装即用 |
| 6.5 | Android APK 签名与版本管理 | `scripts/package-android.sh` | 可安装升级，数据不丢失 |

---

## Phase 7：增强功能合并与打磨

| 步骤 | 任务 | 来源 |
|---|---|---|
| 7.1 | 媒体库：图片/视频/音频/压缩包/文档七类归类、缩略图预览、系统调用播放、APK 分享 | LANShare + tanbaolong |
| 7.2 | 二维码临时访客 HTTP 上传通道（需 zone token 授权，限时开放） | mylxnet + tanbaolong |
| 7.3 | 传输限速面板、带宽统计、按天审计日志、诊断工具 | tanbaolong + mylxnet |
| 7.4 | 本地会议录制、zone 内升级包分发 | Jitsi/BBB + tanbaolong |
| 7.5 | 性能与内存调优（目标空载 < 80 MB） | 全局 |
| 7.6 | 评估 `parallax` 0.6.x，若成熟则统一 GPUI 到 Android，替换 Compose 壳 | 可选 |

---

## 执行纪律

1. **先 CLI 后 GUI**：Phase 1–2 全部用命令行验收，避免界面调试掩盖协议问题。
2. **单一实现**：发现、传输、加密、归档各只有一处实现，UI 与平台壳只调用 `lanzone-ui-api` / `lanzone-core`。
3. **每阶段留验收脚本**：`scripts/selftest.sh` 随阶段增长，保证回归可自动执行。
4. **风险前置验证**：GPUI 拖放/透明窗口（Phase 0）、WebRTC 真机互通（Phase 4 首步）先做最小 PoC 再全量投入。
5. **不擅自扩需求**：Phase 7 之前不做访客 HTTP 服务、不做自动更新、不做联网功能。
