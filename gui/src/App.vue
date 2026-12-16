<script setup lang="ts">
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { computed, onMounted, ref, watch } from "vue";

// ---------- 类型（与后端 DTO 对齐） ----------

interface PlanDto {
  index: number;
  bvid: string;
  cid: number;
  title: string;
  duration: number;
  page: number | null;
  episode: number | null;
}
interface QualityDto { qn: number; label: string; short: string }
interface ParseResult {
  bvid: string;
  title: string;
  up_name: string;
  up_uid: number;
  duration: number;
  cover_url: string;
  pubdate: number;
  kind_label: string;
  season_title: string;
  declared_total: number | null;
  truncated: boolean;
  items: PlanDto[];
  qualities: QualityDto[];
}
interface TaskDto {
  id: number;
  title: string;
  dest: string;
  state: string; // queued | running | paused | done | cancelled | failed
  error: string | null;
  stage: string;
  downloaded: number;
  total: number;
  speed_bps: number;
  fraction: number;
}
interface QrDto { key: string; svg: string }
interface LoginPollDto { state: string; uid: number; uname: string; is_vip: boolean }
interface MeDto { logged_in: boolean; uid: number; uname: string; is_vip: boolean; level: number }
interface SettingItem { key: string; value: string }
interface SettingsDto { config_path: string; logged_in: boolean; uid: number; items: SettingItem[] }
interface RecordDto {
  uid: string; upname: string; title: string; pic: string;
  bv: string; path: string; down_date: string; vid: string;
}
interface HistoryListDto { total: number; path: string; records: RecordDto[] }

// ---------- 全局状态 ----------

const tab = ref<"download" | "tasks" | "login" | "settings" | "history">("download");
const tasks = ref<TaskDto[]>([]);
const notice = ref("");
const noticeOk = ref(false);

function notify(msg: string, ok = false) {
  notice.value = msg;
  noticeOk.value = ok;
  setTimeout(() => { if (notice.value === msg) notice.value = ""; }, 5000);
}

// ---------- 工具 ----------

function fmtDur(sec: number): string {
  const s = Math.floor(sec % 60), m = Math.floor((sec / 60) % 60), h = Math.floor(sec / 3600);
  return h > 0
    ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`
    : `${m}:${String(s).padStart(2, "0")}`;
}
function fmtBytes(n: number): string {
  if (n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  return `${(n / 1024 ** i).toFixed(i > 0 ? 1 : 0)} ${units[i]}`;
}
function fmtSpeed(bps: number): string {
  return bps > 0 ? `${fmtBytes(bps)}/s` : "";
}
function fmtTime(ts: number): string {
  if (!ts) return "";
  return new Date(ts * 1000).toLocaleString("zh-CN", { hour12: false });
}

// ---------- 解析 / 下载 ----------

const bvInput = ref("");
const parsing = ref(false);
const parseErr = ref("");
const info = ref<ParseResult | null>(null);
const checked = ref<Set<number>>(new Set());
const preferQn = ref<number>(0); // 0 = 跟随设置
const preferCodec = ref<string>(""); // 空 = 跟随设置

const allChecked = computed(() =>
  info.value ? info.value.items.every(it => checked.value.has(it.index)) : false
);
const checkedCount = computed(() => checked.value.size);

async function parse() {
  const bv = bvInput.value.trim();
  if (!bv) return;
  parsing.value = true;
  parseErr.value = "";
  info.value = null;
  try {
    info.value = await invoke<ParseResult>("parse_video", { bv });
    checked.value = new Set(info.value.items.map(it => it.index));
    // 默认画质：选不高于当前最优的高清档（有登录时通常是实际最优）
    preferQn.value = info.value.qualities[0]?.qn ?? 0;
  } catch (e) {
    parseErr.value = String(e);
  } finally {
    parsing.value = false;
  }
}

function toggleAll() {
  if (!info.value) return;
  if (allChecked.value) checked.value.clear();
  else checked.value = new Set(info.value.items.map(it => it.index));
}

async function submitDownloads() {
  if (!info.value || checked.value.size === 0) return;
  const picked = info.value.items.filter(it => checked.value.has(it.index));
  let ok = 0, fail = 0;
  for (const it of picked) {
    try {
      await invoke("download_start", {
        bvid: it.bvid,
        cid: it.cid,
        index: it.index,
        kind: info.value.kind_label === "分P" ? "multipart"
          : info.value.kind_label === "合集" ? "collection" : "single",
        videoTitle: info.value.title,
        seasonTitle: info.value.season_title,
        itemTitle: it.title,
        upName: info.value.up_name,
        upUid: info.value.up_uid,
        coverUrl: info.value.cover_url,
        pubdate: info.value.pubdate,
        preferQn: preferQn.value,
        preferCodec: preferCodec.value,
      });
      ok++;
    } catch (e) {
      fail++;
      notify(`「${it.title}」提交失败: ${e}`);
    }
  }
  if (ok > 0) {
    notify(`已提交 ${ok} 个下载任务${fail ? `，${fail} 个失败` : ""}`, true);
    tab.value = "tasks";
  }
}

function stateLabel(s: string): string {
  return { queued: "排队中", running: "下载中", paused: "已暂停", done: "已完成", cancelled: "已取消", failed: "失败" }[s] ?? s;
}
function canPause(s: string) { return s === "running" || s === "queued"; }
function canResume(s: string) { return s === "paused"; }
function canCancel(s: string) { return s === "running" || s === "queued" || s === "paused"; }
function canRetry(s: string) { return s === "failed" || s === "cancelled"; }

async function taskAct(id: number, cmd: string, state: string) {
  try {
    const done = await invoke<boolean>(cmd, { id });
    if (!done) notify("操作未生效（任务可能已结束）");
    else if (cmd === "dl_retry") notify("已重新排队", true);
    else if (canResume(state)) notify("已恢复", true);
  } catch (e) { notify(String(e)); }
}
async function openFile(dest: string) {
  try { await invoke("open_path", { path: dest }); } catch (e) { notify(String(e)); }
}

onMounted(async () => {
  await listen<TaskDto[]>("dl-snap", ev => { tasks.value = ev.payload; });
  tasks.value = await invoke<TaskDto[]>("dl_list");
});

// 切到任务页时兜底拉一次快照：dl-snap 是轮询推送，
// 任务瞬间完成后后端推流已收尾，必须主动刷新一次才能看到终态
watch(tab, async t => {
  if (t === "tasks") {
    try { tasks.value = await invoke<TaskDto[]>("dl_list"); } catch { /* 忽略 */ }
  }
});

// ---------- 登录 ----------

const qr = ref<QrDto | null>(null);
const loginState = ref<"idle" | "waiting" | "scanned" | "success" | "expired">("idle");
const me = ref<MeDto | null>(null);
let pollTimer: number | null = null;

async function refreshMe() {
  try { me.value = await invoke<MeDto>("whoami"); } catch (e) { notify(String(e)); }
}

async function startLogin() {
  stopPoll();
  loginState.value = "waiting";
  qr.value = null;
  try {
    qr.value = await invoke<QrDto>("login_generate");
    const poll = async () => {
      if (!qr.value) return;
      try {
        const st = await invoke<LoginPollDto>("login_poll", { key: qr.value.key });
        if (st.state === "success") {
          loginState.value = "success";
          stopPoll();
          await refreshMe();
          notify(`欢迎，${st.uname}${st.is_vip ? "（大会员）" : ""}`, true);
        } else if (st.state === "expired") {
          loginState.value = "expired";
          stopPoll();
        } else {
          loginState.value = st.state === "scanned" ? "scanned" : "waiting";
          pollTimer = window.setTimeout(poll, 2000);
        }
      } catch (e) {
        notify(String(e));
        stopPoll();
      }
    };
    poll();
  } catch (e) {
    loginState.value = "idle";
    notify(String(e));
  }
}
function stopPoll() {
  if (pollTimer !== null) { clearTimeout(pollTimer); pollTimer = null; }
}
async function logout() {
  try {
    await invoke("logout");
    await refreshMe();
    notify("已退出登录", true);
  } catch (e) { notify(String(e)); }
}

// ---------- 设置 ----------

const settings = ref<SettingsDto | null>(null);
const CONFIG_KEYS_HINT: Record<string, string> = {
  output_dir: "输出目录（空 = exe 旁 Downloads）",
  prefer_qn: "首选画质 qn（0 = 跟随登录态）",
  prefer_codec: "首选编码（avc / hevc / av1，空 = 自动）",
  concurrency: "批量并发数（1–16）",
  file_template: "文件名模板（空 = 按类型自动）",
  folder_template: "子目录模板（空 = 不建子目录）",
  on_conflict: "重名策略（timestamp / overwrite）",
  write_nfo: "写入 NFO 元数据（1/0）",
  save_cover: "保存封面（1/0）",
  save_danmaku: "保存弹幕 ASS（1/0）",
  engine: "下载引擎（native / aria2c）",
  ffmpeg_path: "ffmpeg 路径（空 = 自动探测）",
};
const BOOL_KEYS = new Set(["write_nfo", "save_cover", "save_danmaku"]);
const settingDrafts = ref<Record<string, string>>({});
const dirtyKeys = ref<Set<string>>(new Set());

async function loadSettings() {
  try {
    settings.value = await invoke<SettingsDto>("get_settings");
    settingDrafts.value = Object.fromEntries(settings.value.items.map(i => [i.key, i.value]));
    dirtyKeys.value.clear();
  } catch (e) { notify(String(e)); }
}
function onDraft(key: string, ev: Event) {
  const v = (ev.target as HTMLInputElement).value;
  settingDrafts.value[key] = v;
  const orig = settings.value?.items.find(i => i.key === key)?.value ?? "";
  if (v !== orig) dirtyKeys.value.add(key); else dirtyKeys.value.delete(key);
}
async function saveSetting(key: string) {
  try {
    await invoke("set_setting", { key, value: settingDrafts.value[key] ?? "" });
    dirtyKeys.value.delete(key);
    await loadSettings();
    notify(`已保存 ${key}`, true);
  } catch (e) { notify(String(e)); }
}
async function saveAllDirty() {
  for (const key of [...dirtyKeys.value]) await saveSetting(key);
}

// ---------- 历史 ----------

const history = ref<HistoryListDto | null>(null);
const historyLoading = ref(false);

async function loadHistory() {
  historyLoading.value = true;
  try { history.value = await invoke<HistoryListDto>("history_list", { limit: 500 }); }
  catch (e) { notify(String(e)); }
  finally { historyLoading.value = false; }
}
async function exportHistory() {
  try {
    const p = await invoke<string>("history_export", { dest: null });
    notify(`已导出到 ${p}`, true);
  } catch (e) { notify(String(e)); }
}
async function importHistory() {
  const path = window.prompt("输入 .bilidownexport 文件路径：");
  if (!path) return;
  try {
    const n = await invoke<number>("history_import", { path });
    notify(`导入完成，新增 ${n} 条记录`, true);
    await loadHistory();
  } catch (e) { notify(String(e)); }
}
async function openRecord(r: RecordDto) {
  try { await invoke("open_path", { path: r.path }); } catch (e) { notify(String(e)); }
}

// tab 切换时按需加载
function switchTab(t: typeof tab.value) {
  tab.value = t;
  if (t === "settings") loadSettings();
  if (t === "history") loadHistory();
  if (t === "login") refreshMe();
}
</script>

<template>
  <div class="app">
    <header class="topbar">
      <div class="brand">Bilidown <span class="brand-rust">Rust</span></div>
      <nav class="tabs">
        <button :class="{ active: tab === 'download' }" @click="switchTab('download')">下载</button>
        <button :class="{ active: tab === 'tasks' }" @click="switchTab('tasks')">
          任务<span v-if="tasks.some(t => t.state === 'running' || t.state === 'queued')" class="dot" />
        </button>
        <button :class="{ active: tab === 'login' }" @click="switchTab('login')">账号</button>
        <button :class="{ active: tab === 'settings' }" @click="switchTab('settings')">设置</button>
        <button :class="{ active: tab === 'history' }" @click="switchTab('history')">已下载</button>
      </nav>
    </header>

    <div v-if="notice" :class="['notice', noticeOk ? 'ok' : 'err']">{{ notice }}</div>

    <main class="content">
      <!-- ====== 下载页 ====== -->
      <section v-show="tab === 'download'">
        <div class="row">
          <input
            v-model="bvInput"
            class="bv-input"
            placeholder="粘贴 BV 号或任意 B 站链接（视频 / 分P / 合集均可）"
            @keyup.enter="parse"
          />
          <button class="primary" :disabled="parsing || !bvInput.trim()" @click="parse">
            {{ parsing ? "解析中…" : "解析" }}
          </button>
        </div>
        <p v-if="parseErr" class="error">{{ parseErr }}</p>

        <div v-if="info" class="card">
          <div class="card-head">
            <img v-if="info.cover_url" class="cover" :src="info.cover_url" referrerpolicy="no-referrer" />
            <div class="meta">
              <h2 class="title">{{ info.title }}</h2>
              <p class="sub">
                {{ info.up_name }} · {{ fmtDur(info.duration) }} · {{ info.kind_label }}
                <template v-if="info.declared_total"> · 共 {{ info.declared_total }} 集</template>
                <template v-if="info.truncated"> · <span class="warn">列表被截断，仅显示前 120 项</span></template>
                <template v-if="info.pubdate"> · {{ fmtTime(info.pubdate) }}</template>
              </p>
              <p class="sub dim">{{ info.bvid }}</p>
            </div>
          </div>

          <div class="opts">
            <label>
              画质
              <select v-model.number="preferQn">
                <option v-if="info.qualities.some(q => !q.label.includes('会员'))" :value="0">跟随设置</option>
                <option v-for="q in info.qualities" :key="q.qn" :value="q.qn">{{ q.label }}</option>
              </select>
            </label>
            <label>
              编码
              <select v-model="preferCodec">
                <option value="">自动</option>
                <option value="avc">H.264 (AVC)</option>
                <option value="hevc">H.265 (HEVC)</option>
                <option value="av1">AV1</option>
              </select>
            </label>
            <label class="check-all">
              <input type="checkbox" :checked="allChecked" @change="toggleAll" /> 全选
            </label>
            <span class="spacer" />
            <span class="count">已选 {{ checkedCount }} / {{ info.items.length }} 项</span>
            <button class="primary" :disabled="checkedCount === 0" @click="submitDownloads">
              下载所选
            </button>
          </div>

          <ul class="items">
            <li v-for="it in info.items" :key="it.index">
              <label>
                <input
                  type="checkbox"
                  :checked="checked.has(it.index)"
                  @change="checked.has(it.index) ? checked.delete(it.index) : checked.add(it.index)"
                />
                <span class="idx">E{{ String(it.index).padStart(2, "0") }}</span>
                <span class="name">{{ it.title }}</span>
                <span class="dur">{{ fmtDur(it.duration) }}</span>
              </label>
            </li>
          </ul>
        </div>
      </section>

      <!-- ====== 任务页 ====== -->
      <section v-show="tab === 'tasks'">
        <p v-if="tasks.length === 0" class="empty">暂无下载任务</p>
        <ul class="tasks">
          <li v-for="t in tasks" :key="t.id" :class="t.state">
            <div class="t-head">
              <span class="t-title" :title="t.title">{{ t.title }}</span>
              <span :class="['badge', t.state]">{{ stateLabel(t.state) }}<template v-if="t.state === 'running'"> · {{ t.stage }}</template></span>
            </div>
            <div v-if="t.state === 'running' || t.state === 'paused'" class="bar">
              <div class="fill" :style="{ width: (t.fraction * 100).toFixed(1) + '%' }" />
            </div>
            <div class="t-sub">
              <span v-if="t.total > 0">{{ fmtBytes(t.downloaded) }} / {{ fmtBytes(t.total) }}</span>
              <span v-if="t.speed_bps > 0">{{ fmtSpeed(t.speed_bps) }}</span>
              <span v-if="t.error" class="error" :title="t.error">{{ t.error }}</span>
            </div>
            <div class="t-actions">
              <button v-if="canPause(t.state)" @click="taskAct(t.id, 'dl_pause', t.state)">暂停</button>
              <button v-if="canResume(t.state)" @click="taskAct(t.id, 'dl_resume', t.state)">继续</button>
              <button v-if="canCancel(t.state)" @click="taskAct(t.id, 'dl_cancel', t.state)">取消</button>
              <button v-if="canRetry(t.state)" @click="taskAct(t.id, 'dl_retry', t.state)">重试</button>
              <button v-if="t.dest && t.dest !== '.'" @click="openFile(t.dest)">打开目录</button>
            </div>
          </li>
        </ul>
      </section>

      <!-- ====== 账号页 ====== -->
      <section v-show="tab === 'login'">
        <div v-if="me?.logged_in" class="card">
          <h2>当前账号</h2>
          <p class="me-line">
            {{ me.uname }} <span class="dim">(UID {{ me.uid }})</span>
            <span v-if="me.is_vip" class="vip">大会员</span>
            <span class="dim">Lv{{ me.level }}</span>
          </p>
          <button class="danger" @click="logout">退出登录</button>
        </div>
        <div v-else class="card">
          <h2>扫码登录</h2>
          <p class="sub">登录后可下载 1080P 及以上画质、完整合集列表</p>
          <div v-if="qr" class="qr-box" v-html="qr.svg" />
          <p v-if="loginState === 'scanned'" class="ok-line">已在手机上确认，等待网页端…</p>
          <p v-else-if="loginState === 'waiting'">请用 B 站 App 扫描二维码</p>
          <p v-else-if="loginState === 'expired'" class="error">二维码已过期，请重新获取</p>
          <button class="primary" @click="startLogin">
            {{ loginState === "expired" ? "重新获取二维码" : qr ? "刷新二维码" : "生成二维码" }}
          </button>
        </div>
      </section>

      <!-- ====== 设置页 ====== -->
      <section v-show="tab === 'settings'">
        <div v-if="settings" class="card">
          <h2>设置</h2>
          <p class="sub dim">配置文件：{{ settings.config_path }}</p>
          <div v-for="item in settings.items" :key="item.key" class="setting-row">
            <label :for="'set-' + item.key">
              <code>{{ item.key }}</code>
              <span class="hint">{{ CONFIG_KEYS_HINT[item.key] ?? "" }}</span>
            </label>
            <template v-if="BOOL_KEYS.has(item.key)">
              <select
                :id="'set-' + item.key"
                :value="settingDrafts[item.key]"
                @change="onDraft(item.key, $event)"
              >
                <option value="1">开启</option>
                <option value="0">关闭</option>
              </select>
            </template>
            <template v-else>
              <input
                :id="'set-' + item.key"
                :value="settingDrafts[item.key]"
                @input="onDraft(item.key, $event)"
                @keyup.enter="saveSetting(item.key)"
              />
            </template>
            <button
              v-if="dirtyKeys.has(item.key)"
              class="primary small"
              @click="saveSetting(item.key)"
            >保存</button>
          </div>
          <div class="row" style="margin-top: 16px">
            <button class="primary" :disabled="dirtyKeys.size === 0" @click="saveAllDirty">
              保存全部修改（{{ dirtyKeys.size }}）
            </button>
          </div>
        </div>
      </section>

      <!-- ====== 历史页 ====== -->
      <section v-show="tab === 'history'">
        <div class="row" style="justify-content: space-between">
          <span class="sub">
            共 {{ history?.total ?? 0 }} 条记录
            <span v-if="history?.path" class="dim">（{{ history.path }}）</span>
          </span>
          <span>
            <button @click="loadHistory">刷新</button>
            <button @click="exportHistory">导出</button>
            <button @click="importHistory">导入</button>
          </span>
        </div>
        <p v-if="historyLoading" class="sub">加载中…</p>
        <p v-else-if="!history?.records.length" class="empty">暂无下载记录</p>
        <ul v-else class="records">
          <li v-for="r in history.records" :key="r.vid + r.down_date">
            <img v-if="r.pic" class="r-cover" :src="r.pic" referrerpolicy="no-referrer" />
            <div class="r-meta">
              <p class="r-title">{{ r.title }}</p>
              <p class="sub dim">{{ r.upname }} · {{ r.down_date }} · {{ r.bv }}</p>
              <p class="sub dim path" :title="r.path">{{ r.path }}</p>
            </div>
            <button @click="openRecord(r)">打开目录</button>
          </li>
        </ul>
      </section>
    </main>
  </div>
</template>

<style>
* { box-sizing: border-box; }
body {
  margin: 0;
  font-family: "Segoe UI", "Microsoft YaHei", system-ui, sans-serif;
  background: #f5f6fa;
  color: #2c3e50;
  font-size: 14px;
}
.app { display: flex; flex-direction: column; height: 100vh; }
.topbar {
  display: flex; align-items: center; gap: 24px;
  padding: 0 20px; height: 52px;
  background: #fff; border-bottom: 1px solid #e3e6ee;
  flex-shrink: 0;
}
.brand { font-size: 1.15rem; font-weight: 700; }
.brand-rust { color: #fb7299; }
.tabs { display: flex; gap: 4px; flex: 1; }
.tabs button {
  position: relative;
  padding: 8px 16px; border: none; background: none;
  font-size: 0.95rem; color: #666; cursor: pointer; border-radius: 8px;
}
.tabs button:hover { background: #f0f1f5; color: #2c3e50; }
.tabs button.active { background: #fce3ea; color: #fb7299; font-weight: 600; }
.dot {
  position: absolute; top: 6px; right: 4px;
  width: 7px; height: 7px; border-radius: 50%; background: #fb7299;
}
.content { flex: 1; overflow-y: auto; padding: 20px 24px 40px; }

.notice {
  position: fixed; top: 60px; left: 50%; transform: translateX(-50%);
  z-index: 100; max-width: 640px;
  padding: 10px 18px; border-radius: 8px; font-size: 0.9rem;
  box-shadow: 0 4px 16px rgba(0,0,0,0.15);
}
.notice.err { background: #fde8e8; color: #c0392b; border: 1px solid #f5b7b1; }
.notice.ok { background: #e8f8f0; color: #1e8449; border: 1px solid #a9dfbf; }

.row { display: flex; gap: 8px; align-items: center; margin-bottom: 16px; }
input, select {
  padding: 9px 12px; border: 1px solid #d0d3dc; border-radius: 8px;
  font-size: 0.95rem; outline: none; background: #fff; color: inherit;
}
input:focus, select:focus { border-color: #fb7299; }
.bv-input { flex: 1; }
button {
  padding: 9px 18px; border: none; border-radius: 8px;
  background: #e6e8ee; color: #2c3e50; font-size: 0.95rem; cursor: pointer;
}
button:hover { filter: brightness(0.96); }
button:disabled { opacity: 0.5; cursor: wait; }
button.primary { background: #fb7299; color: #fff; font-weight: 600; }
button.danger { background: #e74c3c; color: #fff; }
button.small { padding: 5px 12px; font-size: 0.85rem; }
.spacer { flex: 1; }
.error { color: #c0392b; font-size: 0.9rem; margin: 8px 0; }
.warn { color: #d35400; }
.dim { color: #999; }
.empty { color: #999; text-align: center; margin-top: 60px; }
.sub { color: #666; font-size: 0.88rem; margin: 4px 0; }

.card {
  background: #fff; border: 1px solid #e3e6ee; border-radius: 12px;
  padding: 18px 20px; margin-bottom: 16px;
}
.card-head { display: flex; gap: 16px; margin-bottom: 16px; }
.cover { width: 180px; height: 113px; object-fit: cover; border-radius: 8px; flex-shrink: 0; }
.meta { min-width: 0; }
.title { font-size: 1.15rem; margin: 0 0 6px; line-height: 1.4; }

.opts {
  display: flex; align-items: center; gap: 14px; flex-wrap: wrap;
  padding: 10px 0; border-top: 1px solid #f0f1f5; border-bottom: 1px solid #f0f1f5;
}
.opts label { display: flex; align-items: center; gap: 6px; font-size: 0.9rem; color: #666; }
.check-all { cursor: pointer; }
.count { color: #888; font-size: 0.9rem; }

.items { list-style: none; margin: 0; padding: 0; max-height: 420px; overflow-y: auto; }
.items li { border-bottom: 1px solid #f5f6fa; }
.items label {
  display: flex; align-items: center; gap: 10px;
  padding: 8px 4px; cursor: pointer;
}
.items label:hover { background: #fafbfd; }
.idx { color: #fb7299; font-weight: 600; min-width: 36px; font-size: 0.88rem; }
.name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.dur { color: #999; font-size: 0.85rem; }

.tasks { list-style: none; margin: 0; padding: 0; }
.tasks li {
  background: #fff; border: 1px solid #e3e6ee; border-radius: 10px;
  padding: 12px 16px; margin-bottom: 10px;
}
.tasks li.done { opacity: 0.75; }
.tasks li.failed { border-color: #f5b7b1; }
.t-head { display: flex; align-items: center; gap: 10px; }
.t-title {
  flex: 1; min-width: 0; font-weight: 600;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.badge {
  flex-shrink: 0; padding: 2px 10px; border-radius: 10px; font-size: 0.8rem;
  background: #eef0f4; color: #666;
}
.badge.running { background: #e8f4fd; color: #2471a3; }
.badge.done { background: #e8f8f0; color: #1e8449; }
.badge.failed { background: #fde8e8; color: #c0392b; }
.badge.paused { background: #fef5e7; color: #b9770e; }
.badge.cancelled { background: #eee; color: #999; }
.bar {
  height: 6px; background: #eef0f4; border-radius: 3px;
  margin: 10px 0 6px; overflow: hidden;
}
.fill { height: 100%; background: #fb7299; border-radius: 3px; transition: width 0.3s; }
.t-sub {
  display: flex; gap: 14px; font-size: 0.85rem; color: #888;
  overflow: hidden; white-space: nowrap;
}
.t-sub .error { margin: 0; overflow: hidden; text-overflow: ellipsis; }
.t-actions { display: flex; gap: 8px; margin-top: 10px; }
.t-actions button { padding: 5px 14px; font-size: 0.85rem; }

.me-line { font-size: 1.05rem; margin: 12px 0; }
.vip {
  background: linear-gradient(90deg, #f6d365, #fda085);
  color: #7a4a00; padding: 2px 10px; border-radius: 10px;
  font-size: 0.8rem; font-weight: 600; margin: 0 8px;
}
.qr-box {
  display: inline-flex; padding: 12px; background: #fff;
  border: 1px solid #e3e6ee; border-radius: 12px; margin: 12px 0;
}
.qr-box :deep(svg) { display: block; width: 200px; height: 200px; }
.ok-line { color: #1e8449; }

.setting-row {
  display: grid; grid-template-columns: 280px 1fr auto;
  gap: 12px; align-items: center;
  padding: 10px 0; border-bottom: 1px solid #f5f6fa;
}
.setting-row label { display: flex; flex-direction: column; gap: 2px; }
.setting-row code { font-size: 0.9rem; color: #2c3e50; font-weight: 600; }
.hint { font-size: 0.8rem; color: #999; }

.records { list-style: none; margin: 0; padding: 0; }
.records li {
  display: flex; align-items: center; gap: 14px;
  background: #fff; border: 1px solid #e3e6ee; border-radius: 10px;
  padding: 10px 14px; margin-bottom: 8px;
}
.r-cover {
  width: 110px; height: 69px; object-fit: cover; border-radius: 6px; flex-shrink: 0;
  background: #eef0f4;
}
.r-meta { flex: 1; min-width: 0; }
.r-title {
  margin: 0 0 4px; font-weight: 600;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.path { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
