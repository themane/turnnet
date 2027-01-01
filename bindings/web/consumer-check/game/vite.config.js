import { defineConfig } from "vite";

export default defineConfig({
  base: "./", // The page may live in a folder of the site.
  // For `vite dev`: keeps the SDK's WebAssembly file next to its code.
  optimizeDeps: { exclude: ["turnnet-web"] },
});
