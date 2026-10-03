// 工具开关「立即生效」与「配置问题可见」的护栏（纯函数 + 静态读源码，不启浏览器）。
//   node frontend/src/toolsLive.test.mjs
//
// 钉住两件已发生过的错事：
//  ① 改动只在「下一轮任务」生效 —— 用户在 AI 正跑 run_command 时去关掉它，关闭动作在
//     本任务内**完全无效**（AI 继续跑命令直到任务结束）。护栏本身失效最糟的方式就是
//     「用户以为已经关掉了」。
//  ② 一个字段写错 → 整份配置被静默丢弃（实测某工作区把 MCP 段写成数组 `"mcp": []`），
//     而界面上只说「尚无配置，用内置最小默认」。用户看到的是「工具开关生效有问题」。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { configProblemLines, configProblemTitle } from './toolPolicy.js'
import { stripNoise } from '../scripts/stripNoise.mjs'

const APP_RAW = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
const TOOL_POLICY_RAW = readFileSync(new URL('./toolPolicy.js', import.meta.url), 'utf8')
const APP = stripNoise(APP_RAW)

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- 配置问题 → 可读行 ----------------

t('没有问题时一行都不出（否则界面常驻一条假警告）', () => {
  assert.equal(configProblemTitle([]), '')
  assert.deepEqual(configProblemLines([]), [])
  assert.equal(configProblemTitle(undefined), '')
  assert.deepEqual(configProblemLines(null), [])
})

t('每条问题都渲染成「字段：说明」', () => {
  const lines = configProblemLines([
    { field: 'mcp', detail: '应当是对象，实际是数组' },
    { field: 'builtin', detail: '未知的顶层字段，已忽略' },
  ])
  assert.deepEqual(lines, ['mcp：应当是对象，实际是数组', 'builtin：未知的顶层字段，已忽略'])
  const title = configProblemTitle([{ field: 'mcp', detail: 'x' }])
  assert.match(title, /1 处问题/)
  assert.match(title, /照常生效/, '必须点出「能读的部分已生效」——用户最想知道的是自己那次改动算不算数')
})

t('缺字段/非对象条目不得把面板搞崩', () => {
  // 这份列表本身就是「出意外时的救命信息」，它自己形状异常时更要活着
  assert.deepEqual(configProblemLines([{ field: 'mcp' }]), ['mcp'])
  assert.deepEqual(configProblemLines([{ detail: '只有说明' }]), ['只有说明'])
  assert.deepEqual(configProblemLines(['裸字符串']), ['裸字符串'])
  assert.deepEqual(configProblemLines([null, { field: 'a', detail: 'b' }]), ['a：b'])
  assert.deepEqual(configProblemLines('不是数组'), [])
})

// ---------------- 静态不变量 ----------------

t('界面不得再声称「下一轮任务生效」（已改为立即生效）', () => {
  assert.doesNotMatch(
    APP_RAW,
    /下一轮任务(起)?生效/,
    '工具开关现在是立即生效（正在跑的任务从下一轮工具调用起即按新开关），文案必须跟上',
  )
  assert.doesNotMatch(
    APP_RAW,
    /改动要到下一轮任务才生效/,
    '同一句话说两遍的地方也要一起改，留一处就是自相矛盾的一屏',
  )
  // 正面要求：要说清「立即生效」且说清它如何作用于正在运行的任务
  assert.match(APP, /立即生效/, '设置页要正面说明立即生效')
  assert.match(
    APP,
    /正在运行的任务从下一轮工具调用起/,
    '要具体到「正在运行的任务」，否则用户不知道要不要先停掉它',
  )
})

t('配置文件的问题必须渲染出来（后端已下发，界面不显示等于没修）', () => {
  assert.match(APP, /configProblemTitle\(toolPolicy\.problems\)/, '要用后端下发的 problems 渲染')
  assert.match(APP, /configProblemLines\(toolPolicy\.problems\)/, '每条问题都要展示')
  // 类名是字符串字面量，剥壳后就没了 → 必须在原文里查（同一课：静态断言要分清扫代码还是扫原文）
  assert.match(APP_RAW, /className="tool-policy-problems"/, '问题区要有独立样式钩子')
})

t('后端必须真的把 problems 下发（只在界面上加渲染是空护栏）', () => {
  const route = readFileSync(
    new URL('../../crates/app/src/routes/tool_switch.rs', import.meta.url),
    'utf8',
  )
  assert.match(route, /"problems": policy\.problems\(\)/, 'GET 响应要带 problems')
})

t('两条轴必须各自独立解析，且「整份反序列化」在编译期就不成立', () => {
  const rust = readFileSync(
    new URL('../../crates/app/src/tool_policy.rs', import.meta.url),
    'utf8',
  )
  assert.match(rust, /fn parse_policy\(/, '要有按轴解析的单一实现')
  assert.match(rust, /fn parse_mcp_section\(/, 'MCP 段要独立解析')
  // 结构性保证：落盘用的 ConfigFile 与 McpSelection **不得**可反序列化。
  // 只要它们能反序列化，就一定有人回到「整份 from_str」的写法，那时一处写错就整份失效。
  for (const name of ['struct ConfigFile {', 'pub struct McpSelection {']) {
    const at = rust.indexOf(name)
    assert.ok(at > 0, `找不到 ${name}`)
    const derive = rust.slice(Math.max(0, at - 400), at)
    const line = derive.slice(derive.lastIndexOf('#[derive('))
    assert.ok(
      !/Deserialize/.test(line),
      `${name} 不得派生 Deserialize（否则「整份解析」的旧 bug 能回来）: ${line.trim()}`,
    )
  }
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
