// 设置页「模式」分区的纯逻辑（与渲染分离，便于单测）。
//
// 语义：每个模式对应 <工作区>/.coder/modes/<name>.md，整份覆盖写入。
// 字段：description / read_only / external / lock / tools / prompt。
// tools 三态：null = 不限制（全部内置工具可用）；[] = 白名单为空（全拒，只剩协议工具）；
// 非空数组 = 显式勾选的白名单。

/// 模式名校验：后端文件名约束，不得为空、含路径分隔符/点前缀/特殊字符。
export function validateModeName(name) {
  const s = String(name || '').trim()
  if (!s) return '模式名不能为空'
  if (s.length > 64) return '模式名不得超过 64 字符'
  if (s === '.' || s === '..') return '模式名不能是 . 或 ..'
  if (s.includes('/') || s.includes('\\') || s.includes(':') || s.includes('*') ||
      s.includes('?') || s.includes('"') || s.includes('<') || s.includes('>') ||
      s.includes('|') || s.includes('\n') || s.includes('\r')) {
    return '模式名不得包含路径分隔符或特殊字符（/ \\ : * ? " < > |）'
  }
  return ''
}

/// 服务端模式定义 → 可编辑草稿。
/// 关键规则：`tools: []` 必须映成 'list'，绝不能当成「不限制」。
/// `subagent_mode` 也必须带进草稿：设置页保存是**整份覆盖**，草稿里没有它就等于
/// 每次保存都把该字段抹掉——而编排者的「子代理跑 default」正是靠它，抹掉即把那套只读
/// roster 重新按到子代理头上（静默回归，见 `.coder/memory/模式设置与工具白名单.md`）。
export function modeDraft(mode) {
  const tools = Array.isArray(mode?.tools) ? mode.tools : null
  return {
    name: String(mode?.name || ''),
    description: String(mode?.description || ''),
    read_only: !!mode?.read_only,
    external: mode?.external !== undefined ? !!mode.external : true,
    lock: !!mode?.lock,
    toolsMode: tools === null ? 'all' : 'list',
    tools: Array.isArray(tools) ? [...tools] : [],
    prompt: String(mode?.prompt || ''),
    // `null` / 缺字段 = 继承（不写该行）；空串归一成 `''` 也当作继承。
    subagentMode: typeof mode?.subagent_mode === 'string' ? mode.subagent_mode.trim() : '',
  }
}

/// 草稿 → PUT payload。
/// 规则：all → tools: null；list → 数组（含空数组）。
/// `subagentMode` 为空串时送 `null`（= 继承），不得漏送整个字段：后端把「字段缺失」与「null」
/// 都当继承处理，但显式送出能防住「将来后端给二者分道」这种改动。
export function modePayload(draft) {
  const toolsMode = draft?.toolsMode === 'list' ? 'list' : 'all'
  const sub = String(draft?.subagentMode || '').trim()
  return {
    description: String(draft?.description || ''),
    read_only: !!draft?.read_only,
    external: !!draft?.external,
    lock: !!draft?.lock,
    tools: toolsMode === 'all' ? null : normalizeNames(draft?.tools),
    prompt: String(draft?.prompt || ''),
    subagent_mode: sub && sub !== 'inherit' ? sub : null,
  }
}

/// 名字数组归一：去空白、丢空项、去重、排序。
/// 排序是为了让「勾选集合」成为可直接比较的值，后端落盘也按排序写。
export function normalizeNames(list) {
  const arr = Array.isArray(list) ? list : []
  const seen = new Set()
  for (const raw of arr) {
    const n = typeof raw === 'string' ? raw.trim() : ''
    if (n) seen.add(n)
  }
  return [...seen].sort()
}

/// 基线 vs 草稿 是否有改动。
/// 关键规则：`[]` ≠ `null`；顺序不算改动；无基线返回 false。
export function modeDirty(baseline, draft) {
  if (!baseline) return false
  // 基线 tools 字段先归一化排序，乱序数组不算改动
  const aToolsRaw = baseline?.tools
  const aTools = aToolsRaw === null || aToolsRaw === undefined
    ? null
    : normalizeNames(Array.isArray(aToolsRaw) ? aToolsRaw : [])
  // 草稿 tools 字段归一化排序：直接读 draft.toolsMode，不经过 modePayload。
  //
  // `toolsMode` **未定义**时按「跟随基线」处理，不得当成 `'list'`：草稿缺该键（未经过
  // `modeDraft` 造的草稿、或子集草稿）时把它当空白名单，会让「没改任何东西」报成有改动
  // （实测：`{description:'d'}` 对 `{description:'d', tools:null}` 会返回 true）。
  const bTools = draft?.toolsMode === undefined
    ? (aToolsRaw === null || aToolsRaw === undefined
        ? null
        : normalizeNames(Array.isArray(aToolsRaw) ? aToolsRaw : []))
    : draft.toolsMode === 'all'
      ? null
      : normalizeNames(Array.isArray(draft?.tools) ? draft.tools : [])
  if (String(baseline.description || '') !== String(draft.description || '')) return true
  if (!!baseline.read_only !== !!draft.read_only) return true
  if (!!baseline.external !== !!draft.external) return true
  if (!!baseline.lock !== !!draft.lock) return true
  // tools 字段比较：null vs 空数组 是不同的
  if (aTools === null && bTools === null) {
    // 都为 null，相等
  } else if (aTools === null || bTools === null) {
    // 一个 null 一个非 null，不等
    return true
  } else {
    // normalizeNames 已经返回排序后的数组，直接比较即可
    // 测试用例：baseline.tools = ['b','a'], draft.tools = ['a','b'] → 归一化后都是 ['a','b']，返回 false
    if (aTools.length !== bTools.length) return true
    // 两边都是排序后的数组，直接逐元素比较
    for (let i = 0; i < aTools.length; i++) {
      if (aTools[i] !== bTools[i]) return true
    }
  }
  if (String(baseline.prompt || '') !== String(draft.prompt || '')) return true
  // `subagent_mode`：编辑它必须算改动，否则「改了子代理模式」的保存按钮不亮。
  // 归一化：`inherit` / 缺字段 / 空串 都是「继承」，三者等价（后端也这么看）。
  const normSub = (v) => {
    const s = String(v || '').trim()
    return !s || s === 'inherit' ? '' : s
  }
  if (normSub(baseline.subagent_mode) !== normSub(draft.subagentMode)) return true
  return false
}

/// 模式摘要文案：一句话说明该模式的工具裁剪状态。
export function toolsSummary(mode) {
  const tools = mode?.tools
  if (tools === null || tools === undefined) {
    return '不限制：全部内置工具可用'
  }
  if (Array.isArray(tools)) {
    if (tools.length === 0) {
      return '白名单为空：仅保留 update_plan / finish_task 两个协议工具，无任何实操能力'
    }
    return `白名单：已启用 ${tools.length} 个内置工具`
  }
  return ''
}

/// 模式面板三态：ok / no-session / missing。
/// 与旧工具开关面板同守卫文案，保持界面体验一致。
export function modePanelState(hasSession, cwdMissing) {
  if (!hasSession) return 'no-session'
  return cwdMissing ? 'missing' : 'ok'
}

/// 该模式是否允许删除：仅 source === 'workspace' 的自定义模式可删，内置模式无文件不能删。
export function canDelete(mode) {
  return mode?.source === 'workspace'
}

/// 该模式是否**可编辑/可保存**：内置模式只读（定义由宿主代码声明，不得从界面改写）。
///
/// 判据是 `builtin` 标记（服务端下发，与「当前来源是 workspace 还是 builtin」无关）：
/// 工作区手写一份 `<内置名>.md` 后 `source` 变成 `workspace`，但那条模式**依然是内置模式**，
/// 界面仍不得提供编辑入口（后端 `PUT` 也会 400）。
/// 缺 `builtin` 字段（老服务端 / 造出来的测试对象）时按「可编辑」处理，
/// 避免整块界面突然变成只读。
export function canEdit(mode) {
  if (!mode) return false
  return mode.builtin !== true
}

/// prompt 最大字节数：后端校验 32 KiB，前端先拦。
export const PROMPT_MAX_BYTES = 32 * 1024

/// 计算 prompt 文本的 UTF-8 字节数。
export function promptBytes(text) {
  return new Blob([String(text || '')]).size
}

/// prompt 是否超长。
export function promptTooLong(text) {
  return promptBytes(text) > PROMPT_MAX_BYTES
}
