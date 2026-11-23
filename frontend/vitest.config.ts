import { defineConfig } from 'vitest/config'

/**
 * Vitest 单独一份配置（不与 `vite.config.ts` 合并）。
 *
 * 为什么分开：`vite.config.ts` 里 `define.__BUILD__` 要在构建期跑 git，
 * 而单测不需要、也不该依赖 git（CI/沙箱里会退化）。分开后：
 * - 单测环境固定 `happy-dom`（结构断言够用，不启动真浏览器）；
 * - 只跑 `src/**` 下的 `*.test.ts(x)`；`gates/` 是 node 直跑的自定义执行器，
 *   不能混进 vitest（否则两套 `t()`/`describe()` 会互相看不见）。
 */
export default defineConfig({
  // `__BUILD__` 是构建期注入的全局。单测里给一个固定值：不定义会让每个渲染 App
  // 的用例都抛 ReferenceError——而报错栈指向 React 内部，很难看出根因（实测过一次）。
  define: { __BUILD__: JSON.stringify('test') },
  resolve: {
    alias: { '@': new URL('./src', import.meta.url).pathname },
  },
  test: {
    environment: 'happy-dom',
    include: ['src/**/*.test.{ts,tsx}'],
    exclude: ['gates/**', 'node_modules/**', 'dist/**'],
    reporters: 'default',
    // 组件测需要显式 cleanup：happy-dom 不会自动清 DOM 树。
    setupFiles: ['src/test/setup.ts'],
  },
})
