import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

export default defineConfig({
  plugins: [react()],
  build: {
    outDir: 'dist',
    rollupOptions: {
      output: {
        // 第三方库拆成独立 chunk：体积更小、可并行加载、哈希资源可长期缓存
        manualChunks: {
          'vendor-react': ['react', 'react-dom'],
          'vendor-markdown': ['marked', 'dompurify', 'katex'],
        },
      },
    },
  },
  server: {
    port: 5173,
    proxy: {
      '/api': 'http://127.0.0.1:7610',
    },
  },
})
