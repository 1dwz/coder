import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'

import '@/styles/tokens.css'
import '@/styles/base.css'
import '@/app/app.css'
// `features.css` 已按关心点切成 `styles/feature/` 下的**八片**（2026-12，纯搬家；
// 其中 settings-shell 与 settings 是 2026-12 设置页重设计时又切的第二层）。
// **import 顺序 = 原文件里这些段的顺序**：每片都挂同一个 `@layer feature`，
// 同名层的规则按出现顺序累积，所以调换任意两行都会改变同权重声明的胜负，
// 而这种错没有任何测试会红（判据见 gates/fileSize.test.mjs 与 narrowLayout ⑧）。
//
// `settings-shell` 必须在 `settings` **之前**：外壳给默认形态，表单基件在它之上覆盖。
import '@/styles/feature/thread.css'
import '@/styles/feature/toolview.css'
import '@/styles/feature/composer.css'
import '@/styles/feature/panels.css'
import '@/styles/feature/settings-shell.css'
import '@/styles/feature/settings.css'
import '@/styles/feature/settings-fields.css'
import '@/styles/feature/notice.css'
import { App } from '@/app/App'
import { applyFontScale, applyTheme, applyToolDensity, applyUiScale, readFontScale, readTheme, readToolDensity, readUiScale, prefersLightNow, resolveTheme } from '@/app/theme'

// 首屏应用主题：index.html 的内联脚本已经设过一次（防 FOUC），
// 这里再按同一套规则算一遍——内联脚本只覆盖 dark/light，paper 只有这里认识。
applyTheme(resolveTheme(readTheme(), prefersLightNow()))
applyFontScale(readFontScale())
// 界面缩放：内联脚本设过 zoom（防「先小后大」跳一帧），这里按**同一套规则**再算一遍
// ——内联脚本里那段是手写的钳制，改默认值/范围必须同时改两处（`uiScale.test.tsx` 会核对）。
applyUiScale(readUiScale())
// 工具行密度也在这里铺一次（`index.html` 不管它：它只影响工具行的行距，
// 默认档就是无属性，不需要防闪——先深后浅那一下是颜色问题）。
applyToolDensity(readToolDensity())

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      // 历史消息不会变（除终态回填），其余数据短缓存：服务端状态是「后端已确认的事实」，
      // 频繁重取只会把打字机效果打断（ARCHITECTURE ADR-03）。
      staleTime: 30_000,
      refetchOnWindowFocus: false,
      retry: 1,
    },
  },
})

const root = document.getElementById('root')
if (!root) throw new Error('#root 不存在：index.html 被改坏了，先修模板再查应用')

createRoot(root).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>
  </StrictMode>,
)
