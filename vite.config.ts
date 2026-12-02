import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  // La CSP solo admite fuentes servidas como archivo, no como `data:`.
  build: { assetsInlineLimit: 0 },
  server: { port: 1420, strictPort: true, watch: { ignored: ['**/src-tauri/**', '**/target/**'] } },
})
