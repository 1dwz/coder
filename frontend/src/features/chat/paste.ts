/** 大文本粘贴落盘的分流判据（`POST /api/paste`）：阈值与提示文案，纯函数。 */
export const MAX_CHAT_CONTENT_BYTES = 1024 * 1024
export const PASTE_SPILL_CHARS = Math.floor(MAX_CHAT_CONTENT_BYTES / 4)
export const MAX_PASTE_BYTES = 5 * 1024 * 1024

export function fmtBytesShort(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '?'
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`
  return `${Math.round(n)} B`
}

/** UTF-8 字节数上界（UTF-16 码元：ASCII 1，其余最多 3；代理对 4）。 */
export function utf8MaxBytes(s: string): number {
  let bytes = 0
  for (let i = 0; i < s.length; i++) {
    const code = s.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4
      i += 1
      continue
    }
    bytes += code < 0x80 ? 1 : 3
  }
  return bytes
}

export type PasteDecision =
  | { kind: 'inline' }
  | { kind: 'spill' }
  | { kind: 'reject'; error: string }

export function decidePaste(text: string): PasteDecision {
  const bytes = utf8MaxBytes(text)
  if (bytes > MAX_PASTE_BYTES) {
    return {
      kind: 'reject',
      error: `粘贴内容过大（约 ${fmtBytesShort(bytes)}，上限 ${fmtBytesShort(MAX_PASTE_BYTES)}）。请存成文件后用 @ 引用，或拆成几段发送。`,
    }
  }
  if (text.length > PASTE_SPILL_CHARS) return { kind: 'spill' }
  return { kind: 'inline' }
}

/** 落盘后插入输入框的 `@相对路径 `（尾随空格让 @ 补全判据仍独立）。 */
export function spillInsertText(relPath: string): string {
  return `@${relPath} `
}

export function spillNotice(relPath: string, bytes: number): string {
  return `长文本已落盘为 ${relPath}（${fmtBytesShort(bytes)}），输入框里插入了 @ 引用：模型会读这个文件`
}