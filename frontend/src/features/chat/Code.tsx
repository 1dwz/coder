/** 代码 / 终端文本的高亮渲染：只有脚本类语言才上色，其余原样（不猜语言）。 */
import { isScriptLang, tokenize } from '../../text/highlight'

export function CodeText({
  text,
  lang,
  forceScript = false,
}: {
  text: string
  lang?: string
  /** 命令卡的命令行：命令就是脚本片段，已知是 shell 语法，不依赖语言标签。 */
  forceScript?: boolean
}) {
  if (!forceScript && !isScriptLang(lang)) return <>{text}</>
  return (
    <>
      {tokenize(text).map((t, i) => (
        <span key={i} className={t.k === 'txt' ? undefined : `hl-${t.k}`}>
          {t.t}
        </span>
      ))}
    </>
  )
}
