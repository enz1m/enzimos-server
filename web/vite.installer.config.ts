import { rename } from "node:fs/promises";
import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// The installer's own small bundle, apart from the dashboard's.
export default defineConfig({
  plugins: [svelte(), { name: "index", closeBundle: () => rename("dist-installer/installer.html", "dist-installer/index.html") }],
  build: {
    target: "es2022",
    outDir: "dist-installer",
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    rollupOptions: { input: "installer.html" },
  },
});
