import { describe, expect, it } from 'vitest'

import { present } from './index'
import { argItems, splitExternalName } from './presenters/external'
import { parseCommandOutput, parseTaskReadings } from './presenters/shell'
import { parseMatchLine, parseSearchNote } from './presenters/search'
import { todosOf } from './presenters/protocol'

/**
 * 注册表与各解析器的回归用例。
 *
 * 核心判据：**任何工具都不能回落到 JSON**。展示器的失效形态是「界面上一坨花括号」，
 * 它不报错、不影响功能，只有人眼能发现——所以必须有机械判据。
 */

describe('注册表：内置工具都有专属展示器', () => {
  // 原先这里另有一条「后端每个内置工具名都在表里」，手写 14 个工具名做断言。
  // 已删：`toolview/statSlots.test.ts::① 每个内置展示器都注册在表里` 用 `SAMPLES` → `PRESENTERS`
  // 做同一判定，样本与实现同源；另一侧由 `frontend/gates/toolView.test.mjs` 拿 Rust 源码交叉核对
  // （本文件头也写着「有独立的门禁会拿 Rust 源码交叉核对」）。三处守同一个集合，删掉手抄的那一份。

  it('外部工具与未知工具都不抛，且不把原始 JSON 当正文', () => {
    for (const name of ['mcp__github__search_code', 'ex__myplugin__do_it', 'some_future_tool']) {
      const v = present(name, { a: 1 }, JSON.stringify({ ok: true, output: '结果文本' }))
      expect(v.body.kind).not.toBe('diff')
      // 正文里不得出现信封的键名字面量
      const text = JSON.stringify(v)
      expect(text).not.toContain('"duration_ms"')
      expect(text).not.toContain('"ok":')
    }
  })

  it('展示器内部抛错时退化为兜底，不炸掉渲染', () => {
    // 造一个必然抛错的参数：`get` 拦截器抛异常
    const evil = new Proxy(
      {},
      {
        get() {
          throw new Error('boom')
        },
      },
    )
    expect(() => present('edit_file', evil, undefined)).not.toThrow()
  })

  it('只做精确查表：不再自己归一化工具名', () => {
    // 归一化只有一份实现，住在服务端（`agent::message_view::presenter_key`）。
    // 前端拿到的 `view` 已经归一过；这里对未归一的名字**不猜**，退通用卡即可——
    // 猜的代价是「同一个工具在历史里是读取卡、流式期是通用卡」。
    expect(present('read_file', { path: 'x/y.ts' }, undefined).verb).toBe('读取')
    expect(present('read-file', { path: 'x/y.ts' }, undefined).verb).toBe('调用')
    expect(present('Read_File', { path: 'x/y.ts' }, undefined).verb).toBe('调用')
  })

  it('队友工具：申请 / 派活 / 等 / 名册 / 删除各有自己的状态', () => {
    // 「还在跑」如果被画成失败，用户会去重试一个正在正常推进的队友；
    // 「已交付过」如果被画成一次新的交付，模型会把同一份结论当两件事。
    const requested = present(
      'request_teammate',
      { role: 'coder', task: '核对构建脚本' },
      JSON.stringify({
        ok: true,
        output: '已申请',
        teammate: { name: 'coder-0001', session_id: 'abcdef123456', role: 'coder', status: 'pending' },
      }),
    )
    expect(requested.verb).toBe('申请队友')
    expect(requested.target).toBe('coder-0001')
    // 名字与子会话 id 都必须在折叠行上可见：它们是后续派活 / 等待的入参
    expect(requested.stats[0]?.text).toContain('会话')

    const assigned = present(
      'assign_task',
      { teammate: 'coder-0001', task: '继续改' },
      JSON.stringify({
        ok: true,
        output: '已派活',
        teammate: { name: 'coder-0001', session_id: 'abcdef123456', role: 'coder', status: 'pending' },
      }),
    )
    expect(assigned.verb).toBe('派活')
    expect(assigned.target).toBe('coder-0001')
    expect(assigned.state?.label).toBe('已派活')

    const busy = present(
      'assign_task',
      { teammate: 'coder-0001', task: '继续改' },
      JSON.stringify({ ok: false, busy: true, error: '队友正在跑', run_id: 'r2' }),
    )
    expect(busy.state?.label).toBe('正在跑')
    expect(busy.state?.tone).toBe('run')

    const waiting = present(
      'wait_teammate',
      { teammate: 'coder-0001' },
      JSON.stringify({ ok: true, running: true, output: '还在跑' }),
    )
    expect(waiting.state?.label).toBe('还在跑')
    expect(waiting.state?.tone).toBe('run')

    const already = present(
      'wait_teammate',
      { teammate: 'coder-0001' },
      JSON.stringify({ ok: true, already_delivered: true, output: '已交付过' }),
    )
    expect(already.state?.label).toBe('已交付过')

    const failed = present(
      'wait_teammate',
      { teammate: 'coder-0001' },
      JSON.stringify({ ok: false, error: '队友失败', teammate: { status: 'error' } }),
    )
    expect(failed.state?.label).toBe('失败')
    expect(failed.state?.tone).toBe('fail')

    const listed = present(
      'list_teammates',
      {},
      JSON.stringify({
        ok: true,
        teammates: [{ name: 'coder-0001', role: 'coder', status: null }],
        active: 0,
      }),
    )
    expect(listed.verb).toBe('队友名册')
    expect(listed.target).toBe('1 个')

    const dismissed = present(
      'dismiss_teammate',
      { teammate: 'coder-0001' },
      JSON.stringify({ ok: true, deleted: true }),
    )
    expect(dismissed.state?.label).toBe('已删除')
  })

  it('外部工具名**不**被归一（双下划线会被拆坏）', () => {
    expect(splitExternalName('mcp__github__search_code')).toEqual({ source: 'github', tool: 'search_code' })
    const v = present('mcp__github__search_code', { q: 'x' }, JSON.stringify({ ok: true, output: 'hit' }))
    // 动词列是定宽短词栏：族名进那里，server 名住目标列前缀（`detail`）
    expect(v.verb).toBe('MCP')
    expect(v.detail).toBe('github/')
    expect(v.target).toBe('search_code')
  })

  it('开式标识符不进动词列（长 server 名曾把目标名盖住）', () => {
    // 2026-11：`⇄windows-mcp` 墨迹 89px 压进目标列 17px，屏幕上两个词叠在一起。
    // 反向对照：把 `verb` 改回 `split.source` → 本条与 ToolRow 的 MCP 用例同时红。
    const cases: Array<[string, string, string, string]> = [
      ['mcp__windows-mcp__Snapshot', 'MCP', 'windows-mcp/', 'Snapshot'],
      ['mcp__web__tavily_search', 'MCP', 'web/', 'tavily_search'],
      ['ex__myplugin__do_it', '插件', 'myplugin/', 'do_it'],
    ]
    for (const [name, verb, detail, target] of cases) {
      const v = present(name, {}, JSON.stringify({ ok: true, output: 'x' }))
      expect([name, v.verb, v.detail, v.target]).toEqual([name, verb, detail, target])
    }
  })
})

describe('parseCommandOutput：stdout/stderr/退出码', () => {
  it('两段都在时按标记切开', () => {
    const r = parseCommandOutput('--- stdout ---\nok line\n--- stderr ---\nbad line\n\nExit code: 1')
    expect(r.stdout).toBe('ok line')
    expect(r.stderr).toBe('bad line')
    expect(r.exit).toBe(1)
  })

  it('只有 stderr（失败最常见形态）', () => {
    const r = parseCommandOutput('--- stderr ---\nerror: unused variable')
    expect(r.stdout).toBe('')
    expect(r.stderr).toBe('error: unused variable')
    expect(r.exit).toBeUndefined()
  })

  it('裸输出（无标记）整份当 stdout', () => {
    expect(parseCommandOutput('hello').stdout).toBe('hello')
  })

  it('退出码只在行尾才算（正文里出现这个词不算）', () => {
    const r = parseCommandOutput('讨论 Exit code: 0 这个格式\nExit code: 2')
    expect(r.exit).toBe(2)
    expect(r.stdout).toContain('讨论')
  })
})

describe('parseSearchNote：统计句', () => {
  it('抽出匹配数 / 文件数 / 扫描数', () => {
    const n = parseSearchNote('a.rs:1: x\n—— 匹配 11 处（输出 11 行），涉及 7 个文件；实际扫描 168 个文件.')
    expect(n).toEqual({ matched: 11, files: 7, scanned: 168, note: '匹配 11 处（输出 11 行），涉及 7 个文件；实际扫描 168 个文件' })
  })

  it('没有统计句时返回 null（不伪造 0 条）', () => {
    expect(parseSearchNote('a.rs:1: x')).toBeNull()
  })

  it('「未找到」也带统计句', () => {
    const n = parseSearchNote('未找到 "zzz"。\n—— 匹配 0 处（输出 0 行），涉及 0 个文件；实际扫描 168 个文件.')
    expect(n?.matched).toBe(0)
  })
})

describe('parseMatchLine：命中 vs 上下文', () => {
  it('冒号是命中，短横是上下文（判据是行号后的分隔符）', () => {
    expect(parseMatchLine('a/b.rs:12: code here')?.hit).toBe(true)
    expect(parseMatchLine('a/b.rs:13- context here')?.hit).toBe(false)
  })

  it('正文里含冒号也不影响判定', () => {
    const r = parseMatchLine('a/b.rs:12: fn f() -> Result<(), E>')
    expect(r?.hit).toBe(true)
    expect(r?.text).toBe('fn f() -> Result<(), E>')
  })

  it('统计句不被当成命中行', () => {
    expect(parseMatchLine('—— 匹配 11 处')).toBeNull()
  })
})

describe('parseTaskReadings：后台任务读数表', () => {
  const text = [
    '任务:     bg-7',
    '命令:     pwsh ./build.ps1',
    '状态:     done',
    '退出码:   0',
    '耗时:     3m12s',
    '',
    '最近输出（尾 20 行）:',
    'line a',
    'line b',
  ].join('\n')

  it('五条读数 + 尾段', () => {
    const r = parseTaskReadings(text)
    expect(r?.kv.map((x) => x.k)).toEqual(['任务', '命令', '状态', '退出码', '耗时'])
    expect(r?.tail?.text).toBe('line a\nline b')
  })

  it('不足两条读数时不当成表（避免误判普通输出）', () => {
    expect(parseTaskReadings('a: b')).toBeNull()
  })
})

describe('todosOf：todo_write 的对象载荷', () => {
  it('四条合法 status 都认，并统计完成数', () => {
    const r = todosOf({
      todos: [
        { id: '1', content: 'a', status: 'completed' },
        { id: '2', content: 'b', status: 'in_progress' },
        { id: '3', content: 'c', status: 'pending' },
        { id: '4', content: 'd', status: 'cancelled' },
      ],
      total: 4,
    })
    expect(r?.items).toHaveLength(4)
    expect(r?.completed).toBe(1)
    expect(r?.cancelled).toBe(1)
  })

  it('非法 status 的条目被跳过（不冒充合法态）', () => {
    const r = todosOf({ todos: [{ content: 'a', status: 'doing' }, { content: 'b', status: 'pending' }] })
    expect(r?.items).toHaveLength(1)
  })

  it('缺失/空清单返回 null（退化成文本）', () => {
    expect(todosOf(null)).toBeNull()
    expect(todosOf({ todos: [] })).toBeNull()
  })
})

describe('argItems：外部工具参数', () => {
  it('短值一行，长值/多行值给 pre', () => {
    const items = argItems({ q: 'x', body: 'a\nb', long: 'y'.repeat(100) })
    expect(items.find((i) => i.k === 'q')?.pre).toBe(false)
    expect(items.find((i) => i.k === 'body')?.pre).toBe(true)
    expect(items.find((i) => i.k === 'long')?.pre).toBe(true)
  })

  it('null/undefined 参数被跳过（不显示一堆空行）', () => {
    expect(argItems({ a: null, b: undefined, c: 1 }).map((i) => i.k)).toEqual(['c'])
  })
})

/**
 * `ok:false` 不得渲染成成功——这是唯一入口的兜底，不是每个展示器的义务。
 *
 * 2026-11 实测缺陷：历史重放路径（`Thread.tsx` 的历史分支）只传 `result`、不传
 * `error`（后者只有 live 块的 `block.status==='error'` 才有），而 `fs.ts` /
 * `search.ts` 从不设 `state`，`resolveState` 缺省「成功」。于是失败的读/写/编辑/搜索
 * 在 F5 之后渲染成绿色 `ok`、左侧语义条也灭着；live 期间同一条调用却是对的。
 *
 * 判据：**对每一个能产出 `ok:false` 的展示器**，`present()` 出来都必须带
 * `state.tone === 'fail'`。不依赖逐个展示器记得写 `state`（`external.ts` 曾漏过一次）。
 */
describe('present：ok:false 一律补失败胶囊（不论展示器是否自报）', () => {
  const failed = JSON.stringify({ ok: false, error: 'boom' })
  const cases: Array<[string, unknown]> = [
    ['read_file', { path: 'x' }],
    ['write_file', { path: 'x', content: 'y' }],
    ['edit_file', { path: 'x', old_string: 'a', new_string: 'b' }],
    ['list_dir', { path: '.' }],
    ['search_code', { pattern: 'x' }],
    ['todo_write', { todos: [{ content: 'a', status: 'pending' }] }],
    ['generic_unknown_tool', {}],
  ]
  for (const [name, args] of cases) {
    it(`${name}：ok:false → 胶囊失败 + 语义条最高档`, () => {
      const v = present(name, args, failed)
      expect(v.state?.tone).toBe('fail')
      expect(v.sev).toBe(3)
    })
  }

  it('展示器自报的胶囊不被覆盖（`退出 1` 比「失败」更准）', () => {
    const v = present('run_command', { command: 'x' }, JSON.stringify({ ok: false, output: 'a', exit_code: 1 }))
    expect(v.state?.label).toBe('退出 1')
  })

  it('ok:true 且展示器没自报时不补胶囊（正常完成不谎报失败）', () => {
    const v = present('read_file', { path: 'x' }, JSON.stringify({ ok: true, output: 'hello' }))
    expect(v.state).toBeUndefined()
    // `fs.ts` 从不设 `sev`（0 由 `ToolCard` 的 `?? 0` 兜底）；兜底层不凭空写值。
    expect(v.sev).toBeUndefined()
  })

  it('非 JSON 纯文本（外部工具直出）不判失败', () => {
    const v = present('mcp__srv__t', {}, 'plain text output')
    expect(v.state).toBeUndefined()
  })
})

/**
 * 协议类展示器：**没有结果时不得自报成功**。
 *
 * 为何这条必须有（2026-12 审查 P1）：`parseEnvelope(undefined)` 的 `ok` 缺省是 `true`
 * （「没有 ok 字段的外部工具载荷不该被标成失败」），而展示器声明的 `state` 在
 * `ToolCard.resolveState` 里优先级最高——于是一次**还在跑**或**已被中断**的调用被写成
 * 「已连接 / 已派发 / 已交付」，`running` / `missing` / `error` 三档同时失效。
 *
 * 反向对照：把 `outcomeState` 里的 `if (result === undefined) return undefined` 删掉，
 * 或把 `resolveState` 改回「`state` 无条件优先」→ 本组红。
 */
describe('协议类展示器：无结果时不自报成功', () => {
  it.each(['mcp_reconnect', 'request_teammate', 'assign_task', 'wait_teammate', 'list_teammates', 'dismiss_teammate', 'todo_write'])(
    '%s 无结果时不得声明胶囊',
    (key) => {
      const v = present(key, {}, undefined)
      expect(v.state).toBeUndefined()
    },
  )

  it('有结果且 ok 时仍由展示器声明（它才知道的结论不能被平台推翻）', () => {
    const v = present('mcp_reconnect', { server: 'web' }, JSON.stringify({ ok: true, output: '已连接' }))
    expect(v.state?.label).toBe('已连接')
  })

  it('有结果但清单无效时声明失败（这是它真看到的东西）', () => {
    const v = present('todo_write', {}, JSON.stringify({ ok: false, output: 'bad shape' }))
    expect(v.state?.tone).toBe('fail')
  })
})
