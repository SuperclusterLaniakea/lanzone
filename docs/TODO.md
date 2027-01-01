# LanZone 待办清单

> 生成时间：2027-01-01 · 基于当前 v0.6.1（build 20261226b）代码审查  
> 优先级：P0 立即做 → P1 短期 → P2 中期 → P3 规划项

## P0 · 立即完善（工程合规与可构建性）

- [ ] **补 LICENSE 文件**
  - README 与 `Cargo.toml` 已声明 Apache-2.0，但根目录无许可证文本
  - 验收：仓库根目录存在 `LICENSE`（Apache-2.0 全文）
- [ ] **补全 Gradle Wrapper**
  - 现状：只有 `android/gradle/wrapper/gradle-wrapper.properties`，缺 `gradlew`、`gradlew.bat`、`gradle-wrapper.jar`
  - 验收：clone 后在 `android/` 下直接 `./gradlew assembleDebug` 可构建（不依赖 `.tools/gradle-8.9`）
- [ ] **剥离仓库与发布物中的局域网隐私**
  - `docs/screenshots/` 中的截图含本机 IP `192.168.3.88`、Zone ID、邻居昵称
  - 方案：打码重制截图并重新提交；或换演示环境重拍
  - 验收：公开仓库中不再出现真实 IP / Zone ID / 设备昵称

## P1 · 短期（用户感知最强的功能与发布质量）

- [ ] **断点续传 + 传输暂停/取消**（Phase 2 遗留）
  - 分片流式写入已具备，需补：分片落盘状态记录、Range 续传协议帧、UI 暂停/继续/取消
  - 验收：传输 1GB 文件中断网络后重连可续传；E2E 测试覆盖
- [ ] **手动添加 IP 兜底发现**
  - 现状：仅 UDP 广播发现，禁广播网络下无法互见
  - 方案：设置页「手动添加邻居 (IP:端口)」→ 直接触发挑战握手；mDNS 可后置
  - 验收：关闭组播的模拟网络下，手动添加后完成认证并互通
- [ ] **Android release 签名**
  - 现状：APK 为 debug 签名，无 signingConfig
  - 方案：生成自有 keystore（不入库，路径走 `local.properties`），`build-android.sh` 出签名包
  - 验收：Release 页 APK 为 release 签名，可覆盖安装升级
- [ ] **GitHub Actions CI**
  - 任务：`cargo check` + `cargo test --workspace` + `scripts/selftest.sh`（Windows runner），Android 构建任务可选
  - 验收：每次 push 自动回归，badge 进 README
- [ ] **桌面端崩溃报告与日志分级**
  - 现状：Android 已有崩溃落盘，桌面端无统一 panic hook
  - 验收：桌面崩溃写 `LanZoneData/logs/`，设置里可开/关详细日志

## P2 · 中期（体验与安全加固）

- [ ] **视频接入 WebRTC RTP 轨道**
  - 现状：摄像头 JPEG 走加密控制帧，帧率/清晰度/带宽自适应受限
  - 方案：str0m 视频 track + H264/VP8 硬件编码路径，控制帧仅保留信令
- [ ] **选举中继转发媒体**
  - 现状：中继只转发控制/白板广播，RTP 仍纯 Mesh
  - 方案：>4 人会议时媒体 RTP 经中继节点转发
- [ ] **配置加密存储**
  - 现状：`settings.json` 明文存 Zone Token 与 `db_password`（默认 "LanZone"）；Android 存 SharedPreferences 明文
  - 方案：Windows DPAPI / Android Keystore 派生密钥加密；首次启动强制修改默认密码
  - 验收：程序目录泄露无法直接解密聊天库
- [ ] **Linux 屏幕共享后端**
  - 方案：PipeWire 采集接入现有 WGC/GDI 抽象层
- [ ] **Windows 安装器与代码签名**
  - 方案：MSIX 或 Inno Setup 打包；有条件时加 Authenticode 签名，解决 SmartScreen 拦截
- [ ] **P2P 升级闭环 UI**
  - 现状：`publish-upgrade` 命令与 SHA-256 清单已有，缺客户端「检测→校验→应用→重启」流程
- [ ] **集成测试迁移**
  - `tests/` 目录为空，E2E 依赖本机 Python；迁入 `cargo test` 集成测试或 CI 化 Python 步骤

## P3 · 规划项（二期评估）

- [ ] **mDNS 发现**（与手动 IP 兜底配合，`_lanzone._tcp`）
- [ ] **Parallax（GPUI on Android）评估**：统一两端 UI，减少 Compose 壳的重复维护
- [ ] **界面多语言（i18n）**：当前全中文
- [ ] **实机验证欠账**：桌面空载内存 <80MB、ARM64 Linux 交叉编译、Linux 托盘自启
- [ ] **媒体库二期**：缩略图索引、系统播放器深度集成
- [ ] **聊天记录导出/备份**：`LanZoneData` 迁移与恢复工具

## 已完成（无需再排期）

- [x] 源码推送 GitHub（main · a1216e4 · 342 文件，无编译/隐私/临时文件）
- [x] GitHub Release v0.6.1（Windows exe ×2、Android APK、Windows zip）
- [x] README 含界面截图与功能说明
