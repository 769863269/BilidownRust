// 解析 / 解析结果两页共享的状态与逻辑：
// 解析输入、解析卡片（含分页缓存、勾选、画质/编码/音质选择）、批量提交下载。
// 拆成 module 是为了两个页面（ParsePage / ResultsPage）都能读写同一份数据，
// 切页时已解析结果不会丢失。

import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { ParseResult, PlanDto, PlanPageDto } from "./types";
import { notify } from "./shared";

export interface ParsedCard {
  key: number;
  /** 用户输入的原始链接/编号 */
  source: string;
  info: ParseResult;
  checked: Set<number>;
  /** 已从后端取到的页（页码 → 条目），按需懒加载 */
  pageItems: Record<number, PlanDto[]>;
  /** 正在加载的页（用于显示"加载中…"） */
  loadingPages: Record<number, boolean>;
  preferQn: number;
  preferCodec: string;
  preferAudioQn: number;
}

/** 一次最多解析的链接条数，避免误粘贴一大段文本时长时间打接口 */
export const MAX_LINKS = 20;
/** 默认每页条数（后端 parse_page 返回的 page_size 优先） */
export const ITEMS_PAGE_SIZE = 10;
/** 一次批量提交的并发上限：几百个 invoke 一起发会卡住 WebView 消息队列 */
export const SUBMIT_BATCH = 6;
/**
 * 画质下拉里的「自动（最高画质）」哨兵值：
 * 后端收到负数时强制按 auto 选最高画质，不读取设置页的 prefer_qn。
 * （0 仍保留给「跟随设置」）
 */
export const AUTO_QN = -1;

export const bvInput = ref("");
export const parsing = ref(false);
export const submitting = ref(false);
export const submitDone = ref(0);
export const submitTotal = ref(0);

/** 每张卡片当前的选集页码（1 开始），默认第 1 页 */
export const itemPages = ref<Record<number, number>>({});
/** 进行中的分页请求（parse_id:page → Promise），避免同一页重复请求 */
export const pageLoads = new Map<string, Promise<void>>();
/** 进行中的「重新解析卡片」请求（根据卡片 key 去重），避免过期重试时重复打接口 */
const refreshInflight = new Map<number, Promise<boolean>>();
export const parseErrs = ref<string[]>([]);
export const cards = ref<ParsedCard[]>([]);
export const outputDir = ref<string>("");
let nextKey = 1;

// ---------- 解析结果持久化（应用重启后自动恢复；后端缓存过期时在翻页/提交时自动重新解析） ----------
const CARDS_KEY = "bilidown.parse-cards.v1";
const INPUT_KEY = "bilidown.parse-input.v1";

function persistCards() {
  try {
    const data = cards.value.map(c => ({
      key: c.key,
      source: c.source,
      info: c.info,
      checked: [...c.checked],
      preferQn: c.preferQn,
      preferCodec: c.preferCodec,
      preferAudioQn: c.preferAudioQn,
    }));
    localStorage.setItem(CARDS_KEY, JSON.stringify(data));
  } catch {
    // 存储不可用（隐私模式）或配额不足：放弃持久化，不影响当前使用
  }
}

function restoreCards() {
  let raw: string | null = null;
  try { raw = localStorage.getItem(CARDS_KEY); } catch { return; }
  if (!raw) return;
  try {
    const data = JSON.parse(raw);
    if (!Array.isArray(data)) return;
    const restored: ParsedCard[] = [];
    let maxKey = 0;
    for (const rc of data) {
      if (!rc || typeof rc.key !== "number" || !rc.info || typeof rc.info.parse_id !== "string") continue;
      const info = rc.info as ParseResult;
      const total = Math.max(0, Number(info.total_items) || 0);
      const checked = new Set<number>(
        (Array.isArray(rc.checked) ? rc.checked : []).filter(
          (i: unknown): i is number => typeof i === "number" && Number.isInteger(i) && i >= 1 && i <= total,
        ),
      );
      const firstPage = Number(info.page) || 1;
      restored.push({
        key: rc.key,
        source: String(rc.source ?? ""),
        info,
        checked,
        // 只缓存了第一页；其它页在翻页/提交时按需重新取（后端缓存过期会自动重新解析）
        pageItems: { [firstPage]: Array.isArray(info.items) ? info.items : [] },
        loadingPages: {},
        preferQn: typeof rc.preferQn === "number" ? rc.preferQn : AUTO_QN,
        preferCodec: String(rc.preferCodec ?? ""),
        preferAudioQn: Number(rc.preferAudioQn) || 0,
      });
      maxKey = Math.max(maxKey, rc.key);
    }
    cards.value = restored;
    nextKey = maxKey + 1;
  } catch {
    // 缓存损坏：当作没有，忽略
  }
}

restoreCards();
try {
  const savedInput = localStorage.getItem(INPUT_KEY);
  if (savedInput && !bvInput.value) bvInput.value = savedInput;
} catch { /* ignore */ }

watch(cards, persistCards, { deep: true });
watch(bvInput, v => {
  try { localStorage.setItem(INPUT_KEY, v); } catch { /* ignore */ }
});

export async function loadOutputDir() {
  try {
    const s = await invoke<{ items: { key: string; value: string }[] }>("get_settings");
    outputDir.value = s.items.find(i => i.key === "output_dir")?.value ?? "";
  } catch { /* 读取失败时保留旧值，不打扰用户 */ }
}

/** 把输入拆成链接列表：按空白/逗号/分号分隔，去重并保持顺序 */
export function splitInputs(raw: string): string[] {
  const parts = raw.split(/[\s,，;；]+/).map(s => s.trim()).filter(Boolean);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const p of parts) {
    if (!seen.has(p)) { seen.add(p); out.push(p); }
  }
  return out;
}

export function pageSize(card: ParsedCard) {
  return card.info.page_size || ITEMS_PAGE_SIZE;
}
export function cardTotal(card: ParsedCard) {
  return card.info.total_items || 0;
}
export function cardAllChecked(card: ParsedCard) {
  const total = cardTotal(card);
  return total > 0 && card.checked.size >= total;
}
export function cardCheckedCount(card: ParsedCard) {
  return card.checked.size;
}
export function toggleAll(card: ParsedCard) {
  if (cardAllChecked(card)) card.checked.clear();
  else for (let i = 1; i <= cardTotal(card); i++) card.checked.add(i);
}
export function toggleItem(card: ParsedCard, index: number) {
  if (card.checked.has(index)) card.checked.delete(index);
  else card.checked.add(index);
}
export const totalSelected = computed(() =>
  cards.value.reduce((n, c) => n + c.checked.size, 0)
);

export function pageCount(card: ParsedCard) {
  return Math.max(1, Math.ceil(cardTotal(card) / pageSize(card)));
}
export function currentPage(card: ParsedCard) {
  return Math.min(itemPages.value[card.key] ?? 1, pageCount(card));
}
export function pagedItems(card: ParsedCard) {
  const p = currentPage(card);
  return card.pageItems[p] ?? [];
}
export function isPageLoading(card: ParsedCard) {
  return isPageBusy(card);
}
export function isPageBusy(card: ParsedCard) {
  return Object.keys(card.loadingPages).length > 0;
}

/**
 * 重新解析一张卡片（后端解析缓存过期后使用，通常发生在应用重启后恢复的卡片上）。
 * 会尽量保留仍在新列表范围内的勾选、画质/编码/音质偏好。
 */
export async function refreshCard(card: ParsedCard): Promise<boolean> {
  const pending = refreshInflight.get(card.key);
  if (pending) return pending;
  const task = (async () => {
    try {
      const info = await invoke<ParseResult>("parse_video", { bv: card.source || card.info.bvid });
      const total = Math.max(0, info.total_items || 0);
      const keep = new Set<number>();
      for (const i of card.checked) if (i >= 1 && i <= total) keep.add(i);
      card.info = info;
      card.checked = keep;
      card.pageItems = { [info.page]: info.items };
      card.loadingPages = {};
      return true;
    } catch (e) {
      notify(`重新解析失败：${e}`);
      return false;
    } finally {
      refreshInflight.delete(card.key);
    }
  })();
  refreshInflight.set(card.key, task);
  return task;
}

/** 确保某一页条目已加载（懒加载 + 去重）；后端缓存过期时自动重新解析后重试一次。 */
export async function ensurePage(card: ParsedCard, page: number): Promise<boolean> {
  const p = Math.min(Math.max(1, page), pageCount(card));
  if (card.pageItems[p]) return true;
  const load = async (target: number): Promise<{ ok: boolean; expired: boolean }> => {
    const key = `${card.info.parse_id}:${target}`;
    let pending = pageLoads.get(key);
    if (!pending) {
      card.loadingPages = { ...card.loadingPages, [target]: true };
      pending = invoke<PlanPageDto>("parse_page", { parseId: card.info.parse_id, page: target })
        .then(res => {
          card.pageItems = { ...card.pageItems, [res.page]: res.items };
          if (res.total_items !== card.info.total_items) card.info.total_items = res.total_items;
        })
        .finally(() => {
          pageLoads.delete(key);
          const next = { ...card.loadingPages };
          delete next[target];
          card.loadingPages = next;
        });
      pageLoads.set(key, pending);
    }
    try {
      await pending;
      return { ok: true, expired: false };
    } catch (e) {
      return { ok: false, expired: /过期|不存在/.test(String(e)) };
    }
  };
  const first = await load(p);
  if (first.ok) return true;
  if (!first.expired) {
    notify(`加载第 ${p} 页失败，请重试`);
    return false;
  }
  // 后端解析缓存已过期（例如应用重启后恢复的卡片）：重新解析一次再取目标页
  if (!(await refreshCard(card))) return false;
  const p2 = Math.min(Math.max(1, page), pageCount(card));
  const second = await load(p2);
  if (!second.ok) {
    notify(`加载第 ${p2} 页失败，请重试`);
    return false;
  }
  return true;
}

export async function goPage(card: ParsedCard, page: number) {
  const p = Math.min(Math.max(1, page), pageCount(card));
  if (p === currentPage(card) || isPageBusy(card)) return;
  // 先加载再翻页：加载失败时停留在当前页，避免列表闪成空白
  if (await ensurePage(card, p)) {
    itemPages.value = { ...itemPages.value, [card.key]: p };
  }
}

/** 支持把链接文本（含 b23.tv / BV / av）直接拖进输入框；多行保留。 */
export function onDropLinks(ev: DragEvent) {
  const dt = ev.dataTransfer;
  if (!dt) return;
  const text = (dt.getData("text/uri-list") || dt.getData("text/plain") || "").trim();
  if (!text) return;
  // uri-list 可能带 # 注释行，过滤掉
  const links = text.split(/\r?\n/).map(l => l.trim()).filter(l => l && !l.startsWith("#"));
  if (!links.length) return;
  const cur = bvInput.value.trim();
  bvInput.value = cur ? `${cur}\n${links.join("\n")}` : links.join("\n");
  notify(`已从拖拽添加 ${links.length} 条链接`, true);
}

/** 解析输入框里的所有链接，成功的结果写入 cards；返回成功条数。 */
export async function parseLinks(): Promise<number> {
  // 正在解析时忽略重复触发，避免连点/重复回车造成同一批链接重复请求接口
  if (parsing.value) return 0;
  const links = splitInputs(bvInput.value);
  if (links.length === 0) return 0;
  if (links.length > MAX_LINKS) {
    parseErrs.value = [`一次最多解析 ${MAX_LINKS} 条链接（本次输入 ${links.length} 条）`];
    return 0;
  }
  parsing.value = true;
  parseErrs.value = [];
  // 先把新结果攒起来：全部失败时保留上一次的解析结果，避免一次手误把旧卡片清空
  const nextCards: ParsedCard[] = [];
  const errs: string[] = [];
  try {
    for (const link of links) {
      try {
        const info = await invoke<ParseResult>("parse_video", { bv: link });
        nextCards.push({
          key: nextKey++,
          source: link,
          info,
          // 默认全选（按总条目数构造序号；未加载的页在提交时按需取）
          checked: new Set(Array.from({ length: info.total_items }, (_, i) => i + 1)),
          pageItems: { [info.page]: info.items },
          loadingPages: {},
          // 默认「自动（最高画质）」：由后端按当前登录态可用画质取最高
          preferQn: AUTO_QN,
          preferCodec: "",
          preferAudioQn: 0,
        });
      } catch (e) {
        errs.push(`${link}: ${e}`);
      }
    }
    parseErrs.value = errs;
    if (nextCards.length > 0) cards.value = nextCards;
    if (links.length > 1) {
      notify(
        `解析成功 ${nextCards.length} 条${errs.length ? `，失败 ${errs.length} 条` : ""}` +
          (nextCards.length === 0 ? "（保留上次的解析结果）" : ""),
        errs.length === 0,
      );
    }
    return nextCards.length;
  } finally {
    parsing.value = false;
  }
}

export function kindOf(label: string) {
  return label === "分P" ? "multipart" : label === "合集" ? "collection" : "single";
}

/** 卡片对应的下载类型：优先用后端给的 group_kind，缺失时再从中文标签兜底映射 */
export function cardKind(card: ParsedCard): string {
  const gk = card.info.group_kind || "";
  if (gk === "multipart" || gk === "collection" || gk === "single") return gk;
  return kindOf(card.info.kind_label);
}

/** 从结果列表移除一张解析卡片（不影响已提交的下载任务） */
export function removeCard(key: number) {
  cards.value = cards.value.filter(c => c.key !== key);
  if (key in itemPages.value) {
    const next = { ...itemPages.value };
    delete next[key];
    itemPages.value = next;
  }
}

/** 提交所有卡片里勾选的条目，返回成功提交的任务数（0 = 没有可提交或全部失败）。 */
export async function submitDownloads(): Promise<number> {
  if (submitting.value) return 0;
  // 收集所有卡片里勾选的条目：只加载包含勾选项的页
  const jobs: { card: ParsedCard; it: PlanDto }[] = [];
  let expected = 0;
  for (const card of cards.value) {
    if (!card.checked.size) continue;
    expected += card.checked.size;
    const size = pageSize(card);
    const pages = new Set<number>();
    for (const idx of card.checked) pages.add(Math.floor((idx - 1) / size) + 1);
    for (const p of pages) await ensurePage(card, p);
    for (const idx of card.checked) {
      const p = Math.floor((idx - 1) / size) + 1;
      const it = (card.pageItems[p] ?? []).find(x => x.index === idx);
      if (it) jobs.push({ card, it });
    }
  }
  if (expected > jobs.length) {
    notify(`有 ${expected - jobs.length} 项条目数据未加载成功，已跳过`);
  }
  if (jobs.length === 0) return 0;
  submitting.value = true;
  submitTotal.value = jobs.length;
  submitDone.value = 0;
  try {
    // 有限并发提交：大合集不再一次发几百个 invoke（会卡住 WebView），
    // 但也不用逐条等待；每条独立成败，最后统一汇总。
    const failures: { title: string; reason: string }[] = [];
    let next = 0;
    const worker = async () => {
      while (next < jobs.length) {
        const i = next++;
        const { card, it } = jobs[i];
        try {
          await invoke("download_start", {
            bvid: it.bvid,
            cid: it.cid,
            index: it.index,
            kind: cardKind(card),
            videoTitle: card.info.title,
            seasonTitle: card.info.season_title,
            itemTitle: it.title,
            upName: card.info.up_name,
            upUid: card.info.up_uid,
            coverUrl: card.info.cover_url,
            pubdate: card.info.pubdate,
            preferQn: card.preferQn,
            preferCodec: card.preferCodec,
            preferAudioQn: card.preferAudioQn,
            groupId: card.info.group_id,
            groupTitle: card.info.group_title,
            groupKind: card.info.group_kind,
          });
        } catch (e) {
          failures.push({ title: it.title, reason: String(e) });
        } finally {
          submitDone.value += 1;
        }
      }
    };
    const workers = Array.from({ length: Math.min(SUBMIT_BATCH, jobs.length) }, () => worker());
    await Promise.all(workers);
    for (const f of failures.slice(0, 3)) {
      notify(`「${f.title}」提交失败: ${f.reason}`);
    }
    if (failures.length > 3) {
      notify(`另有 ${failures.length - 3} 个任务提交失败（同上，详见任务列表）`);
    }
    const ok = jobs.length - failures.length;
    if (ok > 0) {
      notify(`已提交 ${ok} 个下载任务${failures.length ? `，${failures.length} 个失败` : ""}`, true);
    }
    return ok;
  } finally {
    submitting.value = false;
    submitTotal.value = 0;
    submitDone.value = 0;
  }
}
