/**
 * 门禁：前端调用的 HTTP 路径必须真的存在于后端路由表（反向也要查）。
 *
 * 为什么需要：路径写错（少个 s、`/api/file` 与 `/api/files` 混用）时后端回 404 HTML，
 * 前端只看到「解析错误」，而类型检查对字符串 URL 无能为力。
 * 判据的唯一来源是装配点 `crates/app/src/routes/table.rs`。
 *
 * ① 前端每个 `/api/...` 都能匹配到一条后端路由；
 * ② 后端每条路由至少有一个前端调用点，或在 `EXEMPT` 里写明「故意不接」的理由。
 *
 * 匹配规则：前端模板串里的 `${…}` 归一成 `:p`，允许**逐段通配**
 * （`/api/mcp/servers/:p/:p` 这类按动作拼路径的调用要能匹配 `/api/mcp/servers/:name/stop`）。
 */
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const SRC = join(ROOT, 'frontend/src')
const TABLE = readFileSync(join(ROOT, 'crates/app/src/routes/table.rs'), 'utf8')

function walk(dir, out = []) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) walk(p, out)
    else if (/\.tsx?$/.test(name)) out.push(p)
  }
  return out
}

const METHODS = 'get|post|put|patch|delete'

/** 后端路由（含 `get(a).post(b)` 链式形式）。 */
function backendRoutes() {
  const out = []
  const re = new RegExp(
    `\\.route\\(\\s*"([^"]+)"\\s*,\\s*((?:${METHODS})\\([^)]*\\)(?:\\s*\\.\\s*(?:${METHODS})\\([^)]*\\))*)`,
    'g',
  )
  for (const m of TABLE.matchAll(re)) {
    const path = m[1]
    for (const mm of m[2].matchAll(new RegExp(`(${METHODS})\\(`, 'g'))) {
      out.push({ method: mm[1].toUpperCase(), path })
    }
  }
  const seen = new Set()
  return out.filter((r) => {
    const k = `${r.method} ${r.path}`
    if (seen.has(k)) return false
    seen.add(k)
    return true
  })
}

const segs = (p) => p.split('/').filter(Boolean)

/** 把模板插值整体换成 `:p`（要吃掉嵌套花括号：`${q({ a, b })}` 必须整段消掉）。 */
function stripTemplates(src) {
  const out = []
  let i = 0
  while (i < src.length) {
    const ch = src[i]
    if (ch === '$' && src[i + 1] === '{') {
      let depth = 0
      let j = i + 1
      for (; j < src.length; j++) {
        if (src[j] === '{') depth++
        else if (src[j] === '}') {
          depth--
          if (depth === 0) break
        }
      }
      out.push(':p')
      i = j + 1
      continue
    }
    out.push(ch)
    i++
  }
  return out.join('')
}

/** 前端调用点（文件 + 路径形状）。 */
function frontendPaths() {
  const out = []
  for (const f of walk(SRC)) {
    const text = stripTemplates(readFileSync(f, 'utf8'))
    for (const m of text.matchAll(/['"`](\/api\/[^'"`\s]*)['"`]/g)) {
      const path = m[1].split('?')[0]
      out.push({ file: relative(join(ROOT, 'frontend'), f).replace(/\\/g, '/'), path })
    }
  }
  const seen = new Set()
  return out.filter((c) => {
    const k = `${c.file} ${c.path}`
    if (seen.has(k)) return false
    seen.add(k)
    return true
  })
}

/** 前端段序列能否匹配后端段序列（前端 `:p` 可通配任意一段）。 */
function matches(front, back) {
  const a = segs(front)
  const b = segs(back)
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i] === b[i] || a[i] === ':p') continue
    return false
  }
  return true
}

/**
 * 「后端有、前端故意不接」的白名单。每条都要写理由——空白名单等于把判据关掉。
 * 键的形状与 `table.rs` 的字面量逐字一致。
 */
const EXEMPT = new Map([
  ['GET /api/dirs', '单目录浏览：工作区选择走系统对话框，没有独立入口'],
  ['POST /api/auth/rotate', '口令轮换只从本机 CLI 触发；界面里重排会打断已连设备'],
  ['GET /api/prompt', 'system 全文预览：诊断用途，且会把内部指令铺到屏幕上'],
  ['GET /api/hooks', 'hook 装配观测：只在排查时用'],
  ['GET /api/tools', '工具清单弹窗：新前端未做只读清单页'],
  ['POST /api/tools', '工具注册表写入：运维动作，界面保持只读'],
  ['DELETE /api/tools', '同上'],
  ['GET /api/rules', '规则清单：没有对应视图'],
  ['GET /api/runs', '全局 run 列表：右栏与 /api/health 已覆盖「在跑什么」'],
  ['GET /api/tasks', '全局任务列表：同上'],
  ['POST /api/tasks/:id/cancel', '后台任务取消：右栏只展示读数，取消入口未接'],
  ['POST /api/schedules/preview', '排期预览：新建排期表单未实现（当前只读列表 + 立即运行 + 删除）'],
  ['POST /api/models/discover-local', '本机模型发现：设置页当前只做手工编辑'],
  ['POST /api/new-workspace', '新建工作区：当前只支持选择已存在目录'],
  ['POST /api/paste', '粘贴落盘：新前端把图片随消息直接提交（base64），不需要落盘通道'],
  ['POST /api/agents/import', '角色导入：解析 Zoo-Code customModes 属管理动作，界面只做选用'],
  ['GET /api/agents/:id/body', '角色正文预览：编辑器未实现（角色编辑留在文件层）'],
  ['GET /api/agents/:id/export', '角色导出：同上'],
  ['DELETE /api/agents/:id', '删除外部角色：先不给界面一键删身份的能力'],
  ['GET /api/workspaces/names', '工作区别名：侧栏显示目录末段，别名编辑未接入'],
  ['POST /api/workspaces/rename', '工作区别名写入：同上'],
  ['POST /api/plugins/reload', '插件整体重载：设置页按 server 逐个重连，批量重载未接'],
  ['DELETE /api/plugins/servers/:name', '插件卸载：属配置动作，避免误删'],
])

const cases = []
const t = (name, fn) => cases.push([name, fn])

const routes = backendRoutes()
const calls = frontendPaths()

t('自检：两侧都解析到足量条目', () => {
  assert.ok(routes.length >= 40, `后端只解析到 ${routes.length} 条路由（table.rs 读错？）`)
  assert.ok(calls.length >= 20, `前端只解析到 ${calls.length} 个 /api 路径（扫描面太小）`)
})

t('① 前端每个 /api 路径都能匹配到后端路由', () => {
  const bad = []
  for (const c of calls) {
    if (!routes.some((r) => matches(c.path, r.path))) bad.push(`${c.file}: ${c.path}`)
  }
  assert.deepEqual([...new Set(bad)], [], `前端调用了后端不存在的路径：\n  ${bad.join('\n  ')}`)
})

t('② 后端每条路由都有前端调用点，或写进白名单', () => {
  const missing = []
  for (const r of routes) {
    if (r.path === '/' || r.path === '/*path') continue
    if (calls.some((c) => matches(c.path, r.path))) continue
    if (EXEMPT.has(`${r.method} ${r.path}`)) continue
    missing.push(`${r.method} ${r.path}`)
  }
  assert.deepEqual(
    missing,
    [],
    `这些后端端点没有任何前端调用点（要么接上，要么写进 EXEMPT 并说明理由）：\n  ${missing.join('\n  ')}`,
  )
})

t('③ 白名单不得指向已经不存在的路由（过期条目会让判据悄悄失联）', () => {
  const stale = [...EXEMPT.keys()].filter((k) => {
    const [method, path] = k.split(' ')
    return !routes.some((r) => r.method === method && r.path === path)
  })
  assert.deepEqual(stale, [], `白名单里有已删除的路由：\n  ${stale.join('\n  ')}`)
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`routes: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(
  `routes: 全部 ${cases.length} 个用例通过（后端 ${routes.length} 条，前端 ${calls.length} 个调用点，白名单 ${EXEMPT.size} 条）`,
)
