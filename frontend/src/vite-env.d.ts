/// <reference types="vite/client" />

/**
 * 构建标识，由 `vite.config.ts` 的 `define` 在构建期注入。
 * dev 下恒为 `'dev'`；生产下是 `git short sha[+dirty]`，与后端
 * `/api/health.frontend_build` 逐字可比（ADR-19）。
 */
declare const __BUILD__: string
