<script setup lang="ts">
// 已下载页：历史记录列表 + 导出/导入 + 打开目录

import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { HistoryListDto, RecordDto } from "../types";
import { notify } from "../shared";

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

defineExpose({ loadHistory });
</script>

<template>
  <section>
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
</template>
