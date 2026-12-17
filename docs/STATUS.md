# Bilidown Rust — 当前状态与待办（2026-12-16）

Bilibili 视频下载器，原 Bilidown（C#/.NET，已停更）的 Rust + Tauri 重制版。
纯 Rust workspace（8 crates）+ Vue3/Vite + Tauri 2 GUI，Windows x64 绿色版。

## ✅ 已完成（v0.1.0）

### 后端（8 crates，139 单元测试全过）
- `bili-core`：BV/av 解析、WBI 签名、配置（portable 优先）、命名模板、下载计划（单P/分P/合集）
- `bili-api`：gRPC + Web API 双通道、buvid3/4 指纹、扫码登录（qrcode SVG）、登录态（cookie + save_robust）
- `bili-content`：弹幕(xml)、字幕、封面、NFO、HTTP 流下载
- `bili-store`：下载历史 jsonl（portable，exe 同目录）
- `bili-task`：任务队列与并发
- `downloader`：DASH 分段下载（并发分片+断点续传）+ ffmpeg mux 合成
- `bili-cli`：命令行全功能（parse/download/login/download-all）
- `src-tauri` GUI 后端：17 个 Tauri 命令（parse_video / download_start / login_* / settings / history_*）

### GUI（Vue3 + Tauri 2 WebView2）
- 下载页：粘贴 BV/链接 → 解析卡片（标题/UP/封面/时长）→ 分P/合集列表 → 画质选择（1080P/720P/…按登录态）→ 下载
- 任务页：实时进度（Rust poll_loop 事件驱动推 dl-snap，终态毫秒级送达）
- 账号页：扫码登录 / 登录态显示 / 退出
- 设置页：配置项查看与修改
- 已下载页：历史列表 + 导出/导入 + 打开目录
- **组件化（v0.1.2）**：App.vue 只留外壳（顶栏 tab + 全局样式 + 通知条）；页面逻辑拆分到
  `gui/src/components/`（DownloadPage / TasksPage / LoginPage / SettingsPage / HistoryPage），
  共享类型在 `gui/src/types.ts`，工具与全局任务状态在 `gui/src/shared.ts`；
  子页通过 defineExpose 暴露刷新函数，App 在 switchTab 时按需调用。
  vue-tsc + vite build 全绿（86.97 kB js / 5.27 kB css）。

### 打包（tools/package.ps1）
- release\BilidownRust-v0.1.0-windows-x64\：bilidown-gui.exe 14.3MB + bili-cli.exe 8.5MB + ffmpeg.exe 220MB + README
- 绿色版验证通过：发布目录直接启动，UI 完整渲染，history.jsonl 落 exe 同目录
- zip 94.2MB

### 端到端验证
- 自动化点击下载三次成功（3 秒落盘 6.9MB mp4）
- history.jsonl 按 vid 去重（符合设计）

## ⚠️ 已知问题（待修复）

1. ~~任务页终态 UI 刷新~~ **已修复（v0.1.1）**：poll_loop 从纯定时器（活跃 300ms/空闲 2s）改为事件驱动 —— `TaskQueue::changed()`（Notify）+ 500ms 心跳兜底 + 快照去重，终态毫秒级送达；用户反馈的"进度不动、切 tab 才见完成"根因即空闲期 2s 推送延迟。
2. **登录态画质上限依赖 cookie**：未登录只能 480P/360P；登录后 1080P 需要 PHPSESSID 有效。大会员画质（4K/HDR/Dolby）未实现 accept_quality 全量枚举。
3. **合集/分P 大列表性能**：解析 100+P 的合集时一次返回全部 PlanDto，无分页/懒加载，GUI 可能卡顿。
4. **ffmpeg 220MB 随包**：体积大。可选方案：下载时按需获取 / 用 ffmpeg-sys 静态裁剪 / 提供不含 ffmpeg 的精简包。
5. **GUI 错误提示裸文本**：下载失败/解析失败只显示 error message，无重试按钮与错误分类。

## 📋 原版 Bilidown 有、本版尚未实现的功能

- [ ] 弹幕下载转换（Bilibili 原版可单独下弹幕 xml/ass）——bili-content 已有 danmaku.rs，GUI 未暴露入口
- [ ] 音频单独下载（原版支持 mp3 提取）
- [ ] 批量解析（一次贴多个链接）
- [ ] 下载队列优先级/暂停/恢复（bili-task 有队列但 GUI 无操作按钮）
- [ ] 更新检查（bili-api 有 update.rs 骨架，GUI 无检查入口）
- [ ] 多语言/深色模式

## 🚀 优化建议（按优先级）

1. **P0 真机复测任务页终态** + 修掉任何终态刷新 bug → v0.1.1
2. **P1 错误处理**：GUI 全局 toast/重试；download_start 失败回滚任务状态
3. **P1 下载限速/并发设置**：settings 加 max_concurrent / speed_limit，downloader 已预留
4. **P2 ffmpeg 裁剪**：只保留 demux/mux 所需 codec，目标 <50MB；或首次运行提示下载
5. **P2 弹幕/字幕 GUI 入口**：bili-content 已就绪，解析卡片加"附加内容"勾选
6. **P3 CI**：GitHub Actions 跑 cargo test --workspace + GUI 构建产物上传
7. **P3 自动更新**：tauri-plugin-updater 或自建 update.rs 轮询

## 🏗 工程备注

- 构建：先 `cd gui && pnpm run build`（产出 `gui/dist`，会被内嵌进 exe），再 `cargo build --workspace --profile release`
- 前端嵌入：`src-tauri/Cargo.toml` 默认开启 `custom-protocol = ["tauri/custom-protocol"]`，所以 debug/release 都直接加载内嵌的 `gui/dist`，**不需要** vite dev server（之前 debug/release 均显示"localhost 拒绝连接"就是该 feature 未启用的根因）
- 调试用的 `cargo build`（debug）产物带控制台窗口；对外请用 release 产物 `target\release\bilidown-gui.exe`（`windows_subsystem = "windows"`，无终端）
- GUI dev：如需热更新，`src-tauri` 用 `cargo run --no-default-features`（这时才走 devUrl `http://localhost:1420`），并在 `gui/` 下 `pnpm run dev`
- 打包：`tools\package.ps1`（需先杀 bilidown-gui 进程；脚本带 BOM）
- 测试：`cargo test --workspace`（139 个）
- git 陷阱：`src-tauri/gen/`、`*.recovered`、`debug.log`、截图与 release 产物均不入库
