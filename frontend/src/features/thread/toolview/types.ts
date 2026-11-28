/**
 * 工具展示的**判别式联合**（`ToolView`）与解析入口。
 *
 * ## 为什么必须住在这里、且只吃 `args` + `result`
 *
 * 刷新（F5）之后的对话流由 `cut.ts` 从 `messages` 表重建，那里只有 `tool_args` 与
 * `tool_result` 两列；运行期的 `presentation` 元数据（`tools/presentation.rs` 的 `card`）
 * 只随 `block_start` 事件到达，**历史路径拿不到**。
 *
 * 所以展示器只能读这两个字符串。任何「运行时才知道的事实」都不许进入这里——
 * 否则症状是「刷新后样子不一样」，而它与内容丢失长得一模一样。
 *
 * ## 本模块只做「解析」，不做「渲染」
 *
 * 纯函数、无 DOM、无 React：因此可以在 vitest 里逐条钉住，也能被 `gates/` 静态检查。
 * 组件层（`ToolCard.tsx` 等）只消费这里出来的结构，不再自己解析字符串。
 */

/** 工具结果的**统一信封**（`tools/mod.rs::execute` 拼的那个对象）。 */
type Envelope = {
  ok: boolean
  /** 成功时的正文；失败时也可能有（非零退出码的完整输出就在这里） */
  output?: string
  /** 未执行类失败的原因（参数错误 / 启动失败） */
  error?: string
  durationMs?: number
  exitCode?: number
  encoding?: string
  bom?: string
  /** `write_file` / `edit_file` 之外的原始对象（例如 `todo_write` 直接返回对象） */
  raw: Record<string, unknown> | null
}

/**
 * 把工具结果字符串拆成信封。
 *
 * 三条形态都要吃（都由后端产生，见各自出处）：
 * 1. `{ok, output, duration_ms}` —— `tools/mod.rs::execute` 的通用信封；
 * 2. 非 JSON 纯文本 —— 早期结果或外部工具直出的文本（**不丢内容**，整份当 output）；
 * 3. JSON 但不是信封（`todo_write` 返回 `{ok, todos[], completed, total}`）—— `raw` 带上。
 *
 * 解析失败**绝不抛**：工具结果是要给人看的，解析炸掉等于把那一条记录弄没了。
 */

export function parseEnvelope(result: string | undefined): Envelope {
  const empty: Envelope = { ok: true, raw: null }
  if (result === undefined) return empty
  const text = result.trim()
  if (!text) return { ...empty, ok: true, output: '' }
  if (!text.startsWith('{')) return { ...empty, output: result }

  let v: unknown
  try {
    v = JSON.parse(text)
  } catch {
    // 不是 JSON：整份当正文。**这是最常见的「外部工具直出文本」路径。**
    return { ...empty, output: result }
  }
  if (!v || typeof v !== 'object' || Array.isArray(v)) return { ...empty, output: result }

  const o = v as Record<string, unknown>
  const num = (k: string): number | undefined => {
    const n = o[k]
    return typeof n === 'number' && Number.isFinite(n) ? n : undefined
  }
  const str = (k: string): string | undefined => (typeof o[k] === 'string' ? (o[k] as string) : undefined)

  return {
    // `ok` 缺省当 true：没有这个字段的载荷（外部工具）不应该被标成失败
    ok: o.ok === false ? false : true,
    output: str('output'),
    error: str('error'),
    durationMs: num('duration_ms'),
    exitCode: num('exit_code'),
    encoding: str('encoding'),
    bom: str('bom'),
    raw: o,
  }
}

/**
 * 结果里**给人看的那段文字**（按优先级取第一个存在的）。
 *
 * 失败时后端可能把原因放 `error` 而 `output` 为空（参数错误），也可能只给 `output`
 * （非零退出码，完整输出含 `Exit code: N`）。两个都认，顺序固定：`output` 在前，
 * 因为它才是「发生了什么」的完整叙述，`error` 只是补齐原因。
 */
export function bodyText(env: Envelope): string {
  const parts: string[] = []
  if (env.output && env.output.trim()) parts.push(env.output.trim())
  if (env.error && env.error.trim()) parts.push(env.error.trim())
  return parts.join('\n\n')
}

// ---------------------------------------------------------------------------
// ToolView：渲染层唯一认识的结构
// ---------------------------------------------------------------------------

/** 一节代码视图（带行号）。 */
export type CodeLine = { no: number; text: string; hit?: boolean }

/** diff 的一行。 */
export type DiffRow = { t: 'add' | 'del' | 'ctx'; text: string; no?: number }

/** 目录项（`list_dir` 每行一个 JSON）。 */
export type Entry = { name: string; type: 'file' | 'dir' | 'link' | '?'; size: number; target?: string }

/** 搜索结果的一行。 */
export type MatchRow = { no: number; text: string; hit: boolean }

/** 待办项。 */
export type TodoItem = { id: string; content: string; status: 'pending' | 'in_progress' | 'completed' | 'cancelled' }

/**
 * 一位成员在这次委派里的执行读数（`team_delegate_task` 展开体的第 2/3 层）。
 *
 * `tools` 是**服务端投影**的工具流水（跟 `/api/sessions/:id/agents` 的 `tool_calls`
 * 同一份形状、同一份来源），前端只渲染，不自己汇总。
 */
export type TeamAgent = {
  /**
   * 任务 id（`team_tasks.id`）。
   *
   * ⚠️ **骨架行上它不是任务 id**（那时结果还没回来，只有成员名）。判据是 `draft`：
   * 生产端（`presenters/protocol.ts`）在骨架分支打 `draft: true`，消费端不许自己猜。
   */
  id: string
  member: string
  /** 任务正文（展开体的第 2 层显示它的第一行） */
  task: string
  /** queued / running / completed / failed / cancelled */
  status: string
  /** 成员发布的结论（completed 时才有） */
  result: string | null
  /** 失败原因（failed 时才有） */
  error: string | null
  /** 这次执行调用过的工具（最多 12 条；运行中由轮询覆盖成更新的那一份） */
  tools: TeamToolLine[]
  /** 骨架行：`id` 是成员名不是任务 id，且这条来自**参数**而不是结果 */
  draft?: boolean
}

/** 一条工具流水（与服务端 `ToolCallBrief` 同形）。 */
export type TeamToolLine = {
  tool: string
  /** 归一化后的展示器键（`read_file` / `run_command` …） */
  view: string
  /** 目标：命令 / 路径 / 模式（通用卡片没有这一格） */
  target: string
  /** running / ok / fail */
  state: string
  elapsed_ms?: number | null
  /**
   * 这次调用的稳定 id（按需取参数 / 结果原文的键）。
   *
   * **旧记录可能没有**（`call_id` 是后加的）：那时本条不可点开，而不是拿摘要或缓存
   * 顶上——服务端是事实的唯一作者。
   */
  call_id?: string
}

/** 展开体的形态。渲染层按 `kind` 分派，**不再解析任何字符串**。 */
type ToolBody =
  | { kind: 'diff'; rows: DiffRow[]; add: number; del: number; anchor?: number; files: string[] }
  | { kind: 'code'; lines: CodeLine[]; truncated?: string }
  | { kind: 'terminal'; command?: string; stdout: string; stderr?: string; exit?: number }
  | { kind: 'entries'; entries: Entry[]; note?: string }
  | { kind: 'matches'; groups: Array<{ path: string; rows: MatchRow[] }>; note?: string }
  | { kind: 'todos'; items: TodoItem[]; completed: number; total: number; cancelled: number }
  | { kind: 'kv'; items: Array<{ k: string; v: string; pre?: boolean }>; tail?: { label: string; text: string } }
  | {
      kind: 'team'
      agents: TeamAgent[]
      /** 这次等待花了多久（秒；服务端读数） */
      elapsedSecs?: number
      /** 时限内没等完（**不是失败**，任务仍在跑） */
      timedOut?: boolean
      /** 等待被用户停止（任务未受影响） */
      cancelled?: boolean
      /** 还没结束的成员数（服务端给） */
      pending?: number
      /** 一个任务都没派出去时的拒收原因（每项一条） */
      rejected?: Array<{ member: string; error: string }>
    }
  | { kind: 'text'; text: string }

/**
 * 读数列里的一格。**定长两格**（`ToolCard` 的 `STAT_SLOTS`，列宽 `--f-meter-c1/c2`）。
 *
 * ## 槽位约定（2026-11 操作者报「完全不对称」的修法）
 *
 * `stats` 的每个下标都是一个**固定含义的列**：同一含义永远住在同一个下标上。
 * 某一格没有内容时要放一个**空串**（`{ text: '' }`），而不是 `push` 少一个——
 * 少一个就让后面的格子左移，同一列里十张卡片的读数起点就会落在好几种位置上。
 *
 * 两格的分工是**按工具类型**定的，不是按位置凑的：
 * - 路径类（读取 / 写入 / 列目录）：`[0]` 本次规模，`[1]` 总量（`共 N 行` / `N 项`）；
 * - 命令类：`[0]` 输出行数，`[1]` 退出码；
 * - 搜索类：`[0]` 命中数，`[1]` 扫描数；
 * - 编辑类：`[0]` 增删，`[1]` 处数。
 *
 * 第三格起不再渲染：红绿之外的第三类读数（`失败` / `退出 N`）归状态胶囊
 * （`ToolView.state`），因为它与成败是同一条判断，分成两处就会出现
 * 「胶囊说 ok、读数说失败」。
 *
 * `tone` 只表达**方向**（增 / 减），不再是通用样式钩子；`role` 标记「这是行范围」
 * 那一格（`--f-meter-c1` 按它取定长宽度，见 `ToolView.role` 的注释）。
 */
export type Stat = { text: string; tone?: 'add' | 'del'; role?: 'range' }

/**
 * 状态胶囊的档位（`ok` / `fail` / `run`）。
 *
 * 它**只有一个来源**：`running` / 失败 / 展示器自报。组件不再自己判断
 * 「错误了就是 fail」——那会让「工具跑完但命令非零退出」与「工具本身没跑起来」
 * 画成同一个样子，而前者用户该看输出、后者该看原因。
 *
 * 第四档 `warn`（预览稿里的「待确认」）已删除：本仓没有工具审批门
 * （`docs/DESIGN-codex-parity.md` 的 ① 行），没有任何入口能产出它，
 * 保留档位只会让后来者以为存在「待确认」形态。删档位而不是只删样式，
 * 是为了让「想加待确认」的人先撞上编译错误，而不是得到一个无色胶囊。
 */
export type ToolState = { label: string; tone: 'ok' | 'fail' | 'run' }

/** 左侧语义条的严重度档位（0 = 无条）。 */
type SevLevel = 0 | 1 | 2 | 3

/**
 * 一次工具调用的完整展示描述。
 *
 * `verb` 是**人读的短词**，`name` 保留原始工具名（机器事实）。
 * 折叠态只渲染 `verb + (info | target) + stats + state`；展开体在 `body`。
 */
export type ToolView = {
  /** 图标（单字符，纯视觉锚点） */
  glyph: string
  /**
   * 人读短词（「编辑」「读取」「MCP」…）。
   *
   * **只能是封闭词表里的短词（≤ 6 全角字）**：它住在定宽列（`--f-verb`）里，
   * 开式标识符（server / plugin / 会话 id / 路径）放进去就是“文字盖住下一列”
   * （2026-11 实测 `windows-mcp` 溢出 27px）。那类东西住 `target` / `detail`。
   */
  verb: string
  /**
   * 主目标：完整路径，**不省略**（折叠态按单行 + 省略号，完整路径仍在 `title` 与展开体）。
   */
  target: string
  /**
   * 目标的次要部分（归属），可为空：fs 的目录（`crates/app/src/`）、
   * 外部工具的 server / plugin 名（`windows-mcp/`）。
   */
  detail?: string
  /**
   * 主目标上的**行范围后缀**（`:100-200` / `:120-`），只属于 `read_file`。
   *
   * 为什么单独一个字段而不是拼进 `target`：拼接要拆回来，而「拆回来的路径」与
   * 「真的长这样的文件名」无法区分（Linux 上 `a:1-2` 是合法文件名）。
   * 渲染时它紧跟文件名、用强调色，见 `ToolCard` 的 `.f-tool__range`。
   */
  targetRange?: string
  /**
   * 「说明」——命令类的一行介绍（`run_command` 的 `description` 参数）。
   *
   * 有它时折叠态**只显示说明**，命令正文退到展开体（`body.command` 与 `title`）：
   * 回看时「这一步在干什么」比「跑了哪条命令」有用，而多层引号的 PowerShell
   * 在折叠行里既读不懂又占满宽度（2026-11-17 操作者要求）。
   * 路径类不设它——路径本身就是它自己的说明。
   */
  info?: string
  /**
   * 该行是否是「密集表格里的一行」（`ToolCard` 据此走紧凑行渲染）。
   *
   * 工具行**永远是** true：对话流里的工具调用是一条条并列的记录，不是一张张卡片。
   * 保留字段是为了让「展开体」与「行」两种形态在同一个组件里可区分——
   * `data-row` 是 CSS 的钩子，也是用例的定位点。
   */
  role?: 'row'
  /** 折叠态读数（**定长两格**，见 `Stat` 的注释：没内容也要占位） */
  stats: Stat[]
  /**
   * 状态胶囊。缺省由 `ToolCard` 按 `running` / `error` 推（`ok` / `fail` / `run`），
   * 展示器只在有**更多信息**时覆盖它（例：`mcp_reconnect` 的「已连接」/「失败」、
   * `todo_write` 的「无效」）。
   */
  state?: ToolState
  /** 左侧语义条档位（0 无 / 1 提示 / 2 待确认 / 3 失败） */
  sev?: SevLevel
  /**
   * 工具自身的耗时（毫秒）。**折叠态不显示**（2026-11 版式：耗时任何位置都不出现），
   * 只留在展开体的机器事实行与结论卡上。
   *
   * 为什么不显示：一次任务几十个工具调用，耗时那一列把「做了什么」压掉一大截宽度，
   * 而它几乎从不是人扫这一列时要找的东西；真要核代价时点开一次就够。
   *
   * **来源只有 live 事件**（`block_start` / `block_done`）。历史行拿不到：
   * `messages` 表没有耗时列，`cut()` 也就从不填它。所以这个字段在重放路径上恒为
   * `undefined`——不是「取不到所以留个挂点」，是**数据形态如此**（见 `cut.ts`）。
   */
  elapsedMs?: number
  body: ToolBody
}

/**
 * 把 `read_file` 的参数化成折叠态的行范围后缀与读数读音（**唯一实现**）。
 *
 * 为什么从参数取而不是从结果首行取：结果首行在两种情况下不可用——
 * 读了全文（后端不写首行元信息）、读失败（首行是错误原因）。参数却总有。
 * 而「这次读了哪几行」是人在折叠行上最想立刻知道的一件事。
 *
 * 三档（与 `read_file` 的参数语义逐条对应，`start_line` / `end_line` 都是**双端包含**、
 * 1 基）：
 * - 都没给 → 无后缀、无行范围读数（整篇读取）；
 * - 只给 `start_line: n` → 后缀 `:n-`、读数「读 n 行至末」；
 * - 两个都给 → 后缀 `:n-m`、读数「读 n–m 行」（**读到的实际行数**是 `end - start + 1`，
 *   不是 `m`——`end_line` 是 1 基包含式的末行号）。
 */
export function readRange(args: unknown): { suffix?: string; label?: string } {
  const a = argsOf(args)
  const num = (k: string): number | undefined => {
    const v = a[k]
    if (typeof v === 'number' && Number.isFinite(v)) return v
    if (typeof v === 'string' && v.trim() !== '') {
      const n = Number(v)
      return Number.isFinite(n) ? n : undefined
    }
    return undefined
  }
  const start = num('start_line')
  const end = num('end_line')
  if (start === undefined) return {}
  if (end === undefined) return { suffix: `:${start}-`, label: `读 ${start} 行至末` }
  return { suffix: `:${start}-${end}`, label: `读 ${start}–${end} 行` }
}

/** 把路径切成「目录 + 文件名」，两段分别着色。混合分隔符都认。 */
export function splitPath(p: string): { dir: string; name: string } {
  const s = String(p ?? '')
  const i = Math.max(s.lastIndexOf('/'), s.lastIndexOf('\\'))
  if (i < 0) return { dir: '', name: s }
  return { dir: s.slice(0, i + 1), name: s.slice(i + 1) }
}

/** 字节数 → 人读（`1.2 KB`）。目录的 0 字节显示为空串，避免「0 B」噪音。 */
export function fmtBytes(n: number | undefined): string {
  if (n === undefined || n <= 0) return ''
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`
  return `${(n / (1024 * 1024)).toFixed(1)} MB`
}

/** 形状判定：`args` 是对象就拿字段，否则退回空对象（永不抛）。 */
export function argsOf(args: unknown): Record<string, unknown> {
  if (!args || typeof args !== 'object' || Array.isArray(args)) return {}
  return args as Record<string, unknown>
}

/** 从 `args` 取字符串字段（支持多个候选键，供不同工具的别名）。 */
export function strArg(args: Record<string, unknown>, ...keys: string[]): string | undefined {
  for (const k of keys) {
    const v = args[k]
    if (typeof v === 'string' && v.trim()) return v
  }
  return undefined
}
