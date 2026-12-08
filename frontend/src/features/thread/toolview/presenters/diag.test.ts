import { describe, expect, it } from 'vitest'

import { ahkDiagnosticsView } from './diag'

/**
 * `ahk_diagnostics` 展示器的回归用例。
 *
 * 结果是一段**多段文本**（不是 JSON 载荷），两格读数靠认固定格式的标题行得到。
 * 两种真实格式都要覆盖：
 * - 自动模式（`render_auto`）：总览只写「N 个文件有错误」，总数靠累加每文件明细；
 * - 直接模式（`render_plain`）：总览一行自带总数，**累加就会双倍**。
 *
 * 反向对照（改坏 → 报告）：
 * - 去掉直接模式的总览分支、全部走累加 → 第 2 条红（`2 个错误` ≠ `1 个错误`）；
 * - `fileBlocks` 不排除总览行（`(?!AHK 诊断)` 删掉）→ 第 1 条红（`3 个文件` ≠ `2 个文件`）；
 * - 数不出来时改成写 0 → 第 4 条红（「不知道」被冒充成「没有错误」）。
 */

/** 自动模式（`render_auto`）的真实形态：总览一行 + 逐文件块（多于一个文件时才有名字行）。 */
const AUTO_TEXT = [
  '── AHK 诊断（自动，LSP）：1 个文件有错误 ──',
  '── demo.ahk ──',
  '  1 个错误、0 个警告',
  '  3:5 错误：变量 "x" 从未被赋值',
  '── clean.ahk ──',
  '  无诊断',
].join('\n')

/** 直接模式（`render_plain`）的真实形态：总览行自带总数。 */
const PLAIN_TEXT = [
  'AHK 诊断（AutoHotkey v2 语言服务 2026-11）：2 个文件，1 个错误、1 个警告',
  '── demo.ahk ──',
  '  1 个错误、0 个警告',
  '  3:5 错误：变量 "x" 从未被赋值',
  '── clean.ahk ──',
  '  0 个错误、1 个警告',
  '  7:1 警告：该符号只在这里用到',
].join('\n')

function env(output: string): string {
  return JSON.stringify({ ok: true, output })
}

describe('ahkDiagnosticsView', () => {
  it('自动模式：文件数排除总览行，错误数由每文件明细累加', () => {
    const v = ahkDiagnosticsView({ path: 'scripts/' }, env(AUTO_TEXT))
    expect(v.stats[0]?.text).toBe('2 个文件')
    expect(v.stats[1]?.text).toBe('1 个错误')
    // 路径完整呈现，不进定宽的 verb 列
    expect(v.target).toBe('scripts/')
  })

  it('直接模式：总数取总览那一行，不把每文件明细再累加一遍（否则双倍）', () => {
    const v = ahkDiagnosticsView({ path: 'scripts/' }, env(PLAIN_TEXT))
    expect(v.stats[0]?.text).toBe('2 个文件')
    expect(v.stats[1]?.text).toBe('1 个错误')
    expect(v.detail).toBeUndefined()
  })

  it('一条诊断都没有时写「无错误」，而不是空着（那是一个真实读数）', () => {
    const text = ['── AHK 诊断（自动，LSP）：无错误 ──', '── a.ahk ──', '  无诊断'].join('\n')
    const v = ahkDiagnosticsView({ path: 'a.ahk' }, env(text))
    expect(v.stats[1]?.text).toBe('无错误')
  })

  it('文本里数不出读数时两格留空（不许写 0 冒充读数）', () => {
    const v = ahkDiagnosticsView({ path: 'a.ahk' }, env('诊断未能执行：语言服务未启动'))
    expect(v.stats[0]?.text).toBe('')
    expect(v.stats[1]?.text).toBe('')
  })

  it('工具失败（ok:false）时胶囊说失败，而不是留成「运行中」', () => {
    const v = ahkDiagnosticsView({ path: 'x.ahk' }, JSON.stringify({ ok: false, error: '路径不存在或不可访问' }))
    expect(v.state).toEqual({ label: '失败', tone: 'fail' })
    expect(v.sev).toBe(2)
    // 失败原因进展开体，不丢
    expect(v.body).toEqual({ kind: 'text', text: expect.stringContaining('路径不存在') })
  })

  it('没有结果时不表态', () => {
    const v = ahkDiagnosticsView({ path: 'x.ahk', max_files: 10 }, undefined)
    expect(v.state).toBeUndefined()
    expect(v.detail).toBe('最多 10 个')
  })
})

