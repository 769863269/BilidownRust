<script setup lang="ts">
// 解析结果页：展示解析卡片 → 分P/合集勾选（分页懒加载）→ 画质/编码/音质 → 提交下载。
// 状态与逻辑在 ../parseStore.ts（与「解析」页共享）。

import { fmtDur, fmtTime, pageList } from "../shared";
import {
  AUTO_QN, cardAllChecked, cardCheckedCount, cardKind, cards, currentPage, goPage,
  isPageLoading, pagedItems, pageCount, pageSize, removeCard, submitDone, submitDownloads,
  submitTotal, submitting, toggleAll, toggleItem, totalSelected,
} from "../parseStore";

const emit = defineEmits<{ submitted: [] }>();

async function onSubmit() {
  const ok = await submitDownloads();
  if (ok > 0) emit("submitted");
}

/** 分P 列表用「P01」，合集用「E01」，单视频不加序号 */
function itemPrefix(card: (typeof cards.value)[number], index: number): string {
  const n = String(index).padStart(2, "0");
  const kind = cardKind(card);
  return kind === "multipart" ? `P${n}` : kind === "collection" ? `E${n}` : "";
}
</script>

<template>
  <section>
    <div v-if="cards.length === 0" class="card state-card">
      <p class="sub dim">还没有解析结果。先在「解析」页粘贴 BV 号或链接进行解析。</p>
    </div>

    <div v-if="cards.length > 0" class="row results-toolbar">
      <span class="sub dim">共解析 {{ cards.length }} 条链接，已选 {{ totalSelected }} 项</span>
      <span class="spacer" />
      <button
        class="primary"
        :disabled="totalSelected === 0 || submitting"
        @click="onSubmit"
      >
        {{ submitting ? `提交中 ${submitDone}/${submitTotal}…` : `下载全部所选（${totalSelected}）` }}
      </button>
    </div>

    <div v-for="card in cards" :key="card.key" class="card">
      <div class="card-head">
        <img v-if="card.info.cover_url" class="cover" :src="card.info.cover_url" loading="lazy" decoding="async" referrerpolicy="no-referrer" />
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
        <button class="ghost small remove-card" title="只从这个列表移除，不影响已提交的下载任务" @click="removeCard(card.key)">移除卡片</button>
      </div>

      <div class="opts">
        <label>
          画质
          <select v-model.number="card.preferQn" title="自动（最高画质）：按当前账号实际可用画质取最高，不受设置页默认画质影响">
            <option :value="AUTO_QN">自动（最高画质）</option>
            <option :value="0">跟随设置</option>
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
            <span v-if="itemPrefix(card, it.index)" class="idx">{{ itemPrefix(card, it.index) }}</span>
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
