import react from "@vitejs/plugin-react-swc";
import { defineConfig } from "vite";

// Tauri loads the built files from dist/ (tauri.conf.json, frontendDist) and, in `tauri dev`, this dev server.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    host: "127.0.0.1",
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
  },
});
