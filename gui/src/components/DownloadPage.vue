<script setup lang="ts">
// 下载页：解析 BV/av/链接（支持一次粘贴多条）→ 解析卡片 → 分P/合集勾选 → 画质/编码 → 提交下载

import { computed, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { ParseResult } from "../types";
import { fmtDur, fmtTime, notify } from "../shared";

const emit = defineEmits<{ submitted: []; openSettings: [] }>();

interface ParsedCard {
  key: number;
  /** 用户输入的原始链接/编号 */
  source: string;
  info: ParseResult;
  checked: Set<number>;
  preferQn: number;
  preferCodec: string;
}

/** 一次最多解析的链接条数，避免误粘贴一大段文本时长时间打接口 */
const MAX_LINKS = 20;

const bvInput = ref("");
const parsing = ref(false);
const submitting = ref(false);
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

function cardAllChecked(card: ParsedCard) {
  return card.info.items.length > 0 && card.info.items.every(it => card.checked.has(it.index));
}
function cardCheckedCount(card: ParsedCard) {
  return card.checked.size;
}
function toggleAll(card: ParsedCard) {
  if (cardAllChecked(card)) card.checked.clear();
  else for (const it of card.info.items) card.checked.add(it.index);
}
function toggleItem(card: ParsedCard, index: number) {
  if (card.checked.has(index)) card.checked.delete(index);
  else card.checked.add(index);
}
const totalSelected = computed(() =>
  cards.value.reduce((n, c) => n + c.checked.size, 0)
);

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
          checked: new Set(info.items.map(it => it.index)),
          // 默认画质：选不高于当前最优的高清档（有登录时通常是实际最优）
          preferQn: info.qualities[0]?.qn ?? 0,
          preferCodec: "",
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
  // 收集所有卡片里勾选的条目
  const jobs: { card: ParsedCard; it: ParseResult["items"][number] }[] = [];
  for (const card of cards.value) {
    for (const it of card.info.items) {
      if (card.checked.has(it.index)) jobs.push({ card, it });
    }
  }
  if (jobs.length === 0) return;
  submitting.value = true;
  try {
    // 并行提交，避免大合集逐条等待；每条独立成败
    const results = await Promise.allSettled(
      jobs.map(({ card, it }) =>
        invoke("download_start", {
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
        }),
      ),
    );
    const failures: { title: string; reason: string }[] = [];
    results.forEach((r, i) => {
      if (r.status === "rejected") {
        failures.push({ title: jobs[i].it.title, reason: String(r.reason) });
      }
    });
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
      />
      <button class="primary" :disabled="parsing || !bvInput.trim()" @click="parse">
        {{ parsing ? "解析中…" : "解析" }}
      </button>
    </div>
    <p class="sub dim">Ctrl+Enter 快速解析</p>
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
        {{ submitting ? "提交中…" : `下载全部所选（${totalSelected}）` }}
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
        <label class="check-all">
          <input type="checkbox" :checked="cardAllChecked(card)" @change="toggleAll(card)" /> 全选
        </label>
        <span class="spacer" />
        <span class="count">已选 {{ cardCheckedCount(card) }} / {{ card.info.items.length }} 项</span>
        <button
          v-if="cards.length === 1"
          class="primary"
          :disabled="cardCheckedCount(card) === 0 || submitting"
          @click="submitDownloads"
        >
          {{ submitting ? "提交中…" : "下载所选" }}
        </button>
      </div>

      <ul class="items">
        <li v-for="it in card.info.items" :key="it.index">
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
    </div>
  </section>
</template>
