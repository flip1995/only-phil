import { resolve } from "node:path";
import { defineConfig } from "vite";

export default defineConfig({
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rollupOptions: {
      input: {
        viewer: resolve(import.meta.dirname, "index.html"),
        admin: resolve(import.meta.dirname, "admin.html"),
        control: resolve(import.meta.dirname, "control.html"),
        wrapped: resolve(import.meta.dirname, "wrapped.html"),
      },
    },
  },
  server: {
    // During `npm run dev`, forward API calls to the running only-phil binary.
    proxy: {
      "/api": { target: "http://127.0.0.1:8080", ws: true },
    },
  },
});
