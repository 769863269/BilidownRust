<script setup lang="ts">
// 已下载页：历史记录列表 + 导出/导入（系统文件对话框）+ 打开目录

import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import type { HistoryListDto, RecordDto } from "../types";
import { notify } from "../shared";

const history = ref<HistoryListDto | null>(null);
const historyLoading = ref(false);
const historyError = ref("");
const busy = ref<"" | "export" | "import">("");

async function loadHistory() {
  historyLoading.value = true;
  historyError.value = "";
  try {
    history.value = await invoke<HistoryListDto>("history_list", { limit: 500 });
  } catch (e) {
    historyError.value = String(e);
    notify(`读取历史失败：${String(e)}`);
  } finally { historyLoading.value = false; }
}

function todayStamp() {
  const d = new Date();
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}`;
}

async function exportHistory() {
  busy.value = "export";
  try {
    const dest = await save({
      title: "导出下载历史",
      defaultPath: `bilidown-history-${todayStamp()}.bilidownexport`,
      filters: [
        { name: "Bilidown 导出文件", extensions: ["bilidownexport", "json"] },
        { name: "全部文件", extensions: ["*"] },
      ],
    });
    if (!dest) return; // 用户取消
    const p = await invoke<string>("history_export", { dest });
    notify(`已导出到 ${p}`, true);
  } catch (e) { notify(`导出失败：${String(e)}`); }
  finally { busy.value = ""; }
}

async function importHistory() {
  busy.value = "import";
  try {
    const selected = await open({
      title: "选择要导入的历史文件",
      multiple: false,
      filters: [
        { name: "Bilidown 导出文件", extensions: ["bilidownexport", "json"] },
        { name: "全部文件", extensions: ["*"] },
      ],
    });
    if (typeof selected !== "string" || !selected) return; // 用户取消
    const n = await invoke<number>("history_import", { path: selected });
    notify(`导入完成，新增 ${n} 条记录`, true);
    await loadHistory();
  } catch (e) { notify(`导入失败：${String(e)}`); }
  finally { busy.value = ""; }
}

// ---------- 打开目录（幂等：同一路径连点只打开一次） ----------

const OPEN_COOLDOWN_MS = 1500; // 与后端 open_path 的防抖窗口一致
const opening = ref<Set<string>>(new Set());

function openingKey(r: RecordDto) {
  return r.path;
}
function markOpening(key: string, on: boolean) {
  const next = new Set(opening.value);
  if (on) next.add(key); else next.delete(key);
  opening.value = next;
}
async function openRecord(r: RecordDto) {
  const key = openingKey(r);
  if (opening.value.has(key)) return;
  markOpening(key, true);
  try {
    await invoke("open_path", { path: r.path });
  } catch (e) {
    notify(String(e));
  } finally {
    // 冷却期结束后才允许再次点击；期间后端也会吞掉重复请求
    setTimeout(() => markOpening(key, false), OPEN_COOLDOWN_MS);
  }
}

defineExpose({ loadHistory });
</script>

<template>
  <section>
    <div class="row history-toolbar">
      <span class="sub">
        共 {{ history?.total ?? 0 }} 条记录
        <span v-if="history?.path" class="dim">（{{ history.path }}）</span>
      </span>
      <span class="row">
        <button :disabled="historyLoading" @click="loadHistory">刷新</button>
        <button :disabled="busy !== ''" @click="exportHistory">{{ busy === 'export' ? '导出中…' : '导出…' }}</button>
        <button :disabled="busy !== ''" @click="importHistory">{{ busy === 'import' ? '导入中…' : '导入…' }}</button>
      </span>
    </div>

    <div v-if="historyError && !history" class="card state-card">
      <p class="error">读取历史失败：{{ historyError }}</p>
      <button class="primary" @click="loadHistory">重试</button>
    </div>
    <p v-else-if="historyLoading && !history" class="sub">加载中…</p>
    <p v-else-if="!history?.records.length" class="empty">暂无下载记录</p>
    <ul v-else class="records">
      <li v-for="r in history!.records" :key="r.vid + r.down_date">
        <img v-if="r.pic" class="r-cover" :src="r.pic" referrerpolicy="no-referrer" />
        <div class="r-meta">
          <p class="r-title" :title="r.title">{{ r.title }}</p>
          <p class="sub dim">{{ r.upname }} · {{ r.down_date }} · {{ r.bv }}</p>
          <p class="sub dim path" :title="r.path">{{ r.path }}</p>
        </div>
        <button :disabled="opening.has(openingKey(r))" @click="openRecord(r)">打开目录</button>
      </li>
    </ul>
  </section>
</template>
