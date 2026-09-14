import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import type { ProxyOptions } from 'vite';

// Dev and preview servers forward /api to the backend (APERIO_BACKEND).
const apiProxy: Record<string, ProxyOptions> = {
  '/api': {
    target: process.env.APERIO_BACKEND ?? 'http://127.0.0.1:9000',
    changeOrigin: false,
    // SSE: never time out an idle stream and never ask upstream for compressed
    // bodies (compression middleware buffers event streams).
    timeout: 0,
    proxyTimeout: 0,
    configure: (proxy) => {
      proxy.on('proxyReq', (proxyReq) => {
        proxyReq.removeHeader('accept-encoding');
      });
      proxy.on('proxyRes', (proxyRes, _req, res) => {
        if (String(proxyRes.headers['content-type'] ?? '').includes('text/event-stream')) {
          proxyRes.headers['cache-control'] = 'no-cache';
          proxyRes.headers['x-accel-buffering'] = 'no';
          // An upstream that dies mid-stream must end the browser's stream too (the proxy
          // would otherwise keep it open forever and EventSource would never reconnect).
          proxyRes.on('close', () => {
            if (!proxyRes.complete) res.destroy();
          });
        }
      });
    },
  },
};

// The backend may be mounted under a sub-path, so assets are referenced relatively ('./')
// and the API base is derived at runtime from document.baseURI (see src/lib/api.ts).
export default defineConfig({
  base: './',
  plugins: [svelte()],
  server: {
    port: 5173,
    strictPort: true,
    proxy: apiProxy,
  },
  // `vite preview` (serves a production build, used by the e2e runs) needs the same proxy.
  preview: { proxy: apiProxy },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
  },
  test: {
    environment: 'node',
    include: ['src/**/*.test.ts'],
  },
});
