import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'

import '@/styles/tokens.css'
import '@/styles/base.css'
import '@/app/app.css'
import '@/styles/features.css'
import { App } from '@/app/App'
import { applyFontScale, applyTheme, applyToolDensity, readFontScale, readTheme, readToolDensity, prefersLightNow, resolveTheme } from '@/app/theme'

// 首屏应用主题：index.html 的内联脚本已经设过一次（防 FOUC），
// 这里再按同一套规则算一遍——内联脚本只覆盖 dark/light，paper 只有这里认识。
applyTheme(resolveTheme(readTheme(), prefersLightNow()))
applyFontScale(readFontScale())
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
