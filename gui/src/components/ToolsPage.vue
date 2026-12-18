<script setup lang="ts">
// 工具页：手动混流（补混流入口）与音频转 MP3。
// 对应 CLI 的 `mix` / `audio` 能力；选择文件用系统对话框。

import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { notify } from "../shared";

// ---------- 手动混流 ----------

const videoPath = ref("");
const audioPath = ref("");
const muxOutput = ref("");
const mixing = ref(false);

const VIDEO_EXTS = ["mp4", "m4s", "mkv", "flv", "mov", "webm", "ts"];
const AUDIO_EXTS = ["m4s", "aac", "flac", "mp3", "wav", "m4a", "ogg"];

async function pickVideo() {
  try {
    const p = await open({
      multiple: false,
      title: "选择视频文件",
      filters: [{ name: "视频文件", extensions: VIDEO_EXTS }],
    });
    if (typeof p === "string") {
      videoPath.value = p;
      if (!muxOutput.value) muxOutput.value = suggestOutput(p, "mixed.mp4");
    }
  } catch (e) {
    notify(`选择视频文件失败：${String(e)}`);
  }
}

async function pickAudio() {
  try {
    const p = await open({
      multiple: false,
      title: "选择音频文件",
      filters: [{ name: "音频文件", extensions: AUDIO_EXTS }],
    });
    if (typeof p === "string") {
      audioPath.value = p;
      if (!muxOutput.value) muxOutput.value = suggestOutput(p, "mixed.mp4");
    }
  } catch (e) {
    notify(`选择音频文件失败：${String(e)}`);
  }
}

async function pickMuxOutput() {
  try {
    const p = await save({
      title: "混流输出文件",
      defaultPath: muxOutput.value || "mixed.mp4",
      filters: [{ name: "MP4 视频", extensions: ["mp4", "mkv"] }],
    });
    if (typeof p === "string") muxOutput.value = p;
  } catch (e) {
    notify(`选择输出文件失败：${String(e)}`);
  }
}

function stripExt(p: string) {
  const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
  const dot = p.lastIndexOf(".");
  return dot > i ? p.slice(0, dot) : p;
}

function suggestOutput(path: string, fallback: string) {
  const base = stripExt(path);
  if (!base || base === path) return fallback;
  return /[\\/]/.test(base) ? `${base}-mixed.mp4` : fallback;
}

async function doMix() {
  if (mixing.value) return;
  if (!videoPath.value || !audioPath.value) {
    notify("请先选择视频文件和音频文件");
    return;
  }
  if (!muxOutput.value) {
    notify("请先选择输出文件");
    return;
  }
  mixing.value = true;
  try {
    const out = await invoke<string>("mix_files", {
      video: videoPath.value,
      audio: audioPath.value,
      output: muxOutput.value,
    });
    notify(`混流完成：${out}`, true);
  } catch (e) {
    notify(`混流失败：${String(e)}`);
  } finally {
    mixing.value = false;
  }
}

// ---------- 音频转 MP3 ----------

const audioInput = ref("");
const mp3Output = ref("");
const extracting = ref(false);

async function pickAudioInput() {
  try {
    const p = await open({
      multiple: false,
      title: "选择要转 MP3 的音视频文件",
      filters: [{ name: "音视频文件", extensions: ["mp4", "m4s", "mkv", "flv", "mov", "webm", "aac", "m4a", "flac", "mp3", "wav"] }],
    });
    if (typeof p === "string") {
      audioInput.value = p;
      if (!mp3Output.value) {
        const base = stripExt(p);
        mp3Output.value = /[\\/]/.test(base) ? `${base}.mp3` : "output.mp3";
      }
    }
  } catch (e) {
    notify(`选择输入文件失败：${String(e)}`);
  }
}

async function pickMp3Output() {
  try {
    const p = await save({
      title: "MP3 输出文件",
      defaultPath: mp3Output.value || "output.mp3",
      filters: [{ name: "MP3 音频", extensions: ["mp3"] }],
    });
    if (typeof p === "string") mp3Output.value = p;
  } catch (e) {
    notify(`选择输出文件失败：${String(e)}`);
  }
}

async function doExtract() {
  if (extracting.value) return;
  if (!audioInput.value) {
    notify("请先选择要转换的音视频文件");
    return;
  }
  if (!mp3Output.value) {
    notify("请先选择 MP3 输出文件");
    return;
  }
  extracting.value = true;
  try {
    const out = await invoke<string>("extract_audio_file", {
      input: audioInput.value,
      output: mp3Output.value,
    });
    notify(`MP3 已生成：${out}`, true);
  } catch (e) {
    notify(`转 MP3 失败：${String(e)}`);
  } finally {
    extracting.value = false;
  }
}
</script>

<template>
  <section class="tools-page">
    <div class="card">
      <h2>工具</h2>
      <p class="sub dim">补混流：下载时混流失败或缺 ffmpeg 的任务，可在这里手动把 .m4s 视频与音频合成；全部调用系统 ffmpeg（设置里可指定路径）。</p>
    </div>

    <div class="card">
      <h3>手动混流（补混流）</h3>
      <div class="tool-row">
        <input :value="videoPath" readonly placeholder="视频文件（.m4s / .mp4 / …）" />
        <button class="ghost" @click="pickVideo">选择视频…</button>
      </div>
      <div class="tool-row">
        <input :value="audioPath" readonly placeholder="音频文件（.m4s / .aac / .flac / …）" />
        <button class="ghost" @click="pickAudio">选择音频…</button>
      </div>
      <div class="tool-row">
        <input :value="muxOutput" readonly placeholder="输出文件（.mp4 / .mkv）" />
        <button class="ghost" @click="pickMuxOutput">选择输出…</button>
      </div>
      <div class="tool-row">
        <button class="primary" :disabled="mixing" @click="doMix">
          {{ mixing ? "混流中…" : "开始混流" }}
        </button>
      </div>
    </div>

    <div class="card">
      <h3>音频转 MP3</h3>
      <div class="tool-row">
        <input :value="audioInput" readonly placeholder="输入音视频文件" />
        <button class="ghost" @click="pickAudioInput">选择输入…</button>
      </div>
      <div class="tool-row">
        <input :value="mp3Output" readonly placeholder="输出 .mp3 文件" />
        <button class="ghost" @click="pickMp3Output">选择输出…</button>
      </div>
      <div class="tool-row">
        <button class="primary" :disabled="extracting" @click="doExtract">
          {{ extracting ? "转换中…" : "转成 MP3" }}
        </button>
      </div>
    </div>
  </section>
</template>

<style scoped>
.tools-page h3 { margin: 0 0 12px; font-size: 1rem; }
.tool-row { display: flex; gap: 8px; align-items: center; margin-bottom: 10px; }
.tool-row input { flex: 1; min-width: 0; }
</style>
