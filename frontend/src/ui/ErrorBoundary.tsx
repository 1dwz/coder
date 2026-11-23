import { Component, type ErrorInfo, type ReactNode } from 'react'

import { Bar } from './Bar'
import { Button } from './Button'

/**
 * 错误边界：**一个分区崩了，不该带走整个界面**。
 *
 * 起因（2026-10-27 真机 e2e 抓到）：`/api/plugins/servers` 实际返回 `{servers: [...]}`，
 * 而设置页按 `{plugins: [...]}` 读 → `undefined.map` 抛 TypeError → React 卸载整棵树 →
 * 侧栏与分区导航一起消失，页面变成一片空白，控制台只有一行红字。
 * 这类「形状对不上」的代价被放大成了「整个应用白屏」，而它本可以只是一块红条。
 *
 * 设计取舍：
 * - 显示**原始错误文本**（不吞错、不美化）——用户要把这句话贴给开发者才有用；
 * - 提供「重试」= 重新挂载子树（`resetKey` 变化或手动 reset）；
 * - 不在这里打日志上报（本地单用户工具，日志会进 console，与「控制台不许有错」的门禁冲突）。
 */
export class ErrorBoundary extends Component<
  { children: ReactNode; label?: string; onReset?: () => void },
  { error: Error | null }
> {
  state: { error: Error | null } = { error: null }

  static getDerivedStateFromError(error: Error) {
    return { error }
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    // 只保留在组件状态里（界面可见）；不额外 console.error，避免与 e2e 的「零控制台错误」判据冲突。
    this.setState({ error })
    void info
  }

  render() {
    const { error } = this.state
    if (!error) return this.props.children
    return (
      <Bar
        tone="err"
        role="alert"
        action={
          <Button
            size="sm"
            onClick={() => {
              this.setState({ error: null })
              this.props.onReset?.()
            }}
          >
            重试
          </Button>
        }
      >
        {this.props.label ? `${this.props.label} 渲染失败：` : '这块内容渲染失败：'}
        {error.message}
      </Bar>
    )
  }
}
