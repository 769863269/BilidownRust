# Bilidown Rust — 当前状态与待办（2026-12-18）

Bilibili 视频下载器，原 Bilidown（C#/.NET，已停更）的 Rust + Tauri 重制版。
纯 Rust workspace（8 crates）+ Vue3/Vite + Tauri 2 GUI，Windows x64 绿色版。

## ✅ 已完成

### 后端（8 crates，176 单元测试全过，`cargo test --workspace`）
- `bili-core`：BV/av 解析、WBI 签名、配置（portable 回退）、命名模板、下载计划（单P/分P/合集）、
  错误分类 `user_error`（网络/风控/权限/磁盘满/ffmpeg 缺失/视频不存在等 → 面向用户的文案）
- `bili-api`：gRPC + Web API 双通道、buvid3/4 指纹、扫码登录（qrcode SVG）、登录态（cookie + save_robust）
- `bili-content`：弹幕(xml/ass)、CC 字幕转 SRT、封面、NFO、HTTP 流下载
- `bili-store`：下载历史 jsonl（默认配置目录，回退 exe 同目录；按 vid 去重；同一集重新下载
  更新为最新记录；支持按 vid 移除记录；本地扩展 `file` 字段记录产物路径，导出文件不含该字段）
- `bili-task`：任务队列与并发、暂停/恢复/取消/重试、状态快照含混流进度；设置项 `queue_concurrency`
  可运行时调整同时运行任务数（增加即时放行排队任务）
- `downloader`：DASH 分片并发下载 + 断点续传 + ffmpeg 混流/提取音轨；全局总限速
  `set_global_speed_limit`（跨任务/分片共享令牌桶，支持运行时改值）
- `bili-core` 的 `net` 模块：进程级代理设置（HTTP/SOCKS），`bili-api` 与 `downloader` 建 Client 时读取并应用
- `bili-cli`：命令行全功能（parse/download/login/audio/danmaku/subtitle/nfo/batch/mix/setting/history/export/import/srt2txt 等）
- `src-tauri` GUI 后端：27 个 Tauri 命令（parse_video / download_start / dl_* / login_* / import_cookie / get_settings / set_setting（保存后即时应用并发队列/限速/代理）/ history_*（list / export / import / remove）/ open_path / mix_files / extract_audio_file / log_dir_path / open_log_dir / check_update / open_url / ui_ready）
- 持久化运行日志 `logging.rs`：配置目录 `logs/bilidown-gui.log`，2MiB 轮转；启动/解析/提交/完成/失败
  关键事件均落盘；失败任务保留原始错误链，界面展示分类后的文案

### GUI（Vue3 + Tauri 2 WebView2，六个页面）
- 下载页：粘贴 BV/av/短链（多行批量）→ 解析卡片 → 分P/合集列表 → 画质/编码选择 → 下载
- 任务页：实时进度、分片/混流阶段进度、暂停/继续/取消/重试/移除记录/打开目录、批量操作、详情展开
- 账号页：扫码登录 / Cookie 粘贴登录（备用，校验 SESSDATA 后经 nav 确认登录态并保存）/ 登录态显示 / 退出
- 设置页：配置项分组查看与修改（新增「网络与并发」组：queue_concurrency 1–8、speed_limit_kib 全局总限速
  KiB/s（0=不限）、proxy 代理地址）、选择目录/文件、更新检查（当前版本 / 检查更新 / 发现新版本时显示更新说明并可打开 Release 下载页）、日志目录
- 已下载页：历史列表、关键词搜索（标题/UP/BV/日期）、定位文件（旧记录无文件路径时回退打开目录，
  幂等防连点）、移除记录（不删文件、无确认框）、导出/导入
- 工具页：手动混流（视频 + 音频 → mp4）、音视频转 MP3（ffmpeg 缺失/补处理的兜底）
- 组件化：App.vue 只留外壳（顶栏 tab + 全局样式 + 通知条）；页面在 `gui/src/components/`
  （DownloadPage / TasksPage / LoginPage / SettingsPage / HistoryPage / ToolsPage），
  共享类型在 `gui/src/types.ts`，工具与全局状态在 `gui/src/shared.ts`
- 任务队列持久化到配置目录 `tasks.json`，关窗确认；启动时恢复未完成/暂停的任务

### 打包（tools/package.ps1）
- release\BilidownRust-v0.1.0-windows-x64\：bilidown-gui.exe + bili-cli.exe + ffmpeg.exe + README
- 绿色版验证通过：发布目录直接启动，UI 完整渲染；history.jsonl 落在 exe 同目录（portable 回退）
- 打包时将 gui exe 设为 Medium 完整性标签（防从低标签目录复制后「打开目录」失败）

### 端到端验证
- 自动化点击下载多次成功（单P/合集/E01 等，含 1080P 逐级回退、抓包校验）
- 混流进度在任务页实时显示；「打开目录」幂等（连点只开一个窗口）
- 错误分类与日志真机验证：输出目录不存在时任务卡片显示分类文案+原始详情，日志写入 `[ERROR] …`；
  下载成功写入 `[INFO] 提交下载任务`/`[INFO] 下载完成: bvid … dest …`；设置页日志卡片可打开日志目录
- 新增附加文件真机验证：MP3（82.7MB，44.1kHz stereo）、无声 `.video.m4s`、
  `.ass`（970KB，[Script Info]）、`.xml`（883KB，`<?xml ... chatid>`)；历史按 vid 去重
- UI 工具页真机验证：混流与转 MP3 经 ffprobe 断言流正确
- 历史页真机验证（2026-12-18）：搜索「肖四」筛选出 1/4 条；注入带 `file` 字段的测试记录后
  「定位文件」打开资源管理器窗口并定位到目标文件，「移除记录」后记录从列表与 history.jsonl 消失
  且提示不删文件、磁盘文件保留；CLI 真实下载后 history.jsonl 新记录含 `file` 字段
  （同一 vid 重下会更新为最新记录）；导出格式仍保持原版 9 字段
- 更新检查（2026-12-18）：默认指向项目 GitHub 仓库 Releases API（可用 `BILIDOWN_UPDATE_URL` 覆盖）；
  可手动「检查更新」并打开 Release 下载页（不自动覆盖安装包）；启动时静默检查，发现新版本在同一
  版本内只提示一次。真机验证：本地模拟 Release v9.9.10 时 GUI 显示新版本与更新说明、
  「打开下载页」可拉起浏览器并打开对应 GitHub 页面、启动静默检查写入提示标记；
  真实仓库暂无 Release 且 API 限流时界面显示分类后的「无法检查更新」文案，不阻塞使用
- 网络与并发（2026-12-18）：GUI 设置页把全局限速设为 10240 KiB/s 并保存（config.json 落盘），
  下载 225.1MB 合集 E01 时任务卡片实测速度 10.3 MB/s（≈ 10 MiB/s），约 32 秒完成，验证全局限速跨分片共享；
  保存后恢复为 0；queue_concurrency 运行时调整有单测覆盖（`set_concurrency_applies_at_runtime`，
  「网络与并发」组渲染与保存均已真机确认）；账号页 Cookie 粘贴 `foo=bar` 被拦截并提示
  「未找到 SESSDATA：请复制 B 站登录后的完整 Cookie 请求头」。测试产生的下载文件、历史与任务记录已清理。

## ⚠️ 已知问题 / 待办

1. 登录态画质上限依赖 cookie：未登录只能 480P/360P；大会员画质（4K/HDR/Dolby）未实现完整枚举。
2. 合集/分P 大列表性能：解析 100+P 的合集时一次返回全部 PlanDto，无分页/懒加载。
3. ffmpeg 220MB 随包：体积大。可选：按需获取 / 静态裁剪 / 精简包。
4. ~~GUI 错误提示裸文本~~ 已处理（2026-12-18）：失败/异常经 `user_error::classify` 转分类文案 + 原始详情，全量落盘日志（设置 → 日志）。
5. ~~更新检查占位~~ 已处理（2026-12-18）：更新检查已接入真实仓库 Releases 并暴露到 GUI 设置页与启动静默提示；仓库尚无 Release，后续发布 Release 后即可生效（不做自动覆盖安装）。
6. ~~并发语义：全局同时下载任务数尚未在设置暴露~~ 已处理（2026-12-18）：`queue_concurrency`（1–8，
   保存后即时生效）、全局下载总限速 `speed_limit_kib`（KiB/s，所有任务与分片共用，0=不限）、
   `proxy`（HTTP/SOCKS，留空=直连）已加入设置页并暴露 CLI `setting`；`concurrency` 仍是单任务分片并发数。
7. GUI 无逐任务重命名、独立封面/弹幕单独任务（需走 CLI 或下载附加开关）。
8. 多语言/深色模式未实现；CI、签名与安装包未做。

## 🏗 工程备注

- 构建：先 `cd gui && pnpm run build`（产出 `gui/dist`，会被内嵌进 exe），再
  `cargo build --release -p bilidown-gui`（或 `cargo build --workspace --profile release`）
- 前端嵌入：`src-tauri/Cargo.toml` 默认开启 `custom-protocol = ["tauri/custom-protocol"]`，
  所以 debug/release 都直接加载内嵌的 `gui/dist`，**不需要** vite dev server
- 调试用的 `cargo build`（debug）产物带控制台窗口；对外请用 release 产物
  `target\release\bilidown-gui.exe`（`windows_subsystem = "windows"`，无终端）
- GUI dev：如需热更新，`src-tauri` 用 `cargo run --no-default-features`（走 devUrl
  `http://localhost:1420`），并在 `gui/` 下 `pnpm run dev`
- 打包：`tools\package.ps1`（需先杀 bilidown-gui 进程；脚本带 BOM）
- 手动复制 exe 部署需 `icacls <exe> /setintegritylevel Medium`（否则 explorer 打不开）
- 测试：`cargo test --workspace`（176 个）
- git 陷阱：`src-tauri/gen/`、`*.recovered`、`debug.log`、截图与 release 产物均不入库
