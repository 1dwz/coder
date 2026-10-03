// 项目级工具开关的纯逻辑（与渲染分离，便于单测）。
//
// 语义只有一个：`.coder/tools.json` 里的数组是该项目**启用的内置工具全集**（白名单）。
// 这里不出现「禁用清单」「总开关」「模式」这些旧概念——它们曾让界面与后端各有一份
// 相反的解释（见 crates/app/src/tool_policy.rs 模块文档第 1 条）。
//
// 目标工作区**恒为当前会话的工作区**（后端已删除「聚合工作区 + 选择器」那一层，见
// crates/app/src/routes/tool_switch.rs）。因此这里不再有「挑哪个项目」的函数：
// 挑选本身就是那个已被删掉的缺陷——它让「改哪个项目」变成一个可以忘记的状态。

/// 状态圆点的类名：只有**已标注**时才允许出现「可用」的绿点。
///
/// 圆点是这张卡上最强的视觉信号。未标注时给绿点，等于用图形宣称「这个工具能调用」，
/// 而默认白名单只放行三个工具——同一段文案里刚说了「不代表模型当前能不能调用它」。
export function gateDotClass(mark) {
  if (mark === 'off') return 'dot off'
  if (mark === 'on') return 'dot ok'
  return 'dot'
}

/// 分组显示顺序（分组名与后端 `tool_policy::group_of` 逐字一致）。
export const GROUP_ORDER = ['文件', '命令', '扩展能力']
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

/// 勾选集合 → PUT payload（白名单：只含勾选的名字）。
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
  return '该工作区尚无 tools.json，当前为默认三个工具'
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
  run_command: '取消 run_command：模型不能在前台执行命令；命令分组里的 run_background 等另算',
  run_background: '取消 run_background：模型不能启动后台进程，wait_task / get_task_output 也就无物可查',
  wait_task: '取消 wait_task：模型不能等待后台任务结束，只能反复读输出',
  get_task_output: '取消 get_task_output：模型看不到后台任务的输出',
  kill_task: '取消 kill_task：模型不能终止已启动的后台任务',
  use_skill: '取消 use_skill：技能目录不会被加载，技能类工作流不可用',
  spawn_subagent: '取消 spawn_subagent：模型不能派发子代理',
  mcp_reconnect: '取消 mcp_reconnect：模型不能重连失败的 MCP server（server 本身仍可在「MCP 服务器」分区操作）',
}

/// 未启用清单（协议工具恒开，因此勾选为空 ≠ 什么都不剩）。
export const EMPTY_SELECTION_HINT = '勾选集合为空：内置工具一个都不下发，模型只剩 update_plan / finish_task ' +
  '两个协议工具，没有任何实操能力（读写文件与执行命令都不行）'

/// 由「已保存 → 草稿」的差异得到要即时展示的取消影响文案（按名字稳定排序）。
export function removalWarnings(baseline, draft) {
  const kept = new Set(normalizeNames(draft))
  const removed = normalizeNames(baseline).filter((n) => !kept.has(n))
  const out = removed.map((n) => REMOVAL_HINTS[n] || `取消 ${n}：模型不能调用它`)
  if (kept.size === 0) out.push(EMPTY_SELECTION_HINT)
  return out
}

/// 工具查看弹窗里单条目的标注。
///
/// 三种「不知道」必须区分开，它们的最坏后果都是误导：
/// - `policySource` 为空 = 本次没带 cwd、后端没标注 → **不出标记**（当成「全部可用」会让人
///   以为默认开了十几个工具，实际默认只有三个）；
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
