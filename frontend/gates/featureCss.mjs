// `@layer feature` 那棵树的**唯一载入实现**。
//
// 为什么要有这个文件（2026-12 切分 features.css 时抽出来的）：
// 那份 CSS 按关心点切成了 `frontend/src/styles/feature/` 下的七片，而**十个门禁**
// 都把它当成「一份连续文本」在读（`mediaBody()` 取第一条同名断点、`block()` 取第一个
// 匹配、配平检查、`.f-set__` 计数……）。让每个门禁各自 readdir 一遍，读到的东西会随
// 目录实况漂移——加的片被漏掉、改名后静默读到空集，而门禁照样全绿。
//
// 于是「哪几片、按什么顺序拼」只有这一处：`FEATURE_PIECES`。它必须与
// `frontend/src/main.tsx` 的 import 顺序**逐项相同**——同名 `@layer` 的规则按出现顺序
// 累积，顺序一变胜负就变，而这种错没有任何测试会红。护栏是 `narrowLayout.test.mjs` 的 ⑧′。
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const SRC = fileURLToPath(new URL('../src/', import.meta.url))

/** 八片分片（相对 `frontend/src/`），**顺序即 main.tsx 的 import 顺序**。
 *
 * `settings-shell.css` 排在 `settings.css` **之前**（2026-12 设置页重设计时切的第二层）：
 * 外壳给默认形态，表单基件在它之上覆盖。顺序写反了不会报错，只会让某几条覆盖反过来。
 */
export const FEATURE_PIECES = [
  'styles/feature/thread.css',
  'styles/feature/toolview.css',
  'styles/feature/composer.css',
  'styles/feature/panels.css',
  'styles/feature/settings-shell.css',
  'styles/feature/settings.css',
  'styles/feature/settings-fields.css',
  'styles/feature/notice.css',
]

/** 整棵 `@layer feature` 树拼成的连续文本（未剥注释，与单文件时代 readFileSync 等价）。 */
export function readFeatureCss() {
  return FEATURE_PIECES.map((rel) => readFileSync(join(SRC, rel), 'utf8')).join('\n')
}

/**
 * 剥掉 CSS 注释。
 *
 * 为什么它是共用实现：注释里写 `{ … }` 与示范选择器是常见现象，拿原文去跑正则会在
 * 「注释里有个花括号」时假红；反过来，某条判据忘了剥注释就会**假绿**
 * （本仓实测：规则注释里写了 `` `.f-set__nav-item { width: auto }` `` 作为示范，
 * 判据靠注释文本就通过了，把真声明删掉仍全绿）。两件事都只该有这一个实现。
 */
export function stripCssComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '')
}

/** 剥注释后的整棵树（绝大多数判据要的就是这一份）。 */
export function readFeatureCssStripped() {
  return stripCssComments(readFeatureCss())
}
