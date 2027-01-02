# LanZone 待办清单

> 生成时间：2027-01-01 · 基于当前 v0.6.1（build 20261226b）代码审查  
> 优先级：P0 立即做 → P1 短期 → P2 中期 → P3 规划项  
> 更新：2027-01-02 · P0 与 P1 全部完成，详见文末「已完成」

## P0 · 立即完善（工程合规与可构建性）

- [x] **补 LICENSE 文件**（2027-01-01）
  - 仓库根目录已添加 Apache-2.0 全文
- [x] **补全 Gradle Wrapper**（2027-01-01）
  - `gradlew`、`gradlew.bat`、`gradle-wrapper.jar` 已入库，clone 后可直接构建
- [x] **剥离仓库与发布物中的局域网隐私**（2027-01-01）
  - 截图状态栏/URL/node_id/二维码已打码或替换占位内容

## P1 · 短期（用户感知最强的功能与发布质量）

- [x] **断点续传 + 传输暂停/取消**（2027-01-02 · commit e2915f7）
  - 接收方 `Decision.resume_offset` 携带断点偏移，发送端 seek 续传；残留完整且 SHA-256 一致时秒传跳过
  - 桌面传输条新增暂停/继续/取消，Android 传输 HUD 同步
  - 单元测试 + `scripts/resume_e2e_test.py`（偏移续传、秒传、SHA 校验）已挂载 selftest
- [x] **手动添加 IP 兜底发现**（2027-01-02 · commit 2df4e81）
  - 发现层 HELLO/CHALLENGE/ACK 补齐对源地址单播；CLI `add-peer` 与 `serve --manual`；桌面设置页「手动邻居」区块；UniFFI `addManualPeer`
  - 修复 on_challenge 写锁内读锁死锁
  - `scripts/manual_peer_e2e_test.py`（单播认证 + 错误 Token 拒绝）已挂载 selftest
- [x] **Android release 签名**（2027-01-02）
  - `signingConfig` 从 `local.properties`/环境变量读取，keystore 不入库（`*.jks` 已忽略）
  - apksigner 验证通过；无签名配置时自动回退 debug 签名，CI 构建不受影响
- [x] **GitHub Actions CI**（2027-01-02）
  - `.github/workflows/ci.yml`：Rust check/test/clippy + Android assembleDebug；README 已加 badge
- [x] **桌面端崩溃报告与日志分级**（2027-01-02）
  - panic hook 写 `<save_root>/logs/crash-<时间戳>.log`（含位置/消息/线程/堆栈），保留最近 10 份
  - 设置页「诊断 → 详细日志」开关，开启后日志级别 debug（重启生效）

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
- [x] P0 三项：LICENSE、Gradle Wrapper、截图隐私打码（32aa940）
- [x] P1 五项：断点续传/暂停取消、手动 IP 兜底、release 签名、CI、崩溃报告（e2915f7 → 当前）
