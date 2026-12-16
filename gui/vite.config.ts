import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

// Tauri 2 前端配置：dev 时固定端口并注入 Tauri 全局，构建产物给 src-tauri 打包
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  envPrefix: ["VITE_", "TAURI_"],
  build: {
    target: "chrome105",
    minify: "esbuild",
    sourcemap: false,
    outDir: "dist",
  },
});
