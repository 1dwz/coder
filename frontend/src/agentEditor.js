// 设置页「子代理」分区的纯逻辑（与渲染分离，便于单测）。
//
// 语义：每个类型对应 `<工作区>/.coder/agents/<name>.md`（项目级）或
// `<数据目录>/agents/<name>.md`（全局），整份覆盖写入。
// 字段：name / description / when_to_use / tools / instructions(正文)。
//
// **与 modeEditor.js 的差别（不要照搬那边的字段集）**：
//   - 子代理没有 read_only / external / lock / subagent_mode——那些是**运行模式**的维度；
//   - `tools` 只有两态：不限制（不写该键）与白名单（数组）。**没有 `[]`=全拒**：
//     它是给子代理看的**建议**，真门禁在运行模式；写空数组与不写效果相同，
//     多一种状态只会让「为什么这个类型没有工具建议」变成一个查不出来的问题。
//   - 内置类型**不可经界面/API 改写**（后端 400），判据是 `builtin` 标记。
//
// `normalizeNames` 从 `toolsCatalog.js` 导入再转出（本文件不再自带一份实现，理由见下方注释）。
import { normalizeNames } from './toolsCatalog.js'
// 作用域可编辑判据的唯一实现在 `scopeGroups.js`（子代理与模式两侧共用一份），这里只转出。
import { isEditableInScope } from './scopeGroups.js'

export { normalizeNames }

/// 子代理类型名校验：后端文件名约束（`agents::valid_name`：字母数字与 - _ . ，≤64 字节，**不得点开头**）。
///
/// 与模式名同口径（`modeEditor.js::validateModeName`）——两处都把它拼进文件路径，
/// 字符集不同就会出现「一个入口收、另一个入口拒」的错位。
///
/// **点开头的名字必须在前端也拦**：后端 `scan_dir` 跳过点开头的文件，因此 `.foo` 存下去
/// 也永远不会被加载（「保存成功但类型不见了」）。后端已经 400；前端不拦就会让用户先填完
/// 整个表单、点保存才拿到一个 400——而正确的时机是他在输入框里打字的时候。
export function validateAgentName(name) {
  const s = String(name || '').trim()
  if (!s) return '类型名不能为空'
  if (s.length > 64) return '类型名不得超过 64 字符'
  // `.` 与 `..` 也落在这里：它们同样以点开头，而这条文案说明了「为什么不能」
  // （旧文案只写「不能是 . 或 ..」，既没覆盖 `.foo`，也没给出理由）。
  if (s.startsWith('.')) return '类型名不能以 . 开头（这类文件会被扫描跳过，保存了也不会生效）'
  if (s.includes('/') || s.includes('\\') || s.includes(':') || s.includes('*') ||
      s.includes('?') || s.includes('"') || s.includes('<') || s.includes('>') ||
      s.includes('|') || s.includes('\n') || s.includes('\r')) {
    return '类型名不得包含路径分隔符或特殊字符（/ \\ : * ? " < > |）'
  }
  return ''
}

/// 服务端定义 → 可编辑草稿。
///
/// `tools` **两态**（与模式的三态不同）：空 = 不限制；非空 = 白名单。
/// 它是**真门禁**（子代理的 `run_exec` 按它裁剪），因此草稿必须原样保留它——
/// 漏掉就等于每次保存都把白名单清空，静默把子代理放开成「什么都能调」。
export function agentDraft(agent) {
  const tools = Array.isArray(agent?.tools) ? agent.tools : []
  return {
    name: String(agent?.name || ''),
    description: String(agent?.description || ''),
    whenToUse: String(agent?.when_to_use || ''),
    tools: [...tools],
    instructions: String(agent?.instructions || ''),
  }
}

/// 草稿 → PUT payload。
///
/// `tools` 空数组原样送出（后端把空数组渲染成「不写 tools 行」= 不限制）；
/// 不送 `null`：子代理侧没有「全拒」语义，`null` 与 `[]` 在这里是同一件事。
export function agentPayload(draft) {
  return {
    description: String(draft?.description || ''),
    when_to_use: String(draft?.whenToUse || ''),
    tools: normalizeNames(draft?.tools),
    instructions: String(draft?.instructions || ''),
  }
}

/// 以**现有类型为模板**建一份新草稿（「照 `explore` 改个只读变体」）。
///
/// 内置类型**只读但可复制**——这正是这条入口最主要的用途：它们是最有参考价值的样板
/// （内置只读类型的 `tools` 恰好就是「只读」该怎么写），而此前想基于它们改一份，
/// 只能手抄指令正文与工具名单。
///
/// 复制什么、不复制什么：
/// - **复制行为字段**：`instructions`（该类型的系统指令主体）与 `tools`（真门禁的名单）；
/// - **不复制 `description` 与 `when_to_use`**：它们是**选型依据**（注入主代理的类型清单里，
///   是模型决定「用哪个类型」的全部信息）。照抄会让两个类型在清单里长得一模一样，
///   模型无从区分，而用户也看不出哪个才是变体。
///
/// 子代理的清单（`GET /api/agents`）**本身就带 `instructions`**，因此这里不需要再取详情
/// ——与模式侧不同（模式的清单刻意不含正文，见 `modeDraftFrom`）。
export function agentDraftFrom(template, name) {
  const base = agentDraft(template || {})
  return {
    ...base,
    name: String(name || ''),
    description: '',
    whenToUse: '',
    tools: [...base.tools],
  }
}

/// 工具白名单的**两态**（与 `modeEditor.js` 的三态区分开：这里没有「全拒」）。
/// `'all'` = 不限制；`'list'` = 按勾选收窄。
export function agentToolsMode(draft) {
  return Array.isArray(draft?.tools) && draft.tools.length > 0 ? 'list' : 'all'
}

/// 名字数组归一的唯一实现在 `toolsCatalog.js`（本文件只转出，不再自带副本）。
/// 三份逐字节相同的副本曾同时存在于 `toolsCatalog.js` / `modeEditor.js` / 本文件，
/// 而 10 行**短于** `dupfind.ps1` 的默认窗口（12 行），扫描看不见。

/// 基线 vs 草稿 是否有改动。无基线返回 false（与 `modeDirty` 同约定）。
export function agentDirty(baseline, draft) {
  if (!baseline) return false
  if (String(baseline.description || '') !== String(draft?.description || '')) return true
  if (String(baseline.when_to_use || '') !== String(draft?.whenToUse || '')) return true
  if (String(baseline.instructions || '') !== String(draft?.instructions || '')) return true
  const a = normalizeNames(baseline.tools)
  const b = normalizeNames(draft?.tools)
  if (a.length !== b.length) return true
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return true
  }
  return false
}

/// 该类型是否**可编辑/可保存**：内置类型只读（定义由宿主代码声明，不得从界面改写）。
///
/// 判据是 `builtin` 标记（**不是** `source`）：与模式侧同一条理由——手写一份
/// `<内置名>.md` 后 `source` 会变，但那条类型**依然是内置类型**，界面仍不得给编辑入口
/// （后端 PUT 也会 400，否则界面亮着按钮、一点就报错）。
/// 缺 `builtin` 字段（老服务端 / 测试对象）时按「可编辑」处理，避免整块界面突然只读。
export function canEditAgent(agent) {
  if (!agent) return false
  return agent.builtin !== true
}

/// 该类型是否允许删除：有**文件载体**的都能删（项目级或全局）。
/// 内置类型无文件不能删；`file` 由服务端按生效层给出，因此以它为准。
export function canDeleteAgent(agent) {
  if (!agent) return false
  if (agent.builtin === true && !agent.file) return false
  return agent.source === 'workspace' || agent.source === 'global'
}

/// 定义来源层级 → 其所在作用域（与模式侧 `scopeOfSource` 同一映射）。
/// 后端 `workspace` 是项目级的历史字面值，这里收敛到一处。
export function scopeOfAgentSource(source) {
  return source === 'global' ? 'global' : 'project'
}

/// 某条类型是否可在**某一作用域**下编辑/删除（即该层是否有文件）。
///
/// 只看「此刻生效的定义来自哪一层」：`source` 是 `global` 就只能在全局层删/改
/// （项目级那条文件根本不存在），反之亦然。内置（无文件）哪一层都不能改。
///
/// **唯一实现在 `scopeGroups.js::isEditableInScope`**（与模式侧共用）：两份逐字相同的实现
/// 曾同时存在，改一处漏一处就会让两个分区的可用性不一致。
export const agentEditableInScope = isEditableInScope

/// 面板三态：ok / no-session / missing（与模式分区同守卫文案）。
export function agentPanelState(hasSession, cwdMissing) {
  if (!hasSession) return 'no-session'
  return cwdMissing ? 'missing' : 'ok'
}

/// 指令正文最大字节数：后端校验 32 KiB（`agents::PER_AGENT_PROMPT_MAX_BYTES`），前端先拦。
export const INSTRUCTIONS_MAX_BYTES = 32 * 1024

/// 计算文本的 UTF-8 字节数。
export function instructionsBytes(text) {
  return new Blob([String(text || '')]).size
}

/// 指令正文是否超长。
export function instructionsTooLong(text) {
  return instructionsBytes(text) > INSTRUCTIONS_MAX_BYTES
}

/// 指令正文是否为空（trim 后）：后端会 400——空正文的定义读回时会被解析侧跳过，
/// 存下去等于「存了个看不见的类型」。
export function instructionsEmpty(text) {
  return !String(text || '').trim()
}

/// 工具建议摘要：一句话说明该类型的工具范围。
///
/// 措辞必须是「白名单」而不是「建议」：它现在是**真门禁**（子代理实际能用哪些工具由它裁剪）。
/// 说成「建议」会让用户以为「不写 = 全开放」是安全的默认，而事实是
/// 「不写 = 不限制」——两者的区别正是这个字段值不值得配的原因。
export function agentToolsSummary(agent) {
  const tools = Array.isArray(agent?.tools) ? agent.tools : []
  if (tools.length === 0) return '不限制（该类型的子代理可用全部工具）'
  return `白名单（${tools.length} 项）：${tools.join(' / ')}`
}

/// 某条类型在界面上的来源徽标文案（与模式清单同三态）。
export function agentSourceLabel(agent) {
  if (!agent) return ''
  if (agent.source === 'workspace') return '项目'
  if (agent.source === 'global') return '全局'
  if (agent.builtin === true && !agent.file) return '内置'
  return '内置·已覆盖'
}
