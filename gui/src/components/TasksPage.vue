<script setup lang="ts">
// 任务页：实时进度 + 暂停/继续/取消/重试
// 数据源是 shared.ts 的全局 tasks（由 dl-snap 事件驱动推送 + 切页兜底拉取）

import { invoke } from "@tauri-apps/api/core";
import { canCancel, canPause, canRetry, canResume, fmtBytes, fmtSpeed, notify, stateLabel, taskAct, tasks } from "../shared";

async function openDir(dest: string) {
  try { await invoke("open_path", { path: dest }); } catch (e) { notify(String(e)); }
}

async function act(id: number, cmd: string, state: string) {
  const done = await taskAct(id, cmd);
  if (done && canResume(state)) notify("已恢复", true);
}
</script>

<template>
  <section>
    <p v-if="tasks.length === 0" class="empty">暂无下载任务</p>
    <ul class="tasks">
      <li v-for="t in tasks" :key="t.id" :class="t.state">
        <div class="t-head">
          <span class="t-title" :title="t.title">{{ t.title }}</span>
          <span :class="['badge', t.state]">{{ stateLabel(t.state) }}<template v-if="t.state === 'running'"> · {{ t.stage }}</template></span>
        </div>
        <div v-if="t.state === 'running' || t.state === 'paused'" class="bar">
          <div class="fill" :style="{ width: (t.fraction * 100).toFixed(1) + '%' }" />
        </div>
        <div class="t-sub">
          <span v-if="t.total > 0">{{ fmtBytes(t.downloaded) }} / {{ fmtBytes(t.total) }}</span>
          <span v-if="t.speed_bps > 0">{{ fmtSpeed(t.speed_bps) }}</span>
          <span v-if="t.error" class="error" :title="t.error">{{ t.error }}</span>
        </div>
        <div class="t-actions">
          <button v-if="canPause(t.state)" @click="act(t.id, 'dl_pause', t.state)">暂停</button>
          <button v-if="canResume(t.state)" @click="act(t.id, 'dl_resume', t.state)">继续</button>
          <button v-if="canCancel(t.state)" @click="act(t.id, 'dl_cancel', t.state)">取消</button>
          <button v-if="canRetry(t.state)" @click="act(t.id, 'dl_retry', t.state)">重试</button>
          <button v-if="t.dest && t.dest !== '.'" @click="openDir(t.dest)">打开目录</button>
        </div>
      </li>
    </ul>
  </section>
</template>
