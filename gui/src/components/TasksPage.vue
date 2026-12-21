<script setup lang="ts">
// 任务页：任务详情 + 实时进度 + 暂停/继续/取消/重试/移除 + 多选批量操作

import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { TaskDto } from "../types";
import { canCancel, canPause, canRetry, canResume, fmtBytes, fmtDur, fmtSpeed, notify, stageLabel, stateLabel, taskAct, tasks } from "../shared";

const expanded = ref<Set<number>>(new Set());
const filter = ref<string>("all");

const FILTERS: { key: string; label: string; states: string[] | null }[] = [
  { key: "all", label: "全部", states: null },
  { key: "active", label: "下载中", states: ["running", "queued"] },
  { key: "paused", label: "已暂停", states: ["paused"] },
  { key: "failed", label: "失败/取消", states: ["failed", "cancelled"] },
  { key: "done", label: "已完成", states: ["done"] },
];

const counts = computed(() => {
  const c: Record<string, number> = { running: 0, queued: 0, paused: 0, failed: 0, cancelled: 0, done: 0 };
  for (const t of tasks.value) c[t.state] = (c[t.state] ?? 0) + 1;
  return c;
});

const shown = computed(() => {
  const f = FILTERS.find(x => x.key === filter.value);
  if (!f || !f.states) return tasks.value;
  return tasks.value.filter(t => f.states!.includes(t.state));
});

/** 全部运行中任务的合计速度与剩余时间；混流阶段不参与字节 ETA。 */
const totals = computed(() => {
  let speed = 0, remain = 0, muxing = 0;
  for (const t of tasks.value) {
    if (t.state !== "running") continue;
    if (isMuxing(t)) { muxing++; continue; }
    speed += t.speed_bps || 0;
    if (t.total > 0) remain += Math.max(0, t.total - t.downloaded);
  }
  return { speed, remain, muxing };
});
const eta = computed(() => {
  const { speed, remain } = totals.value;
  return speed > 0 && remain > 0 ? fmtDur(remain / speed) : "";
});

const QN_LABEL: Record<number, string> = {
  127: "8K", 126: "杜比", 125: "HDR", 120: "4K", 116: "1080P60", 112: "1080P+",
  80: "1080P", 74: "720P60", 64: "720P", 32: "480P", 16: "360P", 6: "240P",
};
const CODEC_LABEL: Record<string, string> = { "": "自动", avc1: "H.264", hev1: "H.265", av01: "AV1" };

function qnLabel(qn: number) {
  if (!qn) return "自动";
  return QN_LABEL[qn] ?? `qn ${qn}`;
}
function codecLabel(codec: string) {
  return CODEC_LABEL[codec] ?? (codec || "自动");
}
function isTerminal(s: string) {
  return s === "done" || s === "failed" || s === "cancelled";
}
/** 传输已完成、ffmpeg 正在混流（主进度条此时应体现混流进度而不是 100% 字节进度）。 */
function isMuxing(t: TaskDto) {
  return t.state === "running" && t.stage === "muxing";
}
function toggle(id: number) {
  const next = new Set(expanded.value);
  if (next.has(id)) next.delete(id); else next.add(id);
  expanded.value = next;
}
function pct(t: TaskDto) {
  const f = isMuxing(t) ? Math.min(1, Math.max(0, t.mux_fraction || 0)) : t.fraction;
  return (f * 100).toFixed(1);
}

// ---------- 多选与批量操作 ----------

const selected = ref<Set<number>>(new Set());

// 任务列表变化时清理已不存在的选中项与展开项。
watch(tasks, list => {
  const alive = new Set(list.map(t => t.id));
  const nextSel = new Set([...selected.value].filter(id => alive.has(id)));
  if (nextSel.size !== selected.value.size) selected.value = nextSel;
  const nextExp = new Set([...expanded.value].filter(id => alive.has(id)));
  if (nextExp.size !== expanded.value.size) expanded.value = nextExp;
});

const allShownSelected = computed(() => shown.value.length > 0 && shown.value.every(t => selected.value.has(t.id)));
const someShownSelected = computed(() => shown.value.some(t => selected.value.has(t.id)));
const selectedTasks = computed(() => tasks.value.filter(t => selected.value.has(t.id)));

function toggleSelect(id: number) {
  const next = new Set(selected.value);
  if (next.has(id)) next.delete(id); else next.add(id);
  selected.value = next;
}
function toggleSelectAll() {
  const next = new Set(selected.value);
  if (allShownSelected.value) for (const t of shown.value) next.delete(t.id);
  else for (const t of shown.value) next.add(t.id);
  selected.value = next;
}
function clearSelection() {
  selected.value = new Set();
}

const BATCH_ACTIONS = ["dl_pause", "dl_resume", "dl_cancel", "dl_retry", "dl_remove"] as const;
type BatchCmd = (typeof BATCH_ACTIONS)[number];
const BATCH_LABEL: Record<BatchCmd, string> = {
  dl_pause: "暂停", dl_resume: "继续", dl_cancel: "取消", dl_retry: "重试", dl_remove: "移除记录",
};

/** 某批量操作对当前选中任务中实际可执行的那部分任务。 */
function eligible(cmd: BatchCmd): TaskDto[] {
  const list = selectedTasks.value;
  if (cmd === "dl_pause") return list.filter(t => canPause(t.state));
  if (cmd === "dl_resume") return list.filter(t => canResume(t.state));
  if (cmd === "dl_cancel") return list.filter(t => canCancel(t.state));
  if (cmd === "dl_retry") return list.filter(t => canRetry(t.state));
  return list.filter(t => isTerminal(t.state));
}

async function batchRun(cmd: BatchCmd) {
  const list = eligible(cmd);
  if (!list.length) return;
  if (cmd === "dl_cancel" && !confirm(`取消选中的 ${list.length} 个下载任务？已下载的分片会保留，可稍后继续。`)) return;
  let ok = 0, fail = 0;
  for (const t of list) {
    try {
      const done = await invoke<boolean>(cmd, { id: t.id });
      if (done) ok++; else fail++;
    } catch { fail++; }
  }
  const okNote = cmd === "dl_remove"
    ? `已从列表移除 ${ok} 条任务记录（不会删除已下载的文件）`
    : `${BATCH_LABEL[cmd]}：成功 ${ok} 个`;
  notify(`${okNote}${fail ? `${ok > 0 ? "，" : ""}失败/未生效 ${fail} 个` : ""}`, ok > 0 && fail === 0);
  if (cmd === "dl_remove" && ok > 0) {
    const next = new Set(selected.value);
    for (const t of list) next.delete(t.id);
    selected.value = next;
  }
}

// ---------- 打开目录（幂等：同一路径连点只打开一次） ----------

const OPEN_COOLDOWN_MS = 1500; // 与后端 open_path 的防抖窗口一致
const opening = ref<Set<string>>(new Set());

function markOpening(key: string, on: boolean) {
  const next = new Set(opening.value);
  if (on) next.add(key); else next.delete(key);
  opening.value = next;
}
async function openDir(dest: string) {
  if (opening.value.has(dest)) return;
  markOpening(dest, true);
  try {
    await invoke("open_path", { path: dest });
  } catch (e) {
    notify(String(e));
  } finally {
    // 冷却期结束后才允许再次点击；期间后端也会吞掉重复请求
    setTimeout(() => markOpening(dest, false), OPEN_COOLDOWN_MS);
  }
}
async function act(id: number, cmd: string, state: string) {
  const done = await taskAct(id, cmd);
  if (done && canResume(state)) notify("已继续下载", true);
}
</script>

<template>
  <section class="tasks-page">
    <div class="tasks-summary card">
      <div class="ts-item"><b>{{ counts.running + counts.queued }}</b><span>活动中</span></div>
      <div class="ts-item"><b>{{ counts.paused }}</b><span>已暂停</span></div>
      <div class="ts-item"><b>{{ counts.failed + counts.cancelled }}</b><span>失败/取消</span></div>
      <div class="ts-item"><b>{{ counts.done }}</b><span>已完成</span></div>
      <div v-if="totals.speed > 0" class="ts-item"><b>{{ fmtSpeed(totals.speed) }}</b><span>总速度</span></div>
      <div v-if="eta" class="ts-item"><b>{{ eta }}</b><span>剩余时间</span></div>
      <div class="ts-filters">
        <button
          v-for="f in FILTERS"
          :key="f.key"
          :class="['ghost', { active: filter === f.key }]"
          @click="filter = f.key"
        >{{ f.label }}</button>
      </div>
    </div>

    <div class="tasks-tools card">
      <label class="sel-all">
        <input
          type="checkbox"
          :checked="allShownSelected"
          :indeterminate.prop="someShownSelected && !allShownSelected"
          @change="toggleSelectAll"
        />
        全选本页（{{ shown.length }}）
      </label>
      <span v-if="selected.size" class="sel-info">已选 {{ selected.size }} 项</span>
      <div v-if="selected.size" class="batch-bar">
        <button
          v-for="cmd in BATCH_ACTIONS"
          :key="cmd"
          :class="{ ghost: cmd !== 'dl_remove', 'ghost danger': cmd === 'dl_remove' }"
          :disabled="eligible(cmd).length === 0"
          @click="batchRun(cmd)"
        >{{ BATCH_LABEL[cmd] }}（{{ eligible(cmd).length }}）</button>
        <button class="ghost" @click="clearSelection">清空选择</button>
      </div>
    </div>

    <p v-if="shown.length === 0" class="empty">暂无下载任务</p>
    <ul class="tasks">
      <li v-for="t in shown" :key="t.id" :class="[t.state, { open: expanded.has(t.id), selected: selected.has(t.id) }]">
        <div class="t-head">
          <input
            type="checkbox"
            class="sel-box"
            :checked="selected.has(t.id)"
            :aria-label="`选择 ${t.title}`"
            @change="toggleSelect(t.id)"
          />
          <div class="t-titlewrap">
            <span class="t-title" :title="t.title">{{ t.title }}</span>
            <div class="t-tags">
              <span v-if="t.kind" class="tag kind">{{ t.kind }}</span>
              <span v-if="t.prefer_qn" class="tag">画质 {{ qnLabel(t.prefer_qn) }}</span>
              <span class="tag">编码 {{ codecLabel(t.prefer_codec) }}</span>
              <span v-if="isTerminal(t.state)" class="tag">用时/进度 {{ pct(t) }}%</span>
            </div>
          </div>
          <span :class="['badge', t.state]">
            {{ stateLabel(t.state) }}<template v-if="t.state === 'running'"> · {{ stageLabel(t.stage) }}<template v-if="isMuxing(t)"> {{ pct(t) }}%</template></template>
          </span>
        </div>

        <div class="bar">
          <div class="fill" :style="{ width: pct(t) + '%' }" />
        </div>
        <div class="t-sub">
          <span class="t-pct">{{ pct(t) }}%</span>
          <template v-if="isMuxing(t)">
            <span>混流中</span>
            <span class="dim">ffmpeg 正在合成音视频…</span>
          </template>
          <template v-else>
            <span v-if="t.total > 0">{{ fmtBytes(t.downloaded) }} / {{ fmtBytes(t.total) }}</span>
            <span v-if="t.speed_bps > 0">{{ fmtSpeed(t.speed_bps) }}</span>
          </template>
          <span v-if="t.added_at" class="dim">提交于 {{ t.added_at }}</span>
          <span v-if="t.error" class="error" :title="t.error">{{ t.error }}</span>
        </div>

        <div v-if="expanded.has(t.id)" class="t-detail">
          <div><span class="dim">任务 ID</span><code>{{ t.id }}</code></div>
          <div><span class="dim">BV 号</span><code>{{ t.bvid || "—" }}</code></div>
          <div><span class="dim">CID</span><code>{{ t.cid || "—" }}</code></div>
          <div><span class="dim">类型</span><code>{{ t.kind || "—" }}</code></div>
          <div class="wide"><span class="dim">输出路径</span><code>{{ t.dest === "." ? "下载中（尚未确定）" : t.dest }}</code></div>
        </div>

        <div class="t-actions">
          <button v-if="canPause(t.state)" @click="act(t.id, 'dl_pause', t.state)">暂停</button>
          <button v-if="canResume(t.state)" @click="act(t.id, 'dl_resume', t.state)">继续</button>
          <button v-if="canCancel(t.state)" @click="act(t.id, 'dl_cancel', t.state)">取消</button>
          <button v-if="canRetry(t.state)" @click="act(t.id, 'dl_retry', t.state)">重试</button>
          <button v-if="t.dest && t.dest !== '.'" :disabled="opening.has(t.dest)" @click="openDir(t.dest)">打开目录</button>
          <button class="ghost" @click="toggle(t.id)">{{ expanded.has(t.id) ? "收起详情" : "详情" }}</button>
          <button v-if="isTerminal(t.state)" class="ghost danger" @click="act(t.id, 'dl_remove', t.state)">移除记录</button>
        </div>
      </li>
    </ul>
  </section>
</template>
