/**
 * 门禁：**前端依赖的已知漏洞**（与后端 `cargo audit` 对等）。
 *
 * 与 `cargo audit` 同一套分流原则：**「环境没准备好」和「代码有漏洞」必须分开判**，
 * 否则会训练出「这条门禁偶尔红，忽略它」的习惯。判据取正信号——**只有拿到 JSON 格式的
 * audit 报告才判**；拿不到（离线、镜像不支持、npm 报错）就打印 `SKIP:` 并退出 0
 * （`gates.ps1` 见到 `SKIP:` 会把这一步记成 ⊘ skip，不是 ✓）。
 *
 * 两个必须处理的环境事实：
 *
 * 1. **本机默认 registry 是 `registry.npmmirror.com`**，它**不实现** audit 端点
 *    （POST `/-/npm/v1/security/advisories/bulk` → 404 `[NOT_IMPLEMENTED]`）。
 *    直接 `npm audit` 会报「audit endpoint returned an error」——那是镜像限制，
 *    **不是「没有漏洞」**。所以这里显式指定官方 registry。
 * 2. 拿不到报告时**判 SKIP 而不是判红**（见上）。
 *
 * 用法：`node gates/audit.mjs`（门禁）｜`node gates/audit.mjs --self-test`（四档判定自测）
 *
 * 反向对照（四条都已实测）：
 *   · 含未登记 high 漏洞的报告 → 判红并点名包与 GHSA（`--self-test` 第 2 例）；
 *   · 只因已登记的无修复版本 → 绿（第 3 例）；
 *   · 拿不到报告 → `SKIP`（第 4 例）；
 *   · `AUDIT_REGISTRY=https://registry.npmmirror.com node gates/audit.mjs` → 现场输出 `SKIP`。
 */
import { execSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
// 允许覆盖（自测用）：指向不实现 audit 的镜像就能现场验证「拿不到报告 → SKIP」这条分流。
const REGISTRY = process.env.AUDIT_REGISTRY || 'https://registry.npmjs.org'

/**
 * 已登记「上游没有修复版本」的告警：`GHSA id → 为什么可以接受`。
 *
 * 三条同时成立才准往这里加：① `fixAvailable` 只能靠降级（升级这条路走不通）；
 * ② 该依赖进不了运行产物（前端产物是 vite 打出的静态文件）；③ 写明链接与日期。
 * 上游发了修复版本后这条应当自动失效（漏洞没了就不用豁免，留着也无害）。
 */
const KNOWN_NO_FIX = new Map([
  [
    'GHSA-fc5q-39xc-vjpf',
    'picomatch ReDoS（2026-11-18 记录，新前端 2026-12 复核仍适用）：只经 vite 参与**构建期**' +
      'glob 匹配，不进前端产物、不处理不可信输入。',
  ],
])

const ghsaId = (url) => {
  const m = /(GHSA-[0-9a-z-]+)/i.exec(url || '')
  return m ? m[1] : ''
}

/**
 * 对一份 audit 报告做判决（**纯函数**，自测直接吃人造报告）。
 * 返回 `{skip: 原因}` / `{bad: [行…], meta}` / `{ok: 统计}`。
 */
function judge(report, whitelist = KNOWN_NO_FIX) {
  if (!report || report.__failed || report.error) {
    const err = report?.error
    // npm 的 error 对象有时只有空串（镜像 404）——把能拿到的字段都带上，别只给一个空 JSON。
    const why =
      report?.__failed ??
      [err?.summary, err?.detail, err?.code].filter(Boolean).join(' / ') ??
      ''
    return { skip: why || '响应里没有 audit 报告' }
  }
  const vulns = report.vulnerabilities ?? {}
  // `via` 里既有 advisory 对象（自己就是受害者）也有包名字符串（因依赖那个包受害），
  // 所以要递归；带 `seen` 防环（npm 报告里存在互相引用的形态）。
  const onlyKnown = (name, seen = new Set()) => {
    if (seen.has(name)) return true
    seen.add(name)
    const v = vulns[name]
    if (!v) return false
    const via = Array.isArray(v.via) ? v.via : []
    if (via.length === 0) return false
    for (const a of via) {
      if (typeof a === 'object') {
        if (!whitelist.has(ghsaId(a.url))) return false
      } else if (!onlyKnown(a, seen)) {
        return false
      }
    }
    return true
  }
  const bad = Object.entries(vulns)
    .filter(([, v]) => v.severity === 'high' || v.severity === 'critical')
    .filter(([name]) => !onlyKnown(name))
    .map(([name, v]) => {
      const advisories = (Array.isArray(v.via) ? v.via : [])
        .filter((a) => typeof a === 'object')
        .map((a) => `${ghsaId(a.url) || a.url} ${a.title ?? ''}`.trim())
      const note = v.fixAvailable ? '' : ' [上游无修复版本，需登记到 KNOWN_NO_FIX 并写明理由]'
      return `  ${name} (${v.severity})${advisories.length ? ` — ${advisories.join('；')}` : ''}${note}`
    })
  const meta = report.metadata?.vulnerabilities ?? {}
  return bad.length > 0 ? { bad, meta } : { ok: meta }
}

function auditJson() {
  try {
    // 用 execSync + 命令串：`execFileSync('npm.cmd', …)` 在 Node 26 上抛 EINVAL，
    // 而 `{ shell: true }` 配 args 数组会刷 DEP0190 弃用告警。
    const out = execSync(`npm audit --json --registry=${REGISTRY}`, {
      cwd: ROOT,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    return JSON.parse(out)
  } catch (e) {
    // 有漏洞时 npm 退出码非 0，但 stdout 仍是完整 JSON：先试着解析。
    const text = (e?.stdout ?? '').toString().trim()
    if (text.startsWith('{')) {
      try {
        return JSON.parse(text)
      } catch {
        /* 落到 SKIP */
      }
    }
    return { __failed: String(e?.stderr ?? e?.message ?? e) }
  }
}

/** 反向对照：四份人造报告必须分别得到「绿 / 红 / 绿（已登记豁免）/ SKIP」。 */
function selfTest() {
  const clean = { vulnerabilities: {}, metadata: { vulnerabilities: { total: 0 } } }
  const vuln = {
    vulnerabilities: {
      evil: {
        severity: 'high',
        via: [{ url: 'https://github.com/advisories/GHSA-aaaa-bbbb-cccc', title: 'XSS' }],
      },
    },
    metadata: { vulnerabilities: { total: 1, high: 1 } },
  }
  const whitelisted = {
    vulnerabilities: {
      picomatch: {
        severity: 'high',
        via: [{ url: 'https://github.com/advisories/GHSA-fc5q-39xc-vjpf', title: 'ReDoS' }],
      },
    },
    metadata: { vulnerabilities: { total: 1, high: 1 } },
  }
  const cases = [
    ['干净报告', clean, 'ok'],
    ['真有未登记高危', vuln, 'bad'],
    ['只因已登记的无修复版本', whitelisted, 'ok'],
    ['拿不到报告', { __failed: 'registry 404' }, 'skip'],
  ]
  let failed = 0
  for (const [label, report, want] of cases) {
    const got = judge(report)
    const actual = got.skip ? 'skip' : got.bad ? 'bad' : 'ok'
    const pass = actual === want
    if (!pass) failed++
    console.log(`  ${pass ? 'ok  ' : 'FAIL'} ${label} → ${actual}（期望 ${want}）`)
  }
  if (failed > 0) {
    console.error(`audit 自测：${failed}/${cases.length} 失败`)
    process.exit(1)
  }
  console.log(`audit 自测：全部 ${cases.length} 个用例通过`)
}

const pkg = JSON.parse(readFileSync(join(ROOT, 'package.json'), 'utf8'))
if (!pkg.dependencies && !pkg.devDependencies) {
  console.log('SKIP: package.json 里没有依赖列表，无从扫描')
  process.exit(0)
}

if (process.argv.includes('--self-test')) {
  selfTest()
  process.exit(0)
}

const verdict = judge(auditJson())
if (verdict.skip) {
  console.log(
    `SKIP: 拿不到 audit 报告（离线 / registry 不支持 audit 端点 / npm 报错）——${verdict.skip.slice(0, 300)}`,
  )
  process.exit(0)
}
if (verdict.bad) {
  console.error(`FAIL: 前端依赖有 high/critical 漏洞（共 ${verdict.meta.total ?? '?'} 项，其中高危如下）：`)
  console.error(verdict.bad.join('\n'))
  process.exit(1)
}
console.log(
  `ok: 没有未登记的高危漏洞（total=${verdict.ok.total ?? 0}，high=${verdict.ok.high ?? 0}，` +
    `critical=${verdict.ok.critical ?? 0}，已登记无修复版本 ${KNOWN_NO_FIX.size} 条）`,
)
