import { readFileSync } from "node:fs";
import { fileURLToPath, URL } from "node:url";
import { defineConfig, normalizePath } from "vite";
import react from "@vitejs/plugin-react";

const vendor = new URL("../src/shared/design-system/vendor/", import.meta.url);
const fontDirectory = normalizePath(fileURLToPath(new URL("assets/fonts", vendor)));

export default defineConfig({
  root: fileURLToPath(new URL("./", import.meta.url)),
  resolve: {
    alias: [
      ...["jetbrains-mono-variable", "space-grotesk-variable"].map((font) => ({
        find: "./fonts/" + font + ".woff2",
        replacement: fontDirectory + "/" + font + ".woff2",
      })),
    ],
  },
  plugins: [
    react(),
    {
      name: "redrouter-font-licenses",
      apply: "build",
      generateBundle() {
        for (const file of ["space-grotesk-OFL.txt", "jetbrains-mono-OFL.txt"]) {
          this.emitFile({
            type: "asset",
            fileName: `assets/licenses/${file}`,
            source: readFileSync(new URL(`licenses/${file}`, vendor)),
          });
        }
      },
    },
  ],
  build: {
    outDir: fileURLToPath(new URL("../.build/rust-dashboard/", import.meta.url)),
    emptyOutDir: true,
  },
});
