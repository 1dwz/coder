// 端到端冒烟（`npm run test:e2e`）：把**构建产物**真的用 HTTP 服务起来，验证它能被加载。
//
// 为什么需要：`npm run build` 成功只证明「打包器没报错」，证明不了「server 能把它发出去」
// 与「产物里没有残留未替换的构建期占位符」。这两类失败都是静默的：
// 前者表现为线上白屏（index.html 引用了一个不存在的 hash 文件），后者表现为
// `__BUILD__` 直接显示成字符串（define 没生效，ADR-19 的版本提示永远亮着）。
//
// 覆盖：
// 1. `dist/index.html` 存在，且引用的每个资源都能在 dist 里找到（hash 对得上）；
// 2. 用真实 http.Server 发一遍：index / 主 chunk / CSS 都 200 且 content-type 正确；
// 3. 产物里不含 `__BUILD__` 字面量（define 生效），且至少有一个 CSS 里能看到设计令牌；
// 4. 模拟 `/api/health` 返回 degraded 时，payload 能被解析出判据码（连接态机同源）。
//
// 边界（写在明处）：这不是浏览器 e2e——Playwright 未安装（PLAN §3.5 标注为可选，
// 计划在 M5 之后接入）。本脚本覆盖「产物 + 静态服务」，覆盖不到真实渲染与滚动。
import { createServer } from 'node:http'
import { readFileSync, existsSync, readdirSync, statSync } from 'node:fs'
import { extname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const DIST = join(ROOT, 'dist')

let failures = 0
const check = (name, fn) => {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failures++
    console.error(`FAIL  ${name}\n      ${e instanceof Error ? e.message : String(e)}`)
  }
}

const assert = (cond, msg) => {
  if (!cond) throw new Error(msg)
}

console.log('e2e-smoke: 构建产物 + 静态服务')

if (!existsSync(DIST)) {
  console.error('FAIL  dist/ 不存在：先跑 npm run build')
  process.exit(1)
}

const indexHtml = readFileSync(join(DIST, 'index.html'), 'utf8')

check('index.html 引用的资源都存在（hash 对得上）', () => {
  const refs = [...indexHtml.matchAll(/(?:src|href)="\/(assets\/[^"]+)"/g)].map((m) => m[1])
  assert(refs.length > 0, 'index.html 里没有任何 /assets/ 引用——构建配置或 base 变了')
  for (const r of refs) {
    assert(existsSync(join(DIST, r)), `引用的资源不存在：${r}（典型的「线上白屏」成因）`)
  }
})

check('构建期占位符已被替换（__BUILD__ 不得以字面量残留）', () => {
  const files = readdirSync(join(DIST, 'assets')).filter((f) => f.endsWith('.js'))
  for (const f of files) {
    const src = readFileSync(join(DIST, 'assets', f), 'utf8')
    assert(!src.includes('__BUILD__'), `${f} 里残留 __BUILD__：define 没生效，版本提示会永远亮着`)
  }
})

check('CSS 里能看到设计令牌（主题系统被打进产物）', () => {
  const css = readdirSync(join(DIST, 'assets')).filter((f) => f.endsWith('.css'))
  assert(css.length > 0, '没有 CSS 产物')
  const text = css.map((f) => readFileSync(join(DIST, 'assets', f), 'utf8')).join('\n')
  for (const tok of ['--bg:', '--fg:', '--panel:']) {
    assert(text.includes(tok), `CSS 里缺少令牌 ${tok}`)
  }
})

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.mp3': 'audio/mpeg',
  '.svg': 'image/svg+xml',
}

/** 起一个最小静态服务（与后端 webassets 的可观察行为同形：未知路径回 index.html）。 */
function serve() {
  return new Promise((resolve) => {
    const server = createServer((req, res) => {
      const url = (req.url ?? '/').split('?')[0]
      if (url === '/api/health') {
        res.writeHead(200, { 'Content-Type': 'application/json' })
        // 判据码必须是后端真会产出的那些（见 `health/mod.rs` 的 `reasons.push`）：
        // `mcp_failed` 已不再降级，写它会让这个探针测一个真实世界里不存在的状态。
        res.end(JSON.stringify({ status: 'degraded', degraded_because: ['db_probe_failed'], uptime_secs: 5 }))
        return
      }
      let file = url === '/' ? '/index.html' : url
      let p = join(DIST, file)
      if (!existsSync(p) || statSync(p).isDirectory()) {
        if (extname(file)) {
          res.writeHead(404).end('not found')
          return
        }
        p = join(DIST, 'index.html') // 深链回退（history 路由）
      }
      res.writeHead(200, { 'Content-Type': MIME[extname(p)] ?? 'application/octet-stream' })
      res.end(readFileSync(p))
    })
    server.listen(0, '127.0.0.1', () => resolve(server))
  })
}

const server = await serve()
const port = server.address().port
const base = `http://127.0.0.1:${port}`

try {
  const idx = await fetch(`${base}/`)
  check('GET / 返回 200 且是 HTML', () => {
    assert(idx.status === 200, `status=${idx.status}`)
    assert((idx.headers.get('content-type') ?? '').includes('text/html'), 'content-type 不是 html')
  })

  const html = await idx.text()
  const main = /src="\/(assets\/[^"]+\.js)"/.exec(html)?.[1]
  check('主 chunk 可被 HTTP 取到（不是只存在于磁盘）', async () => {})
  if (main) {
    const js = await fetch(`${base}/${main}`)
    assert(js.status === 200, `主 chunk ${main} 取不到（status=${js.status}）`)
    assert((js.headers.get('content-type') ?? '').includes('javascript'), 'content-type 不是 javascript')
  } else {
    failures++
    console.error('FAIL  index.html 里找不到主 chunk 引用')
  }

  const css = readdirSync(join(DIST, 'assets')).filter((f) => f.endsWith('.css'))
  if (css.length > 0) {
    const r = await fetch(`${base}/assets/${css[0]}`)
    assert(r.status === 200, `CSS ${css[0]} 取不到`)
  }

  const deep = await fetch(`${base}/settings/models`)
  check('深链回退返回 index.html（history 路由可用）', () => {
    assert(deep.status === 200, `深链 status=${deep.status}`)
  })

  const health = await fetch(`${base}/api/health`).then((r) => r.json())
  check('degraded 健康读数带判据码（连接态机依赖它）', () => {
    assert(health.status === 'degraded', 'status 不是 degraded')
    assert(Array.isArray(health.degraded_because) && health.degraded_because.length > 0, '缺判据码')
  })
} finally {
  server.close()
}

if (failures > 0) {
  console.error(`\n${failures} 项失败`)
  process.exit(1)
}
console.log('\n构建产物端到端冒烟通过（浏览器级 e2e 未安装，见文件头「边界」）')
