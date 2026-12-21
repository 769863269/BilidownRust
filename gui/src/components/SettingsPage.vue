<script setup lang="ts">
// 设置页：分组展示配置项，带加载/错误状态；目录与 ffmpeg 路径用系统对话框选择

import { computed, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { open } from "@tauri-apps/plugin-dialog";
import type { SettingsDto, UpdateInfo } from "../types";
import { notify } from "../shared";

const CONFIG_KEYS_HINT: Record<string, string> = {
  output_dir: "所有下载保存到这里；留空 = exe 旁的 Downloads",
  prefer_qn: "0 = 跟随登录态自动选择；保存后对新提交的任务生效",
  prefer_codec: "首选编码；选“自动”则取第一个可用候选",
  prefer_audio_qn: "音质偏好：0 = 自动取最高码率；保存后对新提交的任务生效",
  concurrency: "每个任务的分片并发连接数（1–16），越高越快也越容易被限速",
  file_template: "文件名模板（留空 = 按类型自动命名）",
  folder_template: "子目录模板（留空 = 直接放在保存位置）",
  on_conflict: "重名时：追加时间戳，或直接覆盖",
  write_nfo: "是否为每个视频写入 NFO 元数据",
  save_cover: "是否保存封面图片",
  save_danmaku: "是否保存弹幕（ASS 字幕）",
  save_danmaku_xml: "是否额外保留弹幕 XML 原文件（不删中间文件）",
  save_audio: "是否从音频流额外导出 MP3（需 ffmpeg）",
  save_video_only: "是否额外保存无声视频（原始视频流 .m4s，无需 ffmpeg）",
  save_subtitle: "是否保存 CC 字幕为 SRT（需要登录；每个语种各存一份）",
  engine: "当前仅内置 Rust 引擎（native），支持分片多线程与断点续传",
  ffmpeg_path: "ffmpeg 可执行文件路径；留空 = 自动探测 PATH 与常见位置",
  queue_concurrency: "同时运行的任务数上限（1–8），修改后立即生效",
  speed_limit_kib: "全局下载总限速（KiB/s，所有任务与分片共用），0 = 不限速",
  proxy: "代理地址（HTTP/SOCKS），如 http://127.0.0.1:7890；留空 = 直连",
};

const GROUPS: { title: string; hint?: string; keys: string[] }[] = [
  { title: "保存位置与画质", keys: ["output_dir", "prefer_qn", "prefer_codec", "prefer_audio_qn", "concurrency"] },
  { title: "网络与并发", keys: ["queue_concurrency", "speed_limit_kib", "proxy"] },
  { title: "命名与附加文件", keys: ["file_template", "folder_template", "on_conflict", "write_nfo", "save_cover", "save_audio", "save_video_only", "save_danmaku", "save_danmaku_xml", "save_subtitle"] },
  { title: "下载引擎", keys: ["engine", "ffmpeg_path"] },
];

const QN_OPTIONS: { value: string; label: string }[] = [
  { value: "0", label: "自动（跟随登录态）" },
  { value: "127", label: "8K" }, { value: "126", label: "杜比视界" }, { value: "125", label: "HDR" },
  { value: "120", label: "4K" }, { value: "116", label: "1080P60" }, { value: "112", label: "1080P+" },
  { value: "80", label: "1080P" }, { value: "74", label: "720P60" }, { value: "64", label: "720P" },
  { value: "32", label: "480P" }, { value: "16", label: "360P" }, { value: "6", label: "240P" },
];
const CODEC_OPTIONS: { value: string; label: string }[] = [
  { value: "", label: "自动" }, { value: "avc1", label: "H.264 (avc1)" },
  { value: "hev1", label: "H.265 (hev1)" }, { value: "av01", label: "AV1 (av01)" },
];
const AUDIO_QN_OPTIONS: { value: string; label: string }[] = [
  { value: "0", label: "自动（最高码率）" },
  { value: "30251", label: "Hi-Res 无损 (FLAC)" },
  { value: "30250", label: "杜比全景声" },
  { value: "30280", label: "192K 高音质" },
  { value: "30232", label: "132K 标准" },
  { value: "30216", label: "64K 流畅" },
];
const CONFLICT_OPTIONS: { value: string; label: string }[] = [
  { value: "timestamp", label: "重名时追加时间戳" }, { value: "overwrite", label: "直接覆盖" },
];
const ENGINE_OPTIONS: { value: string; label: string }[] = [
  { value: "native", label: "内置引擎（native）" },
];
const BOOL_KEYS = new Set(["write_nfo", "save_cover", "save_danmaku", "save_danmaku_xml", "save_audio", "save_video_only", "save_subtitle"]);
const NUMBER_KEYS: Record<string, { min: number; max: number }> = {
  concurrency: { min: 1, max: 16 },
  queue_concurrency: { min: 1, max: 8 },
  speed_limit_kib: { min: 0, max: 10000000 },
};

const SELECT_OPTIONS: Record<string, { value: string; label: string }[]> = {
  prefer_qn: QN_OPTIONS,
  prefer_codec: CODEC_OPTIONS,
  prefer_audio_qn: AUDIO_QN_OPTIONS,
  on_conflict: CONFLICT_OPTIONS,
  engine: ENGINE_OPTIONS,
};

const loading = ref(true);
const loadError = ref("");
const settings = ref<SettingsDto | null>(null);
const drafts = ref<Record<string, string>>({});
const saving = ref(false);
const logDir = ref("");
const appVersion = ref("");
const checking = ref(false);
const updateResult = ref<UpdateInfo | null>(null);
const updateError = ref("");

async function loadVersion() {
  try { appVersion.value = await getVersion(); } catch { /* 忽略 */ }
}
async function checkUpdate() {
  if (checking.value) return;
  checking.value = true;
  updateError.value = "";
  try {
    updateResult.value = await invoke<UpdateInfo>("check_update");
  } catch (e) {
    updateError.value = String(e);
  } finally {
    checking.value = false;
  }
}
async function openReleaseUrl() {
  const url = updateResult.value?.url ?? "";
  if (!url) { notify("该 Release 没有提供下载页地址"); return; }
  try { await invoke("open_url", { url }); } catch (e) { notify(String(e)); }
}

async function loadLogDir() {
  try { logDir.value = await invoke<string>("log_dir_path"); } catch (e) { notify(String(e)); }
}
async function openLogDir() {
  try { await invoke("open_log_dir"); } catch (e) { notify(String(e)); }
}

const originals = computed<Record<string, string>>(() =>
  Object.fromEntries((settings.value?.items ?? []).map(i => [i.key, i.value]))
);
const dirtyKeys = computed(() =>
  Object.keys(drafts.value).filter(k => drafts.value[k] !== originals.value[k])
);
const allKeys = computed(() => (settings.value?.items ?? []).map(i => i.key));
const extraKeys = computed(() => {
  const known = new Set(GROUPS.flatMap(g => g.keys));
  return allKeys.value.filter(k => !known.has(k));
});

async function loadSettings() {
  loading.value = true;
  loadError.value = "";
  try {
    settings.value = await invoke<SettingsDto>("get_settings");
    drafts.value = Object.fromEntries(settings.value.items.map(i => [i.key, i.value]));
  } catch (e) {
    loadError.value = String(e);
    notify(`读取设置失败：${String(e)}`);
  } finally {
    loading.value = false;
  }
}

function setDraft(key: string, value: string) {
  drafts.value = { ...drafts.value, [key]: value };
}

function onInput(key: string, ev: Event) {
  setDraft(key, (ev.target as HTMLInputElement | HTMLSelectElement).value);
}

async function saveKeys(keys: string[]) {
  if (keys.length === 0) return;
  saving.value = true;
  const failed: string[] = [];
  for (const key of keys) {
    const v = drafts.value[key] ?? "";
    try {
      await invoke("set_setting", { key, value: v });
    } catch (e) {
      failed.push(`${key}：${String(e)}`);
    }
  }
  saving.value = false;
  await loadSettings();
  if (failed.length) {
    notify(`部分设置保存失败：${failed.join("；")}`);
  } else {
    notify(`已保存 ${keys.length} 项设置`, true);
  }
}

function saveSetting(key: string) { saveKeys([key]); }
function saveAllDirty() { saveKeys(dirtyKeys.value); }

/* 恢复默认：后端保留登录态，其余配置回到默认值；立即重载界面。 */
const resetting = ref(false);
async function resetDefaults() {
  if (resetting.value) return;
  if (!confirm("将除登录状态外的所有设置恢复为默认值（保存位置也会重置为 exe 旁 Downloads）。继续？")) return;
  resetting.value = true;
  try {
    await invoke("reset_settings");
    await loadSettings();
    notify("已恢复默认设置（登录状态保留）", true);
  } catch (e) {
    notify(`恢复默认设置失败：${String(e)}`);
  } finally {
    resetting.value = false;
  }
}

async function pickDirectory(key: string) {
  try {
    const selected = await open({ directory: true, multiple: false, title: "选择保存位置" });
    if (typeof selected === "string") setDraft(key, selected);
  } catch (e) { notify(`打开目录选择器失败：${String(e)}`); }
}
async function pickFfmpeg(key: string) {
  try {
    const selected = await open({
      multiple: false,
      title: "选择 ffmpeg.exe",
      filters: [{ name: "ffmpeg 可执行文件", extensions: ["exe"] }],
    });
    if (typeof selected === "string") setDraft(key, selected);
  } catch (e) { notify(`打开文件选择器失败：${String(e)}`); }
}

onMounted(() => { loadSettings(); loadLogDir(); loadVersion(); });
defineExpose({ loadSettings });
</script>

<template>
  <section class="settings-page">
    <div v-if="loading && !settings" class="card state-card">
      <p>正在读取设置…</p>
    </div>
    <div v-else-if="loadError && !settings" class="card state-card">
      <p class="error">读取设置失败：{{ loadError }}</p>
      <button class="primary" @click="loadSettings">重试</button>
    </div>
    <template v-else-if="settings">
      <div class="card settings-head">
        <div>
          <h2>设置</h2>
          <p class="sub dim">配置文件：{{ settings.config_path }}</p>
        </div>
        <div class="settings-actions">
          <button class="ghost" :disabled="saving || resetting" @click="resetDefaults">恢复默认</button>
          <button class="primary" :disabled="dirtyKeys.length === 0 || saving" @click="saveAllDirty">
            {{ saving ? "保存中…" : `保存全部修改（${dirtyKeys.length}）` }}
          </button>
        </div>
      </div>

      <div v-for="group in GROUPS" :key="group.title" class="card setting-group">
        <h3>{{ group.title }}</h3>
        <template v-for="key in group.keys" :key="key">
          <div v-if="allKeys.includes(key)" class="setting-row">
            <label :for="'set-' + key">
              <span class="setting-name">{{ key }}</span>
              <span class="hint">{{ CONFIG_KEYS_HINT[key] ?? "" }}</span>
            </label>

            <div class="setting-input">
              <!-- 保存位置 -->
              <template v-if="key === 'output_dir' || key === 'ffmpeg_path'">
                <input
                  :id="'set-' + key"
                  :value="drafts[key]"
                  :placeholder="key === 'output_dir' ? '留空 = exe 旁 Downloads' : '留空 = 自动探测'"
                  @input="onInput(key, $event)"
                />
                <button class="ghost" @click="key === 'output_dir' ? pickDirectory(key) : pickFfmpeg(key)">
                  {{ key === 'output_dir' ? "选择目录…" : "选择文件…" }}
                </button>
              </template>

              <!-- 布尔开关 -->
              <select
                v-else-if="BOOL_KEYS.has(key)"
                :id="'set-' + key"
                :value="drafts[key] === '1' ? '1' : drafts[key] === '0' ? '0' : drafts[key]"
                @change="onInput(key, $event)"
              >
                <option value="1">开启</option>
                <option value="0">关闭</option>
              </select>

              <!-- 枚举下拉 -->
              <select
                v-else-if="SELECT_OPTIONS[key]"
                :id="'set-' + key"
                :value="drafts[key]"
                @change="onInput(key, $event)"
              >
                <option v-for="o in SELECT_OPTIONS[key]" :key="o.value" :value="o.value">{{ o.label }}</option>
                <option
                  v-if="!SELECT_OPTIONS[key].some(o => o.value === drafts[key])"
                  :value="drafts[key]"
                >当前值：{{ drafts[key] }}</option>
              </select>

              <!-- 数值项：分片并发 / 队列并发 / 限速 -->
              <input
                v-else-if="NUMBER_KEYS[key]"
                :id="'set-' + key"
                type="number"
                :min="NUMBER_KEYS[key].min"
                :max="NUMBER_KEYS[key].max"
                :value="drafts[key]"
                @input="onInput(key, $event)"
              />

              <!-- 模板等自由文本 -->
              <input
                v-else
                :id="'set-' + key"
                :value="drafts[key]"
                @input="onInput(key, $event)"
              />
            </div>

            <button
              class="primary small"
              :disabled="!dirtyKeys.includes(key) || saving"
              :style="{ visibility: dirtyKeys.includes(key) ? 'visible' : 'hidden' }"
              @click="saveSetting(key)"
            >保存</button>
          </div>
        </template>

        <template v-if="group.title === '下载引擎' && extraKeys.length">
          <div v-for="key in extraKeys" :key="key" class="setting-row">
            <label :for="'set-' + key">
              <span class="setting-name">{{ key }}</span>
              <span class="hint">扩展配置项</span>
            </label>
            <div class="setting-input">
              <input :id="'set-' + key" :value="drafts[key]" @input="onInput(key, $event)" />
            </div>
            <button
              class="primary small"
              :disabled="!dirtyKeys.includes(key) || saving"
              :style="{ visibility: dirtyKeys.includes(key) ? 'visible' : 'hidden' }"
              @click="saveSetting(key)"
            >保存</button>
          </div>
        </template>
        <p v-else-if="group.title === '下载引擎' && !allKeys.includes('engine') && !allKeys.includes('ffmpeg_path') && extraKeys.length === 0" class="dim sub">
          未返回设置项
        </p>
      </div>

      <div class="card setting-group logs-card">
        <h3>日志</h3>
        <div class="setting-row">
          <label>
            <span class="setting-name">运行日志</span>
            <span class="hint">解析/下载失败与关键事件记录在日志目录，排障时附上日志文件即可</span>
          </label>
          <div class="setting-input">
            <input :value="logDir" readonly />
            <button class="ghost" @click="loadLogDir">刷新路径</button>
          </div>
          <button class="primary small" @click="openLogDir">打开日志目录</button>
        </div>
      </div>

      <div class="card setting-group update-card">
        <h3>更新检查</h3>
        <div class="setting-row">
          <label>
            <span class="setting-name">当前版本 v{{ appVersion || updateResult?.current || "?" }}</span>
            <span class="hint">从 GitHub Releases 检查新版本（默认项目仓库，可用环境变量 BILIDOWN_UPDATE_URL 覆盖）；绿色版不自动替换程序文件</span>
          </label>
          <div class="setting-input">
            <input :value="updateResult ? `最新版本 v${updateResult.latest}` : '尚未检查'" readonly />
          </div>
          <button class="primary small" :disabled="checking" @click="checkUpdate">
            {{ checking ? "检查中…" : "检查更新" }}
          </button>
        </div>
        <p v-if="updateResult && updateResult.has_update" class="update-line">
          发现新版本 v{{ updateResult.latest }}（当前 v{{ updateResult.current }}）
          <button v-if="updateResult.url" class="ghost small" @click="openReleaseUrl">打开下载页</button>
        </p>
        <p v-else-if="updateResult" class="dim sub">已是最新版本 v{{ updateResult.current }}</p>
        <p v-else-if="updateError" class="dim sub">{{ updateError }}</p>
        <pre v-if="updateResult && updateResult.has_update && updateResult.notes" class="update-notes">{{ updateResult.notes }}</pre>
      </div>
    </template>
    <div v-else class="card state-card">
      <p class="dim">暂无设置数据</p>
      <button class="primary" @click="loadSettings">重新读取</button>
    </div>
  </section>
</template>
