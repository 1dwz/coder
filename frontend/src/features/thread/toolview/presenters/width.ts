/**
 * 显示宽度（终端口径）：全角字符算 2 格，其余算 1 格。
 *
 * 为什么前端需要它：折叠态的读数列是**定宽栅格**，一个字宽估算不准就会让某些读数
 * 被 `text-overflow: ellipsis` 裁掉，而裁掉的那部分恰恰是「几个」里的数字。
 * 判据只看「大概占几格」，不需要 CJK 全表——所以只判常用汉字/全角区，
 * 不做 Unicode East Asian Width 的完整实现（那要带一张表，而这里只用来做上限断言）。
 *
 * 半角片假名、韩文音节等极少出现在读数里；出现时按 2 格算（偏保守，宁可高估）。
 */
export function displayWidth(text: string): number {
  let w = 0
  for (const ch of text) {
    const c = ch.codePointAt(0) ?? 0
    // CJK 统一表意文字 / 全角标点 / 中文标点 / 全角 ASCII
    const wide =
      (c >= 0x1100 && c <= 0x115f) || // 韩文字母
      (c >= 0x2e80 && c <= 0xa4cf) || // CJK 部首 ~ 彝文（含中文标点、假名、注音）
      (c >= 0xac00 && c <= 0xd7a3) || // 韩文音节
      (c >= 0xf900 && c <= 0xfaff) || // CJK 兼容表意
      (c >= 0xfe30 && c <= 0xfe6f) || // CJK 兼容形式
      (c >= 0xff00 && c <= 0xff60) || // 全角 ASCII
      (c >= 0xffe0 && c <= 0xffe6) // 全角符号
    w += wide ? 2 : 1
  }
  return w
}
