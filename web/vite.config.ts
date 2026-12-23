import { existsSync } from "node:fs";
import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// The demo shows the logos and screenshots of a checkout beside this repository.
const apps = "../../enzimos-server-apps/apps";
const demo = existsSync(apps) ? { demo: "demo.html" } : undefined;
if (!demo) console.warn(`No ${apps}: demo.html is left out. Clone enzimos-server-apps beside this repository to get it.`);

export default defineConfig({
  plugins: [svelte()],
  build: {
    target: "es2022",
    assetsInlineLimit: 0,
    rollupOptions: { input: { main: "index.html", kit: "kit.html", ...demo } },
  },
  server: { fs: { allow: [".", apps] }, proxy: { "/api": "http://127.0.0.1:8443" } },
});
