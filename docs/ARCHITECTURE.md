# LanZone 架构设计方案

> 版本：v0.1 · 2026-12-22
> 目标：无服务器端、P2P 的局域网 Zone 协作软件，覆盖 Windows / Linux / Ubuntu / ARM / Android，桌面端以 Rust + GPUI 实现低内存与浮动小球交互。

---

## 0. 核心结论与关键取舍

| 关键问题 | 结论 |
|---|---|
| 是否真的无服务器 | 是。无中心节点、无账号、无外网依赖；zone 是逻辑分组，不是服务器 |
| 如何复刻 Jitsi / BigBlueButton / Piik | 这三者是**服务端 SFU 架构**，无服务器条件下不能照搬。等价替代：**WebRTC P2P Mesh（≤4 人）+ 选举式临时媒体中继（>4 人，由 zone 内一台客户端兼任）**，保留语音、视频、屏幕共享、会议聊天、白板、举手/静音等能力 |
| 桌面 UI | Rust + GPUI 0.3.x（Apache-2.0），自定义 Element 绘制浮动小球、呼吸/脉冲动效、文件拖放投送 |
| Android UI | **一期**：Kotlin Compose + UniFFI 复用 Rust core（稳妥）；**二期**：评估 `parallax` 0.6.x（GPUI on Android 第三方平台层）以统一 UI 代码 |
| 传输内核 | QUIC（quinn）为主 + TCP 回退；WebRTC（webrtc-rs 0.21 / str0m）承载音视频 |
| 常驻内存目标 | 桌面空载 < 80 MB；文件传输内存占用恒定（流式分片落盘） |

**为什么不能照搬 Jitsi/BBB 的架构？** 因为它们的多人媒体分发依赖常驻 SFU 与信令服务器；一旦去掉服务器，媒体路径必须在客户端之间直接建立。这个约束决定了后文所有协议设计——发现靠组播、信令走 P2P 加密通道、多人会议靠 Mesh 或选举中继。

---

## 1. 参考项目功能合并与去重

已核对 3 个参考仓库与飞秋 / Jitsi / BigBlueButton / Piik 的能力，按功能模块合并如下：

| 功能模块 | 来源与原始实现 | LanZone 合并后的设计 |
|---|---|---|
| 设备发现 | LANShare：UDP 广播 4573，5s 扫描 | 升级为 UDP 广播 + mDNS 双通道，2s 心跳，15s 超时；叠加 `networkname + networktoken` 挑战认证 |
| 身份与加密 | LANShare：AES 加密；mylxnet：设备名特征生成 | Ed25519 设备身份 + HKDF 派生 zone 密钥 + HMAC 挑战 + QUIC TLS 指纹绑定；昵称/头像/小球颜色可自定义 |
| 文字/图片消息 | LANShare 文本；tanbaolong SSE 聊天 + SQLite 历史；飞秋即时消息 | 加密消息帧 over QUIC，本地 SQLite 历史，支持文字、表情、图片缩略图、离线留存 |
| 文件传输 | LANShare TCP；mylxnet 流式 multipart + 256MB 限 + 类型白名单；tanbaolong 断点续传 + Range | 统一为 QUIC 分片流 + TCP 回退：流式写盘（内存恒定）、断点续传、SHA-256 校验、暂停/取消、限速、同名不覆盖 |
| 文件夹传输 | 飞秋文件夹发送；tanbaolong 目录 ZIP 打包 | 先发目录树清单（相对路径/大小/哈希），逐文件流式传输，无需整包压缩；`SafeJoin` 防路径穿越 |
| 归档规则 | mylxnet：`保存路径/设备名/yyyy-MM-dd/` 同名加 `(1)` | 保留为默认策略，可在设置中关闭或自定义模板 |
| 接收策略 | 需求 6：直接接收 / 确认 / 另存为 | 接收策略引擎：全局默认 + 按对端 + 按类型/大小覆盖；UI 弹卡片（接受 / 另存为 / 拒绝） |
| 媒体浏览与预览 | LANShare 图片/视频/音频/APK 分享；tanbaolong 七类自动归类、图片缩放、视频 HLS 播放 | 二期媒体库模块：分类索引、缩略图、系统播放器打开、APK 分享 |
| 远程绘图 / 白板 | LANShare V4 TCP 长连接 + WebSocket 同步绘图 | 一期复用为会议白板，坐标归一化适配不同屏幕 |
| 二维码 / 扫码 | LANShare ZXing 扫码加设备；mylxnet、tanbaolong 手机扫码网页上传 | 保留二维码配对作为跨网段 / 组播被禁时的兜底；可选临时访客 HTTP 上传通道（需 token 授权） |
| 权限 / 带宽 / 日志 | tanbaolong `/admin` 用户管理、封 IP、带宽限制、按天日志 | 收敛为本地策略、传输限速、审计日志（不做中心化管理后台） |
| 音视频会议 | Jitsi Meet / BigBlueButton / Piik | WebRTC P2P + 选举中继；语音/视频/屏幕共享/静音/举手/会议聊天/本地录制 |
| 托盘 / 自启 | mylxnet Win 托盘；LANShare Android 开机自启 | Win 托盘 + HKCU Run；Linux AppIndicator/ksni + XDG autostart；Android 前台服务 + BOOT_COMPLETED |
| 自动更新 | tanbaolong 增量包更新 | 三期可选：zone 内 peer 分发升级包 + 校验签名 |

---

## 2. 分层架构

```
┌──────────────────────────────────────────────────────────────────┐
│ L5 平台壳层  lanzone-platform                                     │
│   Windows 托盘/自启/防火墙 · Linux XDG/AppIndicator · Android 服务 │
│   系统文件对话框 · 原生拖放 · 摄像头/麦克风/屏幕采集              │
├──────────────────────────────────────────────────────────────────┤
│ L4 界面层  lanzone-desktop (GPUI) / Android Compose               │
│   浮动小球 OrbElement · 对话窗 · 投送圈 DnD · 设置面板 · 会议面板  │
│   ↕ 仅通过 lanzone-ui-api 的命令/事件通道通信                     │
├──────────────────────────────────────────────────────────────────┤
│ L3 应用服务层  lanzone-core                                       │
│   ZoneService · MessageService · TransferService · CallService    │
│   ReceivePolicy · HistoryStore(SQLite) · ProfileStore · PeerStore │
├──────────────────────────────────────────────────────────────────┤
│ L2 协议与安全层  lanzone-proto + lanzone-crypto                   │
│   Zone 认证 · 消息帧 · 文件分片 · SDP/ICE 信令 · E2E 加密         │
├──────────────────────────────────────────────────────────────────┤
│ L1 传输层  lanzone-transport + lanzone-media                      │
│   UDP 广播 / mDNS · QUIC(quinn) · TCP 回退 · WebRTC(webrtc-rs)    │
└──────────────────────────────────────────────────────────────────┘
```

### 2.1 Cargo Workspace 目录规划

统一 API、按功能区分类、不重复实现同一能力：

```
E:/LanZone/
├── Cargo.toml                     # workspace、统一依赖版本与 feature
├── rust-toolchain.toml            # 锁定稳定版（GPUI 跟踪最新 stable）
├── crates/
│   ├── lanzone-proto/             # Protobuf Schema、帧头、常量、版本协商
│   ├── lanzone-crypto/            # Ed25519、HKDF、HMAC、TLS 证书与指纹
│   ├── lanzone-discovery/         # UDP 广播 + mDNS、挑战握手、PeerTable
│   ├── lanzone-transport/         # quinn QUIC、TCP 回退、连接池、分片流、限速
│   ├── lanzone-media/             # WebRTC Peer、Mesh、选举中继、白板数据通道
│   ├── lanzone-core/              # 服务聚合、状态机、接收策略、SQLite 存储
│   ├── lanzone-ui-api/            # UiCommand / UiEvent（tokio mpsc 双向通道）
│   ├── lanzone-platform/          # tray、autostart、dialog、capture（按 target feature）
│   └── lanzone-desktop/           # GPUI 界面：小球、对话窗、DnD、设置
├── android/                       # Kotlin Compose 壳 + UniFFI 绑定（一期）
├── docs/                          # ARCHITECTURE.md、IMPLEMENTATION_PLAN.md、PROTOCOL.md
├── scripts/                       # 交叉编译、打包、签名、自测
└── tests/                         # 集成测试与双机/多机端到端测试
```

### 2.2 模块职责与依赖方向

| Crate | 输入 | 输出 | 依赖 |
|---|---|---|---|
| `lanzone-proto` | — | `Frame`、`Message`、`FileOffer` 等类型 | prost |
| `lanzone-crypto` | `networktoken`、`networkname` | `ZoneKey`、设备密钥、证书 | ring / rustls |
| `lanzone-discovery` | 配置、ZoneKey | `PeerTable`（node_id、昵称、地址、能力、在线状态） | proto, crypto |
| `lanzone-transport` | PeerTable | 加密双向连接、可靠消息流、文件分片流 | proto, crypto |
| `lanzone-media` | PeerTable、connection | 音视频轨道、屏幕共享、白板 | webrtc-rs / str0m |
| `lanzone-core` | 以上全部 | 统一应用服务与事件流 | 全部下层 |
| `lanzone-ui-api` | core | `UiEvent`；向 core 发 `UiCommand` | core 类型 |
| `lanzone-desktop` | ui-api | 界面与用户操作 | ui-api, platform |
| `lanzone-platform` | 操作系统 API | 托盘、自启、原生文件对话框、采集 | 平台相关 crate |

依赖严格单向向下，UI 不直接接触传输/协议，保证后续替换 UI 后端（GPUI ↔ Compose ↔ Parallax）不改核心逻辑。

---

## 3. 网络发现与 Zone 认证

### 3.1 Zone 身份

```
zone_salt   = SHA256(networkname)
zone_key    = HKDF-SHA256(ikm = networktoken, salt = zone_salt, info = "lanzone-v1")
zone_id     = SHA256(zone_key)[0..16]
```

- `networkname` 可在广播中明文出现，用于快速过滤不同 zone；
- `networktoken` **绝不明文传输**，只用于派生密钥并参与挑战-响应；
- 同一 `networkname + networktoken` 才能进入同一 zone；同名不同 token 互相不可见。

### 3.2 挑战-响应握手

```
A ── HELLO{zone_name, node_id_A, pubkey_A, nonce_A, os, caps} ──▶ 广播/组播
B ── CHALLENGE{node_id_B, nonce_B, HMAC(zone_key, nonce_A||nonce_B||node_id_B)} ──▶ A
A ── ACK{HMAC(zone_key, nonce_B||nonce_A||node_id_A)} ──▶ B
```

- nonce 24 字节随机，缓存 60s 防重放；
- 认证通过后 B 才把 A 加入 `PeerTable` 并触发 UI 小球出现；
- 心跳 2s，失联 15s 后小球灰暗淡出并保留 5 分钟以便快速重连。

### 3.3 多通道发现策略

| 通道 | 用途 | 兜底关系 |
|---|---|---|
| UDP 广播 `255.255.255.255:45730` + 网段广播 | 同一子网主要发现方式 | 优先 |
| mDNS `_lanzone._udp.local` | 与系统服务发现共存、部分路由器组播转发场景 | 补充 |
| 手动 IP / 二维码配对 | 跨 VLAN、组播被禁、访客设备 | 兜底 |

### 3.4 设备身份与自定义信息

首次启动生成 Ed25519 密钥对持久化；`node_id = SHA256(pubkey)[0..16]` 永不变。用户可自定义：昵称、头像、小球颜色/大小、备注名、保存目录、接收策略、开机自启。

---

## 4. 对等消息与文件传输

### 4.1 连接与流复用

每对 peer 维持一条 QUIC 连接（quinn，TLS 1.3，自签证书指纹与 `node_id` 绑定，无 CA）。连接建立后复用单向/双向 stream，按帧类型分路：

| 帧类型 | 用途 |
|---|---|
| `0x01 CONTROL` | 心跳、能力协商、接收策略探测、通话信令（SDP/ICE） |
| `0x02 MESSAGE` | 文本、表情、图片元数据、文件夹清单、白板指令 |
| `0x03 FILE_CHUNK` | 文件数据流（`transfer_id`, `offset`, `length`, `sha256`） |
| `0x04 PREVIEW` | 图片缩略图、头像 |

TCP 回退：当 UDP/QUIC 被防火墙阻断时，自动切换到 `TCP + Noise_IK` 加密帧，接口完全一致。

### 4.2 文件与文件夹发送流程

```
发送方 ── FileOffer{transfer_id, rel_path, size, mime, sha256, tree} ──▶ 接收方
接收方 ── Decision{Accept | Reject | SaveAs(path)} ──▶ 发送方
发送方 ── 分片流（256 KB ~ 1 MB，携带 offset） ──▶ 接收方流式落盘
接收方 ── SHA-256 校验 + 完成回执 ──▶ 发送方
```

关键机制：
- **接收策略**：全局 `AutoAccept` / `Ask` / `SaveAsDialog` / `RejectAll`，可按对端、文件类型、大小上限覆盖；
- **流式写盘**：固定窗口滑动，内存占用与文件大小无关；
- **断点续传**：中断后按已落盘 offset 续传；
- **安全**：路径归一化 + `SafeJoin` 拒绝 `..` 与绝对路径穿越；同名自动 `(1)` 不覆盖；
- **归档**：默认 `保存根目录/对端昵称/yyyy-MM-dd/`，可配置关闭；
- **限速**：按传输任务可设速率上限，UI 显示实时速度/进度/剩余时间。

文件夹不做整包压缩：先发送相对路径清单，逐文件建目录流式发送，节省 CPU 与内存，且可逐文件断点续传。

---

## 5. 音视频与会议能力（对齐 Jitsi / BigBlueButton / Piik）

### 5.1 拓扑选择

| 人数 | 拓扑 | 说明 |
|---|---|---|
| 1:1 或 ≤4 人 | WebRTC P2P Mesh | 每对建立一条 PeerConnection，全局域网 host candidate，无需 STUN/TURN |
| 5–12 人 | 选举式临时中继 | 按 `node_id` 字典序 + 在线时长 + 负载评分选一台客户端做轻量 SFU；主节点掉线自动重选 |

信令（Offer / Answer / Trickle ICE）直接复用 `0x01 CONTROL` 加密帧，**无独立信令服务器**。

### 5.2 媒体栈与编解码

- 协议：`webrtc-rs` 0.21（Sans-I/O `rtc` 核心）或 `str0m`；落地时先做一次双库 PoC 再定；
- 音频：OPUS；视频：VP8 / VP9 / H.264 协商；
- 屏幕共享：Windows WGC、Linux PipeWire Portal (X11/Wayland)、Android MediaProjection；
- 采集与渲染：桌面 `cpal`（音频）+ GPUI 纹理视图；Android Camera2 / AudioTrack / MediaProjection。

### 5.3 功能对齐清单

| 能力 | 实现阶段 |
|---|---|
| 语音通话、视频通话、静音/关摄像头 | Phase 4 |
| 屏幕共享 | Phase 4 |
| 会议文字聊天（与私聊共用消息通道） | Phase 4 |
| 协同白板（复用 LANShare 远程绘图协议，坐标归一化） | Phase 4 |
| 举手、主持人静音/移除、参会者列表 | Phase 4 |
| 本地会议录制 | Phase 7 |
| 会议内文件投送（复用文件传输） | Phase 3 起天然支持 |

> 建议文档与 UI 明确标注"推荐 8–12 人以内"，避免把 P2P 方案误用为大型会议系统。

---

## 6. 界面设计：GPUI 浮动小球

### 6.1 交互模型

| 交互 | 行为 |
|---|---|
| 小球呈现 | 全屏透明无边框覆盖层（可选置顶/穿透），每个在线 peer 一个小球 |
| 动效 | 在线柔光呼吸；发送/接收旋转进度环；通话双环 + 波形；离线灰暗淡出 |
| 拖动 | 按住拖动，位置按 `zone + node_id` 持久化，支持吸附到屏幕边缘 |
| 双击小球 | 打开该 peer 的对话窗（文字/图片/文件记录 + 语音/视频/屏享按钮） |
| 文件拖到小球 | 进入投送半径时高亮圆圈 + 吸附动画，松开即触发文件/文件夹发送 |
| 右键菜单 | 语音通话、视频通话、发送文件、备注名、接收策略、传输管理 |
| 托盘 | 左键唤回/隐藏，右键进入设置、切换 zone、退出 |

### 6.2 GPUI 实现要点

- 每个小球是 `Entity<OrbState>`，状态变更调用 `cx.notify()` 驱动重绘（60fps 动画用 `cx.spawn` 定时 tick）；
- 自定义 `Element` 在 `paint` 中绘制圆形、光晕、进度弧、昵称胶囊；
- 原生文件拖放由 `lanzone-platform` 捕获平台事件后经 `UiEvent::FileDrop { paths, target_node_id }` 转发给 GPUI；
- **需在 Phase 3 首周验证** GPUI 0.3.x 对透明置顶窗口与文件拖放事件的原生支持度，若缺口由平台壳补齐。

---

## 7. 平台支持矩阵

| 平台 | UI 后端 | 发现 | 传输 | 音视频 | 托盘 / 自启 | 编译目标 |
|---|---|---|---|---|---|---|
| Windows x64 / ARM64 | GPUI | UDP + mDNS | QUIC / TCP | webrtc-rs + WGC | `tray-icon` + HKCU Run | `x86_64` / `aarch64-pc-windows-msvc` |
| Linux x86_64 | GPUI (X11 / Wayland) | 同上 | 同上 | webrtc-rs + PipeWire | `ksni` / `libayatana-appindicator` + XDG `.desktop` | `x86_64-unknown-linux-gnu` |
| Ubuntu ARM64 / ARMv7（树莓派） | GPUI | 同上 | 同上 | 同上（软解兜底） | 同上 | `aarch64-unknown-linux-gnueabihf` / `armv7-unknown-linux-gnueabihf` |
| Android 8+ | Compose（一期）· Parallax GPUI（二期） | UDP MulticastLock + NSD | QUIC / TCP | Camera2 / MediaProjection + webrtc-rs | 前台服务 + BOOT_COMPLETED | `aarch64-linux-android` |

Android 特别注意：`CHANGE_WIFI_MULTICAST_STATE`、`INTERNET`、`ACCESS_NETWORK_STATE`、Android 13+ 通知权限、SAF 文件访问、前台服务保活与 MulticastLock 释放。

---

## 8. 安全、可靠性与性能预算

| 项目 | 设计 |
|---|---|
| Zone 隔离 | HKDF 派生独立 zone_key；HMAC 挑战-响应；nonce 防重放 |
| 设备身份 | Ed25519；证书指纹绑定 node_id，防中间人 |
| 传输加密 | QUIC TLS 1.3 / TCP Noise_IK；消息端到端加密 |
| 文件系统安全 | 路径归一化 + SafeJoin；类型/大小白名单；同名不覆盖 |
| 本地数据 | SQLite 历史与设置；文件保存路径仅本机可配置 |
| 内存预算 | 桌面空载 < 80 MB；文件传输固定滑动窗口；webrtc reactor 线程池上限 4 |
| 网络容错 | QUIC→TCP 回退；二维码/手动 IP 兜底；断线重连与传输续传 |
| 防火墙 | 首次运行引导用户放行"专用网络"，不静默修改系统防火墙规则 |

---

## 9. 已核实的技术风险

| 风险 | 证据 | 缓解策略 |
|---|---|---|
| GPUI 无 Android 官方后端 | GPUI 0.3.x README 仅列 macOS/Windows/Linux/WASM，iOS 实验性；Zed 无 Android platform crate | 一期 Android 用 Compose + UniFFI 复用 core；二期评估 `parallax` 0.6.2（提供 GPUI on Android，但 pin 特定 Zed commit、生态早期） |
| GPUI pre-1.0 API 变动 | 官方声明无 MSRV 保证、可能破坏性变更 | 锁 gpui 版本；UI 与 core 经 `lanzone-ui-api` 隔离 |
| webrtc-rs 浏览器互操作非持续验证 | v0.20 官方说明 live-browser 媒体互通为 ad hoc 验证 | Phase 4 先做真机双端 PoC，必要时切换 `str0m` 或 `libdatachannel` |
| 组播被路由器/防火墙抑制 | 常见企业/酒店网络 | mDNS + UDP + 二维码/手动 IP 三级兜底 |
| 无服务器会议规模上限 | Mesh 带宽随人数平方增长 | 选举式中继 + 明确产品定位（≤12 人） |

---

## 10. 实施顺序总览

详见 `docs/IMPLEMENTATION_PLAN.md`：Phase 0 基线 → Phase 1 发现认证 → Phase 2 消息与文件 → Phase 3 GPUI 小球界面 → Phase 4 音视频会议 → Phase 5 Android → Phase 6 打包与自启托盘 → Phase 7 增强合并。

每个 Phase 均为独立可运行、可验收的增量交付，上一个 Phase 的验收标准是下一个 Phase 的入口条件。

---

## 11. 实施状态与已知偏差（2026-12-23）

| 阶段 | 状态 | 关键产出 | 偏差 / 后续 |
|---|---|---|---|
| Phase 0 | 完成 | 11 crate workspace、proto、crypto、构建脚本 | 本地补丁 `third_party/gpui*` 使 GPUI 0.3.0 在 stable 1.99 上编译（替换 `mem::DropGuard` / `str::trim_prefix`） |
| Phase 1 | 完成 | UDP 广播发现、HKDF/HMAC 挑战认证、`cli discover` | mDNS 与手动 IP 兜底尚未实现 |
| Phase 2 | 完成 | QUIC + TCP 双模式、文本/文件/文件夹流式传输、SHA-256、接收策略、路径安全 | 断点续传、暂停/取消尚未实现 |
| Phase 3 | 完成 | GPUI 透明无边框浮动小球、拖动/双击/呼吸动效、拖放投送、深/浅双主题设置面板、对话窗、头像与状态签名、Zone 群聊、表情/截图、聊天记录、窗口置顶与 Toast 提醒 | 内置 `TextInput` 自绘实现，避免额外 UI crate |
| Phase 4 | 核心完成 | str0m WebRTC、加密信令、cpal+Opus 语音（设备枚举/选择/采样率协商/无设备降级）、`nokhwa` 摄像头采集、WGC+GDI 双后端屏幕共享、SVG 白板、举手/静音、Mesh/中继选举、`media_e2e_test.py`、Ogg Opus 本地录制 | 摄像头 JPEG 经加密控制帧传输，未接入 WebRTC 视频 RTP 轨道；选举中继仅承担控制/白板广播而不转发 RTP；Linux 屏享后端待补 |
| Phase 5 | 完成 | `lanzone-uniffi` + Compose 工程 + 前台服务/MulticastLock + SAF + UniFFI Kotlin 绑定 + `scripts/build-android.sh` / `build-opus-android.sh`；产出 `android/app/build/outputs/apk/debug/app-debug.apk`（27 MB，含 `arm64-v8a/liblanzone_uniffi.so`） | 待实机安装与桌面端互通验收 |
| Phase 6 | 完成 | Windows/Linux 托盘、HKCU Run / XDG autostart、分平台打包脚本；产出 `dist/lanzone-x86_64-pc-windows-msvc.tar.gz`（17 MB） | 待实机托盘恢复/自启验证；ARM64 Linux 交叉编译需目标机 `aarch64-linux-gnu-gcc` 与 GTK3 交叉依赖 |
| Phase 7 | 完成 | 媒体库七类索引、二维码限时访客 HTTP 通道、令牌桶限速、按天带宽/审计日志/诊断报告、Ogg Opus 会议录制、zone 内升级包分发、`phase7_e2e_test.py`、`perf_test.sh` | 媒体库缩略图预览未实现；二维码访客通道仅支持单文件 HTTP 上传 |

### 11.1 Phase 7 关键技术约束

- **访客通道安全**：二维码 URL 中的 `code` 为 `HMAC-SHA256(zone_key, "lanzone-guest-v1:" || session_id)` 前 8 字节，不含 `networktoken`；限时（默认 300s）、限量（默认 100MB）、仅监听局域网随机端口，过期即销毁；上传经 `sanitize_component` + `archive_path` 归入 `保存根目录/访客/yyyy-MM-dd/`。
- **媒体库**：与历史/审计共享同一 SQLite 连接，按扩展名七类（图片/视频/音频/压缩包/文档/安装包/其他）归类；通过 `open_with_system` 调用系统默认程序播放或安装 APK；跳过 `.part` 与隐藏文件。
- **限速**：令牌桶实现于 `lanzone-core::ratelimit`，同时作用于发送分片与接收分片；`None` 不限速、`Some(0)` 暂停，UI 与 UniFFI 可运行时切换并持久化。
- **会议录制**：`lanzone-media::recording` 自实现 Ogg 分页/CRC32/OpusHead/OpusTags，将远程 Opus 包直接封装为 `.opus` 文件，无额外编码器依赖。
- **空载内存实测**（`scripts/perf_test.sh`，debug 构建）：`lanzone-cli serve` 16.52 MB，`lanzone-desktop` 67.91 MB，均低于 80 MB 目标。
- **Phase 7.6 parallax 评估结论**（2026-12-22）：`parallax 0.6.2` / `parallax-android 0.10.1` 已发布，但强制依赖 fork 的 `parallax-gpui 0.3.16-parallax.*`，与当前桌面 GPUI 0.3.0 + 本地补丁分支不兼容；统一为单套 GPUI 需整体迁移 fork，成本高且生态仍在快速迭代。一期继续保留 Compose + UniFFI，二期再评估。

### 11.2 品牌图标体系（2026-12-23）

母题「浮动小球 + Zone 边界环 + 三对等节点直连」由 `scripts/gen_icons.py` 统一生成，源矢量见 `assets/icon/lanzone.svg`，避免各平台图标风格漂移：

| 入口 | 资源 | 适配方式 |
|---|---|---|
| Windows 桌面 / CLI | `assets/icon/lanzone.ico`（16/24/32/48/64/128/256） | `build.rs` + `winresource` 嵌入 PE 资源 |
| Windows / Linux 托盘 | `assets/icon/tray-32.png` | `lanzone-platform::system::make_icon` 内嵌高对比透明底 PNG |
| Android 启动器 | `res/mipmap-*/ic_launcher.png` + `ic_launcher_round.png` | 48/72/96/144/192 px 五密度 + v26 自适应图标 |
| Android 前台服务通知 | `res/drawable/ic_stat_notify.xml` | 纯白剪影 vector，兼容深色/浅色通知栏 |
| Linux 桌面启动项 | `icons/lanzone.svg`、`lanzone.desktop` | 随 `scripts/package.sh` 发布 |

### 11.3 Windows 多网卡广播修复与发现排查（2026-12-23）

实测双机互通失败的根因：本机存在 7 个 IPv4 接口（含 `et_4_xsk1 10.10.10.99` 虚拟网卡），`sendto(255.255.255.255)` 被 Windows 路由到虚拟网卡而非 `192.168.3.88` 以太网，导致对端 `192.168.3.99` 收不到 HELLO。

- `lanzone-discovery::network_interfaces()` 通过 `GetAdaptersAddresses` 枚举 Up 状态 IPv4 网卡与 `OnLinkPrefixLength`，计算各网卡定向子网广播地址；`broadcast_addrs()` 去重后与 `255.255.255.255` 一起作为广播目标，HELLO/CHALLENGE/ACK 均向全部目标发送。
- 新增 `lanzone-cli net-check`：打印 Zone 名称、Zone ID、本机节点、网卡与广播目标，并监听 8 秒报告邻居；用于双机逐字符核对 Token 与排查防火墙。
- 修复后在 `192.168.3.88` 上实测 5 秒内发现 `NAS (192.168.3.99:45730)` 并完成双向认证。

### 11.4 桌面体验与设备健壮性修复（2026-12-23）

针对用户实测反馈集中修复：

- **无音频设备不再导致通话失败**：`lanzone-media::audio::AudioDevices::start_with()` 分别启动输入与输出流，按设备名选择并协商 F32/I16/U16 与最近 48kHz 采样率，线性重采样到 48kHz 单声道 Opus；缺失设备时返回 `AudioStatus::Degraded` 并经 `MediaEvent::AudioStatus` → `UiEvent::AudioNotice` 在窗口内提示，WebRTC 数据通道、白板、屏幕共享与文字照常可用。WASAPI 流用 `ManuallyDrop` 保活在 TLS 中，避免线程/进程退出阶段 drop 触发 `threads should not terminate unexpectedly` 而 abort。
- **屏幕共享双后端**：Windows 优先 WGC，1.5s 内未就绪或失败自动回退 GDI `BitBlt(SRCCOPY | CAPTUREBLT) + GetDIBits`，输出 960×540 / 10fps / JPEG 55；启动成功与失败均发 `UiEvent::CallStatus`。
- **摄像头采集**：`lanzone-platform::camera` 基于 `nokhwa`（Windows MF / Linux V4L2 / macOS AVFoundation）枚举并采集 480×270 JPEG，经加密控制帧 `MediaSignal::CameraFrame` 同步；设置中可指定摄像头设备。
- **窗口与托盘交互**：`open_chat()` / `open_call()` 保存 `WindowHandle` 并调用 `activate_window()` + `request_attention()` + `cx.activate(true)`；托盘左键 Click Up 与 DoubleClick 均触发 `TrayAction::Show` 并排空事件队列，主窗口 handle 直接激活。
- **飞秋式功能与视觉**：深/浅双主题、侧边导航、邻居广场（小球/列表双视图）、呼吸光环与未读/来电徽标、Toast、Zone 全员广播群聊、在线状态与签名、头像选择（中心裁剪 128×128 PNG，经 `MessageBody::Profile` 同步）、表情、截图、聊天记录加载。
- **链路重连竞态**：`DiscoveryEvent::PeerUpdated` 也触发 `connect_discovered_peer()`，周期维护允许非选举方 6s 兜底重连，修复「互相可见但 `NotConnected`」的竞态。
- **邻居气泡右键菜单**：小球与列表行右键弹出快捷操作（打开对话、发送文件/文件夹、截图发送、语音/视频通话、共享屏幕、举手/白板），点击空白处收起；菜单位置按画布边界自动收敛。
- **资料广播运行时阻塞修复**：`connected_peers()` 改为 `async` 并使用 `lock().await`，修复桌面启动时 `UiEvent::Ready` → 资料广播在 tokio 运行时内调用 `blocking_lock()` 引发的 panic。
- **发现网络可选**：`InterfaceInfo` 增加网卡名称（Windows `FriendlyName`、Linux `ip -4 addr show`），`broadcast_addrs_for(Option<Ipv4Addr>)` 支持「自动（全部网卡）」与「指定网卡定向广播」；`AppSettings.network_interface` 持久化，桌面设置面板列出网卡一键选择（重启生效），CLI 提供 `--interface <IPv4>` 并在 `net-check` 打印名称与最终广播目标。

所有阶段以 `scripts/selftest.sh` 做统一回归：`cargo test --workspace` + QUIC/TCP 端到端传输 + WebRTC 通话端到端 + Phase 7 访客/媒体库/诊断/升级包端到端。

### 11.5 群聊 / 通话接听 / 远程协助 / 二维码 / 共享库补齐（2026-12-23）

针对用户最新一轮反馈集中补齐并修复：

- **群聊**：`UiCommand::SendGroupText` → `Service::send_group_text()` 向全部已连接邻居广播 `MessageBody::Text`，UI 侧 `UiEvent::GroupTextReceived` 计入 `group_unread` 并在侧滑面板「群聊」页展示，支持全员广播与本地历史。
- **来电接听无反应 / 无视频窗口**：`UiCommand::AcceptCall` 成功后新增 `UiEvent::CallAccepted`，`CallWindow::set_accepted()` 立即把 `incoming=false` 切换为通话态，露出静音/摄像头/白板/屏享/远程协助/挂断按钮；视频通话在 `CallStarted` 与 `CallAccepted` 时自动发送 `UiCommand::StartCamera`。
- **真彩色渲染关键坑**：GPUI 的 `svg()` 只把 SVG 当单色 alpha mask，导致二维码、白板 SVG、屏享/摄像头 JPEG 全部不可见。新增 `theme::bitmap(bytes, ImageFormat)`（内部 `gpui::img(Arc<gpui::Image>)` + 内容哈希 ID），统一渲染二维码、白板、屏享与摄像头画面；访客二维码同时改用 `advertise_ip` 生成 URL，避免落在虚拟网卡。
- **远程协助**：`MediaSignal::{RemoteControlRequest, RemoteControlAuthorize, RemoteControlInput, RemoteControlStop}` 实现请求 → 被控方显式授权 → 归一化坐标事件注入 → 随时收回权限；`lanzone-platform::input::apply_remote_event()` 解析 JSON 事件（move/down/up/click/scroll/key），Windows 调用 `SetCursorPos` / `mouse_event` / `keybd_event`，Linux 调用 `xdotool`。授权时自动开启屏幕共享，被控方收到输入事件后执行注入。
- **头像选择崩溃 / 图片导入失败**：`choose_avatar()` 改为独立线程 + `catch_unwind` + 20MB 限制 + oneshot 回传，避免阻塞 GPUI 主线程；`theme::avatar()` 改为读取 PNG 字节用 `theme::bitmap()` 渲染并保留 `with_fallback()` 首字圆形兜底；`lanzone-platform` 图片解码扩展至 jpeg/png/webp/bmp/gif。
- **主题色与启动项设置**：`AppSettings.accent_color` 持久化，`theme::set_accent()` 用原子量即时刷新全局强调色；设置面板新增「🎨 外观与启动」（深色/浅色、blue/teal/violet/green/orange 主题色、开机自启）；统一修正深浅主题判断方向（`theme_mode != "light"` 表示深色）。
- **左上角「我的状态」菜单**：点击个人名片弹出 `ProfileMenuState`，可切换在线/离开/忙碌/勿扰（同步广播 `MessageBody::Profile`）、更换头像、打开全部设置。
- **媒体库共享**：`SharedItem` / `MessageBody::ShareList` / `Service::send_share_list()` 广播共享清单，持久化到 `profile/shared.json`；`UiEvent::Ready.shared_items` 与 `UiEvent::ShareListReceived` 驱动侧滑面板「我的共享」（共享文件/文件夹、编辑、移除，弹出独立共享编辑窗口）和「邻居共享」（按 peer 分组，点击下载直接发起加密 `SendPath` 传输）。
- **多 crate 适配**：`lanzone-cli` 处理 `ShareListReceived`，`lanzone-uniffi` 透传 `CallAccepted` / `ShareListReceived` 扩展事件，`lanzone-platform` 启用 `Win32_UI_Input_KeyboardAndMouse` 特性。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 28 个单测通过；`bash scripts/selftest.sh` 全通过（QUIC/TCP、WebRTC、Phase 7 端到端）；Windows release 构建与桌面启动冒烟通过。因用户 7-Zip 窗口占用旧 `dist/lanzone-x86_64-pc-windows-msvc.tar.gz`，新版另存为 `dist/lanzone-x86_64-pc-windows-msvc-20261223.tar.gz`。

### 11.6 拖动跳位修复、飞秋式功能补齐与懒启动优化（2026-12-23）

**拖动小球跳位根因与修复**：GPUI `MouseDownEvent` / `MouseMoveEvent.position` 是**窗口坐标**，而小球布局 `orb_origin()` 使用**画布坐标**（左侧栏 228px + 顶栏 58px 偏移）。按下时直接以 `ev.position - origin` 计算抓取偏移，把 `(228, 58)` 混入了 grab，拖动首帧相对目标位置反向跳走。新增 `canvas_mouse_pos()` / `drag_grab()` / `drag_normalized()` 统一换算，并以 `SIDEBAR_W` / `TOPBAR_H` / `STATUSBAR_H` 常量替代散落魔数；新增单测 `orb_drag_follows_mouse_without_jump` 验证按下与移动严格互逆。

**对标飞秋 / 飞鸽 / LANShare 补齐的功能**（全部事件驱动或按需，零后台常驻开销）：

| 功能 | 实现 |
|---|---|
| 黑名单 / 垃圾信息屏蔽 | `AppSettings.blacklist` + `Service::set_blacklist()`，core 收发双向过滤文本/文件/媒体信令；右键一键拉黑/解除、设置面板黑名单管理 |
| 隐身 | `online_status = "invisible"` → `DiscoveryConfig.invisible` 不广播 HELLO、不回 CHALLENGE，仍监听他人 HELLO 并可主动建连（`invisible` 时跳过 node_id 选举）；隐身态不广播 Profile（本表为初始实现，已在 §11.7 升级为运行时单向隐身） |
| 备注名与自定义分组 | `AppSettings.peer_notes` / `peer_groups` / `custom_groups`；右键「✏️ 备注 / 分组」弹窗编辑，列表按分组标题展示，群聊面板提供「📢 分组群发」 |
| 离线消息 | `Service::send_text` 失败时写入 `profile/pending.json`，`PeerJoined` 时自动补发并清理（飞秋 2013 同类能力；离线文件仍不支持） |
| 传输取消 | `MessageBody::CancelTransfer` + `Service::cancel_transfer()`，发送分片循环与接收分片处理均检查取消集合，UI 显示传输进度条与「✕ 取消」按钮 |

**懒启动与后台内存优化**：

- 空闲时关闭小球呼吸动画（仅 `has_alert` 时启用 `Animation`），避免无消息时 24fps 持续重绘；Toast 动画仍按需触发。
- `MediaCoordinator` 与 `RecordingSink` 改为首次通话/收到媒体信令/开始录制时惰性创建，空闲不持有 HashMap、通道与录制对象；`participants` 仅保存轻量 Vec。
- `MediaLibrary::ensure()` / `AuditStore::ensure()` 惰性建表，启动时不再执行两轮 `CREATE TABLE` / `CREATE INDEX`；`HistoryStore::open` 将 SQLite `cache_size` 从默认 2MB 下调至 512KB，并启用 WAL + NORMAL。
- `UiEvent` / `ServiceEvent` 通道容量 512 → 128、`MediaEvent` / 信令通道 128 → 64，减少 bounded channel 预分配；链路维护 ticker 2s → 3s 且无邻居时跳过重连检查；发现 HELLO 间隔 2s → 3s（`PEER_TIMEOUT` 仍为 15s）；核心 Tokio 工作线程 2 → 1。
- **根窗口常驻动画关闭**：`window-attention` 20fps 动画原先无条件绑定在主窗口根节点上，导致即使无来电/无消息也持续全窗重绘；改为仅 `attention=true` 时挂载。空闲 5 秒 CPU 时间实测约 0.031s（≈0.6% 单核）。
- **托盘隐藏释放 UI**：托盘菜单新增「隐藏到托盘（省内存）」，调用 `Window::remove_window()` 销毁 GPUI 窗口与 GPU 表面/字体缓存，仅保留核心服务与托盘常驻；点击托盘再按需重建窗口。

实测（`scripts/perf_test.sh`，release 构建）：`lanzone-cli serve` 16.50 → 16.52 MB（基本持平），`lanzone-desktop` 空载 69.35 → 67.37 MB（约 -2 MB 工作集），空闲 CPU 与 GPU 重绘大幅下降。验证：`cargo test --workspace` 29 项通过（含拖动单测）、`bash scripts/selftest.sh` 全通过、release 桌面启动冒烟通过；新版发行包 `dist/lanzone-x86_64-pc-windows-msvc-20261223b.tar.gz`。

### 11.7 窗口控制、单向隐身与托盘状态菜单（2026-12-23）

- **窗口最小化 / 最大化 / 拖动**：主窗口此前使用 `WindowDecorations::Client` 且 `is_resizable: false`、`titlebar: None`，顶栏的 `Window::start_window_move()` 在 Windows 平台是空实现，导致既无系统按钮也无法移动窗口。现改为 `is_resizable: true`、`is_minimizable: true` 并保留 `TitlebarOptions { title: "LanZone", appears_transparent: true }` 以维持自绘标题栏；顶栏左侧标题区与中间空白区通过 GPUI `window_control_area(WindowControlArea::Drag)` 交给系统 `HTCAPTION` 处理拖动，右侧新增 `Min` / `Max` / `Close` 三个 `window_control_area` 控件，走系统 `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`，因此最小化、最大化/还原、关闭、边缘缩放均由 OS 原生处理。
- **单向隐身（运行时即时生效）**：`DiscoveryHandle` 与 `LanZoneService` 将 `invisible` 改为 `Arc<AtomicBool>` + `Notify` 唤醒；隐身时跳过 `broadcast_hello`、拒绝入站连接、不回应 `CHALLENGE`，但 `on_hello` 仍向他人发 `CHALLENGE` 完成认证（他人 HELLO 中的 nonce_A 可用于挑战），随后由隐身方主动发起 QUIC/TCP 连接（`should_initiate = invisible || ...`），实现「别人看不到自己，自己能看到其他人」。左上角状态菜单与托盘状态菜单均可即时切换，且切回可见时立即广播 HELLO；新增单测 `invisible_peer_sees_others_without_being_seen` 验证单向可见与运行时恢复。
- **托盘右键菜单**：`TrayAction` 扩展为 `Show` / `Hide` / `SetStatus` / `OpenSettings` / `Logout` / `Quit`；托盘菜单提供「显示主窗口」「隐藏到托盘（省内存）」「我的状态」（在线/离开/忙碌/勿扰/隐身 CheckMenuItem 复选勾选）、「⚙️ 打开设置」「🚪 登出并退出」「❌ 退出程序」。通过 `UiEvent::StatusChanged` 双向同步主界面与托盘状态勾选；登出立即离线并退出程序但保留 Zone 配置。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 30 项通过（含隐身单向发现单测）；`scripts/selftest.sh` `Phase 7 E2E PASS`。

### 11.8 双击小球无反应修复（2026-12-23）

**根因一：全屏拖动遮罩吞掉第二次点击**。`render_orb` 在 `on_mouse_down` 首次点击即设置 `dragging = Some(...)`，下一帧渲染出覆盖整个画布的透明遮罩（用于跟踪 `on_mouse_move` / `on_mouse_up`）。GPUI 的 `Frame::hit_test` 遇到 `HitboxBehavior::BlockMouse` 的遮罩即中断，且事件分发使用上一帧 `rendered_frame`，因此双击的第二次 `MouseDownEvent` 命中遮罩而非小球，`ev.click_count >= 2` 分支永远收不到。修复方案：引入 `pending_drag`——按下先只记录候选拖动，不渲染遮罩；只有小球自身 `on_mouse_move` 检测到位移 > 3px 且左键仍按下时才升级为 `dragging` 并挂遮罩；`on_mouse_up` / `on_mouse_up_out` 与 `pressed_button == None` 均清理 `pending_drag`；遮罩抬起时调用 `window.refresh()` 立即刷新，避免遮罩残留。

**根因二：系统双击容差过严**。Windows `ClickState` 使用 `SM_CXDOUBLECLK`（默认 4px）与 `GetDoubleClickTime()` 判定 `click_count`，轻微手抖即退化为单击。新增自维护双击判定 `double_click_hit()` / `is_double_click_at()`：同一邻居 550ms 内、窗口坐标偏差 ≤ 14px 即视为双击，与 `ev.click_count >= 2` 取或；小球与列表行共用。

**根因三：聊天窗口关闭后 handle 失效**。此前 `ChatWindow` 没有关闭回调，`board.chat_windows` 保留已关闭窗口的 `WindowHandle`，再次双击进入 `open_chat()` 时 `bring_front()` 静默失败，表现为「双击无反应」。现给 `ChatWindow` 增加 `on_close` 回调，在「关闭」按钮触发时从 `chat_windows` 移除；同时 `open_chat()` / `open_call()` 均先验证已有 handle 的 `update()` 是否成功，失效即清理并重建新窗口（覆盖 Alt+F4 等系统关闭路径）。新增单测 `double_click_detection_is_tolerant_and_scoped_to_peer`。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 31 项通过；`bash scripts/selftest.sh` `Phase 7 E2E PASS`；release 产物已更新至 `dist/lanzone-desktop.exe` 与 `dist/lanzone-x86_64-pc-windows-msvc-20261223d.tar.gz`。

### 11.9 列表排序、程序文件夹加密 SQLite 与按昵称归档（2026-12-23）

**1. 列表模式排序**：`ListSort` 提供 4 种模式，`smart` 默认按「在线状态 → 最后聊天时间倒序 → 显示名」，`online` 按在线/名称，`recent` 按最后聊天时间/在线/名称，`name` 按备注或昵称/在线。新增 `UiEvent::ChatActivity` 与 `LanZoneService::send_text -> Result<i64>` 追踪收发出消息时间，`HistoryLoaded` 用历史最大时间戳回填；列表顶栏新增「⇅ 排序」循环切换按钮，设置面板「🔐 数据与排序」提供 4 项选择并持久化到 `AppSettings.list_sort`。排序只作用于列表视图的克隆切片，不影响小球坐标。新增单测 `list_sort_by_online_recent_and_name`。

**2. 程序文件夹内加密 SQLite（默认口令 `LanZone`）**：
- `AppSettings::base_dir()` 优先使用可执行文件同级的 `LanZoneData`（可写探测），不可写时回退 `%LOCALAPPDATA%/LanZone`；`settings.json`、`profiles/<zone_tag>/history.sqlite` 与 `received/` 统一落在程序文件夹。`migrate_legacy_data()` 在首次启动时将旧配置、身份、SQLite 数据库与接收目录平滑迁移，旧明文聊天记录保持可读。
- 新增 `lanzone_core::secret`：4096 轮 SHA-256 + HKDF-SHA256 从口令派生 AES-256 密钥，AES-256-GCM 加密 SQLite `messages.body`（格式 `lze1:<base64(nonce||ct)>`），同时提供图片/附件字节加密 `encrypt_bytes` / `decrypt_bytes`；`HistoryStore::open(path, password)` 加解密透明，兼容旧明文记录；审计表不再写入聊天正文（`detail` 固定为「文字消息」），避免明文泄露。
- `ServiceConfig.db_password` 与 `AppSettings.db_password` 默认 `LanZone`，设置面板可修改，保存设置后重启生效；错误口令读取旧库会明确报错。注意：这是**应用层字段加密**（SQLite 表结构可见、聊天正文与图片消息内容为 AES-256-GCM 密文），非 SQLCipher 整页加密；跨平台无需 OpenSSL 依赖。新增单测 `text_roundtrip_and_wrong_password`、`bytes_roundtrip_with_aad_like_header`、`history_persists_encrypted_body`。

**3. 接收文件按对方用户名归档**：`fsutil::archive_path()` 去掉日期子目录，默认路径改为 `received/<对方昵称>/<文件相对路径>`，同名文件自动编号（`name (1).ext`），对所有文件、图片、视频统一生效，且延续 `safe_join` 路径穿越防护；手动「另存为」仍尊重用户指定位置。更新单测 `archive_no_overwrite`。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 35 项通过；`bash scripts/selftest.sh` `Phase 7 E2E PASS`（访客图片落盘为 `recv/访客/访客图片.png`）；release 冒烟确认 `dist/LanZoneData/` 下生成 `settings.json`（`db_password=LanZone`、`list_sort=smart`、`save_root=.../LanZoneData/received`）、`profiles/<zone>/history.sqlite` 与 `received/`。新版发行包 `dist/lanzone-x86_64-pc-windows-msvc-20261223e.tar.gz`。

### 11.10 设备身份跨机冲突诊断与拖动邻居建群（2026-12-23）

**1. 局域网邻居发现不到的现场诊断与修复**

现场抓包（UDP 45730）显示 `192.168.3.88` 与 `192.168.3.99` 均在每 3 秒发送 `LZV1` HELLO，但两者的 `node_id` 与 `pubkey` 完全相同（`b43c2668…`），且始终没有 CHALLENGE/ACK 帧。`DiscoveryService::on_hello` 中 `if id_arr == *self.identity.node_id() { return Ok(()); }` 会把对端当成自己直接丢弃，导致双方永远无法完成认证。根因是用户把包含 `LanZoneData/profiles/<zone>/identity.json` 的整个程序目录复制到另一台机器，设备身份没有与机器绑定。

修复：`lanzone_crypto::machine_tag()` 读取本机唯一标识（Windows `HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid`、Linux `/etc/machine-id`、macOS `kern.hostuuid`，回退主机名+用户目录）；`IdentityFile` 新增 `machine_tag` 字段，`DeviceIdentity::load_or_create` 在标签缺失或与本机不符时自动重新生成 Ed25519 身份并保留昵称（另提供 `DeviceIdentity::regenerate`）。profile 目录按 `zone_id` 命名，因此重新生成身份不会丢失历史聊天记录。新增单测 `identity_is_regenerated_when_copied_to_another_machine`。

**2. 指定成员群聊（拖动邻居建群，非全员广播）**

- 协议：`MessageBody::GroupChatText { group_id, group_name, members, text }`；`LanZoneService::send_group_chat_to` 仅向 `members` 中的在线邻居逐条加密投递（跳过发送者与黑名单）；新增 `ServiceEvent::GroupChatTextReceived` / `UiEvent::GroupChatTextReceived` / `UiCommand::SendGroupChatTo`。接收端按 `group_id` 自动建立或合并群会话（含群名与成员清单），因此任意成员扩充群成员后，其他人下一次收发消息即可同步。
- 持久化：`AppSettings.group_chats: Vec<GroupChatConfig>`（`id/name/members`）写入程序文件夹 `settings.json`；群消息按群隔离显示，未读计入侧边栏群聊角标。
- UI：`ExtrasPanel::GroupChat` 升级为多群标签（「全员广播」+ 各自建群 +「＋ 新建群」），自建群提供群名编辑、成员 chips 与移除、解散群、独立输入框；画布左下角新增「👥 拖邻居小球到这里建群」投放区，仅在群聊面板打开时出现。拖动小球进入投放区时高亮提示，松手即把邻居加入当前群（`__new__` 状态自动创建群），并还原小球原始归一化坐标，不改动小球布局。同时修复全员广播自己发送时本地与事件回显重复显示的问题。


验证：`cargo check --workspace` 零错误；`cargo test --workspace` 36 项通过（新增 `identity_is_regenerated_when_copied_to_another_machine`）；`bash scripts/selftest.sh` `Phase 7 E2E PASS`。现场抓包与实测：新版 CLI 可同时发现旧版 `NAS` / `supercluster`，两份新版实例（独立 node_id）互相发现成功；旧身份目录启动新版后自动生成带 `machine_tag` 的新 seed 并保留昵称与 Zone 配置。新版发行包 `dist/lanzone-x86_64-pc-windows-msvc-20261223f.tar.gz`，`dist/lanzone-desktop.exe` 已同步。

### 11.11 v0.2.0：多人会议、QQ 式布局、矢量白板与高清屏享（2026-12-23）

1. **语音接通状态修复**：`lanzone_ui_api::media` 收到 `MediaSignal::CallAccept` 后立刻发 `UiEvent::CallAccepted`，再创建 Offer；Offer 失败时发 `CallStatus` 兜底。桌面 `CallWindow` 增加 `accepted` 状态，`render()` 以 `connected || accepted` 判定接通，接听方即时显示「对方已接听 · 通话中」，不再停在「连接中」。
2. **白板矢量无损缩放**：`CallWindow` 白板由固定位图/固定比例 SVG 改为 `canvas()` + `window.paint_svg(...)`；按颜色分组生成 SVG `<line>`，按窗口实际 bounds 保持 16:9 居中并超采样重绘，鼠标事件经 `canvas_norm()` 归一化换算，窗口任意缩放均无损且坐标一致。
3. **群聊拉人与消息投递**：`LanZoneService::send_group_chat_to` 发送前调用 `connected_peers().await` 主动建连（UDP 发现但尚未建立加密通道时原先静默失败）；`add_peer_to_group` 在 `on_mouse_up` 重新计算投放区命中，群聊面板新增「＋ 添加在线邻居」直接勾选入口。
4. **屏享/远程控制画质与防闪烁**：`lanzone_platform::screen` 新增 `ScreenCaptureConfig`（宽/高/帧率/JPEG 质量）与 `SCREEN_PRESETS`（720P/1080P/1440P/2K，15/30 帧，默认 1920×1080 @ 30fps），WGC/GDI 均按目标分辨率 `resize_exact` 并复用 `rgba_buf`；设置面板可切换预设并持久化 `AppSettings.screen_preset`。`UiCommand::StartScreenShare` 与会议屏享共用 `screen_config_for()`；发送/接收帧队列合并丢弃过期帧并按序号去重，画布 16:9 自适应 + `theme::bitmap` 真彩色渲染，消除闪烁。远程鼠标事件 30Hz 节流、归一化坐标注入，改善跟手性。
5. **多人音视频会议（Teams 式）**：`MediaSignal` 新增 `MeetingInvite/Join/Leave/State/ScreenShare/ScreenFrame/CameraFrame/Mute`；`UiEvent` / `UiCommand` 与 `MeetingRuntime` 由主持人维护成员、共享者、发言人并广播状态；邀请与状态帧均先主动建连，帧按 `(meeting_id, from)` 序号去重。桌面新增 `meeting.rs::MeetingWindow`（成员网格、摄像头画面、发言人高亮、共享屏幕大画面、静音/摄像头/共享/语音/离开按钮）及侧边栏会议页（会议主题输入 + 在线成员勾选 + 发起会议）；`meeting_opening` 集合防止邀请与状态事件重复开窗。
6. **QQ 式三栏布局与侧边栏重构**：新增 `sidebar.rs`，68px 图标导航 + 232px 会话列表；左上角品牌图标、删除「无服务器·P2P 协作」与「我的状态」「开机自启动」；会话列表按最近聊天时间排序展示最近联系人/群聊，群聊与全员广播分离并各自独立管理（`ExtrasPanel::Broadcast` 与 `ExtrasPanel::GroupChat`），状态与头像入口保留在头像菜单与设置。
7. **托盘右键修复**：`tray_icon::MenuEvent::set_event_handler` 即时派发菜单动作（替代 60ms 轮询）并调用 `AllowSetForegroundWindow(ASFW_ANY)`；菜单包含显示/隐藏、状态切换、设置、版本说明、登出与退出。
8. **设置与版次管理**：`AppSettings` 新增 `start_minimized`（开机启动后最小化到托盘）、`screen_preset`、`version_seen`；workspace 版本升至 `0.2.0`，新增 `lanzone_ui_api::version`（`APP_VERSION/BUILD_CODE/ReleaseNote/release_history/version_notes_text/upgrade_notes`）与程序内版本说明面板（`render_version()`，支持导出 `VERSIONS.txt` 与标记已读），托盘与侧边栏均可直达；P2P 升级分发复用同一版本清单。
9. **Android 同步**：`lanzone-uniffi` 导出会议、群聊/广播、版本接口并将 `Meeting*` / `GroupChatTextReceived` 事件以 JSON 转发 `on_extension_event`；重新生成 `lanzone_uniffi.kt`；Compose 增加「邻居 / 会议 / 群聊」页签、会议发起与屏幕共享查看、群聊与全员广播、版本说明弹窗，并交叉编译 arm64 原生库装配 APK。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 37 项通过；`bash scripts/selftest.sh` QUIC/TCP 传输、媒体信令与 Phase 7 E2E 全通过；`bash scripts/build-android.sh aarch64-linux-android` 生成新 UniFFI 绑定、arm64 `.so` 与 `app-debug.apk` 编译通过。发行包 `dist/lanzone-x86_64-pc-windows-msvc-20261223h.tar.gz`；Android 调试包 `android/app/build/outputs/apk/debug/app-debug.apk`。

### 11.12 访客二维码扫码不跳转诊断与修复（2026-12-23）

手机扫码无反应的根因有三处，均在代码层修复：

1. **二维码 SVG 缺少物理尺寸与静区**：`guest::qr_svg()` 原先只输出 `viewBox="0 0 n n"`，且没有 QR 标准要求的 4 模块白色静区。GPUI `ImageFormat::Svg` 经 `svg_renderer::render_single_frame(bytes, 1.0)` 光栅化，usvg 对无 `width/height` 的 SVG 默认按 100×100 像素出图，再拉伸到 220px 容器显示，模块边缘糊成一片；同时紧贴边界无静区导致相机定位失败。修复为显式 `width/height = (n + 8) * 8`、四周 4 模块静区、同行连续黑块合并，单模块 8 物理像素，二维码显示区扩大到 264×264。
2. **二维码 URL 与 HTTP 路由不匹配**：二维码编码 `http://ip:port/u/{session_id}?code={code}`，但 `handle_connection()` 只对 `GET /` 返回上传页、对 `POST /u/{sid}?code=...` 处理上传，`GET /u/...` 直接 404 `not found`——即使扫出来也进不了网页。同时 48 位十六进制凭证塞进 URL 使二维码版本过高、模块更密。修复为新增 `GuestChannel::qr_url`（`http://ip:port/`）供二维码编码，`url` 仍保留完整上传 endpoint 供 CLI/上传页使用；`GET /` 与 `GET /u/...` 均返回内嵌一次性凭证的上传页。随机端口 + 5 分钟限时 + 关闭即销毁本身即为能力凭证，POST 时仍校验 `code`。
3. **多网卡环境下 IP 选错**：`advertise_ip` 未指定时原先直接用 `local_ip_address::local_ip()`，Windows Hyper-V / Docker / VPN 虚拟网卡可能导致二维码指向手机不可达的地址。新增 `pick_advertise_ip()`，优先从 `lanzone_discovery::network_interfaces()` 中选 192.168/10/172.16–31（排除 172.17 Docker）网段，用户手动指定网卡仍优先。

其他改进：访客面板新增「复制网址」按钮与排障提示（同 Wi-Fi、Windows 防火墙放行、AP 隔离/访客网络）；`UiEvent::GuestChannelStarted` 增加 `qr_url`；Android `onExtensionEvent` 改用 `org.json.JSONObject` 解析 `qr_svg`（原正则遇到 SVG 内转义引号会截断）；`BUILD_CODE` 升至 `20261223i`。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 37 项通过（`guest_upload_and_expiry` 增加二维码尺寸/静区与 `GET /` 返回上传页断言）；发行包 `dist/lanzone-x86_64-pc-windows-msvc-20261223i.tar.gz` 与 Android APK 同步更新。剩余需现场确认的外部因素：手机与电脑是否同一 Wi-Fi、Windows 防火墙是否放行 `lanzone-desktop`、路由器是否开启 AP 隔离。

### 11.13 托盘右键、Android 闪退与通话关窗未断开修复（2026-12-23）

1. **Windows 托盘右键无反应**：`tray-icon` / `muda` 的内置菜单依赖隐藏托盘窗口 `SetForegroundWindow` 取得前台权限，主窗口隐藏或进程非前台时会被 Windows 前台锁拒绝，菜单弹出即消失或点击无响应；加上 60ms 轮询通道易吞事件。Windows 分支改为完全自绘原生菜单：`TrayIconEvent::set_event_handler` 同步捕获右键 Down，调用 `CreatePopupMenu` + `AppendMenuW` + `TrackPopupMenu(TPM_RETURNCMD)` 同步返回选中 ID，再映射为 `TrayAction`；不设置 `.with_menu()`，不依赖任何事件通道或前台权限。状态勾选由 `Arc<Mutex<String>>` 实时同步；左键与双击仍恢复窗口。Linux/macOS 保留原 `muda` 菜单实现。
2. **Android APP 闪退**：`lanzone-uniffi` 的 Kotlin 绑定使用 JNA `loadIndirect`（非 JNI `System.loadLibrary`），原生库 ABI 不匹配或 checksum 校验失败时会在 `LanZoneRuntime` 构造阶段抛出 `LinkageError` 直接闪退；此外 UniFFI 回调全部在 `lanzone-uniffi-events` 后台线程执行，直接写 Compose `mutableStateListOf` / `mutableStateMapOf` 会触发并发修改崩溃。修复：`LanZoneRuntime` 启动时以 `runCatching { appVersion() }` 触发 JNA 加载并捕获 `Throwable`，失败时给出界面提示而非闪退；所有 `LanZoneListener` 回调通过 `onUi { ... }` 切到主线程；`MainActivity` 安装 `UncaughtExceptionHandler` 将崩溃堆栈落盘到 `filesDir/crash.log`。
3. **通话窗口直接关闭后无法再次通话**：`CallWindow::close_window()` 原先只停屏享/摄像头/远控，未发送 `UiCommand::EndCall`，导致 `MediaCoordinator.sessions` / `outgoing_invites` 残留，`invite()` 的「已有通话进行中」检查永久拒绝后续呼叫。修复：关窗即发 `EndCall`；`board.rs` 的 `on_close` 回调兜底再发一次；`UiEvent::CallEnded` 真正调用 `window.remove_window()`；`invite()` 与 `MediaSignal::CallInvite` 收到新呼叫时先清理该 peer 的残留会话并通知对端，实现自愈。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 37 项通过；`bash scripts/selftest.sh` QUIC/TCP、WebRTC 信令与 Phase 7 E2E 全通过；`BUILD_CODE=20261223j`。发行包 `dist/lanzone-x86_64-pc-windows-msvc-20261223j.tar.gz`、`dist/lanzone-desktop-20261223j.exe` 与 `android/app/build/outputs/apk/debug/app-debug.apk`。

**现场排查补充**：用户反馈托盘右键无反应时，进程 `dist/lanzone-desktop.exe` 为 20:07 的旧产物（20:31 启动），尚未包含 20261223i/j 的托盘修复；`scripts/package.sh` 只生成 tar.gz/zip，不会覆盖 `dist/lanzone-desktop.exe`。因此必须退出旧进程并使用新包中的 exe，托盘修复才会生效。

### 11.14 共享文件夹浏览与拉取式下载修复（2026-12-23）

**根因**：桌面媒体库「邻居共享」的「⬇️ 下载」按钮原先直接发 `UiCommand::SendPath { peer, path }`，把**对端本机路径**当作自己本机路径调用 `LanZoneService::send_path()`，方向完全相反——本机根本不存在该路径，必然失败；而 `share_list` 只广播共享根路径本身，没有目录浏览协议，用户无法进入共享文件夹选择单个文件。

1. **拉取式下载协议**：`MessageBody` 新增 `RequestFile { request_id, path }`、`ListDir { request_id, path }`、`DirListing { request_id, path, entries, error }`、`FileRequestResult { request_id, ok, message }`。请求方发送 `RequestFile` 时记录 `(peer, Instant)` 到 `Inner::auto_accept_peers`；文件拥有方收到后由自己调用 `send_path_inner()` 主动加密推送 `FileOffer`，请求方收到该 peer 的 `FileOffer` 时自动接受并落盘（绕过 `Ask` / `RejectAll` 策略，避免「我点了下载却还要对方再点接收」）。`FileRequestResult` 把路径失效、文件被删等失败原因回传请求方。
2. **共享范围校验与目录浏览**：`Inner::shared_roots` 保存本端已发布共享清单，`fsutil::path_within_roots()` 逐组件归一化比较（兼容 Windows 盘符大小写），`RequestFile` / `ListDir` 仅允许访问共享根目录及其子路径，拒绝 `..` 逃逸与越权路径。`list_dir_entries()` 枚举直接子项，目录排前、按名称排序，分类复用 `fsutil::share_category()`（桌面端重复函数同步删除）。
3. **链路自愈**：新增 `LanZoneService::ensure_connected(peer, timeout)`，从 `discovery.peers_snapshot()` 查找对端，若按 node_id 选举应由本端发起则立即主动连接，否则等待发现心跳重建链路；`request_file` / `list_dir` / `send_path` 均先确保链路存在，解决对端进程重启或短连断开后「节点未连接」的问题。
4. **桌面端与 Android UI**：桌面 `ExtrasPanel::Media` 的邻居共享条目增加「📂 浏览」与「⬇️ 下载」，进入目录后可逐级下钻、返回上一级、对任意子文件/子目录发起下载；点击下载立即提示「已请求对端发送，文件到达后自动接收」，失败原因以 Toast 呈现。`lanzone-uniffi` 导出 `request_file` / `list_dir` 并转发 `dir_listing_received` / `file_request_result` / `share_list_received`；Android Compose 新增「共享」页签，支持浏览、逐级返回与下载。
5. **CLI 验收命令**：`lanzone-cli serve --share <路径>` 可发布共享，`share-browse` 与 `share-request` 用于自动化验证；新增 `scripts/share_e2e_test.py` 并纳入 `scripts/selftest.sh`。

验证：`cargo check --workspace` 零错误；`cargo test --workspace` 38 项通过（新增 `shared_path_scope_checks`）；`bash scripts/selftest.sh` 全通过，其中 `scripts/share_e2e_test.py` 覆盖目录浏览、子目录浏览、单文件下载（接收策略 `reject` 下仍自动接收）、整个文件夹下载（含嵌套目录与同名不覆盖）与越权路径拒绝，输出 `SHARE E2E PASS`；`BUILD_CODE=20261223k`。

### 11.15 Android 原生库加载失败修复（2026-12-23）

**根因**：Android 真机报 `dlopen failed: cannot locate symbol "__cxa_pure_virtual" referenced by .../liblanzone_uniffi.so`。`llvm-readelf -Ws` 显示动态库中有整套未定义的 libc++ 符号（`__cxa_pure_virtual`、`__cxa_guard_acquire`、`__gxx_personality_v0`、`__cxa_throw`、`_ZTISt12length_error` 等，来自 `aws-lc-sys` / `oboe` 等静态 C++ 目标文件），但 `DT_NEEDED` 只有 `liblog/libOpenSLES/libdl/libm/libc`——链接时漏了 `-lc++_shared`，APK 的 `jniLibs` 也没有打包 NDK 的 `libc++_shared.so`。Android 系统 `/system/lib64/libc++.so` 不含这些符号，因此 JNA `loadIndirect` 加载即失败。

1. **显式链接**：新增 `crates/lanzone-uniffi/build.rs`，仅当 `TARGET` 含 `linux-android` 时发出 `cargo:rustc-link-lib=c++_shared`，使 `liblanzone_uniffi.so` 生成 `DT_NEEDED [libc++_shared.so]`，由 Android 加载器在 `dlopen` 时自动先加载运行时。
2. **随包携带**：`scripts/build-android.sh` 按 ABI 从 NDK `sysroot/usr/lib/<rust-abi>/` 复制 `libc++_shared.so` 到 `android/app/src/main/jniLibs/<ABI>/`，与 `liblanzone_uniffi.so` 一同打进 APK。
3. **验证**：`llvm-readelf -d` 确认 `DT_NEEDED [libc++_shared.so]`；APK 中 `lib/arm64-v8a/libc++_shared.so` 与 `lib/arm64-v8a/liblanzone_uniffi.so` 均为未压缩页对齐条目（method=0）；`BUILD_CODE=20261223l`。

### 11.16 Android QQ 式重构、聊天附件与 Zone 严格匹配（2026-12-23）

1. **底部导航栏不显示**：`MainActivity` 内容区原用 `Modifier.fillMaxSize().weight(1f)`，在 Column 中先撑满父高度导致底部 `Row` 被挤出屏幕；改为 `Modifier.fillMaxWidth().weight(1f)`，并给底部导航加 `navigationBarsPadding()`、图标、选中背景与指示条。
2. **麦克风与通话声音**：`AndroidManifest.xml` 原先声明 `RECORD_AUDIO`/`CAMERA` 但从未发起运行时权限申请，Oboe 默认输入设备不可用导致 PC 端收不到声音；现按场景申请：发起/接听语音或视频前 `ensurePermissions(RECORD_AUDIO[, CAMERA])`，授权后再启动通话；补齐 `NEARBY_WIFI_DEVICES`、`READ_MEDIA_IMAGES/VIDEO`、`MODIFY_AUDIO_SETTINGS` 等权限；通话时通过 `AudioManager` 切换 `MODE_IN_COMMUNICATION`、开启扬声器并申请临时音频焦点，挂断恢复 `MODE_NORMAL`。新增「权限」面板逐项查看与授权。
3. **QQ 式聊天附件**：`MessageBody::ChatAttachment(ChatAttachment)` 统一承载图片（≤3MB 内联 base64）与文件/文件夹卡片；`UiCommand::SendImage` 自动分流（超限回退文件传输），`UiCommand::SendPath` 发送前先发卡片消息，卡片与文本均写入加密 SQLite 历史并在打开会话时还原。桌面 GPUI 用 `theme::bitmap` 渲染图片并提供「💾 另存为」；Android Compose 用全屏 `ChatScreen` 渲染圆角图片/文件气泡与「另存为」（SAF `ACTION_CREATE_DOCUMENT`）。每条文本/图片/文件气泡下方小字显示 `HH:mm` 发送时间。
4. **消息顺序**：`AppSettings.chat_newest_at_bottom` 默认 `true`（下方最新、上方最旧），桌面设置与 Android 设置/SharedPreferences 均可切换，已打开的桌面会话窗口即时同步。
5. **Zone 名称 + Token 双重匹配**：`Hello` 增加 `zone_id = hex(HKDF(zone_name, zone_token).zone_id())`（proto tag 11，向后兼容）；`on_hello` 除比对 `zone_name` 外，还比对 `zone_id`，任一不匹配在 HELLO 阶段直接丢弃，不进入 Handshaking 表、不发挑战；CHALLENGE/ACK MAC 仍作为旧版兜底。新增 `different_zone_name_cannot_discover`、`zone_id_requires_both_name_and_token` 与 `attachment_wire_and_history_format` 测试。
6. **Android UI 仿 QQ 重构**：蓝白主题、蓝色顶栏（版本/权限/设置）、可拖动邻居小球 + QQ 式最近会话列表、全屏聊天页、四栏底部导航、共享浏览/会议/群聊页同步美化；Zone 设置页明确提示名称与 Token 必须完全一致。`BUILD_CODE=20261223m`。

### 11.17 全端提示音（2026-12-23）

**设计取舍**：不引入外部音频素材或 MIDI 解码依赖，改为用 `scripts/gen_sounds.py` 纯数学合成 4 段 44.1kHz/16-bit 单声道 PCM WAV（带柔和起音、指数衰减与尾端淡出，峰值归一化防削波），同时输出到 `crates/lanzone-platform/assets/`（Rust `include_bytes!` 内嵌）与 `android/app/src/main/res/raw/`（Kotlin `MediaPlayer`），双端音色完全一致、零版权风险、APK 仅增约 260 KiB。

1. **音效清单**：`lz_message.wav`（C6→E6 短促双音「叮咚」）、`lz_call.wav`（440+480Hz 双音颤振来电铃，循环）、`lz_video.wav`（D5→G5→C6 明亮上行，视频/会议来电循环）、`lz_transfer.wav`（C5-E5-G5-C6 琶音，传输/下载完成）。
2. **统一事件映射**：`lanzone-ui-api::sound::sound_cue_for_event(&UiEvent)` 返回 `SoundCue::Play(SoundKind)` 或 `StopRingtone`，纯函数供桌面与 UniFFI 共用；仅对入站事件触发（文本/图片/群聊、来电/会议邀请、传输完成/访客上传/拉取下载成功），`CallAccepted/CallStarted/CallEnded/CallRejected` 停止循环铃。
3. **平台播放**：`lanzone-platform::sound` 按音量缩放 PCM 后播放——Windows 使用 WinMM `PlaySoundW(SND_MEMORY|SND_ASYNC[,SND_LOOP])`（静态缓冲先停旧音再替换，避免悬垂）；Linux/macOS 调用 `aplay`/`afplay` 并对循环铃声维护可终止的子进程；Android 侧由 `LanZoneRuntime` 切主线程用 `MediaPlayer.create(R.raw.*)` 播放（循环铃在接听/挂断时释放）。
4. **设置与试听**：桌面 `AppSettings` 新增 `sound_enabled`（默认 true）与 `sound_volume`（默认 0.65），设置面板提供开关与静音/轻柔/标准/响亮四档并即时试听；Android 在 `lanzone_ui` SharedPreferences 持久化同一组设置，Zone 设置页同步提供开关与档位。

验证：`cargo test -p lanzone-platform sound` 2 项通过（WAV 头合法性与音量缩放）、`cargo test -p lanzone-ui-api sound` 1 项通过（全事件映射）；`BUILD_CODE=20261223n`。

### 11.18 v0.5.0：Android 五项缺陷修复与本机全功能联调（2026-12-23）

1. **Android 窗口叠加**：原 `LanZoneApp` 中版本/权限/设置/来电/收文件 5 个 `AlertDialog` 与聊天页、通话面板并行独立判断，导致多窗口叠加。改为单槽模态 `activeModal`（来电 > 收文件 > 用户面板），聊天页/通话面板只在无模态时显示，任意时刻最多一个弹窗加一个全屏层。
2. **Android 语音无声根因**：`liblanzone_uniffi.so` 由 JNA `loadIndirect`（dlopen）加载，不触发 `JNI_OnLoad`，cpal/Oboe 依赖的 `ndk_context::android_context()` 从未初始化（其 `expect` 直接 panic），AudioRecord/AudioTrack 无法打开；且 `AudioNotice` 未在 Kotlin 显示。新增 `crates/lanzone-uniffi/src/android_audio.rs` 导出 `Java_com_lanzone_app_MainActivity_initNativeContext`，由 Kotlin `System.loadLibrary` 后调用，注入 JavaVM 与 Application Context 全局引用；音频焦点改用 `AudioFocusRequest(USAGE_VOICE_COMMUNICATION)`，挂断/拒接/断开统一恢复 `MODE_NORMAL`，音频降级状态以 Toast 可见。
3. **Android 图片发送失败**：SAF/相册 URI 常无扩展名，且手机原图超过 3MB 内联上限；`UiCommand::SendImage` 原仅按扩展名判断。新增 `lanzone_platform::detect_image_format`（魔数识别）与 `prepare_chat_image`（超 3MB 逐级缩放压缩为 JPEG），Kotlin `copyUriToCache` 查询 `DISPLAY_NAME`/`MIME_TYPE` 补全扩展名并预压缩，最终按 MIME 统一文件名扩展名。
4. **Zone 配置持久化与设置入口**：`zoneName/zoneToken/nickname/mode` 原硬编码且不保存，且 `LanZoneClient.start()` 在 `client != null` 时直接返回导致修改后不生效。新增 `ZoneConfig` 持久化到 `lanzone_ui` SharedPreferences，启动时自动入网、修改后 `stop()` 清理状态再真正重启；顶栏常驻醒目「⚙️ 设置」按钮，未入网卡片增加「⚙️ 打开设置」。
5. **全功能联调暴露并修复的底层问题**：`scripts/full_matrix_e2e_test.py` 联调发现 `send_text`/`send_chat_attachment`/`send_group_text`/`send_group_chat_to`/`send_media_signal` 未主动建连（`send_group_chat_to` 原仅调用 `connected_peers()` 假动作），失效链路未被清理，且 `MAX_FRAME_LEN=1MB` 容不下 3MB 图片的 base64 控制帧。修复：统一前置 `ensure_connected`，发送失败时移除失效 link 以便自愈重连，`MAX_FRAME_LEN` 提升至 6MB；新增 CLI `send-image` 子命令。
6. **版本**：workspace、全部 crate、Android `versionName=0.5.0`（`versionCode=5`）、`version.rs` 版次历史与 `BUILD_CODE=20261223o` 统一升至 `0.5.0`。

验证：`cargo check --workspace`、`cargo test --workspace` 44 项全通过、`bash scripts/selftest.sh` 全通过（含 `e2e_test.py` QUIC/TCP、`media_e2e_test.py`、`phase7_e2e_test.py`、`share_e2e_test.py`、`full_matrix_e2e_test.py` → `FULL MATRIX E2E PASS`）。另修复 `lanzone-media` WebRTC 离线测试在 Windows 启动真实 WASAPI 流引起的 `STATUS_ACCESS_VIOLATION`（`MediaConfig.audio_disabled`）。APK `liblanzone_uniffi.so` 导出 `Java_com_lanzone_app_MainActivity_initNativeContext` 且 `DT_NEEDED [libc++_shared.so]` 与 4 个 raw WAV 齐备。

### 11.19 v0.5.0：拒接静默、关窗即断媒体与全端黑名单（2026-12-24）

1. **拒接后提示彻底消失**：新增 `UiEvent::CallDeclined`，由 `UiCommand::RejectCall` 在本地统一派发，命中 `sound_cue_for_event` 的 `StopRingtone`（Windows WinMM `SND_ASYNC|SND_PURGE` 强停循环铃，Android `MediaPlayer.stop/release`）；桌面将该事件与 `CallRejected`/`CallEnded` 一起用于销毁通话窗、清除 `peer.alert`/`attention`、清空聊天会话态与提示，并且不再向聊天记录写入「来电，请在通话窗口接听」这类会残留的提示；新增 `call_declined` 与 `call_opening` 竞态防护，避免异步开窗回调把已拒接的窗口插回界面。对端仍收到 `CallRejected` 并显示「对方拒绝」，只有对方再次发起 `CallInvite` 才重新提示。
2. **关窗即终止语音/视频/屏幕共享（QQ 逻辑）**：`UiCommand::EndCall` 与 `RejectCall` 在 ui-api 层无条件 `drop(screen_capture.take())` 与 `drop(camera_capture.take())`，并向对端发送 `ScreenShareStop`；`LeaveMeeting` 无条件停掉会议屏幕共享与摄像头并广播 `MeetingScreenShare { active: false }`。桌面 `CallWindow::close_window` 对未接听来电统一走 `RejectCall`、对已接通通话走 `EndCall`，去除重复命令；`MeetingWindow` 关闭时记录 `meeting_closed`，`MeetingStateChanged` 不再把已关闭的会议窗口重新打开。Android `rejectCall`/`endCall`/`onCallRejected`/`onCallEnded` 同步 `stopCamera()` + `stopScreenShare()` + `stopRingtone()` + 恢复 `MODE_NORMAL`。
3. **全端黑名单**：桌面已有 `AppSettings.blacklist` + core `set_blacklist` 拦截全部入站控制帧；本轮补齐 Android——UniFFI 新增 `block_peer`/`unblock_peer`/`set_blacklist`，`LanZoneRuntime` 持久化到 `lanzone_ui` 并在启动时写回 core，会话列表右侧 🚫 与设置面板均可拉黑/解除；拉黑同时终止该用户的通话、视频与屏幕共享并停铃；被拉黑方的消息、文件、来电、媒体信令与会议邀请全部静默。
4. **Android 来电主界面化**：删除 `Modal.IncomingCall` AlertDialog，改为全屏 `IncomingCallScreen`（QQ 式头像/昵称/拒绝与接听大按钮），拒绝立即消失，无残留弹窗。
5. **验证**：新增 `sound_cues_match_incoming_events` 的 `declined` 断言与 `media::tests::reject_clears_incoming_and_next_invite_prompts_again`、`end_call_clears_state_and_notifies_peer`；`BUILD_CODE=20261224b`。

## 2026-12-25：白板矢量重绘、同邻居单窗、会议邀请确认与 Android 媒体修复

1. **协同白板重写（`crates/lanzone-desktop/src/whiteboard.rs`）**：放弃 `paint_svg` + sprite atlas 方案（窗口缩放时缓存路径与画布尺寸不一致，导致缩放错位与双端画不出来），改用 GPUI `PathBuilder::stroke(width)` + `window.paint_path(path, rgb(color))` 按画布实际 `Bounds<Pixels>` 实时矢量绘制；笔画坐标与线宽统一归一化 0..1，支持 8 色选择、4 档粗细、橡皮擦（白底加粗线）、清屏；双方按 `peer_seed ^ local_seed` 取不同默认笔色。
2. **同邻居聊天与通话单窗（`chat.rs` / `call.rs` / `board.rs`）**：`ChatWindow` 内嵌 `Entity<CallWindow>`，`board.open_call` 不再 `cx.open_window`，改为 `attach_call`；未建好聊天窗时写入 `pending_calls` 并在异步回调中自动附着；`call_windows` 从 `WindowHandle` 改为 `Entity`，关窗统一发送 `EndCall`/`RejectCall`，彻底消除一堆窗口。
3. **会议邀请显式同意/拒绝**：新增 `MediaSignal::MeetingDecline`、`UiEvent::MeetingInviteDeclined`、`UiCommand::DeclineMeeting`；`CreateMeeting` 只广播邀请不自动建媒体会话，主持人收到 `MeetingJoin` 后才 `coord.invite`；桌面 `render_meeting_invites` 与 Android 全屏 `IncomingMeetingScreen` 提供「拒绝 / 同意加入」，`MeetingInviteDeclined` 映射 `StopRingtone` 并提示邀请人。
4. **Teams / 腾讯会议式会议界面与会议白板**：桌面 `meeting.rs` 与 Android `MeetingTab` 均提供成员摄像头网格、本地摄像头实时画面回灌（`UiEvent::MeetingCameraFrame` / `rt.localCameraFrame`）、共享屏幕大画布 + 成员缩略条、静音、摄像头、共享手机屏幕、白板、离开；会议白板以 `meeting_id` 作为 `session_id`，通过加密 CONTROL 帧同步，与点对点白板隔离。
5. **Android 媒体与体验修复**：聊天补齐表情面板；`CameraStream` 按 `CameraCharacteristics` 自适应选择 ≤640x480 的 JPEG 尺寸并运行时申请 CAMERA，前后摄像头与本地预览正常显示；`ScreenStream` 改 `PixelFormat.RGBA_8888` + 按 `rowStride`/`pixelStride` 安全解包，Android 14+ 前台服务切换 `FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION`，修复选手机共享即崩溃；双方默认笔色按 `nodeId` 区分。

### 20261225b 加固

1. **Windows 托盘右键前台锁**：`win32_tray::show_menu` 在 `TrackPopupMenuEx` 前临时 `ShowWindow(hwnd, SW_SHOWNOACTIVATE)` 并通过 `AttachThreadInput` 附加当前前台线程输入，使 `SetForegroundWindow` 对托盘消息窗口生效，避免右键菜单弹出即消失；结束后 `SW_HIDE` 并 detach。
2. **Android 图片按文件接收时的内联兜底**：`onTransferCompleted` 对落盘图片按 `BitmapFactory` 的 `outMime` 识别、缩放至 1280px 内并压缩为 ≤3MB JPEG 后转 base64，把对应文件卡片就地转换为内联图片消息（并支持多文件追加）；`messages` 内层列表改 `mutableStateListOf`，保证状态更新即时重组。兼容旧版发送方与超限图片。

## 2026-12-26：v0.6.0 Android 权限自检加固与白板坐标修复

1. **Android 权限获取与自检**：`BASE_PERMISSIONS` 启动时一次性申请 `RECORD_AUDIO` 与 `CAMERA`，避免通话途中才弹窗造成无声/黑屏；`MainActivity.ensurePermissions` 改为串行队列（`pendingPermActions` + `permissionInFlight`），修复并发授权请求覆盖前一次回调导致动作丢失；`LanZoneRuntime.startCall`/`acceptCall`/`startCameraInternal` 增加运行时权限二次校验与 `permissionNotice` 提示；`CameraStream.start` 在 `openCamera` 前检查相机权限并给出明确错误。权限管理面板与通话/会议页新增 `PermissionBanner`（显示缺失项、一键授权、跳转系统设置解除「不再询问」），并通过 `permRevision` 触发状态重组。
2. **协同白板坐标与笔画累积修复**：根因是 `canvas_bounds()` 使用硬编码窗口坐标，而 `CallWindow` 已内嵌在 `ChatWindow` 中带有父容器偏移，导致鼠标归一化与 `canvas` 绘制实际 bounds 不一致——笔迹错位、笔画塌缩为一条。新增 `whiteboard::WbBoundsCell`（`Arc<Mutex<Option<Bounds<Pixels>>>>`），由 `canvas` 的 prepaint/paint 回写真实 bounds，`norm_from_event` 与 `paint_strokes` 共用同一份 bounds；`call.rs` 与 `meeting.rs` 同步接入，并新增归一化互逆与笔画累积单元测试。Android `sendStroke` 补上本地笔画写入 `strokes`/`meetingWbStrokes`，修复本端白板无笔迹。
3. **版本**：workspace、`android/app/build.gradle.kts`（`versionName=0.6.0` / `versionCode=6`）、`version.rs` 版次历史与 `BUILD_CODE=20261226a`、README 统一升至 `0.6.0`。

## 2026-12-26：v0.6.1 会议语音握手修复、Android 14+ 投屏加固与布局自适应

1. **会议默认语音不生效（`crates/lanzone-ui-api/src/lib.rs`）**：根因是 `MediaSignalReceived` 中会议成员自动接听 (`coord.accept_call`) 写在 `coord.on_signal` 之前，此时 `incoming_invites` 尚未登记，`accept_call` 因找不到待接听来电而失败，随后的 CallAccept 永远不会发出，双方停在邀请态、无 Offer/Answer，会议没有任何声音。改为先 `on_signal` 再自动接听。
2. **会议成员互相同时邀请的碰撞（`crates/lanzone-ui-api/src/media.rs`）**：`JoinMeeting` 会让加入者对全体成员 `invite`，主持人收到 `MeetingJoin` 也对加入者 `invite`，双向 `CallInvite` 交叉时原逻辑双方都清掉 `outgoing_invites` 并各自插入 `incoming_invites`，之后各自的 `CallAccept` 到达时都找不到匹配的主叫邀请，握手死锁。新增按节点 ID 决胜：ID 较大的一方放弃自己的主叫、改接对方邀请；ID 较小的一方保持主叫并忽略来邀。同时为会议成员屏蔽 `CallAccepted` / `CallEnded` 等普通通话 UI 事件，避免会议握手时误弹「已接听/已挂断」。新增 `meeting_mutual_invites_resolve_and_auto_accept_connects_media` 测试（离线音频、真实 Offer/Answer，断言双方都进入会话态）。
3. **Android 14+ 屏幕共享必现失败（`android/.../DeviceMedia.kt`）**：targetSdk 35 下 `MediaProjection.createVirtualDisplay` 要求先 `registerCallback`，否则抛 `IllegalStateException`（表现为选完手机后共享启动失败/退出）。`ScreenStream` 新增 `projectionCallback`（`onStop` 时释放 VirtualDisplay/ImageReader 并通知上层停发帧），在 `createVirtualDisplay` 之前注册；`LanZoneRuntime` 收到空帧时清理状态并通知主持人停止共享。
4. **Android 白板工具条与会议页布局（`MainActivity.kt`）**：`WhiteboardTools` 第二行原为 4 个 `FilterChip` + 3 个 `TextButton` 固定一行，窄屏被挤出屏幕；改为紧凑胶囊按钮 + 横向滚动。`MeetingTab` 在已入会分支去掉重复的 `statusBarsPadding`/`navigationBarsPadding` 与外层 14dp 浅色内边距，会议深色背景铺满内容区，画面与网格获得更多空间。
5. **版本**：workspace、`android/app/build.gradle.kts`（`versionName=0.6.1` / `versionCode=7`）、`version.rs` 版次历史与 `BUILD_CODE=20261226b`、README 统一升至 `0.6.1`。
