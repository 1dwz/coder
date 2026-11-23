/**
 * 键盘事件的**输入法判据**（纯函数，零 DOM、零 React）。
 *
 * # 为什么必须有它
 *
 * 本仓界面全是中文，操作者必然用中文输入法。而输入法**组字期间**的按键仍会
 * 派发 `keydown`，只是多带一个「我正在组字」的标记。调用方若不看这个标记，
 * 那一下就会被当成普通按键，后果按入口分级：
 *
 * | 入口 | 组字时按 Enter 的本意 | 不看判据的后果 |
 * |---|---|---|
 * | `Composer` 的输入框 | 上屏候选词 | **把半截话当消息发出去**（发出去就改不了） |
 * | 会话标题 / 工作区别名 | 上屏候选词 | 提交半截名字（中文名必然经过组字） |
 * | `Composer` 的 Esc | 取消候选 | **停掉正在跑的任务** |
 * | 设置弹窗的 Esc | 取消候选 | 整个弹窗关掉（打断正在填的表单） |
 *
 * 「发出去就改不了」的写入动作被一次组字误触触发，是本文件存在的唯一理由。
 *
 * # 两条判据都要认，缺一不可
 *
 * 1. **`isComposing === true`** —— W3C 标准字段。现代 Chrome / Edge / Firefox /
 *    Safari 都在 `keydown` 上如实填写。
 * 2. **`keyCode === 229`** —— 老实现与部分输入法（尤其 Windows 上的日文/韩文与
 *    某些第三方中文输入法）只在 `keydown` 上填 `229`（「有键按下但被 IME 吃掉」），
 *    而 `isComposing` 为 `false`。只认第 1 条会在这类环境里漏掉整个防护。
 *
 * 两条都不认的代价不是「偶尔多一次误发」，而是**在那个输入法环境下 100% 复现**：
 * 每一次上屏都发一条消息。
 *
 * # 为什么读 `nativeEvent`
 *
 * 调用方大多在 React 的合成事件里，而 `isComposing` 是**原生** `KeyboardEvent` 的字段
 * ——React 的 `SyntheticEvent` 并不保证把它镜像到自身（不同版本行为不同）。只读外层
 * 会在「原生有、合成没有」的版本上静默失效，而那种失效在单测里看不出来（单测构造的
 * 那个对象恰好两层都填了）。所以原生层与本层**都读**。
 *
 * # 为什么用结构化类型而不是 `KeyboardEvent`
 *
 * 「不处在组字态」的判定要被纯逻辑单测直接钉住（构造一个两字段对象即可），
 * 不该为此造一个 `document`。判据本身与 DOM 无关。
 */

/** 本模块接受的**最小**事件形状：原生事件与 React 合成事件都是它的超集。 */
type ComposingKeyEvent = {
  /** W3C 标准字段（React 合成事件上不一定有） */
  isComposing?: boolean
  /** 被 IME 吃掉的按键标记（老实现与部分输入法只用这一条） */
  keyCode?: number
  /** React 合成事件挂的原生事件 */
  nativeEvent?: { isComposing?: boolean; keyCode?: number } | null
}

/**
 * 这一次按键是否属于**输入法组字过程**。
 *
 * 返回 `true` 时调用方必须**什么都不做**：既不提交、也不取消、也不触发快捷键。
 * 让浏览器与输入法自己处理那一下。
 *
 * 传 `null` / `undefined` 返回 `false`：没有事件可判时按「不是组字」处理——
 * 那条路径上调用方本来就在处理一次真实的按键。
 */
export function isImeComposing(e: ComposingKeyEvent | null | undefined): boolean {
  if (!e) return false
  const nat = e.nativeEvent ?? undefined
  return (
    e.isComposing === true ||
    nat?.isComposing === true ||
    e.keyCode === 229 ||
    nat?.keyCode === 229
  )
}
