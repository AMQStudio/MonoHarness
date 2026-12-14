import path from "node:path";
import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, process.cwd(), "");
  const apiProxy = env.VITE_API_PROXY || "http://127.0.0.1:8787";
  return {
    plugins: [react(), tailwindcss()],
    resolve: { alias: { "@": path.resolve(__dirname, "./src") } },
    build: {
      rollupOptions: {
        output: {
          manualChunks(id: string) {
            if (id.includes("node_modules/@assistant-ui/")) return "vendor-assistant-ui";
            if (id.includes("node_modules/motion") || id.includes("node_modules/framer")) return "vendor-motion";
            if (id.includes("node_modules/react-markdown") || id.includes("node_modules/remark-gfm") || id.includes("node_modules/mdast") || id.includes("node_modules/micromark")) return "vendor-markdown";
            if (id.includes("node_modules/react/") || id.includes("node_modules/react-dom/") || id.includes("node_modules/scheduler/") || id.includes("node_modules/zustand/")) return "vendor-react";
            return undefined;
          },
        },
      },
    },
    server: {
      port: 5173,
      proxy: { "/api": { target: apiProxy, changeOrigin: true } },
    },
    preview: { port: 4173 },
    test: {
      environment: "jsdom",
      globals: true,
      setupFiles: ["./src/test-setup.ts"],
      include: ["src/**/*.test.{ts,tsx}"],
    },
  };
});
