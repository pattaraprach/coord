import path from "node:path";
import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { viteSingleFile } from "vite-plugin-singlefile";

const root = path.dirname(fileURLToPath(import.meta.url));

export default defineConfig(({ mode }) => ({
  build: mode === "board" ? {
    outDir: "dist-board",
    rolldownOptions: { input: path.resolve(root, "board.html") },
  } : {},
  plugins: [react(), tailwindcss(), viteSingleFile()],
  resolve: {
    alias: { "@": path.resolve(root, "src") },
  },
  server: { host: "127.0.0.1" },
  preview: { host: "127.0.0.1" },
}));
