<script setup lang="ts">
// 设置页：配置项查看与修改（逐项保存 / 保存全部）

import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { SettingsDto } from "../types";
import { notify } from "../shared";

const CONFIG_KEYS_HINT: Record<string, string> = {
  output_dir: "输出目录（空 = exe 旁 Downloads）",
  prefer_qn: "首选画质 qn（0 = 跟随登录态）",
  prefer_codec: "首选编码（avc / hevc / av1，空 = 自动）",
  concurrency: "批量并发数（1–16）",
  file_template: "文件名模板（空 = 按类型自动）",
  folder_template: "子目录模板（空 = 不建子目录）",
  on_conflict: "重名策略（timestamp / overwrite）",
  write_nfo: "写入 NFO 元数据（1/0）",
  save_cover: "保存封面（1/0）",
  save_danmaku: "保存弹幕 ASS（1/0）",
  engine: "下载引擎（native / aria2c）",
  ffmpeg_path: "ffmpeg 路径（空 = 自动探测）",
};
const BOOL_KEYS = new Set(["write_nfo", "save_cover", "save_danmaku"]);

const settings = ref<SettingsDto | null>(null);
const settingDrafts = ref<Record<string, string>>({});
const dirtyKeys = ref<Set<string>>(new Set());

async function loadSettings() {
  try {
    settings.value = await invoke<SettingsDto>("get_settings");
    settingDrafts.value = Object.fromEntries(settings.value.items.map(i => [i.key, i.value]));
    dirtyKeys.value.clear();
  } catch (e) { notify(String(e)); }
}
function onDraft(key: string, ev: Event) {
  const v = (ev.target as HTMLInputElement).value;
  settingDrafts.value[key] = v;
  const orig = settings.value?.items.find(i => i.key === key)?.value ?? "";
  if (v !== orig) dirtyKeys.value.add(key); else dirtyKeys.value.delete(key);
}
async function saveSetting(key: string) {
  try {
    await invoke("set_setting", { key, value: settingDrafts.value[key] ?? "" });
    dirtyKeys.value.delete(key);
    await loadSettings();
    notify(`已保存 ${key}`, true);
  } catch (e) { notify(String(e)); }
}
async function saveAllDirty() {
  for (const key of [...dirtyKeys.value]) await saveSetting(key);
}

defineExpose({ loadSettings });
</script>

<template>
  <section>
    <div v-if="settings" class="card">
      <h2>设置</h2>
      <p class="sub dim">配置文件：{{ settings.config_path }}</p>
      <div v-for="item in settings.items" :key="item.key" class="setting-row">
        <label :for="'set-' + item.key">
          <code>{{ item.key }}</code>
          <span class="hint">{{ CONFIG_KEYS_HINT[item.key] ?? "" }}</span>
        </label>
        <template v-if="BOOL_KEYS.has(item.key)">
          <select
            :id="'set-' + item.key"
            :value="settingDrafts[item.key]"
            @change="onDraft(item.key, $event)"
          >
            <option value="1">开启</option>
            <option value="0">关闭</option>
          </select>
        </template>
        <template v-else>
          <input
            :id="'set-' + item.key"
            :value="settingDrafts[item.key]"
            @input="onDraft(item.key, $event)"
            @keyup.enter="saveSetting(item.key)"
          />
        </template>
        <button
          v-if="dirtyKeys.has(item.key)"
          class="primary small"
          @click="saveSetting(item.key)"
        >保存</button>
      </div>
      <div class="row" style="margin-top: 16px">
        <button class="primary" :disabled="dirtyKeys.size === 0" @click="saveAllDirty">
          保存全部修改（{{ dirtyKeys.size }}）
        </button>
      </div>
    </div>
  </section>
</template>
