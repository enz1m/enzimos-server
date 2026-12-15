import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

export default defineConfig({
  plugins: [svelte()],
  build: {
    target: "es2022",
    assetsInlineLimit: 0,
    rollupOptions: { input: { main: "index.html", kit: "kit.html", demo: "demo.html" } },
  },
  server: { proxy: { "/api": "http://127.0.0.1:8443" } },
});
