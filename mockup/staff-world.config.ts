import { readFile } from "node:fs/promises";
import { gzipSync } from "node:zlib";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: {
    outDir: "dist-world",
    lib: { entry: "src/world/World.tsx", name: "StaffWorld", formats: ["iife"], fileName: () => "world.js" },
  },
  plugins: [
    react(),
    {
      name: "inline-guild-model",
      enforce: "pre",
      async load(id) {
        if (!id.endsWith(".glb?inline")) return;
        const data = gzipSync(await readFile(id.split("?")[0])).toString("base64");
        return "export default " + JSON.stringify(data);
      },
    },
  ],
});
