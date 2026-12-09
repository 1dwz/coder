import { cloneElement, type ReactElement, type ReactNode } from 'react'

type Wirable = {
  id?: string
  className?: string
  'aria-describedby'?: string
  'aria-invalid'?: boolean
}
/**
 * Field：标签 + 控件 + 可选单位/附加控件 + 收起的说明 + 错误。
 *
 * 无障碍接线由本组件负责，而不是每个调用方各写一遍：
 * `label[for]` → `id`，`aria-describedby` → hint/error 的 id。
 * 为什么必须自动接：设置页有几十个字段，手写必然漏，漏掉的症状是
 * 「读屏用户听到一个没有名字的输入框」——界面上完全看不出来。
 *
 * 为什么用 `control` 而不是 `children`：只有拿到**控件元素本身**才能把 id /
 * aria-describedby 克隆进去。早先写成 children 时，注释承诺了接线而实现根本接不上
 * （children 可以是任意节点，没法安全注入 props）——那是典型的「文档骗人」。
 *
 * ## 说明文字为什么收进 ⓘ（2026-11 操作者截图指出）
 *
 * 表单里每个字段下面都平铺一段 1~3 行的规则解释，而解释长短不一，于是**同一栅格里
 * 的下一行输入框对不齐**，整片表单看起来凌乱。收进 ⓘ 之后：
 * - 关闭态只占一个 `ⓘ` 图标的宽度，栅格行高由标签+控件决定，行与行自然对齐；
 * - 点开（`<details>`）才展开全文，键盘可聚焦、可读屏；
 * - `aria-describedby` 仍指向**那一段文字**（ARIA 允许描述来自隐藏元素），
 *   于是「收起」不会让读屏用户失去这条说明。
 *
 * 错误**不收**：它是「这一次操作失败了」，必须当场可见。
 */
export function Field({
  label,
  id,
  hint,
  error,
  suffix,
  aside,
  labelAside,
  hintMode = 'collapse',
  control,
}: {
  label: ReactNode
  /** 控件的 id（调用方不用自己写，这里注入） */
  id: string
  hint?: ReactNode
  error?: ReactNode
  /**
   * 单位后缀，渲染在**输入框内部右端**（秒 / 轮 / tokens）。
   *
   * 为什么不做成标签的一部分：`提问超时 秒` 这种写法在中文里读得通，但标签与单位
   * 混排会让「标签长度」随单位变化，同一栅格里几个输入框的左缘看起来就没对齐；
   * 而且它会和真正决定语义的那个词（超时 / 轮数）争夺注意力。
   */
  suffix?: ReactNode
  /** 控件右侧的附加控件（数字框的步进按钮等），与输入框同一行 */
  aside?: ReactNode
  /**
   * 标签行右端的附加控件（如「预测下次运行」这类**辅助动作**）。
   *
   * 为什么需要这一档，而不是都塞进 `aside`：`aside` 与输入框同一行，会**占掉输入框的宽度**
   * ——两个并排字段里只有一个带按钮时，它们的输入框右端就对不齐（实测 307 vs 358）。
   * 辅助动作放在标签行，输入框就能占满整列。
   */
  labelAside?: ReactNode
  /**
   * `collapse`（默认）= 说明收进 ⓘ，点开才展开；`inline` = 一直显示在控件下方。
   *
   * 为什么允许 `inline`：把**安全语义**收进 tooltip 是净损失——「工作目录不是沙箱」
   * 这类话必须一开始就在屏幕上，否则用户根本不会想到去点那个 ⓘ。
   * 只给这类文案用 `inline`，其余一律 `collapse`（否则又回到「表单里全是解释文字」）。
   */
  hintMode?: 'collapse' | 'inline'
  control: ReactElement<Wirable>
}) {
  const hintId = hint ? `${id}-hint` : undefined
  const errId = error ? `${id}-error` : undefined
  const describedBy = [hintId, errId].filter(Boolean).join(' ') || undefined
  // 有内置单位时给输入框留出右侧内边距（单位是绝对定位的，不占流式高度）
  const cls = [control.props.className, suffix ? 'u-input--suffix' : ''].filter(Boolean).join(' ')
  const wired = cloneElement(control, {
    id,
    ...(cls ? { className: cls } : {}),
    'aria-describedby': describedBy,
    ...(error ? { 'aria-invalid': true } : {}),
  })
  const collapsed = Boolean(hint) && hintMode === 'collapse'
  return (
    <div className="u-field">
      <div className="u-field__head">
        <label className="u-field__label" htmlFor={id}>
          {label}
        </label>
        {collapsed ? (
          <details className="u-field__more">
            {/*
              用 `<summary>` 而不是 button + 自管 state：原生 details 自带
              「展开/收起」语义与键盘行为，且不需要额外 JS。`title` 给鼠标悬停的
              快速预览（操作者要求「鼠标悬停时弹出说明」），点开则是完整正文。
              说明正文与 `title` 同源（都是 hint），不会出现两处说法不一致。
            */}
            <summary
              className="u-field__info"
              aria-label={typeof label === 'string' ? `${label} 的说明` : '字段说明'}
              title={typeof hint === 'string' ? hint : undefined}
            >
              ⓘ
            </summary>
            <p className="u-field__hint" id={hintId}>
              {hint}
            </p>
          </details>
        ) : null}
        {labelAside ? <span className="u-field__label-aside">{labelAside}</span> : null}
      </div>
      <div className="u-field__row">
        <div className="u-field__control">
          {wired}
          {suffix ? (
            <span className="u-field__unit" aria-hidden="true">
              {suffix}
            </span>
          ) : null}
        </div>
        {aside}
      </div>
      {hint && !collapsed ? (
        <span className="u-field__hint" id={hintId}>
          {hint}
        </span>
      ) : null}
      {error ? (
        <span className="u-field__error" id={errId} role="alert">
          {error}
        </span>
      ) : null}
    </div>
  )
}
