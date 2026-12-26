import { execSync } from 'node:child_process'

import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

/**
 * 构建标识：与后端 `crates/app/build.rs` **同一条 git 命令**。
 *
 * 两边规则必须逐字相同（`rev-parse --short HEAD` + `status --porcelain
 * --untracked-files=no` 判 dirty），否则前端会一直在「dev ≠ 生产 sha」上误报
 * 「新版本已部署」。dev 模式恒为 `dev`：本地热更新本来就没有版本概念。
 */
function buildId(): string {
  try {
    const sha = execSync('git rev-parse --short HEAD', { encoding: 'utf8' }).trim()
    if (!sha) return 'dev'
    const dirty = execSync('git status --porcelain --untracked-files=no', {
      encoding: 'utf8',
    }).trim()
    return dirty ? `${sha}+dirty` : sha
  } catch {
    return 'dev'
  }
}

export default defineConfig(({ command }) => ({
  base: '/',
  plugins: [react()],
  define: {
    __BUILD__: JSON.stringify(command === 'serve' ? 'dev' : buildId()),
  },
  resolve: {
    alias: { '@': new URL('./src', import.meta.url).pathname },
  },
  server: {
    // dev 直连生产实例（同源代理，避免 CORS 与 cookie 差异）。
    // 端口固定 5174：旧前端占 5173，两者并行是 M2–M7 的常态（ADR-16）。
    proxy: {
      '/api': {
        target: process.env.CODER_API_TARGET ?? 'http://127.0.0.1:7610',
        changeOrigin: false,
      },
    },
  },
  build: {
    outDir: 'dist',
    // 产物由 rust-embed 内嵌，必须带 hash（否则浏览器缓存住旧 bundle——
    // 这正是 ADR-19 要解决的那类「部署了但看不出」）。
    rollupOptions: {
      output: {
        // 用函数形式而不是对象形式：Vite 8 的 rollup 类型只接受函数
        // （对象形式在类型层就报错，构建期是否接受取决于打包器版本，不能赌）。
        manualChunks(id: string) {
          if (id.includes('node_modules/react')) return 'react'
          if (id.includes('node_modules/marked') || id.includes('node_modules/dompurify')) {
            return 'markdown'
          }
          return undefined
        },
      },
    },
  },
}))
