// 模式选择器的纯逻辑（无框架，node 直接跑：`node frontend/src/runModes.test.mjs`）。
//
// 为什么抽成纯函数：
//   1. 「本会话还能不能选模式」有三条独立判据（未提交过任务 / 工作区有身份文件 / 已被锁定），
//      写在 JSX 里就得靠人眼在几百行渲染代码里核对；抽出来后每条都能断言。
//   2. 这些判据错了**不会报错**，只会静默给出一个与后端不一致的界面——「界面显示可选、
//      后端 400 拒绝」或反过来「明明能选却置灰」。两种都是最难发现的失效。
//
// 与后端判据的同源约定（改任一侧都要同步）：
//   - 后端会话 DTO 下发 `mode`（锁定的模式名，null = 未锁定）与 `mode_selectable`
//     （false = 工作区有 `.coder/system.md`，模式系统禁用）。
//   - 后端 `RunMode::parse_requested` 对「已锁定 + 不同模式」返回 409，
//     对「有身份文件」返回 400。

/// 模式选择器要呈现的状态。
///
/// @param {Array<{name:string,description:string,read_only?:boolean,lock?:boolean}>} modes
/// @param {{mode?:string|null, mode_selectable?:boolean}} session 当前会话（后端 DTO）
/// @param {boolean} hasMessages 该会话是否已有消息（提交过 = 已锁定）
/// @returns {{selectable:boolean, locked:boolean, reason:string, value:string, options:Array}}
export function modeSelectorState(modes, session, hasMessages) {
  const list = Array.isArray(modes) ? modes : []
  // 锁定值：后端 `session.mode`（null = 未锁定）；但 DTO 里 null 既可能表示未锁定也可能
  // 表示「锁定为默认全能力」。真正区分二者的判据是「是否已提交过任务」（hasMessages）——
  // 提交过就一定锁定过（后端在首个任务时写锁）。
  const lockedValue = session?.mode || ''
  const selectable = session?.mode_selectable !== false && !hasMessages

  if (!selectable) {
    const reason = session?.mode_selectable === false
      ? '本工作区存在 .coder/system.md（自定义身份），模式系统已禁用'
      : '本会话已开始，模式已锁定；如需换模式请新建会话'
    return {
      selectable: false,
      locked: hasMessages,
      reason,
      // 已锁定：展示锁定值（而非用户上次点选的草稿），否则界面会显示一个不生效的值。
      value: lockedValue,
      options: list,
    }
  }
  return { selectable: true, locked: false, reason: '', value: lockedValue, options: list }
}

/// 把选择器的值转成提交给后端的 `mode` 参数（'' = 默认模式 → 省略该字段）。
export function modePayload(value) {
  const v = String(value || '').trim()
  return v === '' || v === 'default' ? undefined : v
}

/// 模式名 → 界面短标签（未知名字原样返回，不吞掉信息）。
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
