/**
 * 大文本粘贴落盘的**纯逻辑**（阈值判定与提示文案），零 DOM / 零 fetch。
 *
 * # 为什么需要这条链路
 *
 * 后端有两个不同的正文上限，且**差 5 倍**：
 *
 * | 入口 | 上限 | 常量 |
 * | --- | --- | --- |
 * | `POST /api/chat` 等（单条消息正文） | **1 MiB** | `routes::chat::MAX_CHAT_CONTENT_BYTES` |
 * | `POST /api/paste`（落盘成文件） | **5 MiB** | `routes::files::MAX_PASTE_BYTES` |
 *
 * 而新前端树里 `savePaste` 的调用点是 0 —— 超过 1 MiB 的粘贴只能让用户
 * 点发送后撞一条 413。更糟的是后端那句提示写着「长文本请改用大文本粘贴或 @引用文件」，
 * 而界面上**根本没有这个能力**：那是一句指不到去处的话。
 *
 * 现在的分流判据（在 `onPaste` 里执行，**发送之前**）：
 * - ≤ 阈值：照常贴进输入框（用户直接可改、可见）；
 * - > 阈值：落成 `<cwd>/.coder/tmp/paste<ts>.txt` 并在输入框里插入 `@相对路径`，
 *   模型读它、用户也不用在一个 5000 行的 textarea 里敲字。
 *
 * # 阈值为什么是 1 MiB 而不是别的数
 *
 * 它就是**消息正文的硬上限**。取更小的值（比如「超过 4000 字就落盘」）会让正常的长
 * 提示词被无谓地变成附件——模型读文件比读正文多一次工具往返，而用户还得记住那个
 * 临时文件在哪。只有「不落盘就一定发不出去」才落。
 */

/**
 * 触发落盘的字符数阈值。
 *
 * 用**字符数**而不是字节数作前端判据：`textarea.value.length` 直接可得，而浏览器里
 * 算 UTF-8 字节要 `TextEncoder`（中文 3 字节/字，与字符数差 3 倍，用错会把
 * 300KB 的中文误判成 900KB）。
 *
 * 但后端上限是**字节**。因此这里取 `MAX_CHAT_CONTENT_BYTES / 4`：
 * 4 是「一个字符最多几个字节」的上界（JS 字符串按 UTF-16 码元计，一个码元最坏
 * 3 字节 UTF-8，代理对两码元 4 字节）。这个取值保证「字符数 ≤ 阈值 ⇒ 字节数 < 上限」，
 * 于是**永远不会出现「前端以为能发、后端 413」**。代价只是极少数纯 ASCII 的超长文本
 * 提前落盘——那是可接受的方向（多一次工具往返 vs 一条无法归因的 413）。
 *
 * 权威源：`crates/app/src/routes/chat.rs::MAX_CHAT_CONTENT_BYTES`（1 MiB），
 * 由 `composer/pasteModel.test.ts` 与后端常量对齐。
 */
export const MAX_CHAT_CONTENT_BYTES = 1024 * 1024

/** 落盘阈值（字符数）。见上面「为什么除以 4」。 */
export const PASTE_SPILL_CHARS = Math.floor(MAX_CHAT_CONTENT_BYTES / 4)

/** 后端 `MAX_PASTE_BYTES`（5 MiB）。超过它的粘贴**两端都发不出去**，必须当场说清。 */
export const MAX_PASTE_BYTES = 5 * 1024 * 1024

/** UTF-8 字节数的估算上界（按 UTF-16 码元计，代理对占两码元共 4 字节）。 */
export function utf8MaxBytes(s: string): number {
  let bytes = 0
  for (let i = 0; i < s.length; i++) {
    const code = s.charCodeAt(i)
    // 代理对：两个码元合计 4 字节
    if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4
      i += 1
      continue
    }
    // BMP：ASCII 1 字节，其余最多 3 字节
    bytes += code < 0x80 ? 1 : 3
  }
  return bytes
}

type PasteDecision =
  /** 照常贴进输入框 */
  | { kind: 'inline' }
  /** 落盘后插入 `@相对路径` */
  | { kind: 'spill' }
  /** 明确拒绝（超出 `/api/paste` 的上限，落盘也发不出去） */
  | { kind: 'reject'; error: string }

/**
 * 这次粘贴该怎么处理。
 *
 * 判据顺序不可换：
 * 1. **先判上限**：超过 5 MiB 的文本连落盘都不行，落盘再发只会让用户
 *    白等一次写入、再撞一次 413；
 * 2. **再判阈值**：字符数 > `PASTE_SPILL_CHARS` 就落盘。
 */
export function decidePaste(text: string): PasteDecision {
  const bytes = utf8MaxBytes(text)
  if (bytes > MAX_PASTE_BYTES) {
    return {
      kind: 'reject',
      error:
        `粘贴内容过大（约 ${fmtBytes(bytes)}，上限 ${fmtBytes(MAX_PASTE_BYTES)}）。` +
        '请改用文件保存后用 @ 引用，或拆成几段分别发送。',
    }
  }
  if (text.length > PASTE_SPILL_CHARS) return { kind: 'spill' }
  return { kind: 'inline' }
}

/**
 * 落盘成功后要插进输入框的那段文本。
 *
 * **尾随空格**：`@path ` 后面直接接着打字是常态，不给空格会让用户第一句话粘在路径上
 * （`@.coder/tmp/paste1.txt你好`），而 `@` 补全的判据是 `(^|\s)@`——粘上之后那个
 * `@` 不再独立，候选层也就弹不出来了。与 `mention.ts::atInsert` 同一口径。
 */
export function spillInsertText(relPath: string): string {
  return `@${relPath} `
}

/**
 * 落盘成功后的用户提示。**必须说清三件事**：它变成了文件、路径在哪、谁读它。
 *
 * 不说「已转为附件」这类含糊话：用户需要知道模型是靠**读文件**拿到内容的
 * （那意味着内容算「引用」而不是「消息正文」，与直接贴进去的语义不完全一样）。
 */
export function spillNotice(relPath: string, bytes: number): string {
  return `长文本已落盘为 ${relPath}（${fmtBytes(bytes)}），输入框里插入了 @ 引用：模型会读这个文件`
}

/** 人类可读的字节数（`1.4 KB` / `3.2 MB`）。 */
export function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '?'
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`
  return `${Math.round(n)} B`
}

/**
 * 413 的可执行对策文案（`describeError` 用）。
 *
 * 后端的两条 413 分支文案不同（正文过大 / 图片总大小过大），前端必须按它分流：
 * 对图片超限说「改用粘贴落盘」是完全误导——用户照做也解决不了。
 * 这里只判正文那一条：它给的出路是「@引用文件」或「分段」，
 * 因为**粘贴落盘在这条路径上已经试过了**（能落盘的早就落盘了）。
 */
export function contentTooLargeHint(detail: string): string {
  return (
    `内容过大：${detail}。` +
    `单条消息正文上限 ${fmtBytes(MAX_CHAT_CONTENT_BYTES)}；` +
    '更长的内容请存成文件后用 @ 引用（或拆成几段发送）'
  )
}
