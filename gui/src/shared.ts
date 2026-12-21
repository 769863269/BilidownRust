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

export function notify(msg: string, ok = false) {
  notice.value = msg;
  noticeOk.value = ok;
  setTimeout(() => { if (notice.value === msg) notice.value = ""; }, 5000);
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
  tasks.value = list;
}

/** 建立任务推送监听并拉取初始快照。App 挂载时调用一次。 */
export async function setupTasks() {
  const { listen } = await import("@tauri-apps/api/event");
  await listen<TaskDto[]>("dl-snap", ev => { handleSnapshot(ev.payload); });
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
