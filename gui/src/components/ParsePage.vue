<script setup lang="ts">
// 解析页：粘贴 / 拖入 BV、av、链接（支持多行批量），解析成功后自动跳到「解析结果」页。
// 解析结果保存在 parseStore，切页不丢失。

import { onMounted } from "vue";
import {
  bvInput, cards, outputDir, parseErrs, parsing, loadOutputDir, onDropLinks, parseLinks,
} from "../parseStore";

const emit = defineEmits<{ parsed: []; openSettings: [] }>();

onMounted(loadOutputDir);
defineExpose({ loadOutputDir });

async function doParse() {
  const ok = await parseLinks();
  if (ok > 0) emit("parsed");
}
</script>

<template>
  <section class="parse-page">
    <div class="card parse-card">
      <h2 class="page-title">解析视频</h2>
      <p class="sub dim area-hint">粘贴 BV 号、av 号或任意 B 站链接（支持 b23.tv 短链；多行/空格分隔可一次解析多条）</p>
      <textarea
        v-model="bvInput"
        class="bv-input parse-input"
        rows="4"
        placeholder="在此粘贴 BV 号、av 号或任意 B 站链接…"
        @keydown.ctrl.enter.prevent="doParse"
        @keydown.meta.enter.prevent="doParse"
        @dragover.prevent
        @drop.prevent="onDropLinks"
      />
      <div class="row parse-actions">
        <button class="primary" :disabled="parsing || !bvInput.trim()" @click="doParse">
          {{ parsing ? "解析中…" : "解析" }}
        </button>
        <button v-if="cards.length > 0" class="ghost" @click="emit('parsed')">
          查看解析结果（{{ cards.length }}）
        </button>
        <span class="sub dim action-hint">Ctrl+Enter 快速解析 · 支持把链接文字直接拖入输入框</span>
      </div>
      <ul v-if="parseErrs.length" class="error parse-errors">
        <li v-for="(e, i) in parseErrs" :key="i">{{ e }}</li>
      </ul>
      <p class="sub dim first-hint" v-if="cards.length === 0">
        提示：解析成功后会自动跳转到「解析结果」页；解析结果页保留你上次的解析内容，切页不会清空。
      </p>
    </div>
    <div class="row save-location-row">
      <span class="sub dim">保存位置：{{ outputDir || "默认（程序目录下的 Downloads）" }}</span>
      <button class="ghost small" @click="emit('openSettings')">更改保存位置</button>
    </div>
  </section>
</template>
