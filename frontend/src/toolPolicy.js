// 项目级工具开关的纯逻辑（与渲染分离，便于单测）。
//
// 语义只有一个：`.coder/tools.json` 里的数组是该项目**启用的内置工具全集**（清单）。
// **没写这个文件（或没写 `tools` 字段）= 不收窄**：全部内置工具都可用。也就是
// 「能力默认全开，用户显式收窄」。
// 这里不出现「禁用清单」「总开关」「模式」这些旧概念——它们曾让界面与后端各有一份
// 相反的解释（见 crates/app/src/tool_policy.rs 模块文档第 1 条）。
//
// 目标工作区**恒为当前会话的工作区**（后端已删除「聚合工作区 + 选择器」那一层，见
// crates/app/src/routes/tool_switch.rs）。因此这里不再有「挑哪个项目」的函数：
// 挑选本身就是那个已被删掉的缺陷——它让「改哪个项目」变成一个可以忘记的状态。

/// 状态圆点的类名：只有**已标注**时才允许出现「可用」的绿点。
///
/// 圆点是这张卡上最强的视觉信号。未标注时给绿点，等于用图形宣称「这个工具能调用」，
/// 而本次请求根本没带 cwd、没人比对过开关——同一段文案里刚说了「不代表模型当前能不能调用它」。
export function gateDotClass(mark) {
  if (mark === 'off') return 'dot off'
  if (mark === 'on') return 'dot ok'
  return 'dot'
}

/// 分组显示顺序（分组名与后端 `tool_policy::group_of` 逐字一致）。
export const GROUP_ORDER = ['文件', '命令', '交互', '扩展能力']
/// 后端未归类工具的兜底分组名（与 `group_of` 的 `_` 分支同值）。
export const FALLBACK_GROUP = '扩展能力'

/// 名字数组归一：去空白、丢空项、去重、排序。
///
/// 排序是为了让「勾选集合」成为可直接比较的值：后端落盘也按排序写，
/// 两边口径一致才能判断「有没有改动」而不必先请求一次。
export function normalizeNames(list) {
  const arr = Array.isArray(list) ? list : []
  const seen = new Set()
  for (const raw of arr) {
    const n = typeof raw === 'string' ? raw.trim() : ''
    if (n) seen.add(n)
  }
  return [...seen].sort()
}

/// 按 `group` 分组并稳定排序：分组顺序固定，组内按工具名排序。
///
/// 后端 `catalog` 的顺序来自 `gated_names()`（已排序），但**不保证**分组相邻；
/// 界面按分组渲染，若照原顺序塞进去会出现「文件、命令、文件」的碎片。
/// 未知分组名排在已知分组之后（后端新增分组时，工具不会在界面上凭空消失）。
export function groupCatalog(catalog) {
  const rows = (Array.isArray(catalog) ? catalog : []).filter((c) => c && typeof c.name === 'string')
  const buckets = new Map()
  for (const item of rows) {
    const g = typeof item.group === 'string' && item.group ? item.group : FALLBACK_GROUP
    if (!buckets.has(g)) buckets.set(g, [])
    buckets.get(g).push(item)
  }
  const groups = []
  for (const g of GROUP_ORDER) {
    if (buckets.has(g)) {
      groups.push({ group: g, items: buckets.get(g) })
      buckets.delete(g)
    }
  }
  for (const [g, items] of buckets) groups.push({ group: g, items })
  for (const g of groups) g.items.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
  return groups
}

/// GET 响应 → 勾选集合。
export function checkedFromPolicy(policy) {
  return normalizeNames(policy?.enabled)
}

/// 勾选集合 → PUT payload（清单：只含勾选的名字）。
///
/// 协议工具（`update_plan` / `finish_task`）与外部工具（`mcp__*` / `ex__*`）都不该出现在这里，
/// 后端会拒绝——所以 payload 由勾选态直接生成，绝不做「全部名字里去掉未勾选的」这类反推。
export function buildPayload(checked) {
  return normalizeNames(checked)
}

/// 勾选集合相对已保存值是否有改动。
///
/// 空集合是一次**真实**改动（= 只留协议工具），所以这里逐项比较长度与内容，
/// 不能用 `if (!draft.length) return false` 之类的真值判断——那正好把最严格的配置
/// 当成「什么都没改」，保存按钮永远灰着。
export function hasChanges(baseline, draft) {
  const a = normalizeNames(baseline)
  const b = normalizeNames(draft)
  return a.length !== b.length || a.some((n, i) => n !== b[i])
}

/// 当前生效来源的提示文案（`source` 只有 project / default 两值）。
export function sourceNote(policy) {
  if (!policy) return ''
  if (policy.source === 'project') return `配置：${policy.config_path}`
  return '该工作区尚无 tools.json：不限制（全部内置工具都可用，MCP 工具按下面那一轴另算）'
}

/// 工具开关面板的可用状态。三态**必须分开**，它们的下一步动作各不相同：
///
/// - `ok`：当前会话有工作区 → 可读可写该项目的 `.coder/tools.json`；
/// - `no-session`：还没打开任何任务 → 没有「当前项目」这个目标，先开一个任务；
///   文案不得说成「工作区不存在」——那会让人去查磁盘，而他只是没开任务；
/// - `missing`：工作区目录已被删除/改名 → 该会话只读（判据见后端
///   `run_mode::RunMode::effective`），开关也读写不了：它要写的正是这个目录下的文件。
export function toolPanelState(hasSession, cwdMissing) {
  if (!hasSession) return 'no-session'
  return cwdMissing ? 'missing' : 'ok'
}

// ---------------- MCP 白名单（`.coder/tools.json` 的 `mcp` 段） ----------------
//
// 语义：`mcp.static` 为真时只有 `mcp.tools` 里的 MCP 工具可用；为假（默认）时已连接的 MCP 工具全可用。
// 与内置清单是**两条独立的轴**（一条管内置、一条管外部 MCP），互不影响。
// 默认（后端）是「不裁剪」= 已连接的 MCP 工具全部可用；要收窄就显式勾上静态白名单。

/// MCP 工具全名 → 所属 server 名（不是 MCP 工具全名时返回空串）。
///
/// 必须与后端 `mcp::split_full_name` **同一口径**：剥掉 `mcp__` 前缀后按**首个** `__` 切分，
/// 因此 server 名自身不能含 `__`，而工具名可以含。前端再切一次是因为「已配置但当前不可用」
/// 的名字只剩名字（server 字段是后端为**已连接**工具补的），要按 server 归类就得自己解析。
export function mcpServerOf(name) {
  const s = String(name ?? '')
  const prefix = 'mcp__'
  if (!s.startsWith(prefix)) return ''
  const rest = s.slice(prefix.length)
  const i = rest.indexOf('__')
  if (i <= 0 || i + 2 >= rest.length) return ''
  return rest.slice(0, i)
}

/// 工具全名 → 工具名部分（去掉 `mcp__<server>__`）。非 MCP 名返回原串。
export function mcpToolOf(name) {
  const s = String(name ?? '')
  const server = mcpServerOf(s)
  return server ? s.slice(('mcp__' + server + '__').length) : s
}

/// GET /api/tools/policy 的响应 + **当前草稿** → MCP 区块的展示模型。
///
/// 为什么草稿要同时给「开关位置」与「勾选清单」：两者都是用户随时可改的，界面必须跟着改，
/// 而不是等保存完再变。曾经只传了清单、开关仍读响应里的基线值，于是关掉开关后出现
/// **自相矛盾的一屏**：勾选框已置灰（说明「此刻不生效」），说明文字却还写着「静态白名单已开启」。
///
/// 为什么不可用的名单要就地推导（而不是直接用响应里的 `mcp_unavailable`）：服务端那一条是
/// 「**已保存**但当前不可用」的权威答案（供 API 消费者用），而界面需要的是「**草稿里**但当前
/// 不可用」——用户把某个不可用名字点掉后它就该消失，这个信息只有前端知道。
///
/// `groups` 只含**当前已连接**的工具（可勾选）。`unavailable` 必须原样展示并可单独移除：
/// 保存是整份覆盖，若不把它们带回来，用户在这个状态下按一次保存就会抹掉断连 server 的勾选。
export function mcpSectionModel(policy, draftChecked, draftStatic) {
  const staticOn = draftStatic === undefined
    ? policy?.mcp_static === true
    : !!draftStatic
  const available = (Array.isArray(policy?.mcp_available) ? policy.mcp_available : [])
    .filter((t) => t && typeof t.name === 'string' && t.name)
  const draft = draftChecked === undefined
    ? normalizeNames(policy?.mcp_enabled)
    : normalizeNames(draftChecked)
  const checked = new Set(draft)
  const availableNames = new Set(available.map((t) => t.name))

  const buckets = new Map()
  for (const t of available) {
    const server = t.server || mcpServerOf(t.name)
    if (!buckets.has(server)) buckets.set(server, [])
    buckets.get(server).push({
      name: t.name,
      tool: mcpToolOf(t.name),
      description: typeof t.description === 'string' ? t.description : '',
      enabled: checked.has(t.name),
    })
  }
  const groups = [...buckets.entries()]
    .map(([server, items]) => ({
      server,
      items: items.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0)),
    }))
    .sort((a, b) => (a.server < b.server ? -1 : a.server > b.server ? 1 : 0))

  const unavailable = draft
    .filter((n) => !availableNames.has(n))
    .map((name) => ({ name, server: mcpServerOf(name), tool: mcpToolOf(name) }))

  return {
    staticOn,
    groups,
    unavailable,
    // 已勾选但当前不可见的名字也计入「启用数」，否则界面上的数字与实际生效的清单不符
    checkedCount: checked.size,
    availableCount: available.length,
    summary: mcpSummaryText(staticOn, checked.size, available.length, unavailable.length),
  }
}

/// MCP 区块的状态说明。必须如实覆盖三种形态，且不能把「关掉静态」说成「安全」。
///
/// 前两种是**两种不同的“全可用”**：关掉静态 = 不收窄（开关没开），静态空清单 = 收窄到零。
/// 文案不得把两者混为一谈。
/// **纯文本**：它渲染在 `<p>` 里，`**粗体**` 与反引号会原样显示出来（不是 Markdown 容器）。
export function mcpSummaryText(staticOn, checkedCount, availableCount, unavailableCount) {
  if (!staticOn) {
    return '静态白名单已关闭（默认）：所有已连接的 MCP 工具都可用（下面的勾选会被忽略，' +
      '但会保留在配置文件里，重新开启时勾选不丢）。'
  }
  if (checkedCount === 0) {
    return '静态白名单已开启，且未启用任何 MCP 工具：模型看不到、也调不动任何 MCP 工具。'
  }
  return `静态白名单已开启：启用 ${checkedCount} 个 MCP 工具（当前已连接 ${availableCount} 个）` +
    `${unavailableCount > 0 ? `，其中 ${unavailableCount} 个当前不可用（server 未连接）` : ''}；` +
    '其余 MCP 工具既不下发也不能执行。'
}

/// 「已配置但当前不可用」的说明。要说清它为什么不可用、以及保存在即会发生什么。
export function mcpUnavailableNote(items) {
  const list = (Array.isArray(items) ? items : []).filter((x) => x && x.name)
  if (list.length === 0) return ''
  const servers = [...new Set(list.map((x) => x.server || '（无法识别 server）'))]
  return `${list.length} 个已启用的 MCP 工具当前不可用（所属 server 未连接：${servers.join('、')}）。` +
    '它们仍会保留在白名单里，server 连上后即生效；在这里保存不会丢掉它们。'
}

/// 勾选集合 → MCP 段 payload（`mcp_static` + `mcp_tools`）。
///
/// 传入的 `checked` 必须**包含**「已配置但当前不可用」的名字（调用方把它们并进草稿），
/// 否则保存会把它们抹掉——那是本功能最隐蔽的数据丢失路径。
export function mcpPayload(checked, staticOn) {
  return { mcp_static: !!staticOn, mcp_tools: normalizeNames(checked) }
}

/// MCP 轴是否有未保存改动（开关位置或清单任一变化）。
export function mcpHasChanges(policy, staticOn, checked) {
  const baseStatic = policy?.mcp_static === true
  if (baseStatic !== !!staticOn) return true
  const base = normalizeNames(policy?.mcp_enabled)
  const draft = normalizeNames(checked)
  return base.length !== draft.length || base.some((n, i) => n !== draft[i])
}

/// 某个 server 的「全选 / 清空」结果：只动这个 server 的工具，其它保持原样。
export function toggleServerChecked(checked, names, on) {
  const keep = normalizeNames(checked).filter((n) => !names.includes(n))
  return on ? normalizeNames([...keep, ...names]) : keep
}

/// 会话行/聊天区通用的「工作区已被删」说明。
///
/// 这句话要同时交代**事实**与**人的下一步**，因为「目录不存在」本身不足以让人知道
/// 该做什么（重开一个任务选目录？把目录恢复？还是在设置里改？）。
export function wsMissingNote(cwd) {
  const shown = String(cwd || '').trim()
  return `工作区目录不存在：${shown || '（路径为空）'}。本会话已按只读处理：不能写文件、不能执行命令` +
    `（它们的相对路径基准就是这个目录，目录没了之后任何写入都可能落到别处）。` +
    `请在电脑上恢复该目录，或新建一个任务重新选择工作区。`
}

/// 工具描述取第一句。
///
/// 描述是给模型看的长文（含用法、参数、注意事项），整段铺在清单里会把开关本身挤出视野。
export function briefDescription(text, max = 80) {
  const flat = String(text ?? '').replace(/\s+/g, ' ').trim()
  if (!flat) return ''
  let cut = flat.length
  const zh = flat.search(/[。！？]/)
  if (zh >= 0) {
    cut = zh + 1
  } else {
    const en = flat.search(/[!?]|\.(?=\s|$)/)
    if (en >= 0) cut = en + 1
  }
  let out = flat.slice(0, cut).trim()
  if (out.length > max) out = `${out.slice(0, max).replace(/\s+\S*$/, '')}…`
  return out
}

/// 取消勾选的即时影响。界面必须在这一刻说清后果：改动要到**下一轮任务**才生效，
/// 只靠试错发现等于让模型替用户做验收。
const REMOVAL_HINTS = {
  read_file: '取消 read_file：模型读不到任何文件内容，只能靠你把它要看的文字贴进对话',
  write_file: '取消 write_file：模型不能新建或覆盖文件，产出只能落在回复正文里',
  edit_file: '取消 edit_file：模型不能做定点修改，整份重写仍然可用（write_file）',
  list_dir: '取消 list_dir：模型看不到目录结构，无法自行定位文件',
  search_code: '取消 search_code：模型不能按内容搜索文件，只能整份读文件或改用命令分组里的 run_command',
  run_command: '取消 run_command：模型不能在前台执行命令；命令分组里的 run_background 等另算',
  run_background: '取消 run_background：模型不能启动后台进程，wait_task / get_task_output 也就无物可查',
  wait_task: '取消 wait_task：模型不能等待后台任务结束，只能反复读输出',
  get_task_output: '取消 get_task_output：模型看不到后台任务的输出',
  kill_task: '取消 kill_task：模型不能终止已启动的后台任务',
  use_skill: '取消 use_skill：技能目录不会被加载，技能类工作流不可用',
  spawn_subagent: '取消 spawn_subagent：模型不能派发子代理',
  mcp_reconnect: '取消 mcp_reconnect：模型不能重连失败的 MCP server（server 本身仍可在「MCP 服务器」分区操作）',
  ask_user_question: '取消 ask_user_question：模型不能再就偏好/取舍向你提问，遇到只有人能定的问题只能按自己的假设往下做（并在结论里说明假设）',
}

/// 未启用清单（协议工具恒开，因此勾选为空 ≠ 什么都不剩）。
export const EMPTY_SELECTION_HINT = '勾选集合为空：内置工具一个都不下发，模型只剩 update_plan / finish_task ' +
  '两个协议工具，没有任何实操能力（读写文件、搜索、执行命令都不行）'

/// 由「已保存 → 草稿」的差异得到要即时展示的取消影响文案（按名字稳定排序）。
export function removalWarnings(baseline, draft) {
  const kept = new Set(normalizeNames(draft))
  const removed = normalizeNames(baseline).filter((n) => !kept.has(n))
  const out = removed.map((n) => REMOVAL_HINTS[n] || `取消 ${n}：模型不能调用它`)
  if (kept.size === 0) out.push(EMPTY_SELECTION_HINT)
  return out
}

// ---------------- 配置文件的问题（读到就报，不让失效静默） ----------------
//
// 为什么必须有这一块：工具开关的失效方式大多是**静默**的。实测（2026-10-04）某个工作区
// 把 MCP 段写成数组 `"mcp": []`（另加一个未知键 `builtin`），旧后端整份反序列化失败 →
// 连写对的 `tools` 也一起不生效，而界面上只说「尚无配置，用内置最小默认」——
// 用户看到的就是「工具开关生效有问题」。现在后端按轴独立解析并把问题带出来，
// 这里把它渲染成可读的行。

/// 后端 `problems` 字段 → 界面要展示的行（空数组 = 一切正常，不占位置）。
///
/// 宽容处理两种异常形状：字段缺失（旧后端）与含空字段的条目——这类问题列表
/// 本身就是「出意外时的救命信息」，它自己出问题不能再把面板搞崩。
export function configProblemLines(problems) {
  return (Array.isArray(problems) ? problems : [])
    .map((p) => {
      if (!p || typeof p !== 'object') return String(p ?? '').trim()
      const field = String(p.field ?? '').trim()
      const detail = String(p.detail ?? '').trim()
      if (!field) return detail
      if (!detail) return field
      return `${field}：${detail}`
    })
    .filter(Boolean)
}

/// 问题列表的一句话抬头（空列表 → 空串，调用方据此不渲染）。
///
/// 必须点出「已改的部分照常生效」：用户看到「配置有问题」时最想知道的是
/// 「我刚才那次修改到底起作用了没有」。
export function configProblemTitle(problems) {
  const n = configProblemLines(problems).length
  if (n === 0) return ''
  return `配置文件有 ${n} 处问题（能读的部分已照常生效，下面列出被忽略/按默认处理的部分）`
}

/// 设置页「工具与能力」分区里单条目的标注。
///
/// 三种「不知道」必须区分开，它们的最坏后果都是误导：
/// - `policySource` 为空 = 本次没带 cwd、后端没标注 → **不出标记**（当成「全部可用」会让人
///   以为已经比对过开关，实际没比对过）；
/// - `gated === false` = 该工具不受开关管辖（协议工具 / 外部工具）→ 不出标记；
/// - 其余按 `enabled` 出「可用 / 未启用」。
export function toolGateMark(tool, policySource) {
  if (!policySource) return null
  if (!tool || tool.gated !== true) return null
  return tool.enabled === true ? 'on' : 'off'
}

/// 标注文案（null → 空串，调用方据此不渲染标记）。
export function gateMarkText(mark) {
  if (mark === 'on') return '可用'
  if (mark === 'off') return '未启用'
  return ''
}

/// 工具清单按来源拆分（内置 / MCP / 插件）。
///
/// 判据是后端 `GET /api/tools` 的三个数组各自打的标记位（`mcp` / `plugin`），
/// **不按名字前缀猜**：前缀是命名空间约定，而这里要回答的是「它由谁提供」，
/// 标记位才是权威（且它同时覆盖了「服务端把某类工具混进 tools 数组」的情形）。
/// 条目不是对象时**直接丢弃**：它进不了任何一组，若落进内置组，渲染层读 `t.name` 会抛错、
/// 整页白屏（而调用方只会看到一个「莫名其妙打不开的设置页」）。
/// 任何输入都必须返回三个数组——调用方直接 `.length` 与 `.map`，兜底缺失会让整页空白。
export function splitTools(tools) {
  const list = (Array.isArray(tools) ? tools : []).filter((t) => t && typeof t === 'object')
  return {
    builtin: list.filter((t) => !t.mcp && !t.plugin),
    mcp: list.filter((t) => t.mcp),
    plugin: list.filter((t) => t.plugin),
  }
}

/// 取要展示的错误文案。
///
/// 后端所有失败都是 `{ "error": "…" }`（`routes::respond::bad_request`），`api()` 已把它
/// 转成 `Error.message`；这里仍兜住「拿到裸响应体」与「只有 HTTP 状态码」两种形态——
/// 白名单保存失败必须说清是**哪个名字**被拒，只显示「400」等于没告诉用户改哪里。
export function errorMessage(e, fallback = '请求失败') {
  const raw = typeof e === 'string' ? e : (e?.error ?? e?.message)
  const text = typeof raw === 'string' ? raw.trim() : ''
  return text || fallback
}
