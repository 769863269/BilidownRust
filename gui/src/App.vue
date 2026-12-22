<script setup lang="ts">
// 应用外壳：顶栏 tab 导航 + 页面切换 + 全局通知条。
// 各页面逻辑在 components/ 下；共享状态与工具在 shared.ts / types.ts。

import { nextTick, onMounted, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import ParsePage from "./components/ParsePage.vue";
import ResultsPage from "./components/ResultsPage.vue";
import TasksPage from "./components/TasksPage.vue";
import LoginPage from "./components/LoginPage.vue";
import SettingsPage from "./components/SettingsPage.vue";
import HistoryPage from "./components/HistoryPage.vue";
import ToolsPage from "./components/ToolsPage.vue";
import { notify, notice, noticeOk, setupTasks, tasks } from "./shared";
import { cards } from "./parseStore";
import type { TaskDto, UpdateInfo } from "./types";
import type { TabKey } from "./types";

const tab = ref<TabKey>("parse");
// 主题：浅色 / 深色，保存在 localStorage，随界面生效。
const theme = ref<"light" | "dark">(localStorage.getItem("theme") === "dark" ? "dark" : "light");
function applyTheme() {
  document.body.dataset.theme = theme.value;
  localStorage.setItem("theme", theme.value);
}
function toggleTheme() { theme.value = theme.value === "dark" ? "light" : "dark"; }
watch(theme, applyTheme);
const parsePage = ref<InstanceType<typeof ParsePage> | null>(null);
const loginPage = ref<InstanceType<typeof LoginPage> | null>(null);
const settingsPage = ref<InstanceType<typeof SettingsPage> | null>(null);
const historyPage = ref<InstanceType<typeof HistoryPage> | null>(null);
const contentEl = ref<HTMLElement | null>(null);

// 切页时按需加载（各页 defineExpose 的加载函数）
function switchTab(t: TabKey) {
  tab.value = t;
  // 各页面共用同一个滚动容器：切页后回到顶部，避免从上个页面滚到一半的位置开始看
  nextTick(() => {
    if (contentEl.value) contentEl.value.scrollTop = 0;
  });
  if (t === "settings") settingsPage.value?.loadSettings();
  if (t === "history") historyPage.value?.loadHistory();
  if (t === "login") loginPage.value?.refreshMe();
  if (t === "parse") parsePage.value?.loadOutputDir();
}

onMounted(async () => {
  applyTheme();
  try { await setupTasks(); } catch (e) { notify(String(e)); }
  // 初始化完成后再让后端显示窗口（后端创建窗口时是隐藏的，避免 WebView2 加载期间的白屏）
  try { await invoke("ui_ready"); } catch { /* 忽略 */ }
  // 启动时静默检查更新：只有发现新版本才提示，同一版本只提示一次；失败不打扰
  try {
    const info = await invoke<UpdateInfo>("check_update");
    if (info.has_update && localStorage.getItem("update-notified") !== info.latest) {
      localStorage.setItem("update-notified", info.latest);
      notify(`发现新版本 v${info.latest}（当前 v${info.current}），可在「设置 → 更新检查」查看`);
    }
  } catch { /* 静默降级 */ }
});

// 兜底：切到任务页时立即拉一次快照。
// dl-snap 事件驱动推送后终态应在毫秒级送达，这里仅防事件监听建立前的竞态。
watch(tab, t => {
  if (t === "tasks") {
    // 失败静默（事件推送仍会更新任务列表），但必须处理拒绝，避免未处理的 Promise 异常
    invoke<TaskDto[]>("dl_list").then(s => { tasks.value = s; }).catch(() => { /* 忽略 */ });
  }
});
</script>

<template>
  <div class="app">
    <header class="topbar">
      <div class="brand">Bilidown <span class="brand-rust">Rust</span></div>
      <nav class="tabs">
        <button :class="{ active: tab === 'parse' }" @click="switchTab('parse')">解析</button>
        <button :class="{ active: tab === 'results' }" @click="switchTab('results')">
          解析结果<span v-if="cards.length > 0" class="dot" />
        </button>
        <button :class="{ active: tab === 'tasks' }" @click="switchTab('tasks')">
          任务<span v-if="tasks.some(t => t.state === 'running' || t.state === 'queued')" class="dot" />
        </button>
        <button :class="{ active: tab === 'login' }" @click="switchTab('login')">账号</button>
        <button :class="{ active: tab === 'settings' }" @click="switchTab('settings')">设置</button>
        <button :class="{ active: tab === 'history' }" @click="switchTab('history')">已下载</button>
        <button :class="{ active: tab === 'tools' }" @click="switchTab('tools')">工具</button>
      </nav>
      <button class="ghost small theme-btn" :title="theme === 'dark' ? '切换为浅色' : '切换为深色'" @click="toggleTheme">
        {{ theme === "dark" ? "☀ 浅色" : "🌙 深色" }}
      </button>
    </header>

    <Transition name="toast">
      <div v-if="notice" :class="['notice', noticeOk ? 'ok' : 'err']">{{ notice }}</div>
    </Transition>

    <main ref="contentEl" class="content">
      <ParsePage v-show="tab === 'parse'" ref="parsePage" @parsed="switchTab('results')" @open-settings="switchTab('settings')" />
      <ResultsPage v-show="tab === 'results'" @submitted="switchTab('tasks')" />
      <TasksPage v-show="tab === 'tasks'" />
      <LoginPage v-show="tab === 'login'" ref="loginPage" />
      <SettingsPage v-show="tab === 'settings'" ref="settingsPage" />
      <HistoryPage v-show="tab === 'history'" ref="historyPage" />
      <ToolsPage v-show="tab === 'tools'" />
    </main>
  </div>
</template>

<style>
/* ===== 全局样式（各组件样式集中在 App.vue，保持单一样式源） ===== */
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
.content > * { animation: page-in 0.22s ease both; }
@keyframes page-in {
  from { opacity: 0; transform: translateY(8px); }
  to { opacity: 1; transform: translateY(0); }
}
.topbar { transition: background-color 0.25s ease, border-color 0.25s ease; }
.toast-enter-active, .toast-leave-active { transition: opacity 0.22s ease, transform 0.22s ease; }
.toast-enter-from, .toast-leave-to { opacity: 0; transform: translate(-50%, -10px) scale(0.98); }
@keyframes fade-slide {
  from { opacity: 0; transform: translateY(-4px); }
  to { opacity: 1; transform: translateY(0); }
}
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
  position: fixed; top: 60px; left: 50%; transform: translate(-50%, 0) scale(1);
  z-index: 100; max-width: 640px;
  padding: 10px 18px; border-radius: 8px; font-size: 0.9rem;
  box-shadow: 0 4px 16px rgba(0,0,0,0.15);
}
.notice.err { background: #fde8e8; color: #c0392b; border: 1px solid #f5b7b1; }
.notice.ok { background: #e8f8f0; color: #1e8449; border: 1px solid #a9dfbf; }

.row { display: flex; gap: 8px; align-items: center; margin-bottom: 16px; }
input, select, textarea {
  padding: 9px 12px; border: 1px solid #d0d3dc; border-radius: 8px;
  font-size: 0.95rem; outline: none; background: #fff; color: inherit;
  transition: border-color 0.16s ease, box-shadow 0.16s ease, background-color 0.25s ease, color 0.25s ease;
}
input:focus, select:focus, textarea:focus { border-color: #fb7299; box-shadow: 0 0 0 3px rgba(251, 114, 153, 0.15); }
textarea { font-family: inherit; resize: vertical; }
.bv-input { flex: 1; }
button {
  padding: 9px 18px; border: none; border-radius: 8px;
  background: #e6e8ee; color: #2c3e50; font-size: 0.95rem; cursor: pointer;
  transition: background-color 0.16s ease, color 0.16s ease, border-color 0.16s ease,
    opacity 0.16s ease, box-shadow 0.16s ease, transform 0.08s ease;
}
button:hover { filter: brightness(0.96); }
button:disabled { opacity: 0.5; cursor: not-allowed; }
button:active:not(:disabled) { transform: translateY(1px) scale(0.985); }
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
  transition: background-color 0.25s ease, border-color 0.25s ease, box-shadow 0.2s ease;
}
.card-head { display: flex; gap: 16px; margin-bottom: 16px; }
.cover { width: 180px; height: 113px; object-fit: cover; border-radius: 8px; flex-shrink: 0; }
.meta { min-width: 0; }
.remove-card { margin-left: auto; align-self: flex-start; flex-shrink: 0; }
.title { font-size: 1.15rem; margin: 0 0 6px; line-height: 1.4; }

/* 下载页 */
.parse-page { max-width: 920px; margin: 0 auto; }
.parse-card { padding: 24px 26px; }
.page-title { margin: 0 0 6px; font-size: 1.25rem; }
.area-hint { margin: 0 0 10px; }
.parse-input { display: block; width: 100%; min-height: 96px; line-height: 1.6; }
.parse-actions { margin: 14px 0 4px; flex-wrap: wrap; }
.action-hint { margin-left: 4px; }
.parse-errors { margin: 8px 0 0; padding-left: 20px; }
.first-hint { margin: 10px 0 0; }
.results-toolbar { flex-wrap: wrap; }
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
.items .loading-row { padding: 8px 4px; font-size: 0.88rem; }
.items.loading { opacity: 0.55; transition: opacity 0.2s; }
.idx { color: #fb7299; font-weight: 600; min-width: 36px; font-size: 0.88rem; }
.name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.dur { color: #999; font-size: 0.85rem; }

/* 下载页：分页条（列表下方） */
.pager {
  display: flex; align-items: center; justify-content: space-between;
  flex-wrap: wrap; gap: 8px 14px;
  margin-top: 10px; padding-top: 10px;
  border-top: 1px solid #f0f1f5;
}
.pager-btns { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.pager-num { min-width: 32px; padding-left: 8px; padding-right: 8px; text-align: center; }
.pager-num.active { background: #fce3ea; border-color: #fb7299; color: #fb7299; font-weight: 600; }
.pager-num.active:hover { background: #fce3ea; color: #fb7299; }
.pager-ellipsis { color: #999; padding: 0 2px; user-select: none; }
.pager-info { color: #999; font-size: 0.85rem; white-space: nowrap; }

/* 任务页 */
.tasks { list-style: none; margin: 0; padding: 0; }
.tasks li {
  background: #fff; border: 1px solid #e3e6ee; border-radius: 10px;
  padding: 12px 16px; margin-bottom: 10px;
  transition: background-color 0.25s ease, border-color 0.25s ease, box-shadow 0.2s ease, opacity 0.2s ease;
}
.tasks li:hover, .records li:hover { box-shadow: 0 3px 10px rgba(0, 0, 0, 0.06); }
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
.fill { height: 100%; background: #fb7299; border-radius: 3px; transition: width 0.35s linear; }
.t-sub {
  display: flex; gap: 14px; font-size: 0.85rem; color: #888;
  overflow: hidden; white-space: nowrap;
}
.t-sub .error { margin: 0; overflow: hidden; text-overflow: ellipsis; }
.t-actions { display: flex; gap: 8px; margin-top: 10px; }
.t-actions button { padding: 5px 14px; font-size: 0.85rem; }

/* 账号页 */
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

/* 设置页 */
.setting-row {
  display: grid; grid-template-columns: 280px 1fr auto;
  gap: 12px; align-items: center;
  padding: 10px 0; border-bottom: 1px solid #f5f6fa;
}
.setting-row label { display: flex; flex-direction: column; gap: 2px; }
.setting-row code { font-size: 0.9rem; color: #2c3e50; font-weight: 600; }
.hint { font-size: 0.8rem; color: #999; }

/* 已下载页 */
.records { list-style: none; margin: 0; padding: 0; }
.records li {
  display: flex; align-items: center; gap: 14px;
  background: #fff; border: 1px solid #e3e6ee; border-radius: 10px;
  padding: 10px 14px; margin-bottom: 8px;
  transition: background-color 0.25s ease, border-color 0.25s ease, box-shadow 0.2s ease;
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
.history-toolbar { justify-content: space-between; flex-wrap: wrap; }
.history-search { flex: 1; min-width: 220px; max-width: 420px; }
.r-actions { display: flex; flex-direction: column; gap: 6px; flex-shrink: 0; }
.r-actions button { padding: 5px 12px; font-size: 0.82rem; }
.save-location-row { margin-bottom: 12px; gap: 10px; }
.save-location-row .sub { margin: 0; }

/* 任务页扩展：汇总条、标签、详情、批量工具栏 */
.tasks-tools {
  display: flex; align-items: center; gap: 12px; flex-wrap: wrap;
  padding: 10px 18px;
}
.sel-all { display: inline-flex; align-items: center; gap: 6px; cursor: pointer; font-size: 0.88rem; }
.sel-all input, .sel-box { width: 15px; height: 15px; margin: 0; accent-color: #fb7299; cursor: pointer; }
.sel-box { flex-shrink: 0; }
.sel-info { color: #fb7299; font-weight: 600; font-size: 0.88rem; }
.batch-bar { display: flex; gap: 6px; flex-wrap: wrap; margin-left: auto; }
.batch-bar button { padding: 5px 12px; font-size: 0.82rem; }
.tasks li.selected { border-color: #fb7299; box-shadow: inset 0 0 0 1px #fb7299; }
.tasks li.selected.done { opacity: 1; }
.tasks-summary {
  display: flex; align-items: center; gap: 22px; flex-wrap: wrap;
  padding: 12px 18px;
}
.ts-item { display: flex; align-items: baseline; gap: 6px; }
.ts-item b { font-size: 1.25rem; }
.ts-item span { font-size: 0.82rem; color: #888; }
.ts-filters { margin-left: auto; display: flex; gap: 6px; flex-wrap: wrap; }
.ts-filters button { padding: 5px 12px; font-size: 0.82rem; }
button.ghost { background: transparent; border: 1px solid #d0d3dc; color: #666; }
button.ghost:hover { background: #f0f1f5; color: #2c3e50; filter: none; }
button.ghost.active { background: #fce3ea; border-color: #fb7299; color: #fb7299; font-weight: 600; }
button.ghost.danger { color: #c0392b; border-color: #f5b7b1; }
.t-titlewrap { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 4px; }
.t-tags { display: flex; gap: 6px; flex-wrap: wrap; }
.tag { font-size: 0.75rem; color: #666; background: #eef0f4; border-radius: 6px; padding: 1px 7px; }
.tag.kind { background: #fce3ea; color: #c9577c; }
.t-pct { font-weight: 600; color: #2c3e50; }
.t-detail {
  display: grid; grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 8px 16px; margin-top: 10px; padding: 10px 12px;
  background: #fafbfd; border: 1px solid #f0f1f5; border-radius: 8px;
  font-size: 0.84rem;
}
.t-detail > div { min-width: 0; }
.t-detail .wide { grid-column: 1 / -1; }
.t-detail .dim { display: block; margin-bottom: 2px; font-size: 0.78rem; }
.t-detail code { word-break: break-all; color: #2c3e50; }

/* 任务页：合集 / 分P 任务合并为堆叠卡片 */
.task-group { position: relative; margin-bottom: 16px; padding-bottom: 12px; }
.task-group .g-card {
  position: relative; z-index: 2;
  background: #fff; border: 1px solid #e3e6ee; border-radius: 12px;
  padding: 14px 18px;
  box-shadow: 0 2px 6px rgba(0, 0, 0, 0.04);
  transition: background-color 0.25s ease, border-color 0.25s ease, box-shadow 0.2s ease, opacity 0.2s ease;
}
.task-group .g-card:hover { box-shadow: 0 4px 14px rgba(0, 0, 0, 0.08); }
/* 折叠时的堆叠效果：卡片下方露出两层错位的底边 */
.task-group:not(.open)::before {
  content: ""; position: absolute; left: 10px; right: 10px; top: 8px; bottom: 4px;
  border-radius: 12px; background: #fff; border: 1px solid #e3e6ee; z-index: 1;
  box-shadow: 0 2px 4px rgba(0,0,0,0.05);
}
.task-group:not(.open)::after {
  content: ""; position: absolute; left: 22px; right: 22px; top: 16px; bottom: 0;
  border-radius: 12px; background: #fff; border: 1px solid #e3e6ee; z-index: 0;
}
.task-group.failed .g-card { border-color: #f5b7b1; }
.task-group.done .g-card { opacity: 0.8; }
.g-head { display: flex; align-items: flex-start; gap: 12px; }
.g-cover { width: 96px; height: 60px; object-fit: cover; border-radius: 8px; flex-shrink: 0; background: #eef0f4; }
.g-title {
  flex: 1; min-width: 0; font-weight: 700; font-size: 1rem;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.g-actions { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; margin-top: 10px; }
.g-actions button { padding: 5px 12px; font-size: 0.82rem; }
.g-children {
  margin-top: 12px; border-top: 1px dashed #e3e6ee; padding-top: 6px;
  animation: fade-slide 0.2s ease both;
  transition: border-top-color 0.25s ease;
}
.t-child { padding: 10px 4px 8px; border-bottom: 1px solid #f5f6fa; }
.t-child:last-child { border-bottom: none; }
.t-child.done { opacity: 0.75; }
.t-child.failed .t-title { color: #c0392b; }
.g-breakdown { color: #999; font-size: 0.8rem; }

/* 设置页扩展 */
.settings-head { display: flex; align-items: center; justify-content: space-between; gap: 16px; }
.settings-head h2 { margin: 0 0 6px; }
.setting-group h3 { margin: 0 0 8px; font-size: 1rem; }
.setting-row:last-child { border-bottom: none; }
.setting-name { font-size: 0.9rem; color: #2c3e50; font-weight: 600; font-family: Consolas, monospace; }
.setting-input { display: flex; gap: 8px; min-width: 0; }
.setting-input input, .setting-input select { flex: 1; min-width: 0; }
.setting-input input[type="number"] { max-width: 120px; }
.state-card { text-align: center; padding: 36px 20px; }
.state-card .primary { margin-top: 8px; }
.update-card .update-line { margin: 6px 0 0; color: #2e7d32; font-size: 0.9rem; display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.update-card .update-notes {
  white-space: pre-wrap; word-break: break-word;
  background: #f7f8fa; border: 1px solid #eceef3; border-radius: 8px;
  padding: 8px 12px; margin: 8px 0 0; max-height: 160px; overflow-y: auto;
  font-size: 0.82rem; color: #555; font-family: inherit;
}

/* ===== 深色主题（body[data-theme="dark"]） ===== */
body[data-theme="dark"] { background: #16181f; color: #dfe3ec; }
body[data-theme="dark"] .topbar { background: #1e212a; border-bottom-color: #2e323e; }
body[data-theme="dark"] .tabs button { color: #9aa1b1; }
body[data-theme="dark"] .tabs button:hover { background: #262a34; color: #fff; }
body[data-theme="dark"] .tabs button.active { background: #3b2530; color: #fb7299; }
body[data-theme="dark"] .card,
body[data-theme="dark"] .tasks li,
body[data-theme="dark"] .records li { background: #1e212a; border-color: #2e323e; }
body[data-theme="dark"] input,
body[data-theme="dark"] select,
body[data-theme="dark"] textarea { background: #262a34; border-color: #3a3f4d; color: #dfe3ec; }
body[data-theme="dark"] button { background: #2f3442; color: #dfe3ec; }
body[data-theme="dark"] button.ghost { color: #aab1c2; border-color: #3a3f4d; }
body[data-theme="dark"] button.ghost:hover { background: #2c3140; color: #fff; }
body[data-theme="dark"] .notice.ok { background: #143326; color: #7fe0a5; border-color: #1f5a3f; }
body[data-theme="dark"] .notice.err { background: #3a1d1d; color: #f5b7b1; border-color: #6b2b2b; }
body[data-theme="dark"] .items li,
body[data-theme="dark"] .setting-row { border-color: #262a34; }
body[data-theme="dark"] .items label:hover { background: #232733; }
body[data-theme="dark"] .pager { border-top-color: #2a2e3a; }
body[data-theme="dark"] .pager-num.active { background: #3b2530; border-color: #fb7299; color: #fb7299; }
body[data-theme="dark"] .pager-num.active:hover { background: #3b2530; color: #fb7299; }
body[data-theme="dark"] .pager-ellipsis,
body[data-theme="dark"] .pager-info { color: #8a91a2; }
body[data-theme="dark"] .t-detail { background: #181b23; border-color: #2a2e3a; }
body[data-theme="dark"] .tag,
body[data-theme="dark"] .badge { background: #2b3040; color: #c3c9d6; }
body[data-theme="dark"] .tag.kind { background: #3b2530; color: #f298b8; }
body[data-theme="dark"] .bar { background: #2a2e3a; }
body[data-theme="dark"] .dim { color: #8a91a2; }
body[data-theme="dark"] .sub,
body[data-theme="dark"] .opts label { color: #aab1c2; }
body[data-theme="dark"] .update-card .update-notes { background: #181b23; border-color: #2a2e3a; color: #c3c9d6; }
body[data-theme="dark"] .t-detail code,
body[data-theme="dark"] .t-pct,
body[data-theme="dark"] .setting-name { color: #dfe3ec; }
body[data-theme="dark"] .task-group .g-card,
body[data-theme="dark"] .task-group:not(.open)::before,
body[data-theme="dark"] .task-group:not(.open)::after { background: #1e212a; border-color: #2e323e; }
body[data-theme="dark"] .g-children { border-top-color: #2e323e; }
body[data-theme="dark"] .t-child { border-bottom-color: #262a34; }
body[data-theme="dark"] .t-child.failed .t-title { color: #f5b7b1; }

/* 系统开启「减少动态效果」时：关闭装饰性动画与过渡，保持功能可用 */
@media (prefers-reduced-motion: reduce) {
  *, *::before, *::after {
    animation-duration: 0.01ms !important;
    animation-iteration-count: 1 !important;
    transition-duration: 0.01ms !important;
  }
}
</style>
