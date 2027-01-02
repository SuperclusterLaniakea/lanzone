# Parallax（GPUI on Android）评估报告

> 生成时间：2027-01-02 · 基于 v0.6.1 代码现状 · 结论先行：**不建议在 v0.6.x 采用，保留为二期观察项**

## 1. 背景

LanZone 桌面端用 GPUI（Zed 分支，`third_party/gpui` 本地 fork），Android 端用 Compose 壳 + UniFFI 绑定（`crates/lanzone-uniffi`）。
两端 UI 逻辑重复维护：传输 HUD、通话/会议界面、白板控制条在两端各写一遍。
Parallax 是 GPUI 的 Android 后端方向（GPUI 官方路线图曾提及），若成熟可让桌面 UI 直接跑在 Android 上，删除 Compose 壳。

## 2. 现状盘点（迁移面）

| 模块 | 行数 | 迁移难度 | 说明 |
|---|---|---|---|
| board.rs | 4232 | 高 | 主界面，大量桌面交互假设（右键、悬浮窗、多窗口） |
| call.rs | 1018 | 中 | 通话窗口，视频/音频渲染 |
| panel.rs / sidebar.rs / text_input.rs | 2043 | 中 | 通用控件，触屏适配需重做手势层 |
| meeting.rs / whiteboard.rs | 2342 | 中 | 白板画布反而适合触屏 |
| theme.rs | 309 | 低 | 颜色/排版体系可直接复用 |
| 合计 | ~9950 | — | 全部需要触屏化审查 |

Android 现有资产：UniFFI 绑定（`lanzone-uniffi`，29 个事件/命令）、Compose 壳（7 个 Kotlin 文件）、release 签名链路。

## 3. 关键风险

1. **GPUI Android 后端未发布**：本仓库 fork（third_party/gpui）无 Android target 支持；
   Linux 交叉编译已被 wayland-sys 阻塞（P2-5 验证期间实测），Android target 阻塞点只会更多。
2. **平台能力缺口**：GPUI 无 Android 生命周期模型（onPause/Resume）、无系统返回键处理、
   无软键盘 IME 集成、无移动端 GPU 驱动适配（Adreno/Mali 的 surface 管理）。
3. **迁移量约 1 万行 UI 代码**：全部要触屏化改造（右键菜单、窗口模型、文本输入），
   相当于重写一遍桌面 UI；Compose 壳目前仅 7 个文件、不足 2000 行。
4. **收益不对称**：当前重复维护的只有「传输 HUD + 通话控制」两小块；
   为此引入整条新渲染栈风险，替换收益远小于成本。

## 4. 结论与建议

- **v0.6.x 维持 Compose + UniFFI**：绑定点稳定、包体小、签名/CI 链路已通。
- **减少重复的替代路径**（低风险、可立刻做）：
  - 会议/通话的状态机继续下沉到 lanzone-core / lanzone-ui-api，两端 UI 只消费 UiEvent；
  - 白板协议已在信令层统一，两端渲染各自实现即可，无需统一。
- **重新评估触发条件**（满足其一再立项）：
  1. GPUI 官方发布 Android 后端并进入 stable；
  2. Compose 壳维护成本显著上升（新增大功能需要两端重复实现）；
  3. 产品需要 Android 桌面小组件/悬浮窗等 GPUI 不擅长的能力之外的深度定制。

## 5. 若立项的工作分解（预估）

1. GPUI Android surface 集成（NDK + GPU Activity）—— 4~6 周，风险最高
2. 生命周期/IME/返回键桥接 —— 2 周
3. 触屏手势层重写（text_input/panel/sidebar）—— 3 周
4. board.rs 主界面移动布局 —— 4 周
5. 构建链：Android target 的 cargo-ndk + so 打包 —— 2 周
6. 全量回归 —— 2 周

合计约 17 周（单人全职），对应 v0.7+ 独立里程碑。
