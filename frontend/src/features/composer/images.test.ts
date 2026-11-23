import { describe, expect, it } from 'vitest'

import {
  ACCEPT_IMAGE_ATTR,
  BACKEND_IMAGE_BUDGET_BYTES,
  IMAGE_EXT_MIME,
  IMAGE_MAX_DIM,
  IMAGE_TARGET_BYTES,
  MAX_IMAGE_BYTES,
  MAX_TOTAL_IMAGE_BYTES,
  imageMimeOf,
  pickImageFiles,
} from '@/features/composer/images'

/**
 * 只覆盖**纯函数**（`imageMimeOf` / `pickImageFiles` / `ACCEPT_IMAGE_ATTR`）。
 * `fileToImage` / `compressImage` 依赖 FileReader / canvas / Image，
 * 属浏览器环境，由真实浏览器验收覆盖，不在 node 单测里造假 DOM。
 */
describe('imageMimeOf', () => {
  it('标准 image/* MIME 直接接受', () => {
    expect(imageMimeOf({ type: 'image/png', name: 'a.png' })).toBe('image/png')
    expect(imageMimeOf({ type: 'image/jpeg', name: 'a.jpg' })).toBe('image/jpeg')
    expect(imageMimeOf({ type: 'image/webp', name: 'a.webp' })).toBe('image/webp')
  })

  it('File.type 为空时按扩展名兜底（截图工具 / Office 来源）', () => {
    expect(imageMimeOf({ type: '', name: 'shot.PNG' })).toBe('image/png')
    expect(imageMimeOf({ type: '', name: 'x.jpeg' })).toBe('image/jpeg')
  })

  it('非图片返回 null', () => {
    expect(imageMimeOf({ type: 'text/plain', name: 'a.txt' })).toBeNull()
    expect(imageMimeOf({ type: 'application/pdf', name: 'a.pdf' })).toBeNull()
    expect(imageMimeOf(null)).toBeNull()
    expect(imageMimeOf(undefined)).toBeNull()
    expect(imageMimeOf({ type: '', name: 'noext' })).toBeNull()
  })
})

describe('ACCEPT_IMAGE_ATTR（「+」按钮的 accept 契约）', () => {
  it('由 IMAGE_EXT_MIME 派生，覆盖全部受支持后缀', () => {
    const expected = Object.keys(IMAGE_EXT_MIME)
      .map((e) => `.${e}`)
      .join(',')
    expect(ACCEPT_IMAGE_ATTR).toBe(expected)
    for (const ext of Object.keys(IMAGE_EXT_MIME)) {
      expect(ACCEPT_IMAGE_ATTR).toContain(`.${ext}`)
    }
  })

  it('accept 里每个后缀都能被 imageMimeOf 接受（选择器与实际判定闭环）', () => {
    // 判据：若 accept 声明了 imageMimeOf 不接受的后缀，用户能选中文件却**被静默忽略**
    // ——表现为「点了 + 选图没反应」。这条是那个缺陷的唯一自动化防线。
    for (const ext of ACCEPT_IMAGE_ATTR.split(',')) {
      const bare = ext.replace(/^\./, '')
      expect(imageMimeOf({ type: '', name: `f.${bare}` }), `accept 声明了 ${ext} 但 imageMimeOf 不接受`).toBeTruthy()
      expect(imageMimeOf({ type: '', name: `f.${bare.toUpperCase()}` }), `大写后缀 ${ext} 也应接受`).toBeTruthy()
    }
  })
})

describe('pickImageFiles', () => {
  /** happy-dom 有 DataTransfer，但构造 items 不方便：用结构等价的替身。 */
  const dt = (o: unknown) => o as DataTransfer

  it('从 DataTransfer items 提取图片（kind=file）', () => {
    const files = pickImageFiles(
      dt({
        items: [
          { kind: 'file', getAsFile: () => ({ type: 'image/png', name: 'a.png' }) },
          { kind: 'string', getAsFile: () => null },
          { kind: 'file', getAsFile: () => ({ type: 'image/jpeg', name: 'b.jpg' }) },
        ],
      }),
    )
    expect(files.map((f) => f.name)).toEqual(['a.png', 'b.jpg'])
  })

  it('items 里没有图片时回退 files 字段', () => {
    const files = pickImageFiles(
      dt({
        items: [{ kind: 'file', getAsFile: () => ({ type: 'text/plain', name: 'a.txt' }) }],
        files: [{ type: 'image/webp', name: 'c.webp' }],
      }),
    )
    expect(files.map((f) => f.name)).toEqual(['c.webp'])
  })

  it('items 已给出图片时不再重复取 files（避免同一文件两份）', () => {
    const files = pickImageFiles(
      dt({
        items: [{ kind: 'file', getAsFile: () => ({ type: 'image/png', name: 'a.png' }) }],
        files: [{ type: 'image/png', name: 'a.png' }],
      }),
    )
    expect(files).toHaveLength(1)
  })

  it('非图片全被过滤；空 / null 返回空数组（不抛）', () => {
    expect(pickImageFiles(dt({ files: [{ type: 'application/zip', name: 'z.zip' }] }))).toEqual([])
    expect(pickImageFiles(null)).toEqual([])
    expect(pickImageFiles(undefined)).toEqual([])
    expect(pickImageFiles(dt({}))).toEqual([])
  })
})

describe('压缩参数与上限', () => {
  it('单图上限小于后端总额度（否则一张图就能单独把请求顶成 413）', () => {
    // 后端 `MAX_CHAT_IMAGE_BYTES = 8 MiB` 是**所有图**的 base64 总和
    // （`routes/chat.rs::validate_input`，三处入口共用）。
    // 文件转 base64 约放大 1.37 倍，因此单图**文件**上限必须明显小于那个总额度。
    expect(MAX_IMAGE_BYTES).toBeLessThan(BACKEND_IMAGE_BUDGET_BYTES)
    expect(MAX_IMAGE_BYTES * 1.37).toBeLessThan(BACKEND_IMAGE_BUDGET_BYTES)
  })

  it('已选图片总额度小于后端额度（前端先挡，用户才拿得到可归因的提示）', () => {
    expect(MAX_TOTAL_IMAGE_BYTES).toBeLessThan(BACKEND_IMAGE_BUDGET_BYTES)
    expect(MAX_TOTAL_IMAGE_BYTES).toBeGreaterThan(IMAGE_TARGET_BYTES)
  })

  it('压缩基准与目标体积是有意义的正数（写错会让压缩形同虚设）', () => {
    expect(IMAGE_MAX_DIM).toBeGreaterThan(0)
    expect(IMAGE_TARGET_BYTES).toBeGreaterThan(0)
    expect(IMAGE_TARGET_BYTES).toBeLessThan(MAX_IMAGE_BYTES)
  })
})
