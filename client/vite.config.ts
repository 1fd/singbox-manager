import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { fileURLToPath, URL } from 'node:url'
import pkg from './package.json' with { type: 'json' }

export default defineConfig({
  plugins: [vue()],
  // Exposed so the sidebar shows the real panel version instead of a literal
  // that silently drifts from package.json / Cargo.toml.
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  server: {
    port: 5173,
    proxy: {
      '/api': { target: 'http://127.0.0.1:8080', changeOrigin: false },
      '/health': { target: 'http://127.0.0.1:8080', changeOrigin: false },
      '/ready': { target: 'http://127.0.0.1:8080', changeOrigin: false },
    },
  },
  build: {
    // Rust embeds this directory via include_dir! into the final binary.
    outDir: '../web/dist',
    emptyOutDir: true,
    target: 'es2022',
  },
})
