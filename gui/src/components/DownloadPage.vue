<script setup lang="ts">
// 下载页：解析 BV/链接 → 解析卡片 → 分P/合集勾选 → 画质/编码 → 提交下载

import { computed, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { ParseResult } from "../types";
import { fmtDur, fmtTime, notify } from "../shared";

const emit = defineEmits<{ submitted: []; openSettings: [] }>();

const bvInput = ref("");
const parsing = ref(false);
const parseErr = ref("");
const info = ref<ParseResult | null>(null);
const checked = ref<Set<number>>(new Set());
const preferQn = ref<number>(0); // 0 = 跟随设置
const preferCodec = ref<string>(""); // 空 = 跟随设置
const outputDir = ref<string>("");

async function loadOutputDir() {
  try {
    const s = await invoke<{ items: { key: string; value: string }[] }>("get_settings");
    outputDir.value = s.items.find(i => i.key === "output_dir")?.value ?? "";
  } catch { /* 读取失败时保留旧值，不打扰用户 */ }
}
onMounted(loadOutputDir);
defineExpose({ loadOutputDir });

const allChecked = computed(() =>
  info.value ? info.value.items.every(it => checked.value.has(it.index)) : false
);
const checkedCount = computed(() => checked.value.size);

async function parse() {
  const bv = bvInput.value.trim();
  if (!bv) return;
  parsing.value = true;
  parseErr.value = "";
  info.value = null;
  try {
    info.value = await invoke<ParseResult>("parse_video", { bv });
    checked.value = new Set(info.value.items.map(it => it.index));
    // 默认画质：选不高于当前最优的高清档（有登录时通常是实际最优）
    preferQn.value = info.value.qualities[0]?.qn ?? 0;
  } catch (e) {
    parseErr.value = String(e);
  } finally {
    parsing.value = false;
  }
}

function toggleAll() {
  if (!info.value) return;
  if (allChecked.value) checked.value.clear();
  else checked.value = new Set(info.value.items.map(it => it.index));
}

function toggleItem(index: number) {
  if (checked.value.has(index)) checked.value.delete(index);
  else checked.value.add(index);
}

async function submitDownloads() {
  if (!info.value || checked.value.size === 0) return;
  const picked = info.value.items.filter(it => checked.value.has(it.index));
  let ok = 0, fail = 0;
  for (const it of picked) {
    try {
      await invoke("download_start", {
        bvid: it.bvid,
        cid: it.cid,
        index: it.index,
        kind: info.value.kind_label === "分P" ? "multipart"
          : info.value.kind_label === "合集" ? "collection" : "single",
        videoTitle: info.value.title,
        seasonTitle: info.value.season_title,
        itemTitle: it.title,
        upName: info.value.up_name,
        upUid: info.value.up_uid,
        coverUrl: info.value.cover_url,
        pubdate: info.value.pubdate,
        preferQn: preferQn.value,
        preferCodec: preferCodec.value,
      });
      ok++;
    } catch (e) {
      fail++;
      notify(`「${it.title}」提交失败: ${e}`);
    }
  }
  if (ok > 0) {
    notify(`已提交 ${ok} 个下载任务${fail ? `，${fail} 个失败` : ""}`, true);
    emit("submitted");
  }
}
</script>

<template>
  <section>
    <div class="row">
      <input
        v-model="bvInput"
        class="bv-input"
        placeholder="粘贴 BV 号或任意 B 站链接（视频 / 分P / 合集均可）"
        @keyup.enter="parse"
      />
      <button class="primary" :disabled="parsing || !bvInput.trim()" @click="parse">
        {{ parsing ? "解析中…" : "解析" }}
      </button>
    </div>
    <p v-if="parseErr" class="error">{{ parseErr }}</p>
    <div class="row save-location-row">
      <span class="sub dim">保存位置：{{ outputDir || "默认（程序目录下的 Downloads）" }}</span>
      <button class="ghost small" @click="emit('openSettings')">更改保存位置</button>
    </div>

    <div v-if="info" class="card">
      <div class="card-head">
        <img v-if="info.cover_url" class="cover" :src="info.cover_url" referrerpolicy="no-referrer" />
        <div class="meta">
          <h2 class="title">{{ info.title }}</h2>
          <p class="sub">
            {{ info.up_name }} · {{ fmtDur(info.duration) }} · {{ info.kind_label }}
            <template v-if="info.declared_total"> · 共 {{ info.declared_total }} 集</template>
            <template v-if="info.truncated"> · <span class="warn">列表被截断，仅显示前 120 项</span></template>
            <template v-if="info.pubdate"> · {{ fmtTime(info.pubdate) }}</template>
          </p>
          <p class="sub dim">{{ info.bvid }}</p>
        </div>
      </div>

      <div class="opts">
        <label>
          画质
          <select v-model.number="preferQn">
            <option v-if="info.qualities.some(q => !q.label.includes('会员'))" :value="0">跟随设置</option>
            <option v-for="q in info.qualities" :key="q.qn" :value="q.qn">{{ q.label }}</option>
          </select>
        </label>
        <label>
          编码
          <select v-model="preferCodec">
            <option value="">自动</option>
            <option value="avc1">H.264 (avc1)</option>
            <option value="hev1">H.265 (hev1)</option>
            <option value="av01">AV1 (av01)</option>
          </select>
        </label>
        <label class="check-all">
          <input type="checkbox" :checked="allChecked" @change="toggleAll" /> 全选
        </label>
        <span class="spacer" />
        <span class="count">已选 {{ checkedCount }} / {{ info.items.length }} 项</span>
        <button class="primary" :disabled="checkedCount === 0" @click="submitDownloads">
          下载所选
        </button>
      </div>

      <ul class="items">
        <li v-for="it in info.items" :key="it.index">
          <label>
            <input
              type="checkbox"
              :checked="checked.has(it.index)"
              @change="toggleItem(it.index)"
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
