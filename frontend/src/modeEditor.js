// 设置页「模式」分区的纯逻辑（与渲染分离，便于单测）。
//
// 语义：每个模式对应一个**容器目录** `<层>/modes/<模式名>/`，里面放
// `mode.md`（定义）与 `skills/`（专属技能，可选）。整份覆盖写入。
// 字段：description / read_only / external / skills / lock / tools / prompt。
// tools 三态：null = 不限制（全部内置工具可用）；[] = 白名单为空（全拒，只剩协议工具）；
// 非空数组 = 显式勾选的白名单。
// skills 三态：'all'（缺省，全局 + 模式专属）/ 'none'（一个都不加载）/ 名字数组（只这些）。
//
// `normalizeNames` 从 `toolsCatalog.js` 导入再转出（本文件不再自带一份实现，理由见下方注释）。
// 作用域可编辑判据的唯一实现在 `scopeGroups.js`（模式与子代理两侧共用一份），这里只转出。
import { normalizeNames, isExternalToolName } from './toolsCatalog.js'
import { nameShapeError } from './definitionNames.js'
import { isEditableInScope } from './scopeGroups.js'

export { normalizeNames }

/// 模式名校验：后端 `modes::valid_name` 的约束——**白名单**字符集
/// （字母数字与 `-` `_` `.`）、≤64 字符。
///
/// 形状部分（空 / 长度 / 字符集）走 `definitionNames.js::nameShapeError`——与子代理侧
/// 共用同一份实现（两处后端函数的字符集那一段逐字相同）。
///
/// ⚠️ 后端**允许**点开头的模式名（`modes::scan_dir` 不跳点开头的文件，实测
/// `PUT /api/modes/.foo` → 200），这是它与子代理的**有意差异**（各自的扫描器不同），
/// 不要「顺手统一」——统一成禁止会把一个后端支持的名字挡在界面之外。
/// 唯独 `.` 与 `..` 必须拦：模式名现在是磁盘上的**目录名**（容器布局），
/// 这两个名字会让容器建不出来。
///
/// ⚠️ 这条校验是**白名单**：空格与中文都会被后端拒绝（实测 `PUT /api/modes/中文模式` → 400）。
/// 不要退回「拒绝 `/ \ : * ? " < > |`」的黑名单写法——那会放行一多半后端不收的名字。
export function validateModeName(name) {
  const s = String(name ?? '').trim()
  const shape = nameShapeError('模式名', s)
  if (shape) return shape
  if (s === '.' || s === '..') return '模式名不能是 . 或 ..'
  return ''
}

/// 服务端 `skills` 字段 → 草稿三态。
///
/// 服务端口径：`'all'` / `'none'` / 名字数组（见后端 `ModeSkills::to_json`）。
/// **无法识别的取值一律按 `'all'`**（缺省语义）——与后端「写坏的 `skills` 键按 all 处理」同向：
/// 界面把一份写坏的定义显示成「全部」比显示成「不加载」安全得多（后者会让用户以为
/// 技能被关掉了，而实际它们仍会被加载）。
export function skillsDraft(raw) {
  if (Array.isArray(raw)) return { skillsMode: 'only', skills: normalizeNames(raw) }
  if (String(raw) === 'none') return { skillsMode: 'none', skills: [] }
  return { skillsMode: 'all', skills: [] }
}

/// 服务端模式定义 → 可编辑草稿。
/// 关键规则：`tools: []` 必须映成 'list'，绝不能当成「不限制」。
export function modeDraft(mode) {
  const tools = Array.isArray(mode?.tools) ? mode.tools : null
  const sk = skillsDraft(mode?.skills)
  return {
    name: String(mode?.name || ''),
    description: String(mode?.description || ''),
    read_only: !!mode?.read_only,
    external: mode?.external !== undefined ? !!mode.external : true,
    lock: !!mode?.lock,
    toolsMode: tools === null ? 'all' : 'list',
    tools: Array.isArray(tools) ? [...tools] : [],
    skillsMode: sk.skillsMode,
    skills: [...sk.skills],
    prompt: String(mode?.prompt || ''),
  }
}

/// 草稿 → PUT payload。
///
/// 规则：`all` → `skills: 'all'`；`none` → `'none'`；`only` → 数组。
/// 后端把 `all`（以及 `null`）都当成「不写 `skills:` 行」，因此显式送 `'all'` 是安全的：
/// 它是**缺省值本身**，不是一种会被写进文件的状态。
export function modePayload(draft) {
  const toolsMode = draft?.toolsMode === 'list' ? 'list' : 'all'
  const mode = draft?.skillsMode === 'none'
    ? 'none'
    : draft?.skillsMode === 'only'
      ? 'only'
      : 'all'
  return {
    description: String(draft?.description || ''),
    read_only: !!draft?.read_only,
    external: !!draft?.external,
    lock: !!draft?.lock,
    tools: toolsMode === 'all' ? null : normalizeNames(draft?.tools),
    skills: mode === 'all' ? 'all' : mode === 'none' ? 'none' : normalizeNames(draft?.skills),
    prompt: String(draft?.prompt || ''),
  }
}

/// 名字数组归一。
///
/// 同一段 10 行的实现曾在 `toolsCatalog.js` / 本文件 / `agentEditor.js` 各存一份且逐字节相同。
/// 10 行**短于** `dupfind.ps1` 的默认窗口（12 行），所以「跨位置重复块」扫描看不见它——
/// 唯一能拦住这种多份副本的是同源导入。改这里之前先看 `toolsCatalog.js` 那一份。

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
  // skills 三态比较：`'all'` / `'none'` / 名字数组（顺序不算改动，与 tools 同口径）。
  // `skillsMode` 未定义时按「跟随基线」处理——理由与下面 `toolsMode` 那段完全相同。
  const aSkills = skillsDraft(baseline?.skills)
  const bSkills = draft?.skillsMode === undefined
    ? aSkills
    : skillsDraft(
        draft.skillsMode === 'none'
          ? 'none'
          : draft.skillsMode === 'only'
            ? normalizeNames(Array.isArray(draft?.skills) ? draft.skills : [])
            : 'all'
      )
  if (aSkills.skillsMode !== bSkills.skillsMode) return true
  if (aSkills.skills.length !== bSkills.skills.length) return true
  for (let i = 0; i < aSkills.skills.length; i++) {
    if (aSkills.skills[i] !== bSkills.skills[i]) return true
  }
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
  return false
}

/// 工具白名单项的三种形态（**与后端 `routes/modes_admin::validate_tools` 同口径**）。
///
/// - `external`：完整的外部工具全名（`mcp__github__list_issues`）；
/// - `wildcard`：外部来源前缀通配（`mcp__github__*` / `mcp__*`）——见 `isWildcardEntry`；
/// - `builtin`：内置 / 协议工具名（其余一切，由后端精确校验）。
///
/// 前缀判据走 `toolsCatalog.js::isExternalToolName`（**唯一实现**，与后端 TOOL_PREFIX 同源）；
/// 此处不再内联字面量——那是第三份副本，改前缀时必漏。
export function classifyEntry(name) {
  const n = String(name || '').trim()
  if (isWildcardEntry(n)) return 'wildcard'
  return isExternalToolName(n) ? 'external' : 'builtin'
}

/// 通配后缀（与后端 `tools::restriction::WILDCARD_SUFFIX` 同一字符）。
export const WILDCARD_SUFFIX = '*'

/// 是否为「外部来源前缀通配」项：末尾一个 `*`，前缀是外部命名空间前缀打头且非空。
///
/// **必须与后端 `wildcard_prefix` 判据一致**：前端放行而后端 400，用户会拿到一个
/// 「按钮亮着、一点就报错」的界面；反过来（后端收下、前端不认）会让读回的定义在编辑器里
/// 显示成一条看不懂的普通工具名，用户一保存就把它当内置名送回去 → 400。
///
/// 收紧点（与后端一一对应）：不给内置工具开通配（`read_*` 无表达力增益）、
/// 不许 `*` 在中间（语义不唯一）、不许纯 `*`（表达「不限制」要用 `tools: null`）。
export function isWildcardEntry(name) {
  const n = String(name || '').trim()
  if (!n.endsWith(WILDCARD_SUFFIX)) return false
  const prefix = n.slice(0, -1)
  if (!prefix || prefix.includes(WILDCARD_SUFFIX)) return false
  return isExternalToolName(prefix)
}

/// 通配项的前缀（无 `*`）；非通配项返回 `''`。
export function wildcardPrefix(name) {
  return isWildcardEntry(name) ? String(name).trim().slice(0, -1) : ''
}

/// 某个工具全名是否被「精确项 + 通配项」这条白名单覆盖。
///
/// 与后端 `ToolRestriction::permits` 的 allow 侧同一语义（`*` 只做前缀匹配）。
/// 前端用它给清单项打「已放行」标记——**不能**简化成 `list.includes(name)`：
/// 那样在写着 `mcp__*` 的模式里，整个清单都会显示成「未启用」，而它们实际全部可用。
export function entryCovers(name, list) {
  const n = String(name || '').trim()
  const arr = Array.isArray(list) ? list : []
  for (const raw of arr) {
    const p = String(raw || '').trim()
    if (!p) continue
    if (isWildcardEntry(p)) {
      if (n.startsWith(wildcardPrefix(p))) return true
    } else if (p === n) {
      return true
    }
  }
  return false
}

/// 清单一组条目的**整组切换值**：把 `names` 全部加入 / 全部移出 `list`。
///
/// 供「勾选整个 MCP server」使用：把该 server 下**当前清单里的工具逐条列出**，
/// 而不是写一条 `mcp__server__*`——前者用户在编辑器里看得见每一条，后者是一个需要
/// 记住语法的抽象。通配留给「这个 server 的工具以后还会增删」的场景，由用户显式选择。
export function toggleAll(list, names, on) {
  const next = new Set(normalizeNames(Array.isArray(list) ? list : []))
  for (const raw of Array.isArray(names) ? names : []) {
    const n = String(raw || '').trim()
    if (!n) continue
    if (on) next.add(n)
    else next.delete(n)
  }
  return [...next].sort()
}

/// 白名单里被勾选的**具体工具名**（去掉通配项）。
export function concreteEntries(list) {
  return normalizeNames(Array.isArray(list) ? list : []).filter((n) => !isWildcardEntry(n))
}

/// 白名单里的通配项（去重排序）。
export function wildcardEntries(list) {
  return normalizeNames(Array.isArray(list) ? list : []).filter(isWildcardEntry)
}

/// 模式摘要文案：一句话说明该模式的工具裁剪状态。
///
/// 通配项**单独计数**：「白名单：已启用 3 项」在一个还写着 `mcp__*` 的模式上是**误导**——
/// 用户会以为外部工具全被挡住了，而实际整个来源都放行。故 `wildcards` 非空时如实追加一句。
export function toolsSummary(mode, wildcards = []) {
  const tools = mode?.tools
  const wild = (Array.isArray(wildcards) ? wildcards : []).filter(Boolean)
  const tail = wild.length ? `；另有 ${wild.length} 条外部来源通配：${wild.join('、')}` : ''
  if (tools === null || tools === undefined) {
    return `不限制：全部内置工具可用${tail}`
  }
  if (Array.isArray(tools)) {
    if (tools.length === 0) {
      return `白名单为空：仅保留 update_plan / finish_task 两个协议工具，无任何实操能力${tail}`
    }
    return `白名单：已列出 ${tools.length} 项${tail}`
  }
  return ''
}

/// 模式面板三态：ok / no-session / missing。
/// 与旧工具开关面板同守卫文案，保持界面体验一致。
export function modePanelState(hasSession, cwdMissing) {
  if (!hasSession) return 'no-session'
  return cwdMissing ? 'missing' : 'ok'
}

/// 该模式是否允许删除：有**文件载体**的模式均可删——项目级（`workspace`）或全局（`global`）。
/// 内置模式无文件不能删（`builtin` 且无 file）。`file` 字段由服务端按生效层给出，故以它为准。
export function canDelete(mode) {
  return mode?.source === 'workspace' || mode?.source === 'global'
}

/// 模式定义的作用域（层级）：`'project'`（项目级，写 `<cwd>/.coder/modes/`）或
/// `'global'`（全局，写 `<数据目录>/modes/`，所有工作区共用）。
///
/// 与后端 `source` 字面值的映射：后端用 `workspace` 表示项目级（历史字面值），本函数把两套
/// 口径收敛到一处，避免「前端一个词、后端另一个词」各自判一半。
export function scopeOfSource(source) {
  return source === 'global' ? 'global' : 'project'
}

/// 某条模式是否可在**某一作用域**下编辑/删除（即该层是否有文件）。
///
/// 判据只看「这条此刻生效的定义来自哪一层」：`source` 是 `global` 就只能在全局层删/改
/// （项目级那条文件根本不存在），反之亦然。内置（无文件）哪一层都不能改。
///
/// **唯一实现在 `scopeGroups.js::isEditableInScope`**（与子代理侧共用）：两份逐字相同的实现
/// 曾同时住在两处，改一处漏一处就会出现「同一件事在一个分区能存、在另一个分区按钮是灰的」。
export const editableInScope = isEditableInScope

/// 该模式是否**可编辑/可保存**：内置模式只读（定义由宿主代码声明，不得从界面改写）。
///
/// 判据是 `builtin` 标记（服务端下发，与「当前来源是 workspace/global 还是 builtin」无关）：
/// 手写一份 `<内置名>.md` 后 `source` 变成对应层级，但那条模式**依然是内置模式**，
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

/// 以**现有模式为模板**建一份新草稿（「照 X 改个变体」）。
///
/// 复制什么、不复制什么，是这条用途的关键：
/// - **复制行为字段**：`tools`（三态，含通配项）、`skills`（三态）、`prompt`、`read_only`、
///   `external`、`lock` —— 「照它改个变体」想复用的正是这些；
/// - **不复制 `description`**：它决定这个模式在清单与选择器里长什么样。照抄会让两个模式
///   互相难以区分（用户自己也分不清哪个是变体），必须重写。
///
/// 专属技能**不在复制范围内**（它们是磁盘上的目录，不在定义文件里）：变体开局只有自己的
/// 容器，`skills/` 需要用户自己建。界面必须如实说明这一点，否则用户会以为技能被复制过来了。
///
/// `template` 必须是**详情**（含 `prompt` 正文）：清单（`GET /api/modes`）刻意不返回正文，
/// 只给 `has_prompt`，拿清单当模板会得到一个「正文被静默清空」的副本。
/// 传入 `null` 相当于从零新建（与 `modeDraft({name})` 同结果）。
export function modeDraftFrom(template, name) {
  const base = modeDraft(template || {})
  return {
    ...base,
    name: String(name || ''),
    description: '',
    tools: [...base.tools],
    skills: [...base.skills],
  }
}

// 生效预览的消费侧纯逻辑（`flattenSources` / `entryReachability` / `unreachableEntries` /
// `effectiveSummary` / `universeOf`）已迁到 **`toolPreview.js`**：模式与子代理类型两个端点
// 共用同一份判据，两份必然漂移。这里不再转发它们——转发层会让 `import` 来源出现两个入口，
// 而「从哪导入」这件事一旦不唯一，下一个人就会照就近的那个抄。

/// `GET /api/modes` 响应 → 界面要渲染的条目数组。
///
/// 把 `covered` 与 `modes` **合并**是一条有意为之的规则，不是顺手拼接：
///
/// - `modes` 是**层叠去重**的结果（项目级覆盖全局、两者都覆盖内置），一个名字只出现一次；
/// - `covered` 是被压住的那些同名定义。它们**仍在磁盘上**，仍能按 `scope` 精准寻址与删除，
///   却不在层叠结果里——不列出来的后果是用户**不知道它存在**（也就不会去删它），
///   而它会在别的 cwd 里突然又生效。
///
/// 因此两处消费点都走本函数（列表刷新与 PUT/DELETE 回填），不得各写一遍 `r.modes`：
/// 回填处若漏了 `covered`，症状是**保存一次之后那些行从界面上消失**（磁盘上还在）。
///
/// 取不到 `covered`（旧后端、字段缺失）时按空数组处理——不是错误，只是少显示几条。
export function modesPayloadRows(payload) {
  const live = Array.isArray(payload?.modes) ? payload.modes : []
  const covered = Array.isArray(payload?.covered) ? payload.covered : []
  return [...live, ...covered]
}
