/**
 * 「优化指令」的纯数据层：上限、校验、改写结果的回填判据。无 React、无副作用。
 *
 * 上限与后端 `crates/app/src/polish.rs::MAX_INSTRUCTION_CHARS` 同口径，跨端一致性由
 * `gates/polishContract.test.mjs` 把守（改名/改值即红）——两处不同值时，前端会放行一批
 * 后端必拒的输入，用户看到的是「点了按钮，等一次往返，然后被 400」。
 */
export const POLISH_INPUT_LIMIT = 8000

/** 提交前的本地校验：返回错误文案，或 `null` 表示可以发。 */
export function validatePolishInput(text: string): string | null {
  const t = text.trim()
  if (!t) return '先写点内容再优化'
  if (t.length > POLISH_INPUT_LIMIT) {
    return `内容超长（${t.length}/${POLISH_INPUT_LIMIT} 字符），请先精简再优化`
  }
  return null
}

/**
 * 判断一次优化结果能不能回填。
 *
 * 三种「看起来成功但不能用」的形态必须显式挡掉，否则用户点一下按钮，输入框里的
 * 正文就被清空了（比不点更糟）：
 * - 空串（模型只吐了思考，没有正文）；
 * - 与原文逐字相同（后端已把「模型没返回内容」判成失败，但上游偶尔会原样回显）。
 */
export function canApplyPolish(next: string, prev: string): boolean {
  const n = next.trim()
  if (!n) return false
  if (n === prev.trim()) return false
  return true
}
