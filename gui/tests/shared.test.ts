import { describe, it, expect, vi, afterEach } from "vitest";
import {
  fmtDur, fmtBytes, fmtSpeed, fmtTime,
  stateLabel, stageLabel,
  canPause, canResume, canCancel, canRetry,
  notice, noticeOk, notify, tasks, handleSnapshot,
} from "../src/shared";
import type { TaskDto } from "../src/types";

afterEach(() => {
  vi.useRealTimers();
  notice.value = "";
  noticeOk.value = false;
});

describe("fmtDur", () => {
  it("formats minutes and seconds", () => {
    expect(fmtDur(0)).toBe("0:00");
    expect(fmtDur(59)).toBe("0:59");
    expect(fmtDur(60)).toBe("1:00");
    expect(fmtDur(3599)).toBe("59:59");
  });
  it("formats hours with padded minutes and seconds", () => {
    expect(fmtDur(3600)).toBe("1:00:00");
    expect(fmtDur(3605)).toBe("1:00:05");
    expect(fmtDur(3661)).toBe("1:01:01");
    expect(fmtDur(4312.9)).toBe("1:11:52");
  });
});

describe("fmtBytes", () => {
  it("handles zero and negatives", () => {
    expect(fmtBytes(0)).toBe("0 B");
    expect(fmtBytes(-5)).toBe("0 B");
  });
  it("uses binary units", () => {
    expect(fmtBytes(512)).toBe("512 B");
    expect(fmtBytes(1024)).toBe("1.0 KB");
    expect(fmtBytes(1536)).toBe("1.5 KB");
    expect(fmtBytes(1048576)).toBe("1.0 MB");
    expect(fmtBytes(225.1 * 1024 * 1024)).toBe("225.1 MB");
    expect(fmtBytes(1024 ** 3)).toBe("1.0 GB");
  });
});

describe("fmtSpeed", () => {
  it("returns empty for non-positive values", () => {
    expect(fmtSpeed(0)).toBe("");
    expect(fmtSpeed(-1)).toBe("");
  });
  it("appends per-second suffix", () => {
    expect(fmtSpeed(1024)).toBe("1.0 KB/s");
    expect(fmtSpeed(10.3 * 1024 * 1024)).toBe("10.3 MB/s");
  });
});

describe("fmtTime", () => {
  it("returns empty for falsy timestamp", () => {
    expect(fmtTime(0)).toBe("");
  });
  it("formats unix seconds as local date-time", () => {
    const out = fmtTime(1700000000);
    expect(out).toMatch(/\d{4}\/\d{1,2}\/\d{1,2}/);
  });
});

describe("stateLabel / stageLabel", () => {
  it("maps known task states", () => {
    expect(stateLabel("queued")).toBe("排队中");
    expect(stateLabel("running")).toBe("下载中");
    expect(stateLabel("paused")).toBe("已暂停");
    expect(stateLabel("done")).toBe("已完成");
    expect(stateLabel("cancelled")).toBe("已取消");
    expect(stateLabel("failed")).toBe("失败");
  });
  it("passes through unknown states", () => {
    expect(stateLabel("weird")).toBe("weird");
  });
  it("maps stages case-insensitively", () => {
    expect(stageLabel("transfer")).toBe("下载中");
    expect(stageLabel("muxing")).toBe("混流中");
    expect(stageLabel("MUXING")).toBe("混流中");
    expect(stageLabel("queued")).toBe("排队中");
    expect(stageLabel("")).toBe("");
    expect(stageLabel(undefined as unknown as string)).toBeUndefined();
  });
});

describe("state predicates", () => {
  it("pause", () => {
    expect(canPause("running")).toBe(true);
    expect(canPause("queued")).toBe(true);
    expect(canPause("paused")).toBe(false);
    expect(canPause("done")).toBe(false);
  });
  it("resume", () => {
    expect(canResume("paused")).toBe(true);
    expect(canResume("running")).toBe(false);
  });
  it("cancel", () => {
    expect(canCancel("running")).toBe(true);
    expect(canCancel("queued")).toBe(true);
    expect(canCancel("paused")).toBe(true);
    expect(canCancel("done")).toBe(false);
    expect(canCancel("failed")).toBe(false);
  });
  it("retry", () => {
    expect(canRetry("failed")).toBe(true);
    expect(canRetry("cancelled")).toBe(true);
    expect(canRetry("done")).toBe(false);
  });
});

describe("notify", () => {
  it("sets notice text and ok flag, auto-clears after 5s", () => {
    vi.useFakeTimers();
    notify("已提交 1 个下载任务", true);
    expect(notice.value).toBe("已提交 1 个下载任务");
    expect(noticeOk.value).toBe(true);
    vi.advanceTimersByTime(4999);
    expect(notice.value).toBe("已提交 1 个下载任务");
    vi.advanceTimersByTime(1);
    expect(notice.value).toBe("");
  });
  it("does not clear a newer message", () => {
    vi.useFakeTimers();
    notify("first");
    vi.advanceTimersByTime(1000);
    notify("second", true);
    vi.advanceTimersByTime(4500); // first timer fires, but text differs
    expect(notice.value).toBe("second");
    expect(noticeOk.value).toBe(true);
    vi.advanceTimersByTime(1000);
    expect(notice.value).toBe("");
  });
});

function task(id: number, state: string, title = `t${id}`, error: string | null = null): TaskDto {
  return {
    id, title, bvid: "", cid: 0, kind: "", prefer_qn: 0, prefer_codec: "",
    added_at: "", dest: "", state, error, stage: "transfer",
    downloaded: 0, total: 0, speed_bps: 0, fraction: 0, mux_fraction: 0,
  };
}

describe("handleSnapshot 状态迁移提示", () => {
  it("首次出现不提示，running→done 提示下载完成", () => {
    handleSnapshot([task(1, "running")]);
    expect(notice.value).toBe("");
    handleSnapshot([task(1, "done")]);
    expect(notice.value).toContain("下载完成");
    expect(noticeOk.value).toBe(true);
    expect(tasks.value[0].state).toBe("done");
  });
  it("running→failed 提示下载失败（含错误文案），且不重复提示", () => {
    handleSnapshot([task(2, "running")]);
    handleSnapshot([task(2, "failed", "标题", "网络错误")]);
    expect(notice.value).toContain("下载失败");
    expect(notice.value).toContain("网络错误");
    handleSnapshot([task(2, "failed", "标题", "网络错误")]);
    handleSnapshot([task(2, "paused", "标题")]);
    expect(notice.value).toContain("下载失败");
  });
  it("暂停→running 等中间迁移不提示", () => {
    handleSnapshot([task(3, "paused")]);
    handleSnapshot([task(3, "running")]);
    expect(notice.value).toBe("");
  });
});
