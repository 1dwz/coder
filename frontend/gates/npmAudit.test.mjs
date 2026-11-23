// 门禁：**前端依赖的已知漏洞**（与后端 `cargo audit` 对等）。
//
// 为什么需要：后端的 `cargo audit` 早就在门禁表里，前端却一直没有对等物——
// 这不是「前端更安全」，只是没人补。2026-11-15 实测：`happy-dom` 带着一个
// **high** 漏洞（GHSA-834v-8h66-3h79，不安全的 import alias 可致宿主代码执行）
// 在仓库里躺了很久，而任何测试都不会因此变红。
//
// 两个必须处理的环境事实：
//
// 1. **本机默认 registry 是 `registry.npmmirror.com`**，它**不实现** audit 端点
//    （POST `/-/npm/v1/security/advisories/bulk` → 404 `[NOT_IMPLEMENTED]`）。
//    直接 `npm audit` 会报「audit endpoint returned an error」——那是镜像限制，
//    **不是「没有漏洞」**。所以这里显式指定官方 registry。
// 2. **离线/被墙时不能判红**：与 `cargo audit` 的分流判据同一原则——
//    「环境没准备好」和「代码有漏洞」必须分开，否则会训练出「这条门禁偶尔红，忽略它」。
//    判据是正向信号：只有拿到 **JSON 格式的 audit 报告** 才判；拿不到就 SKIP 并打印原因。
//
// 反向对照：把 happy-dom 降回 20.0.11 → 本门禁精确点名 happy-dom 并判红。
//
// **无修复版本的告警**（2026-11-18 新增判据）：上游发一条 advisory 覆盖**全部已发布版本**时，
// 门禁不能靠升级通过，而 `-NoGates` 部署是被明确禁止的。处置与 cargo 侧 `.cargo/audit.toml`
// 同一原则：**显式列举 + 写明为什么到不了生产路径**，其余任何新告警仍然判红。
// 判据按 **advisory id（GHSA）** 而非包名——按包名豁免会让同一包的下一条真漏洞被静默吞掉。
//
// 反向对照（已实测）：清空 `KNOWN_NO_FIX` → 本门禁精确点名 picomatch / vite / vitest /
// @vitejs/plugin-react / fdir / tinyglobby 并判红。
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../..', import.meta.url).pathname.replace(/^\//, '')

/**
 * 已知**上游没有修复版本**的告警：`GHSA id → 为什么可以接受`。
 *
 * 判据（三条同时成立才准往这里加）：
 * 1. `npm audit` 的 `fixAvailable` 只能靠**降级**（`isSemVerMajor: true` 且目标版本更旧），
 *    说明不存在修复版本，升级这条路走不通；
 * 2. 该依赖**进不了运行产物**（本仓前端产物是 vite 打出的静态文件，`node_modules` 不随包发布）；
 * 3. 写明 advisory 链接与日期——上游发了修复版本后这条会自动消失（漏洞没了就不用豁免）。
 */
const KNOWN_NO_FIX = new Map([
  [
    'GHSA-fc5q-39xc-vjpf',
    'picomatch <=4.0.7 ReDoS（2026-11-18 记录）：本机装的是 4.0.7 = 范围顶端，上游尚无修复版本；' +
      '它只经 vite / tinyglobby 参与**构建期**的 glob 匹配，不进前端产物、也不处理不可信输入。',
  ],
])

/** 从 advisory URL 里取 GHSA id（取不到返回空串 = 不豁免）。 */
function ghsaId(url) {
  const m = /(GHSA-[0-9a-z-]+)/i.exec(url || '')
  return m ? m[1] : ''
}

/**
 * 这个包是否**只**因为我们已登记的「无修复版本」告警而被判高危。
 *
 * `via` 里既有 advisory 对象（自己就是受害者）也有包名字符串（因依赖那个包受害），
 * 因此要递归：自己那条 advisory 得在豁免表里，且它引用的每个包本身也要满足同一条件。
 * 递归带 `seen` 防环（npm 报告里确实存在互相引用的形态）。
 */
function onlyKnownNoFix(vulns, name, seen = new Set()) {
  if (seen.has(name)) return true
  seen.add(name)
  const v = vulns[name]
  if (!v) return false
  const via = Array.isArray(v.via) ? v.via : []
  if (via.length === 0) return false
  for (const a of via) {
    if (typeof a === 'object') {
      if (!KNOWN_NO_FIX.has(ghsaId(a.url))) return false
    } else if (!onlyKnownNoFix(vulns, a, seen)) {
      // `via` 里的包名：它自己也得是「只因已登记告警」才高危
      return false
    }
  }
  return true
}

/** 官方 registry：只有它有 audit 端点（本机镜像返回 404 NOT_IMPLEMENTED）。 */
const REGISTRY = 'https://registry.npmjs.org'

/**
 * 跑一次 audit，返回 `{ ok, reason, vulns }`。
 *
 * `ok=false` 只用于「拿不到报告」（离线 / 镜像不支持），不是「有漏洞」。
 */
function audit() {
  let stdout
  try {
    // Windows 上 `npm` 是 `.cmd` 包装，`execFileSync` 直接调会 ENOENT——
    // 必须走 `shell: true`（本仓其它门禁调 node 自身，所以没踩过这个坑）。
    stdout = execFileSync('npm', ['audit', '--registry', REGISTRY, '--json'], {
      cwd: ROOT.replace(/\/?$/, '/frontend'),
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 120_000,
      shell: true,
    })
  } catch (e) {
    // npm audit 在**有漏洞时**以非零退出码结束，但 stdout 仍是完整 JSON——那是我们要的报告。
    stdout = e.stdout
    if (!stdout) {
      return { ok: false, reason: `拿不到 audit 报告（${(e.message || '').split('\n')[0]}）`, vulns: [] }
    }
  }
  let report
  try {
    report = JSON.parse(stdout)
  } catch {
    return { ok: false, reason: 'audit 输出不是 JSON（镜像不实现 audit 端点？）', vulns: [] }
  }
  if (!report.metadata || !report.metadata.vulnerabilities) {
    return { ok: false, reason: 'audit 报告缺少 metadata.vulnerabilities', vulns: [] }
  }
  const vulns = Object.entries(report.vulnerabilities || {})
    .filter(([, v]) => v.severity === 'high' || v.severity === 'critical')
    .filter(([name]) => !onlyKnownNoFix(report.vulnerabilities || {}, name))
    .map(([name, v]) => `${name}（${v.severity}，范围 ${v.range}）`)
  // 被豁免的如实报出来（不静默）：否则下次真的多了一条同类告警，读日志的人分不清。
  const exempted = Object.entries(report.vulnerabilities || {})
    .filter(([, v]) => v.severity === 'high' || v.severity === 'critical')
    .filter(([name]) => onlyKnownNoFix(report.vulnerabilities || {}, name))
    .map(([name]) => name)
  if (exempted.length > 0) {
    console.log(`    ⊘ 已豁免（上游无修复版本，见 KNOWN_NO_FIX）：${exempted.join(' / ')}`)
  }
  return { ok: true, reason: '', vulns }
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

const result = audit()

t('前端依赖无 high / critical 漏洞', () => {
  if (!result.ok) {
    // 环境问题：如实说明「本次未验证」，不伪装成通过，也不判红。
    console.log(`    ⊘ SKIP（${result.reason}）—— 本次未验证前端供应链状态`)
    return
  }
  assert.deepEqual(
    result.vulns,
    [],
    '前端依赖里有 high / critical 漏洞：\n  ' +
      result.vulns.join('\n  ') +
      `\n修法：升级对应包到修复版本（\`npm install --save-dev <pkg>@<fix>\`），再跑 npm test 确认没破坏用例。\n` +
      '若修复版本会跨大版本，先评估破坏面（本项目实测：happy-dom 20 → 21 后 893 个用例全绿）。',
  )
})

await runCases(cases)
