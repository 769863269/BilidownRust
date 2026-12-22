<script setup lang="ts">
// 任务页：合并展示（合集 / 分P 任务归为一张可展开的堆叠卡片）+ 实时进度 + 暂停/继续/取消/重试/移除

import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { TaskDto } from "../types";
import {
  canCancel, canPause, canRetry, canResume, fmtBytes, fmtDur, fmtSpeed,
  groupTasks, isMuxing, notify, stageLabel, stateLabel, taskAct, tasks,
  type TaskGroup,
} from "../shared";

const expanded = ref<Set<number>>(new Set());
/** 已展开的组卡片（key = group 的展示键） */
const expandedGroups = ref<Set<string>>(new Set());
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

/** 全部任务按 group_id 聚合；没有 group_id 的任务各自成组（独立卡片）。 */
const groups = computed(() => groupTasks(tasks.value));

/** 当前筛选下可见的分组：组内只保留匹配筛选的子任务；组汇总仍按全组计算。 */
const shown = computed(() => {
  const f = FILTERS.find(x => x.key === filter.value);
  const out: { g: TaskGroup; items: TaskDto[] }[] = [];
  for (const g of groups.value) {
    const items = !f || !f.states ? g.tasks : g.tasks.filter(t => f.states!.includes(t.state));
    if (items.length) out.push({ g, items });
  }
  return out;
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
function pct(t: TaskDto) {
  const f = isMuxing(t) ? Math.min(1, Math.max(0, t.mux_fraction || 0)) : t.fraction;
  return (f * 100).toFixed(1);
}
function toggle(id: number) {
  const next = new Set(expanded.value);
  if (next.has(id)) next.delete(id); else next.add(id);
  expanded.value = next;
}
function toggleGroup(key: string) {
  const next = new Set(expandedGroups.value);
  if (next.has(key)) next.delete(key); else next.add(key);
  expandedGroups.value = next;
}

// 任务列表变化时清理已不存在的展开项（详情）。
watch(tasks, list => {
  const alive = new Set(list.map(t => t.id));
  const nextExp = new Set([...expanded.value].filter(id => alive.has(id)));
  if (nextExp.size !== expanded.value.size) expanded.value = nextExp;
  const aliveGroups = new Set(list.map(t => (t.group_id ? `g:${t.group_id}` : `t:${t.id}`)));
  const nextGroups = new Set([...expandedGroups.value].filter(k => aliveGroups.has(k)));
  if (nextGroups.size !== expandedGroups.value.size) expandedGroups.value = nextGroups;
});

// ---------- 组卡片汇总展示 ----------

function kindLabel(kind: string) {
  return kind === "collection" ? "合集" : kind === "multipart" ? "分P" : "任务组";
}
function groupPct(g: TaskGroup) {
  if (g.stage === "muxing" && g.muxing > 0) {
    return (Math.min(1, Math.max(0, g.mux_fraction || 0)) * 100).toFixed(1);
  }
  return (Math.min(1, Math.max(0, g.fraction || 0)) * 100).toFixed(1);
}
function groupEta(g: TaskGroup) {
  let remain = 0;
  for (const t of g.tasks) {
    if (t.state === "running" && !isMuxing(t) && t.total > 0) remain += Math.max(0, t.total - t.downloaded);
  }
  return g.speed_bps > 0 && remain > 0 ? fmtDur(remain / g.speed_bps) : "";
}
function groupBreakdown(g: TaskGroup): string {
  const parts: string[] = [];
  const transferring = (g.counts.running ?? 0) - g.muxing;
  if (transferring > 0) parts.push(`下载中 ${transferring}`);
  if (g.counts.queued) parts.push(`排队 ${g.counts.queued}`);
  if (g.muxing) parts.push(`混流中 ${g.muxing}`);
  if (g.counts.paused) parts.push(`暂停 ${g.counts.paused}`);
  if (g.counts.failed) parts.push(`失败 ${g.counts.failed}`);
  if (g.counts.cancelled) parts.push(`取消 ${g.counts.cancelled}`);
  if (g.counts.done) parts.push(`完成 ${g.counts.done}`);
  return parts.join(" · ");
}
function groupHasDest(g: TaskGroup) {
  return g.tasks.some(t => t.dest && t.dest !== ".");
}
function firstDest(g: TaskGroup): string {
  const t = g.tasks.find(x => x.state === "done" && x.dest && x.dest !== ".")
    ?? g.tasks.find(x => x.dest && x.dest !== ".");
  return t?.dest ?? "";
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
  if (!dest || opening.value.has(dest)) return;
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

// ---------- 组级操作（复用单任务命令，逐个调用；逐个任务独立成败，最后汇总提示） ----------

type GroupCmd = "pause" | "resume" | "cancel" | "retry" | "remove";
const GROUP_LABEL: Record<GroupCmd, string> = {
  pause: "暂停", resume: "继续", cancel: "取消", retry: "重试", remove: "移除记录",
};

/** 组级操作实际会作用于哪些子任务（只有符合该命令语义的才执行）。 */
function groupEligible(g: TaskGroup, cmd: GroupCmd): TaskDto[] {
  if (cmd === "pause") return g.tasks.filter(t => canPause(t.state));
  if (cmd === "resume") return g.tasks.filter(t => canResume(t.state));
  if (cmd === "cancel") return g.tasks.filter(t => canCancel(t.state));
  if (cmd === "retry") return g.tasks.filter(t => canRetry(t.state));
  return g.tasks.filter(t => isTerminal(t.state));
}

async function groupAct(g: TaskGroup, cmd: GroupCmd) {
  const list = groupEligible(g, cmd);
  if (!list.length) return;
  if (cmd === "cancel" && !confirm(`取消「${g.title}」中 ${list.length} 个下载任务？已下载的分片会保留，可稍后继续。`)) return;
  let ok = 0, fail = 0;
  try {
    // 一次 IPC 批量执行（后端只写一次 tasks.json），不再逐个 invoke
    const res = await invoke<{ ok: number; fail: number }>("dl_batch", {
      ids: list.map(t => t.id),
      op: cmd,
    });
    ok = res.ok;
    fail = res.fail;
  } catch (e) {
    fail = list.length;
    notify(`${GROUP_LABEL[cmd]}失败：${e}`);
  }
  const okNote = cmd === "remove"
    ? `已从列表移除 ${ok} 条任务记录（不会删除已下载的文件）`
    : `${GROUP_LABEL[cmd]}：成功 ${ok} 个`;
  notify(`${okNote}${fail ? `${ok > 0 ? "，" : ""}失败/未生效 ${fail} 个` : ""}`, ok > 0 && fail === 0);
}
function groupOpenDir(g: TaskGroup) {
  const dest = firstDest(g);
  if (dest) openDir(dest);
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

    <p v-if="shown.length === 0" class="empty">暂无下载任务</p>

    <template v-for="entry in shown" :key="entry.g.key">
      <!-- 单视频（无分组）：独立任务行 -->
      <ul v-if="!entry.g.groupId" class="tasks">
        <li v-for="t in entry.items" :key="t.id" :class="[t.state, { open: expanded.has(t.id) }]">
          <div class="t-head">
            <div class="t-titlewrap">
              <span class="t-title" :title="t.title">{{ t.title }}</span>
              <div class="t-tags">
                <span v-if="t.kind" class="tag kind">{{ t.kind }}</span>
                <span v-if="t.prefer_qn" class="tag">画质 {{ qnLabel(t.prefer_qn) }}</span>
                <span class="tag">编码 {{ codecLabel(t.prefer_codec) }}</span>
                <span v-if="isTerminal(t.state)" class="tag">进度 {{ pct(t) }}%</span>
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
            <div class="wide"><span class="dim">输出路径</span><code>{{ t.dest === "." ? "尚未确定（排队/下载中）" : t.dest }}</code></div>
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

      <!-- 合集 / 分P：同一 group_id 的任务合并成一张可展开的堆叠卡片 -->
      <div v-else class="task-group" :class="[entry.g.state, { open: expandedGroups.has(entry.g.key) }]">
        <div class="g-card">
          <div class="g-head">
            <img v-if="entry.g.cover_url" class="g-cover" :src="entry.g.cover_url" loading="lazy" decoding="async" referrerpolicy="no-referrer" />
            <div class="t-titlewrap">
              <span class="g-title" :title="entry.g.title">{{ entry.g.title }}</span>
              <div class="t-tags">
                <span class="tag kind">{{ kindLabel(entry.g.kind) }}</span>
                <span class="tag">已提交 {{ entry.g.tasks.length }} 项</span>
                <span v-if="entry.g.total > 0" class="tag">{{ fmtBytes(entry.g.downloaded) }} / {{ fmtBytes(entry.g.total) }}</span>
              </div>
            </div>
            <span :class="['badge', entry.g.state]">
              {{ stateLabel(entry.g.state) }}<template v-if="entry.g.stage === 'muxing'"> · 混流中 {{ groupPct(entry.g) }}%</template>
            </span>
          </div>

          <div class="bar">
            <div class="fill" :style="{ width: groupPct(entry.g) + '%' }" />
          </div>
          <div class="t-sub">
            <span class="t-pct">{{ groupPct(entry.g) }}%</span>
            <span v-if="entry.g.speed_bps > 0">{{ fmtSpeed(entry.g.speed_bps) }}</span>
            <span v-if="groupEta(entry.g)">剩余 {{ groupEta(entry.g) }}</span>
            <span class="g-breakdown">{{ groupBreakdown(entry.g) }}</span>
          </div>

          <div class="g-actions">
            <button :disabled="groupEligible(entry.g, 'pause').length === 0" @click="groupAct(entry.g, 'pause')">暂停全部（{{ groupEligible(entry.g, 'pause').length }}）</button>
            <button :disabled="groupEligible(entry.g, 'resume').length === 0" @click="groupAct(entry.g, 'resume')">继续全部（{{ groupEligible(entry.g, 'resume').length }}）</button>
            <button :disabled="groupEligible(entry.g, 'cancel').length === 0" @click="groupAct(entry.g, 'cancel')">取消全部（{{ groupEligible(entry.g, 'cancel').length }}）</button>
            <button :disabled="groupEligible(entry.g, 'retry').length === 0" @click="groupAct(entry.g, 'retry')">重试失败（{{ groupEligible(entry.g, 'retry').length }}）</button>
            <button v-if="groupHasDest(entry.g)" :disabled="opening.has(firstDest(entry.g))" @click="groupOpenDir(entry.g)">打开目录</button>
            <button
              v-if="groupEligible(entry.g, 'remove').length > 0"
              class="ghost danger"
              @click="groupAct(entry.g, 'remove')"
            >移除记录（{{ groupEligible(entry.g, 'remove').length }}）</button>
            <span class="spacer" />
            <button class="ghost" @click="toggleGroup(entry.g.key)">
              {{ expandedGroups.has(entry.g.key) ? "收起 ▲" : "展开 ▼" }}
            </button>
          </div>

          <div v-if="expandedGroups.has(entry.g.key)" class="g-children">
            <p v-if="entry.items.length !== entry.g.tasks.length" class="sub dim">
              当前筛选只显示 {{ entry.items.length }} / {{ entry.g.tasks.length }} 项（卡片汇总仍按全组计算）
            </p>
            <div v-for="t in entry.items" :key="t.id" :class="['t-child', t.state, { open: expanded.has(t.id) }]">
              <div class="t-head">
                <div class="t-titlewrap">
                  <span class="t-title" :title="t.title">{{ t.title }}</span>
                  <div class="t-tags">
                    <span v-if="t.prefer_qn" class="tag">画质 {{ qnLabel(t.prefer_qn) }}</span>
                    <span class="tag">编码 {{ codecLabel(t.prefer_codec) }}</span>
                    <span v-if="isTerminal(t.state)" class="tag">进度 {{ pct(t) }}%</span>
                  </div>
                </div>
                <span :class="['badge', t.state]">
                  {{ stateLabel(t.state) }}<template v-if="t.state === 'running'"> · {{ stageLabel(t.stage) }}<template v-if="isMuxing(t)"> {{ pct(t) }}%</template></template>
                </span>
              </div>

              <div class="bar"><div class="fill" :style="{ width: pct(t) + '%' }" /></div>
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
                <span v-if="t.error" class="error" :title="t.error">{{ t.error }}</span>
              </div>

              <div v-if="expanded.has(t.id)" class="t-detail">
                <div><span class="dim">任务 ID</span><code>{{ t.id }}</code></div>
                <div><span class="dim">BV 号</span><code>{{ t.bvid || "—" }}</code></div>
                <div><span class="dim">CID</span><code>{{ t.cid || "—" }}</code></div>
                <div><span class="dim">类型</span><code>{{ t.kind || "—" }}</code></div>
                <div class="wide"><span class="dim">输出路径</span><code>{{ t.dest === "." ? "尚未确定（排队/下载中）" : t.dest }}</code></div>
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
            </div>
          </div>
        </div>
      </div>
    </template>
  </section>
</template>
