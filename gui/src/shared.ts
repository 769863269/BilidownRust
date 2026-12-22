// 全局工具与跨页面共享状态。

import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { TaskDto } from "./types";

// ---------- 格式化 ----------

export function fmtDur(sec: number): string {
  const s = Math.floor(sec % 60), m = Math.floor((sec / 60) % 60), h = Math.floor(sec / 3600);
  return h > 0
    ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`
    : `${m}:${String(s).padStart(2, "0")}`;
}
export function fmtBytes(n: number): string {
  if (n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  return `${(n / 1024 ** i).toFixed(i > 0 ? 1 : 0)} ${units[i]}`;
}
export function fmtSpeed(bps: number): string {
  return bps > 0 ? `${fmtBytes(bps)}/s` : "";
}
export function fmtTime(ts: number): string {
  if (!ts) return "";
  return new Date(ts * 1000).toLocaleString("zh-CN", { hour12: false });
}

// ---------- 全局通知条 ----------

export const notice = ref("");
export const noticeOk = ref(false);
let noticeSeq = 0;

export function notify(msg: string, ok = false) {
  const seq = ++noticeSeq;
  notice.value = msg;
  noticeOk.value = ok;
  // 用序号判断而不是比较文案：连续出现相同文案时，旧定时器不会把新通知提前清掉
  setTimeout(() => { if (noticeSeq === seq) notice.value = ""; }, 5000);
}

// ---------- 任务状态助手（下载页 / 任务页共用） ----------

export function stateLabel(s: string): string {
  return { queued: "排队中", running: "下载中", paused: "已暂停", done: "已完成", cancelled: "已取消", failed: "失败" }[s] ?? s;
}
export function stageLabel(s: string): string {
  return { transfer: "下载中", queued: "排队中", muxing: "混流中" }[s?.toLowerCase?.() ?? ""] ?? s;
}
export function canPause(s: string) { return s === "running" || s === "queued"; }
export function canResume(s: string) { return s === "paused"; }
export function canCancel(s: string) { return s === "running" || s === "queued" || s === "paused"; }
export function canRetry(s: string) { return s === "failed" || s === "cancelled"; }
/** 传输已完成、ffmpeg 正在混流（主进度条这时应体现混流进度而不是 100% 字节进度）。 */
export function isMuxing(t: TaskDto) {
  return t.state === "running" && t.stage === "muxing";
}

// ---------- 任务分组（合集 / 分P 任务合并成一张堆叠卡片） ----------

export interface TaskGroup {
  /** 展示用唯一键：分组任务为 `g:<group_id>`，单视频为 `t:<id>` */
  key: string;
  /** 合集/分P 分组标识；单视频任务为 null（独立卡片） */
  groupId: string | null;
  title: string;
  kind: string;
  cover_url: string;
  tasks: TaskDto[];
  total: number;
  downloaded: number;
  speed_bps: number;
  fraction: number;
  mux_fraction: number;
  /** 运行中且处于混流阶段的任务数 */
  muxing: number;
  counts: Record<string, number>;
  /** 复合状态：按 失败 > 下载中 > 排队 > 暂停 > 取消 > 完成 取第一个存在的 */
  state: string;
  /** transfer / muxing / queued */
  stage: string;
}

const GROUP_STATE_ORDER = ["failed", "running", "queued", "paused", "cancelled", "done"];

/** 把任务列表按 group_id 聚合为展示分组；没有 group_id 的任务各自成组。导出以便单测。 */
export function groupTasks(list: TaskDto[]): TaskGroup[] {
  const map = new Map<string, TaskDto[]>();
  for (const t of list) {
    const key = t.group_id ? `g:${t.group_id}` : `t:${t.id}`;
    const arr = map.get(key);
    if (arr) arr.push(t); else map.set(key, [t]);
  }
  const out: TaskGroup[] = [];
  for (const [key, raw] of map) {
    const tasks = [...raw].sort((a, b) => a.id - b.id);
    const first = tasks[0];
    const counts: Record<string, number> = { queued: 0, running: 0, paused: 0, failed: 0, cancelled: 0, done: 0 };
    let total = 0, downloaded = 0, speed = 0, muxing = 0, muxSum = 0, runningTransfer = false;
    for (const t of tasks) {
      counts[t.state] = (counts[t.state] ?? 0) + 1;
      total += Math.max(0, t.total || 0);
      downloaded += Math.max(0, t.downloaded || 0);
      if (isMuxing(t)) {
        muxing += 1;
        muxSum += Math.min(1, Math.max(0, t.mux_fraction || 0));
      } else if (t.state === "running") {
        runningTransfer = true;
        speed += t.speed_bps || 0;
      }
    }
    const state = GROUP_STATE_ORDER.find(s => (counts[s] ?? 0) > 0) ?? first.state;
    const fraction = total > 0
      ? Math.min(1, downloaded / total)
      : (tasks.length ? (counts.done ?? 0) / tasks.length : 0);
    out.push({
      key,
      groupId: first.group_id ?? null,
      title: (first.group_title && first.group_title.trim()) || first.title || "",
      kind: first.group_kind || "",
      cover_url: first.cover_url || "",
      tasks,
      total,
      downloaded,
      speed_bps: speed,
      fraction,
      mux_fraction: muxing > 0 ? muxSum / muxing : 0,
      muxing,
      counts,
      state,
      stage: runningTransfer ? "transfer" : muxing > 0 ? "muxing" : state === "queued" ? "queued" : "transfer",
    });
  }
  return out;
}

/**
 * 分页条的页码序列：始终包含首页、末页和当前页前后各一页，
 * 中间断档用 "…" 占位。total 为总页数（>=1），current 会被夹紧到合法范围。
 * 例：pageList(5, 10) → [1, "…", 4, 5, 6, "…", 10]。导出以便单测。
 */
export function pageList(current: number, total: number): (number | "…")[] {
  const pages = Math.max(1, Math.floor(total));
  const cur = Math.min(Math.max(1, Math.floor(current)), pages);
  if (pages <= 1) return [1];
  if (pages <= 5) return Array.from({ length: pages }, (_, i) => i + 1);
  const wanted = new Set<number>([1, pages, cur - 1, cur, cur + 1]);
  const nums = [...wanted].filter(p => p >= 1 && p <= pages).sort((a, b) => a - b);
  const out: (number | "…")[] = [];
  let prev = 0;
  for (const p of nums) {
    if (prev && p - prev > 1) out.push("…");
    out.push(p);
    prev = p;
  }
  return out;
}

// ---------- 任务列表（全局单例：顶栏红点 + 任务页共用） ----------

export const tasks = ref<TaskDto[]>([]);

/** 任务状态迁移提示（完成 / 失败）。导出以便单测。 */
const lastStates = new Map<number, string>();
export function handleSnapshot(list: TaskDto[]) {
  for (const t of list) {
    const prev = lastStates.get(t.id);
    if (prev && prev !== t.state && prev !== "done" && prev !== "failed") {
      if (t.state === "done") notify(`下载完成：${t.title}`, true);
      else if (t.state === "failed") notify(`下载失败：${t.title}${t.error ? ` — ${t.error}` : ""}`);
    }
    lastStates.set(t.id, t.state);
  }
  // 清掉已不在列表里的任务记录（被移除/任务队列重建），避免 Map 无限增长
  const alive = new Set(list.map(t => t.id));
  for (const id of [...lastStates.keys()]) {
    if (!alive.has(id)) lastStates.delete(id);
  }
  tasks.value = list;
}

// 快照推送节流：后端进度事件可能非常密集，合并到 ~100ms 一次，
// 避免任务列表整页高频重渲染（进度条本身已有 CSS 过渡，看起来仍然连续）。
let snapTimer: ReturnType<typeof setTimeout> | null = null;
let pendingSnap: TaskDto[] | null = null;

function scheduleSnapshot(list: TaskDto[]) {
  pendingSnap = list;
  if (snapTimer) return;
  snapTimer = setTimeout(() => {
    snapTimer = null;
    const next = pendingSnap;
    pendingSnap = null;
    if (next) handleSnapshot(next);
  }, 100);
}

/** 建立任务推送监听并拉取初始快照。App 挂载时调用一次。 */
export async function setupTasks() {
  const { listen } = await import("@tauri-apps/api/event");
  await listen<TaskDto[]>("dl-snap", ev => { scheduleSnapshot(ev.payload); });
  handleSnapshot(await invoke<TaskDto[]>("dl_list"));
}

/** 任务操作（暂停/继续/取消/重试），返回是否生效。 */
export async function taskAct(id: number, cmd: string): Promise<boolean> {
  try {
    const done = await invoke<boolean>(cmd, { id });
    if (!done) notify("操作未生效（任务可能已结束）");
    else if (cmd === "dl_retry") notify("已重新排队", true);
    else if (cmd === "dl_remove") notify("已移除任务记录（不会删除已下载的文件）", true);
    else if (cmd === "dl_pause") notify("已暂停", true);
    else if (cmd === "dl_cancel") notify("已取消", true);
    return done;
  } catch (e) { notify(String(e)); return false; }
}
