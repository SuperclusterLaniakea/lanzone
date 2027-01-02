# LanZone

[![CI](https://github.com/SuperclusterLaniakea/lanzone/actions/workflows/ci.yml/badge.svg)](https://github.com/SuperclusterLaniakea/lanzone/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)

> 无服务器、纯 P2P 的局域网文件分享与协作软件。  
> 覆盖 Windows / Linux / ARM / Android，桌面端 Rust + GPUI，Android 端 Jetpack Compose + UniFFI。

当前版本：**v0.6.1**（Build 20261226b） · 许可证：Apache-2.0

LanZone 对标飞秋 / QQ / Teams：同一局域网内填入相同的 **Zone 名称 + Zone Token** 即可互相发现，之后**不依赖任何中心服务器、账号或外网**。聊天、文件/文件夹传输、音视频通话、多人会议、屏幕共享、协同白板、群聊与广播全部在客户端之间直连完成。

---

## 功能特性

| 模块 | 能力 |
|---|---|
| Zone 与安全 | Zone 名称 + Token 双重校验（`zone_salt = SHA256(name)`，`zone_key = HKDF-SHA256(token, salt)`），`Hello` 携带 `zone_id`，任一不匹配握手前即丢弃；Token 永不明文传输 |
| 发现 | UDP 45730 广播发现 + 多网卡选择 + 二维码 / 手动 IP 兜底 |
| 传输 | QUIC（quinn，TLS 1.3 + 证书指纹绑定）为主，TCP + Ed25519 / AES-GCM 回退；文件流式分片落盘、SHA-256 校验、限速、同名不覆盖、文件夹按清单逐文件传输 |
| 聊天 | 文字、表情、内联图片（按魔数识别、超限自动压缩）、文件/文件夹传输卡片、发送时间、消息顺序可切换；同一邻居的聊天与音视频合并为单窗口；指定成员群聊与全员广播分离 |
| 音视频 | WebRTC P2P 语音/视频通话、前后摄像头切换、多摄像头切换；来电响铃、同意/拒绝、拒接后静默、拉黑同时结束会话 |
| 多人会议 | Teams / 腾讯会议式布局：成员摄像头网格、共享大画布、静音、摄像头、共享手机屏幕、协同白板、离开；会议邀请需显式同意/拒绝，成员默认自动建立语音 |
| 协同白板 | GPUI 矢量实时绘制（`PathBuilder::stroke` + `paint_path`），输入与绘制共用画布真实 bounds，缩放/内嵌窗口下不偏移；8 色、4 档粗细、橡皮擦、清屏，双方默认笔色不同 |
| 屏幕共享 | 桌面窗口/屏幕采集，Android MediaProjection（480p 限制、RGBA stride 安全解包）；720P / 1080P / 1440P / 2K 与 15 / 30 帧预设 |
| 文件与共享 | 共享目录逐级浏览与拉取式下载（`ListDir` / `RequestFile`）、媒体库、访客二维码限时上传通道、断线重连 |
| 系统集成 | Windows 托盘（自建 Win32 消息窗口 + `Shell_NotifyIcon`，右键菜单稳定）、开机自启/最小化到托盘、无控制台黑窗；全端提示音（消息、来电循环铃、传输完成），音量与开关可调 |
| 本地数据 | 程序目录 `LanZoneData/` 下加密 SQLite（历史与设置）、按对方昵称归档 `received/<昵称>/`、设备身份跨机持久化 |
| 版本管理 | 程序内版本说明与版次记录、P2P 升级包分发（SHA-256 校验） |

---

## 界面截图

> 截图取自 Windows 桌面端 v0.6.1 实机运行（深色主题，局域网内已发现一台在线邻居）。应用图标位于 `assets/icon/`（16–1024 px PNG、`lanzone.ico`、`lanzone.svg`）；Android 端沿用同构的蓝白 QQ 式布局：顶部栏、可拖动小球与最近会话、全屏聊天页、底部四栏导航与权限自检条。

### 主界面 · 邻居广场（泡泡视图）

![LanZone 桌面端主界面](docs/screenshots/main.png)

- **左侧图标导航**：消息、会议、媒体、访客、诊断、设置、版本；左下角显示当前 Zone 与在线身份。
- **中间栏**：群聊（新群聊、全员广播）与最近联系人，点击即可打开会话。
- **右侧泡泡广场**：同一 Zone 的在线邻居以呼吸小球呈现，位置可拖动并记忆；顶部支持搜索邻居、切换「泡泡 / 列表」视图。
- **底部状态栏**：当前 Zone ID、发现网卡地址，以及操作提示：双击小球对话、右键小球快捷功能、拖文件到小球发送、单击右下角托盘唤出。

### 邻居列表视图

![邻居列表视图](docs/screenshots/neighbors.png)

在「列表」视图下，在线邻居按分组展示昵称、在线状态与平台，右侧「对话」按钮直接进入会话，适合邻居较多时快速查找。

### 单聊窗口 · 消息 / 文件 / 音视频入口

![聊天窗口](docs/screenshots/chat.png)

聊天与音视频合并为同一窗口：标题栏显示对方昵称、在线状态与 `node_id`；消息区支持文本、表情、内联图片、文件传输卡片（可另存为）并带发送时间；底部为输入框与表情/发送按钮，工具栏可一键发起**文件、文件夹、截图、语音、视频、举手**。关闭窗口即结束该会话的媒体。

### 群聊管理

![群聊管理](docs/screenshots/group.png)

群聊仅对指定成员投递，不广播到整个 Zone：可新建/改名/解散群聊、从在线邻居中添加或移除成员，也可以把邻居小球直接拖到左下角投放区连续拉人；下方输入框用于在群内发送消息。

### 多人会议

![多人会议发起页](docs/screenshots/meeting.png)

会议页可填写会议主题、勾选在线成员后发起多人会议，也可接收/拒绝他人邀请。进入会议后为 Teams / 腾讯会议式布局：成员摄像头网格、共享屏幕大画布、静音/摄像头/共享屏幕/协同白板/离开工具栏，成员默认自动建立语音。

### 访客二维码上传

![访客二维码](docs/screenshots/guest.png)

点击开启 5 分钟访客通道后生成本地二维码与访问地址：手机与电脑连同一 Wi-Fi，扫码即可在浏览器向本机上传文件，访客无需知晓 Zone Token；支持复制网址、手动关闭与超时自动失效。

### 设置与版本说明

![设置面板](docs/screenshots/settings.png)

![版本说明](docs/screenshots/version.png)

- **设置**：数据目录与 AES-256-GCM 加密 SQLite、会话排序（智能 / 在线 / 最近聊天 / 名称）、消息顺序（QQ 式下方最新 / 上方最新）、提示音开关与音量预设（静音 / 轻柔 / 标准 / 响亮）；向下滚动还有 Zone 名称与 Token、接收策略、传输限速、网络接口、主题、开机自启等。
- **版本说明**：展示当前版本与构建号（v0.6.1 · build 20261226b）及逐版本更新日志，同时作为 P2P 升级分发的清单来源。

---

## 仓库结构

```
LanZone/
├── Cargo.toml                  # workspace、统一依赖与版本（0.6.1）
├── crates/
│   ├── lanzone-proto/          # Protobuf 消息、帧头、常量、能力位
│   ├── lanzone-crypto/         # Ed25519、HKDF、HMAC、ZoneKey、证书
│   ├── lanzone-discovery/      # UDP 45730 广播、挑战握手、PeerTable
│   ├── lanzone-transport/      # QUIC（quinn）/ TCP 回退、分片流
│   ├── lanzone-media/          # WebRTC 媒体、音频、录制
│   ├── lanzone-core/           # ZoneService、接收策略、SQLite、媒体库、访客、升级
│   ├── lanzone-ui-api/         # UiCommand / UiEvent、MediaCoordinator、版本与提示音
│   ├── lanzone-platform/       # 托盘、对话框、摄像头/屏幕采集、系统提示音
│   ├── lanzone-desktop/        # GPUI 界面：小球、聊天、通话、会议、白板
│   ├── lanzone-cli/            # 命令行验收与诊断工具
│   └── lanzone-uniffi/         # UniFFI 绑定，供 Android 复用 Rust core
├── android/                    # Kotlin Compose 壳（minSdk 26 / targetSdk 35）
├── assets/                     # 品牌图标与提示音资源
├── docs/                       # ARCHITECTURE.md、IMPLEMENTATION_PLAN.md、MEDIA_POC.md
├── scripts/                    # 构建、打包、交叉编译、端到端测试
├── dist/                       # 已打包产物（git 忽略）
└── third_party/                # GPUI 0.3.0 stable 工具链本地补丁
```

分层依赖方向：`ui-api` ← 界面（desktop / Android）→ `core` → `proto` / `crypto` / `discovery` / `transport` / `media`；界面层不直接触碰传输与协议细节。

---

## 快速开始

### 1. 桌面端（Windows）

直接运行 `dist/lanzone-desktop-0.6.1-20261226b.exe`：

1. 首次启动设置 **Zone 名称**、**Zone Token**（可修改本机昵称与保存目录）；
2. 局域网内其他设备填写**完全相同**的名称与 Token 后自动互见；
3. 双击浮动小球或右键邻居 → 打开聊天 / 发起语音 / 视频 / 发送文件；
4. 托盘右键：显示/隐藏、在线状态、设置、版本说明、登出、退出。

> 若多网卡环境互相看不到，在设置中选择正确的局域网网卡，或用「网络诊断 / 二维码」兜底。防火墙首次运行需放行专用网络。

### 2. 命令行（验收与诊断）

```bash
# 扫描并加入 Zone
lanzone-cli discover --name LanZone --token <token> --once 5

# 启动服务并向邻居发文本 / 文件
lanzone-cli serve   --name LanZone --token <token> --share ./shared
lanzone-cli send-text --name LanZone --token <token> --peer <node_id> --text "hello"
lanzone-cli send-path --name LanZone --token <token> --peer <node_id> --path ./a.bin

# 网络排查：打印网卡、广播目标、Zone ID 并监听邻居
lanzone-cli net-check --name LanZone --token <token>
```

其余子命令：`send-image`、`call`、`guest`、`media-lib`、`net-check`、`diagnostics`、`share-browse`、`share-request`、`rate-limit`、`publish-upgrade`，完整参数见 `lanzone-cli --help`。

### 3. Android

安装 `dist/lanzone-android-arm64-v8a-0.6.1-20261226b.apk`（arm64-v8a，Android 8.0+）：

1. 首次启动按提示授予麦克风、相机、通知权限（可一键授权；若选过「不再询问」会引导到系统设置）；
2. 在「我的 → 设置」填写与桌面端一致的 Zone 名称与 Token，保存后重启加入；
3. 支持聊天/表情/内联图片、语音视频通话（前后摄像头切换）、多人会议（同意/拒绝邀请页）、会议白板、共享手机屏幕。

---

## 从源码构建

前置：Rust stable（`rust-toolchain.toml` 固定 stable 通道）；Windows 需 MSVC 工具链，Linux 需 GTK3 等系统库；Android 需 Android SDK 35、NDK 27 与 JDK 17。

```bash
# Windows（x86_64-pc-windows-msvc / aarch64-pc-windows-msvc）
bash scripts/build-win.sh

# Linux x86_64
bash scripts/build-linux.sh

# Linux ARM64 交叉编译
bash scripts/build-arm.sh aarch64-unknown-linux-gnu

# Android（生成 UniFFI Kotlin 绑定 → 交叉编译 .so → Gradle 打包 APK）
bash scripts/build-android.sh aarch64-linux-android

# 仅编译检查
cargo check --workspace
```

产物通过 `scripts/package.sh` 汇总到 `target/.../release` 或 `dist/`。

> `third_party/gpui` 与 `gpui-macros` 是 GPUI 0.3.0 在 stable Rust 上的最小补丁（替换 `str::trim_prefix` 与 `mem::DropGuard`），已在根 `Cargo.toml` 的 `[patch.crates-io]` 中启用。

---

## 测试

```bash
# 单元测试 + 全部端到端测试（QUIC/TCP、WebRTC、Phase7、共享、全矩阵）
bash scripts/selftest.sh

# 仅单元/集成测试
cargo test --workspace
```

当前基线：`cargo test --workspace` 50 项通过；`scripts/selftest.sh` 全通过（含 `SHARE E2E PASS`、`FULL MATRIX E2E PASS`）。  
托盘右键、真机摄像头、Android 屏幕共享等依赖真实设备/系统交互的能力，以代码级与构建级验证为准，需真机确认。

---

## 协议与默认端口

| 项目 | 值 |
|---|---|
| 发现（UDP 广播） | 45730 |
| 数据与信令（QUIC / TCP） | 45731 |
| Zone 密钥派生 | `zone_salt = SHA256(networkname)`；`zone_key = HKDF-SHA256(networktoken, salt, "lanzone-v1")` |
| Zone 隔离 | `Hello.zone_id` 同时校验名称与 Token 派生结果，不匹配直接丢弃 |
| 设备身份 | Ed25519 密钥对，证书指纹绑定 `node_id`，防中间人 |

详细协议、帧格式、信令状态机与媒体流程见 [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)。

---

## 文档

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — 分层架构、协议、安全、平台矩阵与逐版本实施记录
- [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md) — Phase 0–7 分步计划与验收标准
- [docs/MEDIA_POC.md](docs/MEDIA_POC.md) — 音视频链路验证记录

---

## 安全与隐私

- 无中心服务器，无账号体系，不向任何外部地址上报数据；
- 局域网内按 Zone 隔离，控制帧与业务数据全程加密；
- 接收文件做路径归一化（`SafeJoin`）防目录穿越，同名不覆盖；
- 本地历史与设置保存在 `LanZoneData/` 的 SQLite 中；共享目录浏览严格限定在已发布根目录内。

---

## 已知限制

- 组播/广播被路由器或防火墙抑制时，需借助二维码、手动 IP 或指定网卡；
- 多人会议为纯 P2P 架构，适合小规模（建议 ≤ 12 人），更大规模需选举式中继；
- 无自动更新，升级通过 P2P 升级包分发或手动替换安装包。

---

## 许可证

Apache-2.0
