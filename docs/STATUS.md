# Bilidown Rust — 当前状态与待办（2026-12-22）

Bilibili 视频下载器，原 Bilidown（C#/.NET，已停更）的 Rust + Tauri 重制版。
纯 Rust workspace（8 crates）+ Vue3/Vite + Tauri 2 GUI，Windows x64 绿色版。

## ✅ 已完成

### 后端（8 crates，188 单元测试全过，`cargo test --workspace`）
- `bili-core`：BV/av 解析、WBI 签名、配置（portable 回退）、命名模板、下载计划（单P/分P/合集）、
  错误分类 `user_error`（网络/风控/权限/磁盘满/ffmpeg 缺失/视频不存在等 → 面向用户的文案）
- `bili-api`：gRPC + Web API 双通道、buvid3/4 指纹、扫码登录（qrcode SVG）、登录态（cookie + save_robust）；
  DASH 音质档位解析含 FLAC（30251）/杜比（30250）/Hi-Res，`select_audio(prefer_qn)` 支持自动取最高、
  精确匹配、不存在时取不高于请求的最高档（再不行取最接近的更高档）
- `bili-content`：弹幕(xml/ass)、CC 字幕转 SRT、封面、NFO、HTTP 流下载
- `downloader` / GUI 后端：合集/分P 默认目录模板下自动按合集名建子目录（`group_folder_name`，用户自定义 `folder_template` 时不介入）；组级批量操作 `dl_batch(ids, op)` 一次调用、一次落盘；
- `bili-api`：WBI key 进程级缓存（30 分钟 TTL），请求遇 -352/-403 时失效重取；
- `bili-api`：防限流 API 请求闸门 `gate.rs`（默认最小间隔 250ms、最大 4 并发在途；-412/-509/-799 或 HTTP 412/429/503 触发全局冷却 5s→10s→20s→40s→60s 并自动重试最多 2 次，冷却等级 5 分钟无新风控后衰减）；游客指纹（buvid/ticket）进程级缓存（≤12h，ticket 到期前 5 分钟刷新）、nav 登录/会员状态按 Cookie 缓存 120s（登录/退出/导入 Cookie 清空）；`parseStore.ts` 解析防重入、重新解析按卡片去重；
- `bili-store`：下载历史 jsonl（默认配置目录，回退 exe 同目录；按 vid 去重；同一集重新下载
  更新为最新记录；支持按 vid 移除记录；本地扩展 `file` 字段记录产物路径，导出文件不含该字段）
- `bili-task`：任务队列与并发、暂停/恢复/取消/重试、状态快照含混流进度；设置项 `queue_concurrency`
  可运行时调整同时运行任务数（增加即时放行排队任务）
- `downloader`：DASH 分片并发下载 + 断点续传 + ffmpeg 混流/提取音轨；全局总限速
  `set_global_speed_limit`（跨任务/分片共享令牌桶，支持运行时改值）
- `bili-core` 的 `net` 模块：进程级代理设置（HTTP/SOCKS），`bili-api` 与 `downloader` 建 Client 时读取并应用
- `bili-cli`：命令行全功能（parse/download/login/audio/danmaku/subtitle/nfo/batch/mix/setting/history/export/import/srt2txt 等）
- `src-tauri` GUI 后端：29 个 Tauri 命令（parse_video / parse_page / download_start / dl_* / login_* / import_cookie / get_settings / set_setting（保存后即时应用并发队列/限速/代理）/ reset_settings / history_*（list / export / import / remove）/ open_path / mix_files / extract_audio_file / log_dir_path / open_log_dir / check_update / open_url / ui_ready）
- 解析计划分页：`parse_video` 只把第 1 页（10 项）与 `parse_id` 推给前端，完整计划缓存在后端
  `ParseCache`（TTL 30 分钟、最多 32 份），`parse_page(parse_id, page)` 按需取页；任务 DTO 增加
  `group_id / group_title / group_kind / cover_url`，用于把同一合集/分P 的跨批次任务合并展示
- 持久化运行日志 `logging.rs`：配置目录 `logs/bilidown-gui.log`，2MiB 轮转；启动/解析/提交/完成/失败
  关键事件均落盘；失败任务保留原始错误链，界面展示分类后的文案

### GUI（Vue3 + Tauri 2 WebView2，七个页面）
- 解析页：粘贴 BV/av/短链（多行批量，支持拖入链接文字）→ 解析成功后自动跳到「解析结果」页；
  输入与解析结果保存在 `gui/src/parseStore.ts` 的共享状态里，切页不丢失，并写入 localStorage（重启后恢复输入与解析卡片，仅存首屏条目；`parse_id` 失效时翻页自动重解析并保持勾选）
- 解析结果页：解析卡片 → 分P/合集列表（每页 10 项分页、同时最多 6 个提交并发）→ 画质/编码/音质选择 → 下载。
  画质下拉默认「自动（最高画质）」（哨兵值 -1，后端强制按 auto 取当前登录态可用最高档，忽略设置页 prefer_qn），
  另有「跟随设置」与各可用 qn；音质按 64K/132K/192K/杜比/Hi-Res 档位（0 = 自动最高）
- 任务页：实时进度、分片/混流阶段进度、暂停/继续/取消/重试/移除记录/打开目录、详情展开；
  同一 group_id 的合集/分P 任务合并成一张可展开的**堆叠卡片**（合计进度/速度/剩余时间、状态计数、
  组级暂停/继续/取消/重试失败/打开目录/移除记录；展开后逐项操作），单视频任务保持独立卡片
- 账号页：扫码登录 / Cookie 粘贴登录（备用，校验 SESSDATA 后经 nav 确认登录态并保存）/ 登录态显示 / 退出
- 设置页：配置项分组查看与修改（新增「网络与并发」组：queue_concurrency 1–8、speed_limit_kib 全局总限速
  KiB/s（0=不限）、proxy 代理地址）、prefer_audio_qn 音质偏好、选择目录/文件、更新检查（当前版本 / 检查更新 / 发现新版本时显示更新说明并可打开 Release 下载页）、日志目录
- 已下载页：历史列表（每页 60 条，「加载更多」增量加载）、关键词搜索（标题/UP/BV/日期）、定位文件（旧记录无文件路径时回退打开目录，
  幂等防连点）、移除记录（不删文件、无确认框）、导出/导入
- 工具页：手动混流（视频 + 音频 → mp4）、音视频转 MP3（ffmpeg 缺失/补处理的兜底）
- 组件化：App.vue 只留外壳（顶栏 tab + 全局样式 + 通知条）；页面在 `gui/src/components/`
  （ParsePage / ResultsPage / TasksPage / LoginPage / SettingsPage / HistoryPage / ToolsPage），
  共享类型在 `gui/src/types.ts`，工具与全局状态在 `gui/src/shared.ts`，解析/结果两页共享状态在 `gui/src/parseStore.ts`
- 任务队列持久化到配置目录 `tasks.json`，关窗确认；启动时恢复未完成/暂停的任务
- 页面切换滚动回顶部，toast 通知、卡片/按钮/输入带过渡动画（尊重系统减少动效设置）；任务快照监听 100ms 节流合并

### 打包（tools/package.ps1）
- release\BilidownRust-v0.1.0-windows-x64\：bilidown-gui.exe + bili-cli.exe + ffmpeg.exe + README
- 绿色版验证通过：发布目录直接启动，UI 完整渲染；history.jsonl 落在 exe 同目录（portable 回退）
- 打包时将 gui exe 设为 Medium 完整性标签（防从低标签目录复制后「打开目录」失败）
- 启动自检 `ensure_medium_integrity`：进程以低完整性运行（RID < 0x2000）时尝试用 icacls 把自身 exe 设为
  Medium 并记录警告日志（下次启动生效），兜底手动复制 exe 漏设标签的情况

### 端到端验证
- 体验补强（2026-12-22）：重启后解析输入与结果卡片从 localStorage 恢复（10 集合/99 集均验证），翻至第 2 页时旧 parse_id 过期自动重解析（E11–E20，已选 99/99 保持）；合集任务默认落在 `<保存位置>/<合集名>/` 独立文件夹（E02 228MB、E05 127MB 验证）；任务页组级「暂停全部/继续全部」经 `dl_batch` 一次调用生效并恢复；历史记录 67 条时分页初始 60 条 +「加载更多（已显示 60 / 67）」→ 点击加载到 67 条；Rust 188 + 前端 35 测试全绿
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
- 音质选择（2026-12-21）：下载页卡片新增「音质」下拉（自动最高 / 192K / 132K / 64K，按接口实际可用档位列项），
  「自动（最高码率）」下 E01（71:52）成品 238,939,373 字节、ffmpeg 探测音频 aac 44.1kHz stereo 约 124 kb/s（192K VBR 均值）；
  选「64K 流畅」重下同集成品 206,357,142 字节、ffmpeg 探测音频 64 kb/s，证明 `prefer_audio_qn` 生效。
  设置页同步暴露 `prefer_audio_qn`（默认 0）。测试文件、历史与任务记录已清理。
- 完整性自检（2026-12-21）：GUI 启动时检测进程完整性级别，低于 Medium 时自动 `icacls /setintegritylevel Medium`
  并记录日志，避免再次出现低完整性导致「打开目录」无反应。
- 体验补全（2026-12-21）：任务页顶部汇总条新增「总速度」（所有运行中任务合计）与「剩余时间」，
  任务完成/失败时自动弹出提示条（不重复提示）；顶栏新增浅色/深色主题切换（localStorage 持久化，
  已真机点击验证切换按钮与设置页「恢复默认」渲染）；下载页输入框支持直接拖入链接文字；
  设置页「恢复默认」可把除登录态外的设置恢复默认（`reset_settings` 命令）；打包脚本支持 `-NoFFmpeg` 精简包；
  新增 `.github/workflows/ci.yml`（Windows：前端 vitest + vue-tsc/vite build + `cargo test --workspace` + release 构建）。
- 合集分页与任务分组（2026-12-21）：下载页合集/分P 列表改为后端按页取数（每页 10 项，翻页缓存、跨页勾选保持）。
  分页条改为首页/上一页/页码（首尾+当前±1、省略号折叠，当前页高亮）/下一页/末页 + 右侧「共 N 项 · 每页 10 项」。
  真机验证（每页 10 项）：解析 99 集合集 BV1Zr4y1a7ta（敬汉卿）→ 第 1 页显示 E01–E10、共 10 页、已选 99/99，
  翻到第 2 页显示 E11–E20、末页显示 E91–E99（9 项），跨页往返后已选仍为 99/99，失败/加载中翻页不闪烁。
  分页布局修复前验证：点「下一页」正确显示 E51–E99 且保持已选 99/99；取消全选后跨页勾选 E01 与 E51 并提交 →
  任务页合并为一张堆叠卡片「敬汉卿 · 合集 · 已提交 2 项 · 119.4 MB / 119.4 MB · 已完成 · 完成 2」，
  展开后逐项显示 87.2 MB（E01）与 32.2 MB（E51）两个子任务；筛选切到「已暂停」显示暂无任务，
  切回「全部」恢复；点组级「移除记录（2）」成功移除两条记录、提示不删文件、磁盘文件保留；
  测试下载的文件与 history 记录已清理（恢复为 3 条既有记录）。
- 解析独立成页 + 画质自动最高（2026-12-22）：原「下载」页拆成「解析」与「解析结果」两页（`ParsePage.vue` +
  `ResultsPage.vue`，共享状态抽到 `parseStore.ts`；原 DownloadPage 经 git mv 改名），解析后自动跳转结果页，
  切页/翻页后已解析卡片与画质选择保持；顶栏 tab 改为 解析 / 解析结果 / 任务 / 账号 / 设置 / 已下载 / 工具。
  画质下拉新增并默认选中「自动（最高画质）」（`AUTO_QN = -1`）；`src-tauri/src/main.rs` 增加
  `resolve_prefer_qn()`（<0 → 0 即 auto 最高，0 → 跟随设置 prefer_qn，>0 → 指定 qn）与 2 个单测。
  真机验证：解析 99 集合集 BV1Zr4y1a7ta → 自动跳到解析结果页（已选 99/99、每页 10 项），第 2 页显示 E11–E20；
  「解析」/「解析结果」切页后卡片、已选数与画质选择保持；画质下拉可选 自动（最高画质）/ 跟随设置 /
  1080P / 720P / 480P / 360P；取消全选后只勾 E13「究 极 韭 菜！」以默认自动最高画质提交，
  任务完成 80.9 MB / 80.9 MB，ffmpeg 探测为 1920x1080 h264 30fps + AAC 48kHz stereo（2824 kb/s），
  确认自动最高画质生效。测试产生的任务记录、history 记录与 mp4 已清理。
- 按钮去重（2026-12-22）：删除同功能重复入口——解析页「查看解析结果（N）」（与顶栏「解析结果」tab 重复）、
  解析结果页「继续解析」「去解析」（与顶栏「解析」tab 重复）、单卡时的卡片内「下载所选」
  （与顶部「下载全部所选（N）」完全重复）、已下载页错误卡片的「重试」（与工具栏「刷新」重复）、
  设置页每行的「保存」按钮（统一使用顶部「保存全部修改（N）」，删除 saveSetting 单键保存入口）。
  保留的是不同作用域的按钮：任务页组级「暂停全部/继续全部/取消全部/重试失败/打开目录/移除记录」作用于整组，
  子任务按钮只作用于该条；设置页「重试」与「重新读取」分别只在错误/无数据状态出现。
- 细节复查修复（2026-12-22）：解析全部失败时保留上一次的解析卡片（不再先清空）；
  解析结果卡片新增「移除卡片」按钮，列表序号按类型显示 E01（合集）/ P01（分P）/ 单视频不显示序号；
  卡片类型优先使用后端 group_kind，中文标签仅作兜底；`ParseCache::page` 读取时也校验 30 分钟 TTL；
  `notify()` 改用序号判断过期，连续相同文案不会被旧定时器提前清掉；`handleSnapshot` 清理已移除任务的状态记录；
  切任务页 `dl_list` 失败静默处理（不再产生未处理 Promise 拒绝）；任务页展开组在组消失时自动收起、
  终端任务文案「用时/进度」改「进度」、未确定输出路径文案改「尚未确定（排队/下载中）」；
  设置保存部分失败时把失败项的草稿值放回输入框；禁用按钮光标由 wait 改 not-allowed；
  账号页轮询加代号防重复轮询链、退出登录后清掉旧二维码；删除遗留调试示例 `src-tauri/examples/wv2_probe.rs`（消除 3 条编译告警）。

## ⚠️ 已知问题 / 待办

1. 视频画质上限依赖 cookie：实测未登录（try_look=1）最高可拿 1080P（qn 80）视频 + 192K AAC 音频；大会员视频画质（4K/HDR/杜比视界/8K）已接线但缺大会员账号真机验证。
   音质选择已实现（`prefer_audio_qn` 设置 + 卡片音质下拉；自动取最高 / 指定档位 / 不存在时回退）。
2. ~~合集/分P 大列表~~ 已处理（2026-12-21）：后端解析结果按页返回（`parse_video` 第 1 页 + `parse_page` 翻页），
   前端 10 项/页、跨页勾选保持、提交限并发；任务页按 group_id 合并堆叠卡片。剩余：合集分页拉取仍是一次性
   把全部条目存进后端缓存（99 集/首页真机验证；更大合集受 B 站接口页数与风控限制）。
3. ffmpeg 220MB 随包：体积大。已提供 `tools\package.ps1 -NoFFmpeg` 精简包（不含 ffmpeg，用户自行放置/安装）；静态裁剪未做。
4. ~~GUI 错误提示裸文本~~ 已处理（2026-12-18）：失败/异常经 `user_error::classify` 转分类文案 + 原始详情，全量落盘日志（设置 → 日志）。
5. ~~更新检查占位~~ 已处理（2026-12-18）：更新检查已接入真实仓库 Releases 并暴露到 GUI 设置页与启动静默提示；仓库尚无 Release，后续发布 Release 后即可生效（不做自动覆盖安装）。
6. ~~并发语义：全局同时下载任务数尚未在设置暴露~~ 已处理（2026-12-18）：`queue_concurrency`（1–8，
   保存后即时生效）、全局下载总限速 `speed_limit_kib`（KiB/s，所有任务与分片共用，0=不限）、
   `proxy`（HTTP/SOCKS，留空=直连）已加入设置页并暴露 CLI `setting`；`concurrency` 仍是单任务分片并发数。
7. GUI 无逐任务重命名、独立封面/弹幕单独任务（需走 CLI 或下载附加开关）。
8. 深色模式已实现（顶栏切换）；多语言、托盘、快捷键、逐任务重命名未实现；CI 配置文件已加（签名、NSIS 安装包、崩溃上报未做）。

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
- 测试：`cargo test --workspace`（188 个）；前端 `cd gui && pnpm test`（vitest 35 个测试：格式化/状态文案/动作谓词/提示条/任务快照迁移/任务分组聚合/分页页码）
- git 陷阱：`src-tauri/gen/`、`*.recovered`、`debug.log`、截图与 release 产物均不入库
- 防限流（2026-12-22）：新增 API 请求闸门（250ms 最小间隔 / 4 并发 / 风控冷却指数退避并自动重试）、buvid 指纹与 nav 状态缓存、前端解析防重入与重新解析去重；`bili-api` 新增 5 项单测（间隔/并发/冷却/风控码分类/指纹缓存），全量 `cargo test --workspace` 188 项通过，`pnpm test` 35 项通过、`pnpm build` 成功，release 构建 `bilidown-gui.exe` 16,051,712 字节部署到发布目录并重建 zip。
