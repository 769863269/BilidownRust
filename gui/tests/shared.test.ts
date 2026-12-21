import { describe, it, expect, vi, afterEach } from "vitest";
import {
  fmtDur, fmtBytes, fmtSpeed, fmtTime,
  stateLabel, stageLabel,
  canPause, canResume, canCancel, canRetry,
  notice, noticeOk, notify, tasks, handleSnapshot, groupTasks, pageList,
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

describe("groupTasks 合集 / 分P 任务分组", () => {
  it("空列表返回空分组", () => {
    expect(groupTasks([])).toEqual([]);
  });

  it("无 group_id 的任务各自成组", () => {
    const gs = groupTasks([task(1, "running"), task(2, "done", "另一个")]);
    expect(gs).toHaveLength(2);
    expect(gs[0].key).toBe("t:1");
    expect(gs[0].groupId).toBeNull();
    expect(gs[1].key).toBe("t:2");
    expect(gs[0].title).toBe("t1");
    expect(gs[1].title).toBe("另一个");
  });

  it("相同 group_id 的跨批次任务合并为一组，按 id 升序，取首个任务的组信息", () => {
    const a = { ...task(5, "done", "P2"), group_id: "multipart:BV1x", group_title: "某分P视频", group_kind: "multipart", cover_url: "http://cover/a.jpg" };
    const b = { ...task(2, "done", "P1"), group_id: "multipart:BV1x", group_title: "某分P视频", group_kind: "multipart", cover_url: "http://cover/b.jpg" };
    const gs = groupTasks([a, b]);
    expect(gs).toHaveLength(1);
    expect(gs[0].key).toBe("g:multipart:BV1x");
    expect(gs[0].groupId).toBe("multipart:BV1x");
    expect(gs[0].title).toBe("某分P视频");
    expect(gs[0].kind).toBe("multipart");
    expect(gs[0].cover_url).toBe("http://cover/b.jpg");
    expect(gs[0].tasks.map(t => t.id)).toEqual([2, 5]);
    expect(gs[0].counts.done).toBe(2);
  });

  it("不同 group_id 的组互不合并，也不与无组任务合并", () => {
    const g1 = { ...task(1, "running"), group_id: "season:11", group_kind: "collection" };
    const g2 = { ...task(2, "running"), group_id: "season:22", group_kind: "collection" };
    const solo = task(3, "running");
    const gs = groupTasks([g1, solo, g2]);
    expect(gs.map(g => g.key)).toEqual(["g:season:11", "t:3", "g:season:22"]);
  });

  it("复合状态优先级：失败 > 下载中 > 排队 > 暂停 > 取消 > 完成", () => {
    const mk = (id: number, state: string, extra = {}) => ({ ...task(id, state), group_id: "season:9", ...extra });
    expect(groupTasks([mk(1, "done"), mk(2, "cancelled")])[0].state).toBe("cancelled");
    expect(groupTasks([mk(1, "done"), mk(2, "paused")])[0].state).toBe("paused");
    expect(groupTasks([mk(1, "paused"), mk(2, "queued")])[0].state).toBe("queued");
    expect(groupTasks([mk(1, "queued"), mk(2, "running")])[0].state).toBe("running");
    expect(groupTasks([mk(1, "running"), mk(2, "failed")])[0].state).toBe("failed");
    expect(groupTasks([mk(1, "done"), mk(2, "done")])[0].state).toBe("done");
  });

  it("聚合字节/进度/速度，混流任务不计入速度并单独统计 mux_fraction", () => {
    const transfer = {
      ...task(1, "running"), group_id: "season:9",
      downloaded: 30, total: 100, speed_bps: 1000, fraction: 0.3, mux_fraction: 0,
    };
    const mux = {
      ...task(2, "running"), group_id: "season:9", stage: "muxing",
      downloaded: 100, total: 100, speed_bps: 5000, fraction: 1, mux_fraction: 0.4,
    };
    const done = { ...task(3, "done"), group_id: "season:9", downloaded: 50, total: 100, fraction: 0.5 };
    const g = groupTasks([transfer, mux, done])[0];
    expect(g.total).toBe(300);
    expect(g.downloaded).toBe(180);
    expect(g.speed_bps).toBe(1000); // 仅非混流的 running 任务计入
    expect(g.fraction).toBeCloseTo(0.6);
    expect(g.muxing).toBe(1);
    expect(g.mux_fraction).toBeCloseTo(0.4);
    expect(g.stage).toBe("transfer"); // 同时存在下载中的传输任务
    expect(g.counts).toMatchObject({ running: 2, done: 1 });
  });

  it("组内只剩混流任务时阶段为 muxing，占比取 mux_fraction", () => {
    const mux = {
      ...task(1, "running"), group_id: "season:9", stage: "muxing",
      downloaded: 100, total: 100, fraction: 1, mux_fraction: 0.75,
    };
    const g = groupTasks([mux])[0];
    expect(g.stage).toBe("muxing");
    expect(g.mux_fraction).toBeCloseTo(0.75);
    expect(g.speed_bps).toBe(0);
  });

  it("total 为 0（未声明大小）时 fraction 退化为完成占比", () => {
    const a = { ...task(1, "done"), group_id: "multipart:X" };
    const b = { ...task(2, "running"), group_id: "multipart:X" };
    const g = groupTasks([a, b])[0];
    expect(g.total).toBe(0);
    expect(g.fraction).toBeCloseTo(0.5);
  });
});

describe("pageList 分页页码序列", () => {
  it("单页时只有 1", () => {
    expect(pageList(1, 1)).toEqual([1]);
    expect(pageList(5, 1)).toEqual([1]);
  });
  it("页数不超过 5 时全部列出", () => {
    expect(pageList(1, 2)).toEqual([1, 2]);
    expect(pageList(1, 5)).toEqual([1, 2, 3, 4, 5]);
  });
  it("靠前时展示首页与当前页之后，尾部用省略号", () => {
    expect(pageList(1, 10)).toEqual([1, 2, "…", 10]);
    expect(pageList(2, 10)).toEqual([1, 2, 3, "…", 10]);
  });
  it("居中时两端都用省略号，保留当前页前后各一页", () => {
    expect(pageList(5, 10)).toEqual([1, "…", 4, 5, 6, "…", 10]);
  });
  it("靠后时首部用省略号", () => {
    expect(pageList(10, 10)).toEqual([1, "…", 9, 10]);
    expect(pageList(9, 10)).toEqual([1, "…", 8, 9, 10]);
  });
  it("越界页码夹紧到合法范围", () => {
    expect(pageList(0, 10)).toEqual([1, 2, "…", 10]);
    expect(pageList(99, 10)).toEqual([1, "…", 9, 10]);
  });
  it("99 项 / 每页 10 项 = 10 页，第 4 页序列正确", () => {
    const pages = Math.ceil(99 / 10);
    expect(pages).toBe(10);
    expect(pageList(4, pages)).toEqual([1, "…", 3, 4, 5, "…", 10]);
  });
});
