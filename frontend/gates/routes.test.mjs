/**
 * 门禁：前端调用的 HTTP 路径必须真的存在于后端路由表（反向也要查）。
 *
 * 为什么需要：路径写错（少个 s、`/api/file` 与 `/api/files` 混用）时后端回 404 HTML，
 * 前端只看到「解析错误」，而类型检查对字符串 URL 无能为力。
 * 判据的唯一来源是装配点 `crates/app/src/api/routes/table.rs`。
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
const TABLE = readFileSync(join(ROOT, 'crates/app/src/api/routes/table.rs'), 'utf8')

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

/** 去掉注释（块注释与行注释），避免注释里提到的 `api.xxx` 或 `/api/...` 被当成调用点。 */
function stripComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/[^\n]*/g, '$1')
}

/**
 * 前端调用点：方法从 `api/client.ts` 的包装体解析（`get/post/put/del/req('PATCH')`），
 * 只有被 UI/state 代码真正调用过的包装才算「调用点」（未被引用的死包装不算覆盖后端路由）。
 */
function frontendCalls() {
  const clientFile = walk(SRC).find((f) => /api[\\/]client\.ts$/.test(f))
  if (!clientFile) throw new Error('找不到 frontend/src/api/client.ts')
  const client = stripComments(readFileSync(clientFile, 'utf8'))
  const apiAt = client.indexOf('export const api = {')
  if (apiAt < 0) throw new Error('client.ts 里找不到 export const api = {')
  const body = client.slice(apiAt)
  const entries = [...body.matchAll(/^ {2}([A-Za-z_][A-Za-z0-9_]*):/gm)]
  const wrappers = []
  for (let i = 0; i < entries.length; i++) {
    const name = entries[i][1]
    const start = entries[i].index
    const end = i + 1 < entries.length ? entries[i + 1].index : body.length
    const block = body.slice(start, end)
    const direct = block.match(/\b(get|post|put|del)(?:<[^>]*>)?\s*\(/)
    let method = null
    if (direct) method = direct[1] === 'del' ? 'DELETE' : direct[1].toUpperCase()
    else {
      const req = block.match(/\breq(?:<[^>]*>)?\s*\(\s*['"](GET|POST|PUT|PATCH|DELETE)['"]/i)
      if (req) method = req[1].toUpperCase()
    }
    const pathM = stripTemplates(block).match(/['"`](\/api\/[^'"`\s]*)['"`]/)
    if (!method || !pathM) {
      throw new Error(`无法从 client.ts 的 api.${name} 解析方法/路径（门禁判据失联）`)
    }
    const path = pathM[1].split('?')[0]
    wrappers.push({ name, method, path })
  }

  // 真正被引用的包装名：UI / state 里出现 `api.<name>(`。
  const others = walk(SRC)
    .filter((f) => f !== clientFile)
    .map((f) => stripComments(readFileSync(f, 'utf8')))
    .join('\n')
  const used = new Set([...others.matchAll(/\bapi\.([A-Za-z_][A-Za-z0-9_]*)\s*\(/g)].map((m) => m[1]))

  const active = wrappers
    .filter((w) => used.has(w.name))
    .map((w) => ({ ...w, file: 'src/api/client.ts' }))

  // 直接使用 `/api/...` 字面量的调用点（目前只有 SSE 的 EventSource GET）。
  for (const f of walk(SRC).filter((x) => x !== clientFile)) {
    const text = stripTemplates(stripComments(readFileSync(f, 'utf8')))
    for (const m of text.matchAll(/['"`](\/api\/[^'"`\s]*)['"`]/g)) {
      const path = m[1].split('?')[0]
      active.push({
        method: 'GET',
        path,
        file: relative(join(ROOT, 'frontend'), f).replace(/\\/g, '/'),
      })
    }
  }
  return { wrappers, active, used }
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
  ['POST /api/tools', '工具注册表写入：运维动作，界面保持只读'],
  ['DELETE /api/tools', '同上'],
  ['GET /api/runs', '全局 run 列表：右栏与 /api/health 已覆盖「在跑什么」'],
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
  ['POST /api/plugins/servers', '插件新增/编辑：界面只做启用/重连/停止，配置编辑留在 plugins.json'],
  ['POST /api/sessions/:id/title', '重新生成标题：当前界面只支持手动改名，重新生成未接入口'],
  ['GET /api/pins', '工作区置顶读取：当前侧栏不提供置顶入口'],
  ['POST /api/pins/toggle', '工作区置顶写入：同上'],
  ['GET /api/sessions/:id/compact', '手动压缩预览：当前输入框只有压缩按钮，不展示预览读数'],
  ['GET /api/sessions/:id/active-run', '活跃 run 查询：前端用会话列表 active_run + SSE 事件流判断'],
  ['DELETE /api/sessions/:id/goal', '清除目标：当前前端没有按钮，用户经 /goal clear 命令清除'],
  ['GET /api/runs/:id/status', 'run 状态查询：前端靠 SSE 终态与 /api/sessions 列表，不单独轮询'],
  ['PATCH /api/sessions/:id/queue/:qid', '排队条目编辑：界面只支持撤销，行内编辑随 2026-12 重写删除'],
  ['GET /api/skills', '技能清单：模型侧按需加载，当前界面不列技能（routes EXEMPT 同口径）'],
  ['GET /api/file', '文件预览：当前界面不提供预览弹窗（交付路径只展示不打开）'],
])

const cases = []
const t = (name, fn) => cases.push([name, fn])

const routes = backendRoutes()
const { wrappers, active: calls, used } = frontendCalls()

t('自检：两侧都解析到足量条目', () => {
  assert.ok(routes.length >= 40, `后端只解析到 ${routes.length} 条路由（table.rs 读错？）`)
  assert.ok(wrappers.length >= 30, `前端只解析到 ${wrappers.length} 个 api 包装（client.ts 解析失联？）`)
  assert.ok(calls.length >= 20, `前端只解析到 ${calls.length} 个真实调用点（扫描面太小）`)
  assert.ok(used.size >= 20, `只识别到 ${used.size} 个被引用的 api 方法（调用点解析失联？）`)
})

t('① 前端定义的每个 `/api` 路径都能匹配到同方法后端路由', () => {
  const bad = []
  for (const c of wrappers) {
    if (!routes.some((r) => r.method === c.method && matches(c.path, r.path))) {
      bad.push(`api.${c.name}: ${c.method} ${c.path}`)
    }
  }
  for (const c of calls) {
    if (!routes.some((r) => r.method === c.method && matches(c.path, r.path))) {
      bad.push(`${c.file}: ${c.method} ${c.path}`)
    }
  }
  assert.deepEqual([...new Set(bad)], [], `前端调用了后端不存在的路径/方法：\n  ${bad.join('\n  ')}`)
})

t('② 后端每条路由都有真实前端调用点（同方法），或写进白名单', () => {
  const missing = []
  for (const r of routes) {
    if (r.path === '/' || r.path === '/*path') continue
    if (calls.some((c) => c.method === r.method && matches(c.path, r.path))) continue
    if (EXEMPT.has(`${r.method} ${r.path}`)) continue
    missing.push(`${r.method} ${r.path}`)
  }
  assert.deepEqual(
    missing,
    [],
    `这些后端端点没有任何真实前端调用点（要么接上，要么写进 EXEMPT 并说明理由）：\n  ${missing.join('\n  ')}`,
  )
})

t('③ 白名单不得指向已经不存在的路由（过期条目会让判据悄悄失联）', () => {
  const stale = [...EXEMPT.keys()].filter((k) => {
    const [method, path] = k.split(' ')
    return !routes.some((r) => r.method === method && r.path === path)
  })
  assert.deepEqual(stale, [], `白名单里有已删除的路由：\n  ${stale.join('\n  ')}`)
})

t('④ 白名单不得遮蔽已有真实调用点的路由（过期豁免）', () => {
  const stale = [...EXEMPT.keys()].filter((k) => {
    const [method, path] = k.split(' ')
    return calls.some((c) => c.method === method && matches(c.path, path))
  })
  assert.deepEqual(stale, [], `这些路由已有真实调用点，应从 EXEMPT 移除：\n  ${stale.join('\n  ')}`)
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
  `routes: 全部 ${cases.length} 个用例通过（后端 ${routes.length} 条，真实调用点 ${calls.length} 个，白名单 ${EXEMPT.size} 条）`,
)
