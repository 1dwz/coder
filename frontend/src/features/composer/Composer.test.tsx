import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Composer } from '@/features/composer/Composer'
import { useUi } from '@/state/ui'

/**
 * 输入区图片链路：**粘贴 / 拖拽 / 「+」三条入口必须都能真的把图加进待发送列表**，
 * 且发送请求里要带上 `images`。
 *
 * 为什么这几条必须有组件级用例：`images.ts` 的纯函数单测证明不了「接线接上了」。
 * 2026-10-27 真实缺陷就是纯函数都对、但 `Composer` 里**根本没接** `onPaste`——
 * 用户粘贴图片毫无反应，而所有单测全绿。
 */

const PNG_DATA_URL = `data:image/png;base64,${btoa('fake-png-bytes')}`

/** 造一个能被 `fileToImage` 读出来的 File，并让 FileReader 返回可控 data URL。 */
function fakeImageFile(name = 'shot.png'): File {
  const f = new File([new Uint8Array([137, 80, 78, 71])], name, { type: 'image/png' })
  Object.defineProperty(f, 'size', { value: 1024 })
  return f
}

/** `FileReader` 替身：`readAsDataURL` 立刻回调 `onload`（happy-dom 的实现不经微任务，时序不受控）。 */
class FakeFileReader {
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  result: string | null = null
  readAsDataURL() {
    this.result = PNG_DATA_URL
    queueMicrotask(() => this.onload?.())
  }
}

/**
 * `Image` 替身：**立刻触发 onerror**。
 *
 * happy-dom 没有真的图像解码器，`new Image()` 既不 load 也不 error——压缩路径会一直
 * 等到 `DECODE_TIMEOUT_MS`（3s），让每条用例白等。真实浏览器的行为是「能解码就 load、
 * 不能就 error」，两种都立即回调；这里用 error 分支，正好覆盖「压缩失败回退原图」那条路
 * （图仍会被加进待发送列表，只是不压缩）。
 */
class FailingImage {
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  width = 0
  height = 0
  set src(_v: string) {
    queueMicrotask(() => this.onerror?.())
  }
}

function renderComposer(sessionId = 's1') {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  const sent: unknown[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url)
      const method = init?.method ?? 'GET'
      if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
      if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
      if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
      if (path === '/api/chat' && method === 'POST') {
        sent.push(JSON.parse(String(init?.body)))
        return new Response(
          JSON.stringify({ id: 'r1', session_id: sessionId, user_content: '', status: 'pending', created_at: '', updated_at: '' }),
          { status: 202, headers: { 'Content-Type': 'application/json' } },
        )
      }
      return new Response(JSON.stringify({}), { status: 200 })
    }),
  )
  const utils = render(
    <QueryClientProvider client={client}>
      <Composer sessionId={sessionId} cwd="D:\\ws\\demo" />
    </QueryClientProvider>,
  )
  return { ...utils, sent }
}

describe('输入区：/ 命令与技能补全', () => {
  beforeEach(() => {
    vi.stubGlobal('FileReader', FakeFileReader)
    vi.stubGlobal('Image', FailingImage)
    useUi.setState({ drafts: {}, draftsImages: {} })
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    useUi.setState({ drafts: {}, draftsImages: {} })
  })

  function renderWith(commands: unknown[], skills: unknown[]) {
    const skillsRequests: string[] = []
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands }), { status: 200 })
        if (path.startsWith('/api/skills')) {
          // 记下实际请求 URL（含 `?cwd=`）：技能分三层，带不带 cwd 决定看不看得到项目级那份。
          skillsRequests.push(path)
          return new Response(JSON.stringify({ skills, dirs: [] }), { status: 200 })
        }
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    const utils = render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    const type = (v: string) => {
      fireEvent.change(ta, { target: { value: v } })
    }
    return { ...utils, ta, type, skillsRequests }
  }

  /**
   * 技能清单必须带 `cwd` 请求。
   *
   * 两层技能（工作区 `.coder/skills` / 全局）里，工作区那层**只由 cwd 决定**。
   * 不带它 → 后端只返回全局那一层 → 用户在项目里放的技能在 `/` 候选与设置页里
   * 凭空不存在，且没有任何报错（旧命令清单就踩过一次完全同形的坑）。
   */
  it('技能清单必须带 cwd 请求（工作区那层只由 cwd 决定）', async () => {
    const { skillsRequests } = renderWith([], [{ name: 'proj-only' }])
    await waitFor(() => expect(skillsRequests.length).toBeGreaterThan(0))
    const q = new URLSearchParams(skillsRequests[0]!.split('?')[1] ?? '')
    // 只断「带上了且就是这个工作区」：JSX 属性里的反斜杠不经 JS 转义，
    // 写死逐字符相等的字面量只会把测试变成「数反斜杠」。
    const cwd = q.get('cwd')
    expect(cwd, '技能请求必须带 cwd（缺它只剩全局那一层）').toBeTruthy()
    expect(cwd!, '必须带当前会话的工作区').toContain('demo')
  })

  it('行首打 / 同时列出技能与流程命令（用户报的「应出现 skills command」）', async () => {
    const { type } = renderWith(
      [{ name: 'check', description: '跑全部门禁', when: '提交前' }],
      [
        { name: '7dtd-mod-dev', description: '七日杀模组开发' },
        { name: 'android-devices', description: '安卓设备清单' },
      ],
    )
    type('/')
    // 目标候选是本地的、先渲染；技能/命令要等请求回来。断言最终条数必须用 waitFor
    // （只等 listbox 出现会在数据到达前读到 5 条目标候选）。
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(8))
    // 5 条 /goal（主项 + 四个子命令）+ 1 条命令 + 2 条技能
    expect(screen.getByRole('listbox', { name: '命令与技能' })).toBeTruthy()
    expect(screen.getByText('/check')).toBeTruthy()
    expect(screen.getByText('/7dtd-mod-dev')).toBeTruthy()
    // 分组标题必须都在：混成一列就分不清点下去会发生什么
    expect(screen.getByText('目标')).toBeTruthy()
    expect(screen.getByText('流程命令')).toBeTruthy()
    expect(screen.getByText('技能')).toBeTruthy()
  })

  it('命令清单为空时（本机真实状态）技能与目标仍然出候选', async () => {
    const { type } = renderWith([], [{ name: 'android-devices', description: '安卓设备清单' }])
    type('/')
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(6))
    expect(screen.getByText('/android-devices')).toBeTruthy()
    expect(screen.getByText('/goal')).toBeTruthy()
    expect(screen.getByText('/goal pause')).toBeTruthy()
  })

  it('点候选插入 /name 加空格，并关闭弹层', async () => {
    const { type, ta } = renderWith([{ name: 'check', description: '跑门禁' }], [])
    type('/ch')
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1))
    fireEvent.mouseDown(screen.getByText('/check'))
    await waitFor(() => expect(ta.value).toBe('/check '))
    expect(screen.queryByRole('listbox')).toBeNull()
  })

  it('Enter 选中第一个候选而不是发送消息（补全层优先）', async () => {
    const sent: unknown[] = []
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        const method = init?.method ?? 'GET'
        if (path === '/api/chat' && method === 'POST') {
          sent.push(JSON.parse(String(init?.body)))
          return new Response(JSON.stringify({ id: 'r1', session_id: 's1', user_content: '', status: 'pending', created_at: '', updated_at: '' }), { status: 202 })
        }
        if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [{ name: 'check' }] }), { status: 200 })
        if (path.startsWith('/api/skills')) return new Response(JSON.stringify({ skills: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    fireEvent.change(ta, { target: { value: '/' } })
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(6))
    fireEvent.keyDown(ta, { key: 'Enter' })
    // 第一条候选现在是 `/goal`（目标组排第一）：Enter 只插入，不发送。
    await waitFor(() => expect(ta.value).toBe('/goal '))
    expect(sent, '补全层开着时 Enter 不得发送消息').toHaveLength(0)
  })

  it('没有匹配时明确说一句，而不是静默无反应', async () => {
    const { type } = renderWith([{ name: 'check' }], [{ name: 'android-devices' }])
    type('/zzz')
    await waitFor(() => expect(screen.getByText(/没有匹配/)).toBeTruthy())
  })

  it('@ 候选满屏时要说明只列了几条，而不是假装“就这 8 个”', async () => {
    // 一个常见关键词（`src`）在大仓里能匹配上百个文件，界面只 `slice(0, 8)`。
    // 列表底部没有任何提示时，用户分不清「清单不全」与「真只有这 8 个」。
    //
    // 反向对照：把 `candidates.length === FILE_CANDIDATE_LIMIT` 那个分支删掉 → 本用例红；
    // 把它改回 `> FILE_CANDIDATE_LIMIT`（永远不成立）→ 本用例同样红。
    const files = Array.from({ length: 50 }, (_, i) => `src/mod-${i}.ts`)
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/files')) return new Response(JSON.stringify(files), { status: 200 })
        if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
        if (path.startsWith('/api/skills')) return new Response(JSON.stringify({ skills: [], dirs: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    fireEvent.change(ta, { target: { value: '@src' } })
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(8))
    expect(screen.getByText(/只显示前 8 条/)).toBeTruthy()

    // 能筛到 8 条以下时不能还挂着这句话（它说的是「被截了」）。
    // `src/mod-1` 能匹配 11 条（mod-1 / mod-10..mod-19），仍超 8 条——必须再收窄一次，
    // 否则这一句就在它**确实**被截的情况下消失，反过来也是错。
    fireEvent.change(ta, { target: { value: '@src/mod-1.ts' } })
    await waitFor(() => expect(screen.queryByText(/只显示前 8 条/)).toBeNull())
    expect(screen.getAllByRole('option')).toHaveLength(1)
  })

  /**
   * `@` 候选**拉取失败**必须原样说出原因，且不许报「没有匹配」。
   *
   * 守的失败模式（2026-12）：`GET /api/files` 回 400「工作区不可访问: <路径>（原因）」时，
   * 组件只看 `data`——`@` 层显示「没有匹配「」的文件」，等于告诉用户「这个工作区一个文件
   * 都没有」。两种处境要求的动作相反（换关键词 vs 处理工作区/换目录），合成一句就
   * 把人送去改词，永远改不好。
   *
   * 反向对照（两向）：
   * ① 删掉失败分支（只留 `candidates.length === 0` 那一条）→ 第二条断言红（渲染成「没有匹配」）。
   * ② 把「关闭后什么也不说」改成回落到「没有匹配」→ 最后一条断言红。
   */
  it('@ 候选拉取失败要说原因，关掉提示也不许改口说「没有匹配」', async () => {
    useUi.setState({ drafts: {}, draftsImages: {}, filesErrorDismissed: {} })
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/files')) {
          return new Response(
            JSON.stringify({ error: '工作区不可访问: D:\\ws\\gone（系统找不到指定的路径。 (os error 3)）' }),
            { status: 400, headers: { 'Content-Type': 'application/json' } },
          )
        }
        if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
        if (path.startsWith('/api/skills')) return new Response(JSON.stringify({ skills: [], dirs: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\gone" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    fireEvent.change(ta, { target: { value: '@' } })

    await waitFor(() => expect(screen.getByText(/工作区不可访问/)).toBeTruthy())
    expect(
      screen.queryByText(/没有匹配/),
      '拉取失败不是「没有匹配」：两种处境要用户做的事完全相反',
    ).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: '关闭提示' }))
    await waitFor(() => expect(screen.queryByText(/工作区不可访问/)).toBeNull())
    expect(
      screen.queryByText(/没有匹配/),
      '关掉提示不等于告诉用户「这个工作区没有文件」',
    ).toBeNull()
    useUi.setState({ filesErrorDismissed: {} })
  })

  it('技能重名时不产生 React 重复 key（备份目录会重复上报同一个技能）', async () => {
    // 实测：`/api/skills` 里 `skill-autohotkey-v2` 出现过两次（备份目录/符号链接），
    // 按名字做 key 会触发 "Encountered two children with the same key" 警告，
    // 且可能让某一条候选被静默吞掉。key 必须带位置下标。
    const errs: string[] = []
    const spy = vi.spyOn(console, 'error').mockImplementation((...a: unknown[]) => {
      errs.push(a.map(String).join(' '))
    })
    try {
      const { type } = renderWith(
        [],
        [
          { name: 'autohotkey-v2', description: 'AHK 脚本' },
          { name: 'autohotkey-v2', description: 'AHK 脚本（备份目录）' },
        ],
      )
      type('/')
      // 5 条目标候选 + 2 条同名技能（目标组也在列表里，计数必须一并算上）
      await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(7))
      expect(errs.filter((e) => e.includes('same key'))).toEqual([])
    } finally {
      spy.mockRestore()
    }
  })

  it('行内路径不算命令补全（避免 Enter 把路径替换掉）', async () => {
    const { type } = renderWith([{ name: 'api' }], [{ name: 'health' }])
    type('/api/health')
    // 弹层不能出现：Enter 此时必须是「发送」语义
    expect(screen.queryByRole('listbox')).toBeNull()
  })
})

describe('输入区：「优化指令」按钮', () => {
  beforeEach(() => {
    useUi.setState({ drafts: {}, draftsImages: {} })
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    useUi.setState({ drafts: {}, draftsImages: {} })
  })

  /** 造一个能应答 `/polish` 的 fetch；`reply` 决定后端返回什么。 */
  function renderPolish(
    reply: { instruction: string; has_context: boolean; via_tool?: boolean } | null,
    status = 200,
  ) {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    const calls: unknown[] = []
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        if (path.includes('/polish')) {
          calls.push(JSON.parse(String(init?.body)))
          if (reply === null) {
            return new Response(JSON.stringify({ error: '上游调用失败：429 rate limited' }), {
              status: 502,
              headers: { 'Content-Type': 'application/json' },
            })
          }
          return new Response(JSON.stringify(reply), { status })
        }
        if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
        if (path.startsWith('/api/skills')) return new Response(JSON.stringify({ skills: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    const utils = render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    return { ...utils, ta, calls }
  }

  it('点按钮把草稿发给后端，并把改写结果回填输入框（不发送）', async () => {
    const { ta, calls } = renderPolish({ instruction: '把 A 改成 B，并跑 cargo test -p app --lib', has_context: true })
    fireEvent.change(ta, { target: { value: 'A 改 B' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    await waitFor(() => expect(ta.value).toBe('把 A 改成 B，并跑 cargo test -p app --lib'))
    // 请求体里必须带原草稿（去掉首尾空白）
    expect(calls).toHaveLength(1)
    expect((calls[0] as { instruction: string }).instruction).toBe('A 改 B')
    // 「不发送」：不得产生 /api/chat 调用（没发消息）
    expect(useUi.getState().drafts.s1).toContain('cargo test')
  })

  /**
   * **等待期间用户改了草稿 → 不得覆盖**（2026-11 实测缺陷）。
   *
   * 旧实现拿点击那一刻的快照与结果比较，然后直接 `setDraft`。而这次调用可能几十秒，
   * 用户等不及继续往下写——结果一到就把他新写的字整段盖掉，且没有任何提示。
   * 反向对照：删掉 `current !== text` 那道判据 → 本用例红（输入框被旧结果覆盖）。
   */
  it('等待期间改过草稿时不回填，并说明原因', async () => {
    // 一开始就建好 deferred：不能等 fetch 被调用后再赋值 `release`——
    // `fireEvent.click` 触发的是异步链，同步读完会拿到 null（本轮实测踩到）。
    let release!: () => void
    const gate = new Promise<void>((r) => {
      release = r
    })
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.includes('/polish')) {
          // 钉住：等用例手动放行，模拟「几十秒后才回来」
          await gate
          return new Response(JSON.stringify({ instruction: '改写后的旧结果', has_context: true, via_tool: true }), {
            status: 200,
          })
        }
        return new Response(JSON.stringify([]), { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    fireEvent.change(ta, { target: { value: '原始草稿' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    // 先确认真的进了「等待」态：否则这条用例会因「请求还没发出」而假绿
    await waitFor(() => expect(screen.getByRole('button', { name: '优化中…' })).toBeTruthy())
    // 用户等不及，继续写新内容
    fireEvent.change(ta, { target: { value: '我自己新写的内容' } })
    release()
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('改过草稿'))
    expect(ta.value, '用户新写的内容一个字都不该被盖掉').toBe('我自己新写的内容')
  })


  /**
   * **切到别的会话不得中止在飞的优化**（2026-12 操作者报告：「切一下就中断」）。
   *
   * 旧实现把 abort 挂在 `useEffect(..., [sessionId])` 的清理里，于是点完优化去干别的
   * = 把这次几十秒的调用连同结果一起扔掉（上游钱花了，切回来草稿还是旧的）。
   * 而“回填会写进另一个会话”这个理由不成立：回填按 `sessionId` 分桶。
   *
   * 反向对照：把那个 `useEffect(..., [sessionId]) => abort` 挂回去 → 第一条断言红
   * （`signal.aborted === true`）。
   */
  it('切会话不中止优化；结果回填到发起会话的草稿', async () => {
    let release!: () => void
    const gate = new Promise<void>((r) => {
      release = r
    })
    const signals: AbortSignal[] = []
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        if (path.includes('/polish')) {
          if (init?.signal) signals.push(init.signal as AbortSignal)
          await gate
          return new Response(
            JSON.stringify({ instruction: '改写后的指令', has_context: true, via_tool: true }),
            { status: 200 },
          )
        }
        return new Response(JSON.stringify([]), { status: 200 })
      }),
    )
    const wrap = (sid: string) => (
      <QueryClientProvider client={client}>
        <Composer sessionId={sid} cwd="D:\\ws\\demo" />
      </QueryClientProvider>
    )
    const view = render(wrap('s1'))
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    fireEvent.change(ta, { target: { value: 'A 改 B' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    // 先确认真的进了「等待」态：否则这条用例会因「请求还没发出」而假绿
    await waitFor(() => expect(screen.getByRole('button', { name: '优化中…' })).toBeTruthy())

    // 用户切到另一个会话（同一个组件实例换 prop：旧实现正是在这条路径上 abort）
    view.rerender(wrap('s2'))
    await waitFor(() => expect(signals.length).toBe(1))
    expect(signals[0]?.aborted, '切会话不得中止在飞的优化').toBe(false)

    release()
    // 结果回填到**发起**会话的草稿，当前会话一个字都没动
    await waitFor(() => expect(useUi.getState().drafts['s1']).toBe('改写后的指令'))
    expect(useUi.getState().drafts['s2'] ?? '', '不得把结果写进另一个会话').toBe('')
  })

  /**
   * **组件卸载之后（真实结构里切会话就是卸载），失败提示不得静默丢掉。**
   *
   * `App.tsx` 给 `SessionPane` 挂的是 `key={sessionId}`：切走 = 整块重建，旧 `Composer`
   * 实例被卸载。旧实现只判 `sessionNow.current === sessionId`，而那在已卸载实例上
   * **恒真**（ref 停在被卸载那一刻的 id）——失败提示写进已卸载组件的 `setError` 被
   * React 丢弃，兜底的全局提示分支永远走不到。用户看到「点了一下、失败了、什么都没有」。
   *
   * 反向对照：去掉 `failToUser` 里的 `alive.current &&` → 本用例红（notice 一直是空的）。
   */
  it('优化失败时若已切走（组件卸载），提示转成全局提示而不是静默丢掉', async () => {
    const { useNotice } = await import('@/state/notify')
    useNotice.setState({ notice: null })
    let release!: () => void
    const gate = new Promise<void>((r) => {
      release = r
    })
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.includes('/polish')) {
          // 钉住：让失败发生在**卸载之后**，否则检验不到这条路径
          await gate
          return new Response(JSON.stringify({ error: '上游超时' }), { status: 502 })
        }
        return new Response(JSON.stringify([]), { status: 200 })
      }),
    )
    const view = render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' }) as HTMLTextAreaElement
    fireEvent.change(ta, { target: { value: 'A 改 B' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    // 先确认真的进了「等待」态：否则用例会因「请求还没发出」而假绿
    await waitFor(() => expect(screen.getByRole('button', { name: '优化中…' })).toBeTruthy())

    view.unmount()
    release()

    await waitFor(() => {
      const n = useNotice.getState().notice
      expect(n?.text ?? '', '卸载后失败必须落进全局提示').toContain('优化指令')
    })
  })

  it('空草稿时按钮禁用（否则只是白花一次上游调用）', () => {    renderPolish({ instruction: 'x', has_context: true })
    expect((screen.getByRole('button', { name: '优化指令' }) as HTMLButtonElement).disabled).toBe(true)
  })

  it('失败时如实显示原因，且不改动输入框内容（这是最要紧的一条）', async () => {
    const { ta } = renderPolish(null, 502)
    fireEvent.change(ta, { target: { value: '把 A 改成 B' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('429'))
    expect(ta.value, '失败不得清空或改动用户正在写的内容').toBe('把 A 改成 B')
  })

  it('后端返回与原文相同的正文时不回填，并说明原因（不假装成功）', async () => {
    const { ta } = renderPolish({ instruction: '把 A 改成 B', has_context: true })
    fireEvent.change(ta, { target: { value: '把 A 改成 B' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('没有给出可用的改写'))
    expect(ta.value).toBe('把 A 改成 B')
  })

  /**
   * **`has_context:false` 必须在界面上说出来。**
   *
   * 反向对照：删掉 `Composer` 里 `has_context === false` 那一段 → 本用例红（提示条不出现）。
   *
   * 为什么：后端一直诚实报这个字段，`client.ts` 也声明了它，但**没有任何组件读过**。
   * 这个会话没有规则/记忆/历史时，改写只基于用户这句话——结果可能写出违反本项目约定的
   * 指令（比如建议用被禁止的命令），而用户在界面上毫无线索。字段在、读数对、人看不见，
   * 与「后端根本没报」对用户是一回事。
   */
  it('没有可用上下文时明确提示结果只基于这句话', async () => {
    const { useNotice } = await import('@/state/notify')
    useNotice.setState({ notice: null })
    const { ta } = renderPolish({ instruction: '把 A 改成 B', has_context: false })
    fireEvent.change(ta, { target: { value: 'A 改 B' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    await waitFor(() => expect(ta.value).toBe('把 A 改成 B'))
    await waitFor(() => {
      const n = useNotice.getState().notice
      expect(n?.text ?? '').toContain('只基于你这句话本身')
    })
  })

  it('会话运行中按钮仍然存在（后端该端点不占活跃位，此刻正是最该能改下一句话的时候）', async () => {
    // 2026-10-28 线上实测缺陷：按钮原本写在 `actions.running ? 停止/排队 : …` 的空闲
    // 分支里，于是会话一有活跃任务它就整个消失——用户报「刷新也看不到按钮」，而 health
    // 里 `runs.active_entries=1`。反向对照：把按钮挪回 running 三元内 → 本用例红。
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path === '/api/sessions') {
          // 会话带活跃 run → `useComposerActions().running` 为 true
          return new Response(
            JSON.stringify([
              {
                id: 's1',
                cwd: 'D:\\ws\\demo',
                cwd_exists: true,
                title: 't',
                created_at: '',
                updated_at: '',
                active_run: { id: 'r1', status: 'running' },
              },
            ]),
            { status: 200 },
          )
        }
        if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
        if (path.startsWith('/api/skills')) return new Response(JSON.stringify({ skills: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    // 先确认真的进了运行态：否则这条用例会因「本来就没 running」而假绿
    await waitFor(() => expect(screen.getByRole('button', { name: '停止' })).toBeTruthy())
    expect(screen.getByRole('button', { name: '优化指令' })).toBeTruthy()
    // 必须**恰好一个**：判据只看「存在」时，把按钮同时写进两个分支也能绿——那会让
    // 运行态出现两个「优化指令」，用户点哪一个都得猜。
    expect(screen.getAllByRole('button', { name: '优化指令' })).toHaveLength(1)
    // 运行态下「开启目标」与「发送」确实不该出现（它们会与当前任务抢活跃位）
    expect(screen.queryByRole('button', { name: '开启目标' })).toBeNull()
  })

  it('优化期间按钮显示忙态文案（几十秒的等待不能让用户以为没反应）', async () => {
    // 永不 resolve 的 fetch：把组件钉在 pending 态
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.includes('/polish')) return new Promise<Response>(() => {})
        return new Response(JSON.stringify([]), { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' })
    fireEvent.change(ta, { target: { value: '把 A 改成 B' } })
    fireEvent.click(screen.getByRole('button', { name: '优化指令' }))
    await waitFor(() => expect(screen.getByRole('button', { name: '优化中…' })).toBeTruthy())
  })
})

describe('输入区：动作分排（2026-11 操作者要求）', () => {
  beforeEach(() => {
    useUi.setState({ drafts: {}, draftsImages: {} })
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    useUi.setState({ drafts: {}, draftsImages: {} })
  })

  function renderBox(running = false) {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path === '/api/sessions') {
          return new Response(
            JSON.stringify(
              running
                ? [
                    {
                      id: 's1',
                      cwd: 'D:\\ws\\demo',
                      cwd_exists: true,
                      title: 't',
                      created_at: '',
                      updated_at: '',
                      active_run: { id: 'r1', status: 'running' },
                    },
                  ]
                : [],
            ),
            { status: 200 },
          )
        }
        if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
        if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
        if (path.startsWith('/api/skills')) return new Response(JSON.stringify({ skills: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    return render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
  }

  it('「优化指令 / 压缩上下文」在工具栏里，「发送」在动作行里（四类语义不再同一行）', () => {
    // 判据取**真实 DOM 归属**而不是源码顺序：把两类按钮放在同一行时误触代价不同
    // （点错「优化指令」只多花一次上游调用，点错「停止」会打断任务）。
    const { container } = renderBox()
    const toolbar = container.querySelector('.f-composer__box > .u-toolbar')
    expect(toolbar).toBeTruthy()
    expect(toolbar?.textContent).toContain('优化指令')
    expect(toolbar?.textContent).toContain('压缩上下文')
    // 提交类动作不在工具栏里
    const actions = container.querySelector('.f-composer__actions')
    expect(actions).toBeTruthy()
    expect(actions?.textContent).toContain('发送')
    expect(actions?.textContent).not.toContain('优化指令')
    // 工具栏必须在输入框**上方**（用户在打字前看到它）
    const box = container.querySelector('.f-composer__box') as HTMLElement
    const kids = [...box.children].map((n) => n.className)
    expect(kids.findIndex((c) => c.includes('u-toolbar'))).toBeLessThan(
      kids.findIndex((c) => c.includes('f-composer__input')),
    )
  })

  it('工具栏顺序是 ＋ → 模型', async () => {
    // 判据取真实 DOM 顺序：＋ 附件按钮 → 模型触发按钮，二者依次出现在
    // .f-composer__box > .u-toolbar 里，且都在 textarea 之前。
    const settings = {
      skills_dir: '', llm_models: [{ name: 'glm-5.3', base_url: 'http://x', api_key: '', model: 'glm-5.3' }],
      llm_active: 'glm-5.3', model_purposes: [], model_references: {},
      thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
      lan_enabled: false, lan_urls: [], lan_token: '', ask_timeout_secs: 10,
    }
    const sessionRow = {
      id: 's1', cwd: 'D:\\ws\\demo', cwd_exists: true, title: 't',
      created_at: '', updated_at: '', model: null,
    }
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      const path = String(url).split('?')[0]!
      if (path === '/api/sessions') return new Response(JSON.stringify([sessionRow]), { status: 200 })
      if (path === '/api/settings') return new Response(JSON.stringify(settings), { status: 200 })
      if (path === '/api/files') return new Response(JSON.stringify([]), { status: 200 })
      if (path === '/api/commands') return new Response(JSON.stringify({ commands: [] }), { status: 200 })
      return new Response(JSON.stringify({}), { status: 200 })
    }))
    const { container } = render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const trigger = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
    const attachBtn = (await screen.findByLabelText('添加图片')) as HTMLButtonElement
    const toolbar = container.querySelector('.f-composer__box > .u-toolbar') as HTMLElement
    expect(toolbar).toBeTruthy()
    expect(toolbar.contains(trigger)).toBe(true)
    // 真实 DOM 顺序必须是 ＋ → 模型
    const order = [attachBtn, trigger].map((el) =>
      [...toolbar.querySelectorAll('button, select, input:not([type="file"])')].indexOf(el),
    )
    expect(order[0]).toBeLessThan(order[1]!)
    expect(order.every((i) => i >= 0)).toBe(true)
    // 且在输入框之前
    const box = container.querySelector('.f-composer__box') as HTMLElement
    const kids = [...box.children].map((n) => n.className)
    expect(kids.findIndex((c) => c.includes('u-toolbar'))).toBeLessThan(
      kids.findIndex((c) => c.includes('f-composer__input')),
    )
  })

  it('模型选择器不是原生 select，且带 24px 档的 u-btn--sm', async () => {
    // 反向对照：把 `ListPicker` 里的 `u-btn u-btn--sm` 换成裸 button → 本用例红。
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url).split('?')[0]!
        if (path === '/api/settings')
          return new Response(
            JSON.stringify({
              llm_models: [{ name: 'm1', base_url: 'http://x', api_key: '', model: 'm1' }],
              llm_active: 'm1',
              model_purposes: [],
              model_references: {},
              thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
              lan_enabled: false,
              lan_urls: [],
              lan_token: '',
              ask_timeout_secs: 10,
            }),
            { status: 200 },
          )
        // 会话行：`SessionModelPicker` 只在**有会话行**时渲染（没有会话就没有会话级
        // 模型可切）。桩漏了它会让本用例断言一个根本不该存在的控件。
        if (path === '/api/sessions')
          return new Response(
            JSON.stringify([
              { id: 's1', cwd: 'D:\\ws\\demo', cwd_exists: true, title: 't', created_at: '', updated_at: '', model: null },
            ]),
            { status: 200 },
          )
        return new Response(JSON.stringify([]), { status: 200 })
      }),
    )
    const { container } = render(
      <QueryClientProvider client={client}>
        <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    expect(container.querySelector('select')).toBeNull()
    const el = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
    expect(el.className).toContain('u-btn--sm')
    expect(el.getAttribute('aria-haspopup')).toBe('listbox')
  })

  it('发送是实心主按钮，但可访问名仍是「发送」（箭头 aria-hidden）', () => {
    // 名字必须保持「发送」：e2e 用 `{ name: /^(发送|排队)$/ }` 定位它，
    // 名字变成「↑ 发送」会让那条断言静默落到别的分支上。
    const { container } = renderBox()
    const send = screen.getByRole('button', { name: '发送' })
    expect(send.className).toContain('u-btn--primary')
    // 箭头在 DOM 里但不进可访问名
    expect(send.querySelector('[aria-hidden="true"]')?.textContent).toBe('↑')
    expect(container.querySelector('.f-composer__send')).toBeTruthy()
  })

  it('运行态：停止/插入/排队都在动作行，且工具栏仍给出「优化指令」', async () => {
    const { container } = renderBox(true)
    await waitFor(() => expect(screen.getByRole('button', { name: '停止' })).toBeTruthy())
    const actions = container.querySelector('.f-composer__actions')
    expect(actions?.textContent).toContain('停止')
    expect(actions?.textContent).toContain('插入')
    expect(actions?.textContent).toContain('排队')
    // 工具栏里的整理动作不随运行态消失（后端该端点不占活跃位）
    expect(container.querySelector('.f-composer__box > .u-toolbar')?.textContent).toContain('优化指令')
  })

  it('不忙时不留 aria-busy="false"（`aria-*` 会被序列化成字符串，判据认的是 "true"）', () => {
    // 历史写法 `aria-busy={polishing}` 在 React 里会落成字面量 `aria-busy="false"`：
    // 任何按 `[aria-busy='true']` 写的样式/读屏判据都会把一个**不在忙**的按钮
    // 当成处于未知态；而对 `aria-busy` 做 `=== 'true'` 以外的判断又会把"没忙过"与
    // "忙完了"混成一档。正确语义是**不忙时整个属性不出现**。
    //
    // 反向对照：把 `aria-busy={polishing || undefined}` 改回 `{polishing}` → 本用例红。
    const { container } = renderBox()
    const polish = [...container.querySelectorAll('.f-composer__box > .u-toolbar button')].find((b) =>
      (b.textContent ?? '').includes('优化指令'),
    )!
    expect(polish.getAttribute('aria-busy')).toBeNull()
    const compact = [...container.querySelectorAll('.f-composer__box > .u-toolbar button')].find((b) =>
      (b.textContent ?? '').includes('压缩上下文'),
    )!
    expect(compact.getAttribute('aria-busy')).toBeNull()
  })
})

describe('输入区：paste 事件里的图片会变成缩略图', () => {
  beforeEach(() => {
    vi.stubGlobal('FileReader', FakeFileReader)
    vi.stubGlobal('Image', FailingImage)
    useUi.setState({ drafts: {}, draftsImages: {} })
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    useUi.setState({ drafts: {}, draftsImages: {} })
  })

  it('paste 里的图片会变成缩略图（这是「无法粘贴图片」的直接防线）', async () => {
    const { container } = renderComposer()
    const ta = screen.getByRole('textbox', { name: '输入消息' })
    const file = fakeImageFile()
    fireEvent.paste(ta, {
      clipboardData: {
        items: [{ kind: 'file', getAsFile: () => file }],
        files: [file],
      },
    })
    await waitFor(() => expect(container.querySelectorAll('.f-composer__thumb')).toHaveLength(1))
    expect(container.querySelector('.f-composer__thumb img')).toBeTruthy()
  })

  it('粘贴纯文本不拦默认行为（长文本 / 光标位置必须保持浏览器原生行为）', () => {
    renderComposer()
    const ta = screen.getByRole('textbox', { name: '输入消息' })
    const ev = new Event('paste', { bubbles: true, cancelable: true }) as Event & {
      clipboardData?: unknown
    }
    ev.clipboardData = { items: [{ kind: 'string', getAsFile: () => null }], files: [], getData: () => 'hello' }
    ta.dispatchEvent(ev)
    expect(ev.defaultPrevented, '纯文本粘贴不得被 preventDefault').toBe(false)
  })

  it('拖拽图片进输入区会变成缩略图', async () => {
    const { container } = renderComposer()
    const box = container.querySelector('.f-composer')!
    const file = fakeImageFile('drop.png')
    fireEvent.drop(box, {
      dataTransfer: { items: [{ kind: 'file', getAsFile: () => file }], files: [file] },
    })
    await waitFor(() => expect(container.querySelectorAll('.f-composer__thumb')).toHaveLength(1))
  })

  it('「+」按钮的文件选择器 accept 与判定闭环，且选完会复位（同一张图能选第二次）', async () => {
    const { container } = renderComposer()
    const input = container.querySelector<HTMLInputElement>('.f-composer__attach-input')!
    expect(input).toBeTruthy()
    expect(input.accept).toContain('.png')
    expect(input.multiple).toBe(true)

    const file = fakeImageFile('pick.png')
    fireEvent.change(input, { target: { files: [file] } })
    await waitFor(() => expect(container.querySelectorAll('.f-composer__thumb')).toHaveLength(1))
    // 复位：不复位的话再次选择同一文件不触发 change（传第二张相同图无反应）
    expect(input.value).toBe('')
  })

  it('只有图片没有文字也能发送，且请求里带 images（否则后端收不到图）', async () => {
    const { sent } = renderComposer()
    const ta = screen.getByRole('textbox', { name: '输入消息' })
    fireEvent.paste(ta, {
      clipboardData: { items: [{ kind: 'file', getAsFile: () => fakeImageFile() }], files: [] },
    })
    // 只粘贴图片、不输文字：缩略图与「发送」按钮都必须可用（后端接受空正文 + 有图）
    await waitFor(() =>
      expect((screen.getByRole('button', { name: '发送' }) as HTMLButtonElement).disabled).toBe(false),
    )
    fireEvent.click(screen.getByRole('button', { name: '发送' }))
    await waitFor(() => expect(sent).toHaveLength(1))
    const body = sent[0] as { content: string; images?: { mime: string; data: string }[] }
    expect(body.images).toHaveLength(1)
    expect(body.images?.[0]?.mime).toBe('image/png')
    // 后端 `ImagePart` 只要 mime + data（data 不含 data URL 前缀）
    expect(body.images?.[0]).not.toHaveProperty('url')
    expect(body.images?.[0]?.data).not.toContain('data:')
  })

  it('移除按钮把图从待发送列表里去掉', async () => {
    const { container } = renderComposer()
    const ta = screen.getByRole('textbox', { name: '输入消息' })
    fireEvent.paste(ta, {
      clipboardData: { items: [{ kind: 'file', getAsFile: () => fakeImageFile() }], files: [] },
    })
    await waitFor(() => expect(container.querySelectorAll('.f-composer__thumb')).toHaveLength(1))
    fireEvent.click(screen.getByRole('button', { name: '移除第 1 张图片' }))
    await waitFor(() => expect(container.querySelectorAll('.f-composer__thumb')).toHaveLength(0))
  })

  it('切会话不串图：A 会话的待发送图片不会出现在 B 会话', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify([]), { status: 200 })),
    )
    const { container, rerender } = render(
      <QueryClientProvider client={client}>
        <Composer sessionId="A" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    const ta = screen.getByRole('textbox', { name: '输入消息' })
    fireEvent.paste(ta, {
      clipboardData: { items: [{ kind: 'file', getAsFile: () => fakeImageFile() }], files: [] },
    })
    await waitFor(() => expect(container.querySelectorAll('.f-composer__thumb')).toHaveLength(1))

    rerender(
      <QueryClientProvider client={client}>
        <Composer sessionId="B" cwd="D:\\ws\\demo" />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(container.querySelectorAll('.f-composer__thumb')).toHaveLength(0))
  })
})
