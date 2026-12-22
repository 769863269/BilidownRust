<script setup lang="ts">
// 已下载页：历史记录列表 + 搜索 + 定位文件/打开目录 + 移除记录 + 导出/导入（系统文件对话框）

import { computed, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import type { HistoryListDto, RecordDto } from "../types";
import { notify } from "../shared";

const history = ref<HistoryListDto | null>(null);
const historyLoading = ref(false);
const loadingMore = ref(false);
const historyError = ref("");
const busy = ref<"" | "export" | "import">("");
const keyword = ref("");
const removing = ref<Set<string>>(new Set());
/** 首次只取最近 60 条，底部「加载更多」再增量拉取（最多 500 条，后端历史本身的上限）。 */
const PAGE_SIZE = 60;
const pageLimit = ref(PAGE_SIZE);

async function loadHistory(reset = true) {
  if (reset) pageLimit.value = PAGE_SIZE;
  if (loadingMore.value) return;
  const loading = reset || !history.value;
  if (loading) historyLoading.value = true; else loadingMore.value = true;
  historyError.value = "";
  try {
    history.value = await invoke<HistoryListDto>("history_list", { limit: pageLimit.value });
  } catch (e) {
    if (reset || !history.value) historyError.value = String(e);
    notify(`读取历史失败：${String(e)}`);
  } finally {
    historyLoading.value = false;
    loadingMore.value = false;
  }
}

async function loadMore() {
  if (!history.value || history.value.records.length >= history.value.total) return;
  pageLimit.value += PAGE_SIZE;
  await loadHistory(false);
}

/** 按标题 / UP 主 / BV 号 / 下载日期过滤（不区分大小写）。 */
const filtered = computed<RecordDto[]>(() => {
  const rows = history.value?.records ?? [];
  const kw = keyword.value.trim().toLowerCase();
  if (!kw) return rows;
  return rows.filter((r) =>
    [r.title, r.upname, r.bv, r.down_date, r.vid].some((f) => f.toLowerCase().includes(kw))
  );
});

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
    await loadHistory(false);
  } catch (e) { notify(`导入失败：${String(e)}`); }
  finally { busy.value = ""; }
}

// ---------- 定位文件 / 打开目录（幂等：同一记录连点只打开一次） ----------

const OPEN_COOLDOWN_MS = 1500; // 与后端 open_path 的防抖窗口一致
const opening = ref<Set<string>>(new Set());

function markOpening(key: string, on: boolean) {
  const next = new Set(opening.value);
  if (on) next.add(key); else next.delete(key);
  opening.value = next;
}
/// 优先「定位文件」（在资源管理器中选中媒体文件）；旧记录无 file 时退回打开目录。
async function openRecord(r: RecordDto) {
  const key = r.vid || r.path;
  if (opening.value.has(key)) return;
  const target = r.file && r.file.trim() ? r.file : r.path;
  markOpening(key, true);
  try {
    await invoke("open_path", { path: target });
  } catch (e) {
    notify(String(e));
  } finally {
    // 冷却期结束后才允许再次点击；期间后端也会吞掉重复请求
    setTimeout(() => markOpening(key, false), OPEN_COOLDOWN_MS);
  }
}

// ---------- 移除记录（不删文件，不弹确认框） ----------

async function removeRecord(r: RecordDto) {
  const key = r.vid;
  if (removing.value.has(key)) return;
  removing.value = new Set(removing.value).add(key);
  try {
    const removed = await invoke<boolean>("history_remove", { vid: r.vid });
    notify(removed ? "已移除历史记录（不会删除已下载的文件）" : "记录不存在（可能已被移除）", true);
    await loadHistory(false);
  } catch (e) {
    notify(`移除失败：${String(e)}`);
  } finally {
    const next = new Set(removing.value);
    next.delete(key);
    removing.value = next;
  }
}

defineExpose({ loadHistory });
</script>

<template>
  <section>
    <div class="row history-toolbar">
      <input
        v-model="keyword"
        class="history-search"
        type="search"
        placeholder="搜索标题 / UP 主 / BV 号 / 下载日期…"
      />
      <span v-if="keyword.trim()" class="count">
        筛选出 {{ filtered.length }} 条
        <template v-if="history && history.records.length < history.total">
          （仅在已加载的 {{ history.records.length }} / {{ history.total }} 条中搜索，加载更多可查更早记录）
        </template>
        <template v-else> / {{ history?.total ?? 0 }} 条</template>
      </span>
      <span class="spacer"></span>
      <span class="sub">
        共 {{ history?.total ?? 0 }} 条记录
        <span v-if="history?.path" class="dim" :title="history.path">（{{ history.path }}）</span>
      </span>
      <span class="row">
        <button :disabled="historyLoading || loadingMore" @click="loadHistory()">刷新</button>
        <button :disabled="busy !== ''" @click="exportHistory">{{ busy === 'export' ? '导出中…' : '导出…' }}</button>
        <button :disabled="busy !== ''" @click="importHistory">{{ busy === 'import' ? '导入中…' : '导入…' }}</button>
      </span>
    </div>

    <div v-if="historyError && !history" class="card state-card">
      <p class="error">读取历史失败：{{ historyError }}</p>
    </div>
    <p v-else-if="historyLoading && !history" class="sub">加载中…</p>
    <p v-else-if="!history?.records.length" class="empty">暂无下载记录</p>
    <p v-else-if="!filtered.length" class="empty">没有匹配「{{ keyword.trim() }}」的记录</p>
    <ul v-else class="records">
      <li v-for="r in filtered" :key="r.vid + r.down_date">
        <img v-if="r.pic" class="r-cover" :src="r.pic" loading="lazy" decoding="async" referrerpolicy="no-referrer" />
        <div class="r-meta">
          <p class="r-title" :title="r.title">{{ r.title }}</p>
          <p class="sub dim">{{ r.upname }} · {{ r.down_date }} · {{ r.bv }}</p>
          <p class="sub dim path" :title="r.file || r.path">{{ r.file || r.path }}</p>
        </div>
        <div class="r-actions">
          <button :disabled="opening.has(r.vid || r.path)" @click="openRecord(r)">{{ r.file ? '定位文件' : '打开目录' }}</button>
          <button :disabled="removing.has(r.vid)" @click="removeRecord(r)">移除记录</button>
        </div>
      </li>
    </ul>
    <div v-if="history && history.records.length < history.total" class="row load-more-row">
      <button :disabled="historyLoading || loadingMore" @click="loadMore">
        {{ loadingMore ? "加载中…" : `加载更多（已显示 ${history.records.length} / ${history.total}）` }}
      </button>
      <span v-if="keyword.trim() && filtered.length === 0 && history.records.length < history.total" class="sub dim">
        更早的记录尚未加载，可点「加载更多」继续搜索
      </span>
    </div>
  </section>
</template>
