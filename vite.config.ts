import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  // Keep Rust/Tauri output visible in the same terminal.
  clearScreen: false,
  server: {
    port: 1431,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**", "**/crates/**", "**/target/**", "**/tools/**"],
    },
  },
  build: {
    outDir: "dist",
    // The WebView2 (Chromium) and WKWebView (WebKit) versions Tauri 2 runs on.
    target: ["chrome105", "safari13"],
  },
  test: {
    include: ["src/**/*.test.ts"],
    environment: "node",
  },
});
