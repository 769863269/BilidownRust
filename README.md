# BilidownRust

B 站视频下载工具的**全新 Rust 重制版**（非原 Electron 项目修缮）。

> 目标：行为兼容原版 Bilidown 的画质映射、命名变量、任务栈，同时修复其停更死因
> （无 WBI 签名 / 不安全 Electron 架构 / 依赖作者私有服务器）。

## 当前状态

**M2 —— 附加内容与任务队列**（✅ 已完成并逐项真机验证）

已完成的里程碑：

**M0 —— 工程骨架 + WBI 签名 + 链接解析 Demo**（✅ 已完成并联网验证）

- [x] Workspace 骨架（bili-core / bili-api / downloader / bili-cli）
- [x] BV⇄av 互转（bigint 算法 + 位置交换 + 单元测试对照向量）
- [x] WBI 签名（mixin key 重排 + MD5，单元测试固定向量）
- [x] 文件命名引擎（兼容原版变量体系）
- [x] API 客户端（nav / view / playurl，自动 WBI 签名）
- [x] CLI Demo
- [x] 编译验证（build 通过）+ 8 项单元测试全绿 + 真机联网验证（成功解析出 DASH 流）

> 联网实测：`parse BV17x411w7KC` 成功刷新 WBI key、拉取视频信息、带签名调用 playurl，
> 返回 3 条视频流（HEVC/AVC/AV1）+ 1 条音频流。**重制的技术地基已验证成立。**

**M1 —— 单视频下载 MVP**（✅ 已完成并端到端验证）

- [x] M1-a 纯 Rust 多线程分片下载 + 断点续传（8 项单测/集成测试全绿）
- [x] M1-b 真机 CDN 验证：Range=206、防盗链头生效、单流实测 12MB/s
- [x] M1-c ffmpeg 无损混流模块（`-c copy`，AVC→mp4 / HEVC·AV1→mkv）
- [x] M1-d CLI `download` 命令串联视频流+音频流下载→混流→清理
- [x] M1-e 端到端验证：`download BV17x411w7KC` 产出含 h264+aac 的 mp4（199s/6.9MB），ffprobe 双流确认，临时文件已清理

**M2 —— 附加内容与任务队列**（✅ 已完成）

- [x] M2-a 封面原图下载（去掉 `@672w_378h_1c.webp` 缩略图后缀）→ 实测 10755 字节
- [x] M2-b 音频流 → MP3（libmp3lame `-q:a 0`）→ 实测 4.69MB / 188kbps / 44.1kHz
- [x] M2-c XML 弹幕解析 + ASS 转换（14 条泳道防重叠，支持滚动/顶部/底部）
      → 1200 条弹幕生成 139KB ASS，并用 ffmpeg 烧录进视频验证 libass 可解析
- [x] M2-d CC 字幕 → SRT（`x/player/wbi/v2` 需 WBI + 登录 Cookie）
- [x] M2-e `movie.nfo` 元数据（Kodi/Jellyfin 兼容，含日期/标签/UP主/分区）
- [x] M2-f 任务队列：并发上限、暂停/恢复（断点续传）、失败重试、取消

**M3 —— 登录与画质**（✅ 已完成并真机验证）
- [x] M3-a 扫码登录：`passport` 生成 + 轮询，业务码 0/86101/86090/86038 映射；
      Cookie 从**响应头 Set-Cookie** 提取（body 里没有）
- [x] M3-b 配置持久化：原子写 + BOM 容错 + `BILIDOWN_CONFIG_DIR` 覆盖 + 不可写时回退
- [x] M3-c 登录态识别：`bili-cli whoami` 显示 uid / 昵称 / 大会员状态，失效时明确提示
- [x] M3-d 画质回退：请求 qn 不可用时按五级规则回退并打印「已回退到 N」
- [x] M3-e 终端二维码渲染，并用 OpenCV 解码自证（`tools/verify_qr.py`）

**M5 —— 文件与设置**（✅ 已完成并真机验证）
- [x] M5-a 命名模板引擎：`%title%` `%season%` `%part%` `%index%` `%vqn%` `%aqn%`
      `%upnn%` `%dd:YYYY%` `%pd%` 等 14 类变量，支持 `/` 生成子目录
- [x] M5-b 非法字符与 Windows 保留名处理（`CON`/`NUL`/`COM1`…），按字符截断到 120
      防超长路径；`..` 等危险段被丢弃，模板无法把文件写到归档目录之外
- [x] M5-c 重名策略：`timestamp`（加 `_YYYYMMDD_HHMMSS`）或 `overwrite`
- [x] M5-d 按类型自动选择默认模板（单视频 / 分P / 合集），`file_template` 留空即启用
- [x] M5-e `--name` / `--folder` 临时覆盖 + `--dry-run` 预览（含"将创建 N 个文件夹"）
- [x] M5-f `setting` 命令：列出 / 写入 / 查询 12 项配置，写前校验取值范围，
      登录凭证（cookie/mid）不进白名单且不回显
- [x] M5-g 附加内容开关（封面 / NFO / 弹幕）接入下载流程，单项失败不影响主视频
- [x] M5-h 真机验证：预览与实际落盘一致（`馄饨皮茄总-苏打绿劝你别读博-1080P-192K-11.mp4`）；
      同条目二次下载生成 `_20261215_093205.mp4` 且原文件保留；附加内容产出
      207969 字节 JPEG（`FF D8` 魔数确认）+ 815 字节 NFO + 1200 条弹幕 ASS
      → 6 项单测覆盖并发峰值、暂停恢复、进度实时可见等关键行为

**M4 —— 类型与批量**（✅ 已完成并真机验证）
- [x] M4-a 分P / 合集识别与多选：`--pages`、`--all`、区间与列表语法
- [x] M4-b 批量并发下载（默认上限 20，`--all` 显式解除），失败隔离不拖垮整批
- [x] M4-c 断点续传在批量场景下复用分片文件，重跑同一批不会重复下载
- [x] M4-d `--dry-run` 可在批量模式预览全部待下载条目

**M6 —— 工具与数据**（✅ 已完成并真机验证）
- [x] M6-a `history`：下载记录（JSONL，按 `vid` 去重）（✅ 已完成）
- [x] M6-b `export` / `import`：`.bilidownexport` XOR(54) 双向兼容，已用原版 JS 算法交叉验证
- [x] M6-c `jointime`：入站时间查询（自己走 `member.bilibili.com`，他人走 `space/acc/info`）
- [x] M6-d `conv` av⇄bv：bigint 算法，含对照向量单测
- [x] M6-e `srt2txt`：SRT 字幕转纯文本（剥序号 / 时间轴 / ASS 覆盖码，容 BOM）
- [x] M6-f `mix`：手动混流裸流文件，ffprobe 断言双流
- [x] M6-g 下载记录自动写入：混流落盘后才记一笔，写失败不影响下载结果
→ workspace 183 项测试全绿

## 技术选型（已与用户确认）

| 项目 | 选择 |
| --- | --- |
| GUI | Tauri 2 + Vue 3 + TypeScript（已完成：解析 / 解析结果 / 任务 / 账号 / 设置 / 已下载 / 工具 七个页面） |
| 下载引擎 | **纯 Rust 自研**（DASH 分片并发 + 断点续传），不依赖 aria2c（旧配置里的 `aria2c` 会回退为 `native`） |
| 首个里程碑 | M0：工程骨架 + WBI 签名 + 链接解析 Demo |
| 混流工具 | ffmpeg（`winget install Gyan.FFmpeg`，需加入 PATH） |

环境：Rust 1.96.1 / Windows MSVC。

## 目录结构

```
BilidownRust/
├── Cargo.toml               # workspace 根
├── crates/
│   ├── bili-core/           # 无 IO 的纯逻辑：bvid 转换、WBI 签名、命名、数据模型
│   ├── bili-api/            # HTTP 客户端：nav/view/playurl，统一签名
│   ├── downloader/          # 下载引擎：分片 + 断点续传 + ffmpeg 混流
│   ├── bili-content/        # 附加内容：封面 / 弹幕→ASS / CC字幕→SRT / NFO
│   ├── bili-task/           # 任务队列：并发限制 + 暂停恢复 + 重试
│   └── bili-cli/            # 命令行 Demo / 真机验证入口
├── gui/                     # Vue 3 前端（Vite）
├── src-tauri/               # GUI 的 Rust 后端（Tauri 2 命令）
├── tools/                   # 打包脚本等工具
└── docs/
```

## 登录与画质

```bash
bili-cli login                  # 终端显示二维码，手机 B 站扫码
bili-cli whoami                 # 查看当前登录用户 + 大会员状态
bili-cli logout                 # 清除本地 Cookie（保留其它设置）

# GUI 账号页同样支持「Cookie 登录（备用）」：粘贴浏览器中 bilibili.com 请求头的完整 Cookie 整行

bili-cli download BV1xx --qn 120 --codec hev1   # 指定 4K + HEVC
bili-cli download BV1xx ./out                   # 输出到指定目录
```

画质 `--qn` 参考：`16`=360P / `32`=480P / `64`=720P / `80`=1080P /
`116`=1080P60 / `120`=4K / `125`=HDR / `126`=杜比视界。

> 请求的画质不可用时（如游客请求 4K），程序按五级回退规则自动降级，
> 并明确打印「已回退到 N」，不会静默给出低画质。

配置位置（按优先级）：`BILIDOWN_CONFIG_DIR` 环境变量 → 平台配置目录
（Windows 为 `%APPDATA%\BilidownRust\config.json`）→ 程序同目录。
配置写入不可用时自动回退到程序同目录，并告知实际落盘路径。

## CLI 用法

```bash
# BV ⇄ av 转换
bili-cli conv bv BV17x411w7KC     # => av170001
bili-cli conv av 170001           # => BV17x411w7KC

# 演示 WBI 签名（固定时间戳，可对照单元测试向量）
bili-cli sign

# 真实调用 B 站 API：解析链接 + WBI 签名 playurl
bili-cli parse "https://www.bilibili.com/video/BV1xx411c7mD"

# 探测 CDN 流信息（大小 / Range 支持）
bili-cli probe BV17x411w7KC

# 下载完整视频（视频流+音频流+混流），输出到指定目录
bili-cli download BV17x411w7KC ./downloads

# 附加内容（M2）
bili-cli cover BV17x411w7KC ./downloads      # 封面原图
bili-cli audio BV17x411w7KC ./downloads      # 音频 → MP3
bili-cli danmaku BV17x411w7KC ./downloads    # XML 弹幕 → ASS 字幕
bili-cli nfo BV17x411w7KC ./downloads        # movie.nfo 元数据
bili-cli subtitle BV17x411w7KC ./downloads   # CC 字幕 → SRT（需 BILI_COOKIE）

# 批量并发下载（任务队列，并发上限 3）
bili-cli batch ./downloads BV17x411w7KC BV1xx411c7mD

# 命名模板（M5）：命令行覆盖配置，先预览再下载
bili-cli download BV13RCCzqEUX ./downloads --pages 1 \
  --name "%upnn%-%title%-%vqn%-%aqn%-%index:00%" --folder "%upnn%/%season%"
bili-cli download BV13RCCzqEUX ./downloads --pages 1 --dry-run   # 只预览文件名

# 设置（M5）：无参列出全部；[键 值] 写入；[键] 查询
bili-cli setting
bili-cli setting file_template "%upnn%/%title%"
bili-cli setting concurrency 4
bili-cli setting queue_concurrency 2     # 同时运行的任务数上限（1–8）
bili-cli setting speed_limit_kib 1024    # 全局总限速 KiB/s（所有任务与分片共用；0=不限速）
bili-cli setting proxy http://127.0.0.1:7890   # HTTP/SOCKS 代理；留空=直连
bili-cli setting prefer_audio_qn 30280   # 音质偏好：0=自动最高；30280=192K；30250=杜比；30251=Hi-Res

# 工具与数据（M6）
bili-cli history                      # 最近 50 条下载记录
bili-cli history --limit 10           # 只看最近 10 条
bili-cli export out.bilidownexport    # 导出（不给路径则写到桌面，带时间戳）
bili-cli import out.bilidownexport    # 导入原版 Bilidown 的导出文件
bili-cli jointime                     # 查自己的入站时间（需登录）
bili-cli jointime 486906719           # 查指定 UP 主
bili-cli srt2txt demo.srt             # SRT 字幕转纯文本，默认同名 .txt
bili-cli mix v.m4s a.m4s              # 手动混流，默认输出 <视频名>-mixed.mp4
```

## GUI（桌面版）

发布包里的 `bilidown-gui.exe`（Tauri 2 + WebView2 + Vue 3）就是桌面界面，解压即用：

- **解析**页：粘贴 BV / av / 链接（支持把链接文字直接拖入输入框、多行批量），解析成功后自动跳转到「解析结果」页；
  解析内容保存在前端状态里，切页不会丢失，并持久化到 localStorage：重启后自动恢复上次输入与解析卡片（仅保存首屏条目）；
  翻页发现后端缓存过期时自动重新解析并保持勾选。
- **解析结果**页：展示解析卡片 → 勾选条目（合集、分P、单视频；列表每页 10 项、后端按页取数，跨页勾选保持，
  分页条固定显示首页/上一页/页码（首尾+当前±1，省略号折叠）/下一页/末页，批量提交限并发）→
  选择画质/编码/音质 → 提交到任务队列。画质下拉默认「自动（最高画质）」（按当前账号实际可用画质取最高，
  不受设置页默认画质影响），也保留「跟随设置」与各可用档位；音质可选自动最高或 64K/132K/192K/杜比/Hi-Res 档位。
  实测未登录（try_look）最高可解析到 1080P（qn 80）+ 192K AAC；4K/HDR/杜比/8K 需登录大会员。
  合集/分P 默认按合集名在保存位置下创建独立文件夹（用户自定义 folder_template 时不介入）。
- **任务**页：实时进度（下载分片与混流阶段进度、速度/已下载/总量/提交时间）、顶部汇总条（活动/暂停/失败/已完成计数、
  所有运行中任务合计总速度与剩余时间）、任务完成或失败时自动弹出提示、状态筛选。
  **合集 / 分P 任务按同一提交批次合并为一张堆叠卡片**：卡片显示已提交项数、合计字节/进度/速度/剩余时间、
  各项状态计数（下载中/排队/混流中/暂停/失败/完成），提供组级「暂停全部 / 继续全部 / 取消全部 / 重试失败 /
  打开目录 / 移除记录」按钮（只对符合操作语义的子项生效，按钮上显示可执行数量）；点击「展开」后逐项显示
  子任务卡片，可单独暂停/继续/取消/重试/查看详情/打开目录/移除记录。无分组的单视频任务保持独立卡片。
  组级批量操作（暂停/继续/取消/重试/移除记录）经单次 dl_batch 命令执行，前端不再逐条调用。
  打开输出目录为幂等（连点只开一个窗口）。失败信息经分类后显示在任务卡片上（附原始详情），
  完整错误链写入运行日志。布局设计说明见 [docs/tasks-list-design.md](docs/tasks-list-design.md)。
- **账号**页：B 站扫码登录、Cookie 粘贴登录（备用）、登录态查看、退出。
- **设置**页：保存位置、画质/编码/音质偏好、单任务分片并发数、全局同时任务数与全局限速（「网络与并发」组：
  `queue_concurrency` 1–8、`speed_limit_kib` KiB/s 0=不限、`proxy` 代理地址）、文件命名模板、附加内容开关、ffmpeg 路径；
   支持按项保存与「保存全部修改」，以及「恢复默认」（保留登录状态，其余设置回到默认值）；底部「日志」卡片显示日志目录（默认 `配置目录/logs`，
  2MiB 轮转），可一键打开，排障时附上 `bilidown-gui.log` 即可；「更新检查」卡片显示当前版本，
  可手动检查 GitHub Releases 是否有新版本并在发现新版本时打开 Release 下载页（启动时也会静默
  检查一次，同一版本只提示一次；绿色版由用户手动下载解压覆盖，不自动替换程序文件）。
- **已下载**页：历史记录列表（默认每页 60 条，「加载更多」增量加载；顶部显示总数与已显示数）、关键词搜索（标题 / UP 主 / BV 号 / 下载日期）、
  「定位文件」（在资源管理器中选中下载产物；旧记录无文件路径时显示「打开目录」）、
  移除记录（只删记录，不删已下载的文件）、导出/导入 `.bilidownexport`。

GUI 与 CLI 共用同一份 `config.json` / `history.jsonl`，位置规则与下文一致。
前端源码在 `gui/`，Tauri 后端（Rust 命令）在 `src-tauri/`。
顶栏右侧可切换浅色/深色主题（浏览器 localStorage 持久化）。页面切换带进入动画与滚动回顶部，卡片/按钮/输入带过渡效果，并遵守 prefers-reduced-motion。
后端性能与防限流：所有 B 站 API 请求（解析/取流/登录校验/指纹）共享进程级请求闸门——最小间隔 250ms、最多 4 个并发在途；
遇到限流/风控信号（业务码 -412/-509/-799 或 HTTP 412/429/503）自动进入全局冷却（5s 起步、连续触发指数退避、上限 60s）并在冷却后自动重试；
WBI key 缓存 30 分钟（遇 -352/-403 失效重取）、游客指纹（buvid/ticket）缓存不超过 12 小时（ticket 到期前 5 分钟刷新）、nav 登录/会员状态按 Cookie 缓存 120 秒（登录/退出/导入 Cookie 时清空）；
前端的解析与重新解析请求均做防重入/去重。任务快照事件 100ms 节流合并；解析卡片 localStorage 持久化。
前端改动后需先在 `gui/` 下执行 `pnpm build`（Tauri 以 `gui/dist` 为资源目录），
再 `cargo build --release -p bilidown-gui`。

### 下载记录与数据兼容（M6）

记录存为 `history.jsonl`（与 `config.json` 同目录），一行一条，以 `vid`（`{bvid}-{cid}`）唯一：
同一集重新下载（例如换画质/换目录）会把该条记录更新为最新一次下载的结果；本地记录额外带一个
`file` 字段保存下载产物的完整路径（用于「定位文件」），该字段不会写进导出的 `.bilidownexport`，
导出文件仍是与原版互通的 9 字段格式。
选择 JSONL 而非 SQLite 的理由：记录量级万条、顺序扫描够用，JSONL 是纯文本，用户能看能改，排障成本低。

`export` 产出的文件**与原版 Bilidown 完全互通**：格式为 JSON 逐字符 XOR 54，
兼容原版的 `导入导出` 功能。导入时会忽略原版的 `id` 字段，重新按 `vid` 去重。

### 命名模板变量

| 变量 | 含义 | 示例 |
| --- | --- | --- |
| `%title%` | 标题（合集下为单集名） | `【MV】保加利亚妖王AZIS视频合辑` |
| `%season%` | 合集名（非合集回退为视频标题） | `不读博音乐节` |
| `%part%` | 分P 名（仅分P 视频有值） | `Хоп` |
| `%index%` | 序号（分P 号 / 合集第几集） | `3` |
| `%index:00%` | 两位补零 | `03` |
| `%index:01%` | 从 1 起算的两位序号 | `04` |
| `%bv%` / `%cid%` / `%aid%` | 视频标识 | `BV17x411w7KC` |
| `%upnn%` / `%uid%` | UP 主昵称 / UID | `馄饨皮茄总` |
| `%vqn%` / `%aqn%` | 画质 / 音质 | `1080P` / `192K` |
| `%vtype%` | 类型（单视频 / 分P / 合集） | `合集` |
| `%dd%` / `%dd:YYYY-MM-DD%` | 当天日期（支持 `YYYY` `MM` `DD` `HHMMSS`） | `20261215` |
| `%pd%` / `%pd:<格式>%` | 视频发布日期 | `2025-08-16` |

模板里的 `/` 会变成子目录，`--folder` 控制归档根结构。
`file_template` 留空表示按类型自动选择：
单视频 `%title%`、分P `%title%_P%index:00%_%part%`、合集 `%season%_E%index:00%_%title%`。
**下载前会先渲染真实文件名再探测流**，所以预览里的 `%vqn%` 与实际落盘一致。

### 附加内容开关

`setting save_cover 1` / `write_nfo 1` / `save_danmaku 1` / `save_danmaku_xml 1` /
`save_audio 1` / `save_video_only 1` / `save_subtitle 1` 开启后，每次下载会在
视频旁边产出同名 `.jpg` / `.nfo` / `.ass` / `.xml` / `.mp3` / `.video.m4s` /
`.{语种}.srt`。单项失败只警告，不影响已下好的视频（字幕需要登录，MP3 与混流需
ffmpeg）。GUI 可在「设置 → 命名与附加文件」调整这些开关；「工具」页提供手动
混流（视频 + 音频 → mp4）与音视频转 MP3，用于 ffmpeg 缺失或需要补处理时兜底。
重名策略由 `setting on_conflict` 控制：`timestamp`（默认，加时间戳保留两份）或 `overwrite`。

`parse` 会依次：刷新 WBI key → 拉取视频信息 → 带签名调用 playurl → 打印 DASH 音视频流列表。
这是验证"重制可行性"的关键路径：**只要它能列出画质/音质流，整个项目的技术地基就成立**。

## 构建

```bash
cargo build --workspace
cargo test --workspace        # Rust 188 项测试
cd gui && pnpm test           # 前端 vitest 35 项测试（shared 工具/状态文案/提示条/快照迁移/任务分组/分页页码）
cd gui && pnpm build          # vue-tsc + vite
cargo test -p bili-core
cargo test -p downloader     # 分片/断点续传/混流模块单测
cargo test -p bili-content   # 封面/弹幕/字幕/NFO 单测
cargo test -p bili-task      # 任务队列并发/暂停/重试单测
```

### 发布打包

```powershell
tools\package.ps1    # 产出 release\BilidownRust-v<版本>-windows-x64\ + .zip
tools\package.ps1 -NoFFmpeg   # 精简包（不含 ffmpeg，包名带 -lite 后缀，约省 220MB）
```

脚本自动完成：release 编译 → 组装目录（`bili-cli.exe` + 自带 `ffmpeg.exe` + README）
→ 压缩。ffmpeg 探测顺序与程序一致：`BILIDOWN_FFMPEG` 环境变量 → 项目根 `ffmpeg\`、
`bin\` 子目录 → PATH → winget 目录。**发布包自带 ffmpeg 后用户无需任何安装**，
解压即用；未找到 ffmpeg 时包仍会产出，但用户需自行安装（`winget install Gyan.FFmpeg`）。

依赖：**ffmpeg**（用于 DASH 音视频流无损混流）。发布包自带 ffmpeg——把
`ffmpeg.exe` 放在 `bili-cli.exe` 旁边（或其 `ffmpeg\`、`bin\` 子目录）即可，
无需安装；没有自带时也可用系统安装的 ffmpeg。

程序按以下顺序自动查找 ffmpeg，任一路径命中即可：

1. 环境变量 `BILIDOWN_FFMPEG`（指向 `ffmpeg.exe`）
2. 配置文件的 `ffmpeg_path`
3. **程序同目录 / 同目录 `ffmpeg\` / `bin\` 子目录（自带 ffmpeg，优先于 PATH）**
4. `PATH`
5. winget 安装目录（`%LOCALAPPDATA%\Microsoft\WinGet\Packages\Gyan.FFmpeg_*`）
   —— **注意 winget 装的 ffmpeg 默认不在 PATH 上，程序会主动扫描**
6. `C:\Program Files\ffmpeg\bin\ffmpeg.exe` 等传统位置
7. 非 Windows：`/usr/local/bin`、`/usr/bin`、`/opt/homebrew/bin`

没有自带 ffmpeg 时的安装方式：`winget install Gyan.FFmpeg`（Windows）。

> 未安装 ffmpeg 时程序**不会丢弃已下载的数据**：会保留 `.video.m4s` / `.audio.m4s`
> 并提示手动混流命令（`ffmpeg -i 视频 -i 音频 -c copy 输出.mp4`）。

## 参考

- 原项目解析与完整重制策划案：../Bilidown-Rust重制策划案.md
- WBI 签名说明：docs/WBI.md
