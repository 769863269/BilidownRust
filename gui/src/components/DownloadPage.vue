<script setup lang="ts">
// 下载页：解析 BV/av/链接（支持一次粘贴多条）→ 解析卡片 → 分P/合集勾选 → 画质/编码 → 提交下载

import { computed, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { ParseResult, PlanDto, PlanPageDto } from "../types";
import { fmtDur, fmtTime, notify, pageList } from "../shared";

const emit = defineEmits<{ submitted: []; openSettings: [] }>();

interface ParsedCard {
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
const MAX_LINKS = 20;
/** 默认每页条数（后端 parse_page 返回的 page_size 优先） */
const ITEMS_PAGE_SIZE = 10;
/** 一次批量提交的并发上限：几百个 invoke 一起发会卡住 WebView 消息队列 */
const SUBMIT_BATCH = 6;

const bvInput = ref("");
const parsing = ref(false);
const submitting = ref(false);
const submitDone = ref(0);
const submitTotal = ref(0);

/** 每张卡片当前的选集页码（1 开始），默认第 1 页 */
const itemPages = ref<Record<number, number>>({});
/** 进行中的分页请求（parse_id:page → Promise），避免同一页重复请求 */
const pageLoads = new Map<string, Promise<void>>();
const parseErrs = ref<string[]>([]);
const cards = ref<ParsedCard[]>([]);
const outputDir = ref<string>("");
let nextKey = 1;

async function loadOutputDir() {
  try {
    const s = await invoke<{ items: { key: string; value: string }[] }>("get_settings");
    outputDir.value = s.items.find(i => i.key === "output_dir")?.value ?? "";
  } catch { /* 读取失败时保留旧值，不打扰用户 */ }
}
onMounted(loadOutputDir);
defineExpose({ loadOutputDir });

/** 把输入拆成链接列表：按空白/逗号/分号分隔，去重并保持顺序 */
function splitInputs(raw: string): string[] {
  const parts = raw.split(/[\s,，;；]+/).map(s => s.trim()).filter(Boolean);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const p of parts) {
    if (!seen.has(p)) { seen.add(p); out.push(p); }
  }
  return out;
}

function pageSize(card: ParsedCard) {
  return card.info.page_size || ITEMS_PAGE_SIZE;
}
function cardTotal(card: ParsedCard) {
  return card.info.total_items || 0;
}
function cardAllChecked(card: ParsedCard) {
  const total = cardTotal(card);
  return total > 0 && card.checked.size >= total;
}
function cardCheckedCount(card: ParsedCard) {
  return card.checked.size;
}
function toggleAll(card: ParsedCard) {
  if (cardAllChecked(card)) card.checked.clear();
  else for (let i = 1; i <= cardTotal(card); i++) card.checked.add(i);
}
function toggleItem(card: ParsedCard, index: number) {
  if (card.checked.has(index)) card.checked.delete(index);
  else card.checked.add(index);
}
const totalSelected = computed(() =>
  cards.value.reduce((n, c) => n + c.checked.size, 0)
);

function pageCount(card: ParsedCard) {
  return Math.max(1, Math.ceil(cardTotal(card) / pageSize(card)));
}
function currentPage(card: ParsedCard) {
  return Math.min(itemPages.value[card.key] ?? 1, pageCount(card));
}
function pagedItems(card: ParsedCard) {
  const p = currentPage(card);
  return card.pageItems[p] ?? [];
}
function isPageLoading(card: ParsedCard) {
  return isPageBusy(card);
}
function isPageBusy(card: ParsedCard) {
  return Object.keys(card.loadingPages).length > 0;
}

/** 确保某一页条目已加载（懒加载 + 去重）；失败时提示并保持空列表。 */
async function ensurePage(card: ParsedCard, page: number): Promise<boolean> {
  const p = Math.min(Math.max(1, page), pageCount(card));
  if (card.pageItems[p]) return true;
  const key = `${card.info.parse_id}:${p}`;
  let pending = pageLoads.get(key);
  if (!pending) {
    card.loadingPages = { ...card.loadingPages, [p]: true };
    pending = invoke<PlanPageDto>("parse_page", { parseId: card.info.parse_id, page: p })
      .then(res => {
        card.pageItems = { ...card.pageItems, [res.page]: res.items };
        if (res.total_items !== card.info.total_items) card.info.total_items = res.total_items;
      })
      .catch(e => { notify(`加载第 ${p} 页失败：${e}`); })
      .finally(() => {
        pageLoads.delete(key);
        const next = { ...card.loadingPages };
        delete next[p];
        card.loadingPages = next;
      });
    pageLoads.set(key, pending);
  }
  await pending;
  return !!card.pageItems[p];
}

async function goPage(card: ParsedCard, page: number) {
  const p = Math.min(Math.max(1, page), pageCount(card));
  if (p === currentPage(card) || isPageBusy(card)) return;
  // 先加载再翻页：加载失败时停留在当前页，避免列表闪成空白
  if (await ensurePage(card, p)) {
    itemPages.value = { ...itemPages.value, [card.key]: p };
  }
}

/** 支持把链接文本（含 b23.tv / BV / av）直接拖进输入框；多行保留。 */
function onDropLinks(ev: DragEvent) {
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

async function parse() {
  const links = splitInputs(bvInput.value);
  if (links.length === 0) return;
  if (links.length > MAX_LINKS) {
    parseErrs.value = [`一次最多解析 ${MAX_LINKS} 条链接（本次输入 ${links.length} 条）`];
    return;
  }
  parsing.value = true;
  parseErrs.value = [];
  cards.value = [];
  const errs: string[] = [];
  try {
    for (const link of links) {
      try {
        const info = await invoke<ParseResult>("parse_video", { bv: link });
        cards.value.push({
          key: nextKey++,
          source: link,
          info,
          // 默认全选（按总条目数构造序号；未加载的页在提交时按需取）
          checked: new Set(Array.from({ length: info.total_items }, (_, i) => i + 1)),
          pageItems: { [info.page]: info.items },
          loadingPages: {},
          // 默认画质：选不高于当前最优的高清档（有登录时通常是实际最优）
          preferQn: info.qualities[0]?.qn ?? 0,
          preferCodec: "",
          preferAudioQn: 0,
        });
      } catch (e) {
        errs.push(`${link}: ${e}`);
      }
    }
    parseErrs.value = errs;
    if (links.length > 1) {
      notify(
        `解析成功 ${cards.value.length} 条${errs.length ? `，失败 ${errs.length} 条` : ""}`,
        errs.length === 0,
      );
    }
  } finally {
    parsing.value = false;
  }
}

function kindOf(label: string) {
  return label === "分P" ? "multipart" : label === "合集" ? "collection" : "single";
}

async function submitDownloads() {
  if (submitting.value) return;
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
  if (jobs.length === 0) return;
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
          kind: kindOf(card.info.kind_label),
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
      emit("submitted");
    }
  } finally {
    submitting.value = false;
    submitTotal.value = 0;
    submitDone.value = 0;
  }
}
</script>

<template>
  <section>
    <div class="row">
      <textarea
        v-model="bvInput"
        class="bv-input"
        rows="2"
        placeholder="粘贴 BV 号、av 号或任意 B 站链接（支持 b23.tv 短链；多行/空格分隔可一次解析多条）"
        @keydown.ctrl.enter.prevent="parse"
        @keydown.meta.enter.prevent="parse"
        @dragover.prevent
        @drop.prevent="onDropLinks"
      />
      <button class="primary" :disabled="parsing || !bvInput.trim()" @click="parse">
        {{ parsing ? "解析中…" : "解析" }}
      </button>
    </div>
    <p class="sub dim">Ctrl+Enter 快速解析 · 支持把链接文字直接拖入输入框</p>
    <ul v-if="parseErrs.length" class="error">
      <li v-for="(e, i) in parseErrs" :key="i">{{ e }}</li>
    </ul>
    <div class="row save-location-row">
      <span class="sub dim">保存位置：{{ outputDir || "默认（程序目录下的 Downloads）" }}</span>
      <button class="ghost small" @click="emit('openSettings')">更改保存位置</button>
    </div>

    <div v-if="cards.length > 1" class="row">
      <span class="sub dim">共解析 {{ cards.length }} 条链接，已选 {{ totalSelected }} 项</span>
      <span class="spacer" />
      <button class="primary" :disabled="totalSelected === 0 || submitting" @click="submitDownloads">
        {{ submitting ? `提交中 ${submitDone}/${submitTotal}…` : `下载全部所选（${totalSelected}）` }}
      </button>
    </div>

    <div v-for="card in cards" :key="card.key" class="card">
      <div class="card-head">
        <img v-if="card.info.cover_url" class="cover" :src="card.info.cover_url" referrerpolicy="no-referrer" />
        <div class="meta">
          <h2 class="title">{{ card.info.title }}</h2>
          <p class="sub">
            {{ card.info.up_name }} · {{ fmtDur(card.info.duration) }} · {{ card.info.kind_label }}
            <template v-if="card.info.declared_total"> · 共 {{ card.info.declared_total }} 集</template>
            <template v-if="card.info.truncated"> · <span class="warn">列表被截断，仅显示前 120 项</span></template>
            <template v-if="card.info.pubdate"> · {{ fmtTime(card.info.pubdate) }}</template>
          </p>
          <p class="sub dim">{{ card.info.bvid }}</p>
        </div>
      </div>

      <div class="opts">
        <label>
          画质
          <select v-model.number="card.preferQn">
            <option v-if="card.info.qualities.some(q => !q.label.includes('会员'))" :value="0">跟随设置</option>
            <option v-for="q in card.info.qualities" :key="q.qn" :value="q.qn">{{ q.label }}</option>
          </select>
        </label>
        <label>
          编码
          <select v-model="card.preferCodec">
            <option value="">自动</option>
            <option value="avc1">H.264 (avc1)</option>
            <option value="hev1">H.265 (hev1)</option>
            <option value="av01">AV1 (av01)</option>
          </select>
        </label>
        <label>
          音质
          <select v-model.number="card.preferAudioQn">
            <option :value="0">自动（最高码率）</option>
            <option v-for="a in card.info.audios" :key="a.qn" :value="a.qn">{{ a.label }}</option>
          </select>
        </label>
        <label class="check-all">
          <input type="checkbox" :checked="cardAllChecked(card)" @change="toggleAll(card)" /> 全选
        </label>
        <span class="spacer" />
        <span class="count">已选 {{ cardCheckedCount(card) }} / {{ card.info.total_items }} 项</span>
        <button
          v-if="cards.length === 1"
          class="primary"
          :disabled="cardCheckedCount(card) === 0 || submitting"
          @click="submitDownloads"
        >
          {{ submitting ? `提交中 ${submitDone}/${submitTotal}…` : "下载所选" }}
        </button>
      </div>

      <ul :class="['items', { loading: isPageLoading(card) }]">
        <li v-if="isPageLoading(card) && pagedItems(card).length === 0" class="dim loading-row">加载中…</li>
        <li v-for="it in pagedItems(card)" :key="it.index">
          <label>
            <input
              type="checkbox"
              :checked="card.checked.has(it.index)"
              @change="toggleItem(card, it.index)"
            />
            <span class="idx">E{{ String(it.index).padStart(2, "0") }}</span>
            <span class="name">{{ it.title }}</span>
            <span class="dur">{{ fmtDur(it.duration) }}</span>
          </label>
        </li>
      </ul>
      <nav v-if="pageCount(card) > 1" class="pager" aria-label="列表分页">
        <div class="pager-btns">
          <button
            class="ghost small"
            aria-label="第一页"
            :disabled="isPageLoading(card) || currentPage(card) <= 1"
            @click="goPage(card, 1)"
          >«</button>
          <button
            class="ghost small"
            :disabled="isPageLoading(card) || currentPage(card) <= 1"
            @click="goPage(card, currentPage(card) - 1)"
          >上一页</button>
          <template v-for="(p, i) in pageList(currentPage(card), pageCount(card))" :key="i">
            <span v-if="p === '…'" class="pager-ellipsis">…</span>
            <button
              v-else
              :class="['ghost', 'small', 'pager-num', { active: p === currentPage(card) }]"
              :aria-current="p === currentPage(card) ? 'page' : undefined"
              :disabled="isPageLoading(card)"
              @click="goPage(card, p)"
            >{{ p }}</button>
          </template>
          <button
            class="ghost small"
            :disabled="isPageLoading(card) || currentPage(card) >= pageCount(card)"
            @click="goPage(card, currentPage(card) + 1)"
          >下一页</button>
          <button
            class="ghost small"
            aria-label="最后一页"
            :disabled="isPageLoading(card) || currentPage(card) >= pageCount(card)"
            @click="goPage(card, pageCount(card))"
          >»</button>
        </div>
        <span class="pager-info">
          共 {{ card.info.total_items }} 项 · 每页 {{ pageSize(card) }} 项<span v-if="isPageLoading(card)"> · 加载中…</span>
        </span>
      </nav>
    </div>
  </section>
</template>
