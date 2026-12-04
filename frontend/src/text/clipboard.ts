/**
 * 写剪贴板：**唯一实现**（组件里不要各写一份 `navigator.clipboard`）。
 *
 * 三条判据都来自真实的失败形态：
 *
 * 1. **`navigator.clipboard` 可能整个不存在**：非安全上下文（`http://` 局域网 IP）、
 *    内嵌 webview、以及某些浏览器策略下都是 undefined。直接 `.writeText` 会抛
 *    `TypeError`，而调用方若 `.catch()` 掉，用户看到的是「点了没反应」。
 * 2. **`writeText` 也可能 reject**（未获用户手势、权限被拒）：同样必须能退回兜底。
 * 3. 兜底用 `execCommand('copy')` + 一个离屏 textarea：它是 deprecated，但仍是
 *    非安全上下文里**唯一**能用的方法，比「告诉用户自己选中复制」有用。
 *
 * 返回值是「到底成没成」——调用方必须按它说真话（失败要报错，不许静默）：
 * 复制成功却提示失败只是烦，复制失败却提示成功会让人粘出一份旧内容。
 */
export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch {
    // 落到兜底：安全上下文里权限被拒时也会走到这里
  }
  return legacyCopy(text)
}

/** `execCommand('copy')` 兜底：临时 textarea + 选中 + 复制，随后立刻清场。 */
function legacyCopy(text: string): boolean {
  const ta = document.createElement('textarea')
  ta.value = text
  // 不能用 `display: none` / `visibility: hidden`：那些状态下 `select()` 选不中，
  // 复制出来是空串（Chrome 实测）。
  ta.setAttribute('readonly', '')
  ta.style.position = 'fixed'
  ta.style.top = '-1000px'
  ta.style.opacity = '0'
  document.body.appendChild(ta)
  try {
    ta.select()
    return document.execCommand('copy')
  } catch {
    return false
  } finally {
    ta.remove()
  }
}
