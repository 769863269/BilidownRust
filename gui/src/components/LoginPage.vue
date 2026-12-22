<script setup lang="ts">
// 账号页：扫码登录 / 当前账号 / 退出

import { onUnmounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { LoginPollDto, MeDto, QrDto } from "../types";
import { notify } from "../shared";

const qr = ref<QrDto | null>(null);
const loginState = ref<"idle" | "waiting" | "scanned" | "success" | "expired">("idle");
const me = ref<MeDto | null>(null);
const cookieText = ref("");
const importing = ref(false);
let pollTimer: number | null = null;
let pollGen = 0;

async function refreshMe() {
  try { me.value = await invoke<MeDto>("whoami"); } catch (e) { notify(String(e)); }
}

async function startLogin() {
  stopPoll();
  const gen = pollGen;
  loginState.value = "waiting";
  qr.value = null;
  try {
    const next = await invoke<QrDto>("login_generate");
    // 生成期间用户又点了刷新：旧请求结果直接丢弃
    if (gen !== pollGen) return;
    qr.value = next;
    const poll = async () => {
      if (gen !== pollGen) return;
      try {
        const st = await invoke<LoginPollDto>("login_poll", { key: next.key });
        // 等待返回期间用户可能已经刷新/重新生成二维码：旧轮询直接丢弃，避免两条轮询链并存
        if (gen !== pollGen) return;
        if (st.state === "success") {
          loginState.value = "success";
          stopPoll();
          await refreshMe();
          notify(`欢迎，${st.uname}${st.is_vip ? "（大会员）" : ""}`, true);
        } else if (st.state === "expired") {
          loginState.value = "expired";
          stopPoll();
        } else {
          loginState.value = st.state === "scanned" ? "scanned" : "waiting";
          pollTimer = window.setTimeout(poll, 2000);
        }
      } catch (e) {
        if (gen !== pollGen) return;
        notify(String(e));
        stopPoll();
      }
    };
    poll();
  } catch (e) {
    if (gen !== pollGen) return;
    loginState.value = "idle";
    notify(String(e));
  }
}
function stopPoll() {
  pollGen += 1;
  if (pollTimer !== null) { clearTimeout(pollTimer); pollTimer = null; }
}
onUnmounted(stopPoll);

async function logout() {
  try {
    await invoke("logout");
    await refreshMe();
    // 退出后不保留登录成功前的旧二维码
    qr.value = null;
    loginState.value = "idle";
    notify("已退出登录", true);
  } catch (e) { notify(String(e)); }
}

// ---------- Cookie 导入登录（扫码失败时的备用通道） ----------

async function importCookie() {
  const raw = cookieText.value.trim();
  if (!raw || importing.value) return;
  importing.value = true;
  try {
    const res = await invoke<MeDto>("import_cookie", { cookie: raw });
    me.value = res;
    cookieText.value = "";
    notify(`欢迎，${res.uname}${res.is_vip ? "（大会员）" : ""}`, true);
  } catch (e) {
    notify(String(e));
  } finally {
    importing.value = false;
  }
}

defineExpose({ refreshMe });
</script>

<template>
  <section>
    <div v-if="me?.logged_in" class="card">
      <h2>当前账号</h2>
      <p class="me-line">
        {{ me.uname }} <span class="dim">(UID {{ me.uid }})</span>
        <span v-if="me.is_vip" class="vip">大会员</span>
        <span class="dim">Lv{{ me.level }}</span>
      </p>
      <button class="danger" @click="logout">退出登录</button>
    </div>
    <template v-else>
      <div class="card">
        <h2>扫码登录</h2>
        <p class="sub">登录后可下载 1080P 及以上画质、完整合集列表</p>
        <div v-if="qr" class="qr-box" v-html="qr.svg" />
        <p v-if="loginState === 'scanned'" class="ok-line">已在手机上确认，等待网页端…</p>
        <p v-else-if="loginState === 'waiting'">请用 B 站 App 扫描二维码</p>
        <p v-else-if="loginState === 'expired'" class="error">二维码已过期，请重新获取</p>
        <button class="primary" @click="startLogin">
          {{ loginState === "expired" ? "重新获取二维码" : qr ? "刷新二维码" : "生成二维码" }}
        </button>
      </div>
      <div class="card cookie-card">
        <h2>Cookie 登录（备用）</h2>
        <p class="sub">
          扫码用不了时可粘贴浏览器里的 Cookie：登录 bilibili.com → F12 开发者工具 →
          Network → 任一请求 → 请求头 → 复制 Cookie 整行，粘贴到下面
        </p>
        <textarea
          v-model="cookieText"
          rows="4"
          placeholder="SESSDATA=...; bili_jct=...; DedeUserID=..."
          style="width: 100%; box-sizing: border-box; font-family: monospace"
        />
        <button class="primary" :disabled="importing || !cookieText.trim()" @click="importCookie">
          {{ importing ? "校验中…" : "导入 Cookie" }}
        </button>
      </div>
    </template>
  </section>
</template>
