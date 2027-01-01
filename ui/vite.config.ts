import {defineConfig} from 'vite';

// `npm run dev` proxies the API to a zwsm on 127.0.0.1:8091.
export default defineConfig({
  esbuild: {jsx: 'automatic', jsxImportSource: 'preact'},
  build: {target: 'es2022', sourcemap: false, assetsDir: 'assets'},
  server: {host: '127.0.0.1', proxy: {'/api': {target: 'http://127.0.0.1:8091', ws: true}}},
});
