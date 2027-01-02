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

- [x] **视频接入 WebRTC RTP 轨道**（2027-01-02 · commit 7e9ac78）
  - str0m 帧级 API：Offer/Answer 增加 Video m-line，H264 帧由 str0m 打包 RTP（90kHz/30fps/60帧IDR）
  - OpenH264 软编软解（纯 C 源码随 cargo 构建）：JPEG → YUV420 → H264；接收端解码回 JPEG 复用现有显示路径
  - 控制信令不再携带 JPEG b64；Windows MSVC 主线程栈提升至 16MB（OpenH264 大栈帧）
  - 待办：会议摄像头（MeetingCameraFrame）切 RTP、中继视频帧转发、硬件编码路径
- [x] **选举中继转发媒体**（2027-01-02 · commit b7ccb1c）
  - >4 人会议自动切换 ElectedRelay 拓扑（node_id 字典序最小当选，确定性一致）
  - 非中继成员只与中继直连；当选中继广播 RelayElected（变化时才重发）
  - 中继音频经 DataChannel（0xA1 前缀）转发给其他成员，接收端本地播放
- [x] **配置加密存储**（2027-01-02）
  - Windows DPAPI 透明加解密 `lzenc1:` 前缀；聊天库 SQLCipher rekey 迁移；默认口令警示条 + 一键随机化
  - 待办：Android Keystore 派生密钥（P2-1 遗留）
- [x] **Linux 屏幕共享后端**（2027-01-02 · commit 76654da）
  - X11 XGetImage 采集后端（x11-dl 运行时 dlopen，无 X11 环境优雅降级），WSL2 cargo check 验证
  - 待办：Wayland 原生 PipeWire 采集（XWayland 会话已可用）
- [x] **Windows 安装器与代码签名**（2027-01-02）
  - Inno Setup 安装器（`packaging/lanzone.iss` + `scripts/package-installer.sh`）；Authenticode 签名待有证书时加
- [x] **P2P 升级闭环 UI**（2027-01-02）
  - 桌面设置页「校验并应用」：SHA-256 校验 + `<exe>.new` + 分离脚本替换重启
- [x] **集成测试迁移**（2027-01-02）
  - `crates/lanzone-cli/tests/cli_smoke.rs`；Python E2E 已挂载 `scripts/selftest.sh`（8 PASS）

## P3 · 规划项（二期评估）

- [x] **mDNS 发现**（2027-01-02）：`_lanzone._tcp` via mdns-sd，接口收敛 + TXT zone_id 过滤，与单播兜底共存
- [ ] **Parallax（GPUI on Android）评估**：统一两端 UI，减少 Compose 壳的重复维护
- [ ] **界面多语言（i18n）**：当前全中文
- [ ] **实机验证欠账**：桌面空载内存 <80MB（已实测启动）、ARM64 Linux 交叉编译、Linux 托盘自启
- [ ] **媒体库二期**：缩略图索引（image 重依赖暂缓）、系统播放器深度集成
- [x] **聊天记录导出/备份**（2027-01-02）：CLI `chat export/import` JSON 备份 + `export_all`/`import_records` 往返测试

## 已完成（无需再排期）

- [x] 源码推送 GitHub（main · a1216e4 · 342 文件，无编译/隐私/临时文件）
- [x] GitHub Release v0.6.1（Windows exe ×2、Android APK、Windows zip）
- [x] README 含界面截图与功能说明
- [x] P0 三项：LICENSE、Gradle Wrapper、截图隐私打码（32aa940）
- [x] P1 五项：断点续传/暂停取消、手动 IP 兜底、release 签名、CI、崩溃报告（e2915f7 → 当前）
- [x] P2 七项 + P3-1 mDNS、P3-3 聊天备份（2df4e81 → 7e9ac78，2027-01-02）
