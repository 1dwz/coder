// 模式选择器的纯逻辑（无框架，node 直接跑：`node frontend/src/runModes.test.mjs`）。
//
// 为什么抽成纯函数：
//   1. 「本会话还能不能选模式」的判据写在 JSX 里就得靠人眼在几百行渲染代码里核对；
//      抽出来后每条都能断言。
//   2. 这些判据错了**不会报错**，只会静默给出一个与后端不一致的界面——「界面显示可选、
//      后端 400 拒绝」或反过来「明明能选却置灰」。两种都是最难发现的失效。
//
// 与后端判据的同源约定（改任一侧都要同步）：
//   - 后端会话 DTO 下发 `mode`（锁定的模式名，null = 未锁定/锁定为默认）。
//   - 后端 `RunMode::parse_requested` 对「已锁定 + 不同模式」返回 409。
//   - **模式在任何工作区都可用**：存在 `.coder/system.md` 只替换身份段（system 段），
//     与模式的专属指令（context 段）互不冲突，因此不再有「被禁用」这一态。

/// 模式选择器要呈现的状态。
///
/// @param {Array<{name:string,description:string,read_only?:boolean,external?:boolean,lock?:boolean}>} modes
/// @param {{mode?:string|null}} session 当前会话（后端 DTO）
/// @param {boolean} hasMessages 该会话是否已有消息（提交过 = 已锁定）
/// @returns {{selectable:boolean, locked:boolean, reason:string, value:string, options:Array}}
export function modeSelectorState(modes, session, hasMessages) {
  const list = Array.isArray(modes) ? modes : []
  // 锁定值：后端 `session.mode`（null = 未锁定）；但 DTO 里 null 既可能表示未锁定也可能
  // 表示「锁定为默认全能力」。真正区分二者的判据是「是否已提交过任务」（hasMessages）——
  // 提交过就一定锁定过（后端在首个任务时写锁）。
  const lockedValue = session?.mode || ''
  const selectable = !hasMessages

  if (!selectable) {
    return {
      selectable: false,
      locked: true,
      reason: '本会话已开始，模式已锁定；如需换模式请新建会话',
      // 已锁定：展示锁定值（而非用户上次点选的草稿），否则界面会显示一个不生效的值。
      value: lockedValue,
      options: list,
    }
  }
  return { selectable: true, locked: false, reason: '', value: lockedValue, options: list }
}

/// 一个模式名在给定选项里的**可显示值**（'' / 'default' 归一为 `'default'`）。
///
/// 为什么需要：会话的历史锁定值可能是一个**当前已不在清单里**的名字（内部模式 `plan`
/// 就是这样——工作区目录丢失时会被强制套用，而它不在选择器里；自定义模式被删同理）。
/// 直接把它塞进 `<select value=...>` 会得到一个「值与任何 option 都不匹配」的控件：
/// React 会把它显示成第一项，用户看到的与实际生效的模式不一致却没有任何提示。
/// 落在清单外时回落 `'default'`（选择器只表达「下一轮想用什么」，历史锁定值由锁定态文案负责）。
export function selectValueFor(modes, value) {
  const v = String(value || '').trim()
  const list = Array.isArray(modes) ? modes : []
  if (v === '' || v === 'default') return 'default'
  return list.some((m) => m && m.name === v) ? v : 'default'
}

/// 把选择器的值转成提交给后端的 `mode` 参数（'' = 默认模式 → 省略该字段）。
export function modePayload(value) {
  const v = String(value || '').trim()
  return v === '' || v === 'default' ? undefined : v
}

/// 模式名 → 界面短标签（未知名字原样返回，不吞掉信息）。
///
/// `plan` 保留**只为显示历史会话的锁定值**：它已不是可选项（宿主的强制只读回退），
/// 但库里的老会话可能锁定在它上面，界面得能把那个值说人话。
export function modeLabel(name) {
  switch (name) {
    case '':
    case 'default':
      return '默认'
    case 'orchestrator':
      return '编排者'
    case 'minimal':
      return '极简'
    case 'plan':
      return '只读'
    default:
      return name
  }
}

/// 模式选项在界面上的后缀说明（可选项，返回 '' 表示不加）。
///
/// 三个维度都是用户能感到差别的：`read_only` → 「只读」；`external === false` → 「不加载外部」；
/// `subagent_mode` → 派出的子代理跑在哪个模式。
///
/// `subagent_mode` 必须显示：它决定了「这个模式能不能真的干活」。编排者自己不写文件、不跑命令
/// （roster 里没有），而它的子代理跑默认全能力——界面若不提这件事，用户会以为选了编排者等于
/// 「什么都改不了」，而事实恰好相反；反过来，自定义模式把子代理指向 `minimal` 这类更弱的模式，
/// 也该在选择器里就能看见。
/// 目标为 `default` 时说人话（「子代理全能力」）而不是「子代理：默认」——后者含义模糊。
export function modeSuffix(m) {
  const parts = []
  if (m?.read_only) parts.push('只读')
  if (m?.external === false) parts.push('不加载外部')
  const sub = typeof m?.subagent_mode === 'string' ? m.subagent_mode.trim() : ''
  if (sub === 'default') parts.push('子代理全能力')
  else if (sub) parts.push(`子代理：${modeLabel(sub)}`)
  return parts.length ? `（${parts.join('、')}）` : ''
}
