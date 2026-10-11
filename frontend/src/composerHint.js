// 输入区占位提示的**按屏选词**（纯函数，可单测）。
//
// 为什么必须有两套：提示里写全了「Enter 排队 · Ctrl+Enter 插入 · 大段文本自动存为附件 · Enter 发送」，
// 桌面宽屏一行放得下，而手机上同一段要占三行 —— 输入区是屏幕上最贵的一块地方，
// 被提示文字吃掉三行之后，真正要读的内容就只剩半屏（实测 1080×2400 竖屏）。
//
// 短文案保留**操作**（按什么键做什么），砍掉的是解释（为什么这样提交）：
// 把操作一起砍掉，用户就再也学不会怎么排队；把解释留下来，屏幕上只剩废话。
// 两套文案都必须说得出「怎么提交」，因此这里断言的是「有操作键名」而不是「字数更少」。

/** 有回合在跑时的提示（Enter = 排队，Ctrl+Enter = 插入）。 */
export const HINT_BUSY = {
  long: 'Agent 执行中… Enter 排队（完成后自动开始）· Ctrl+Enter 插入到当前任务（纠偏/补充）',
  short: '执行中… Enter 排队 · Ctrl+Enter 插入',
}

/** 空闲时的提示（Enter = 发送）。 */
export const HINT_IDLE = {
  long: '输入任务，例如：给我写个 README（@ 引用文件 · / 调用技能 · 可粘贴/拖拽图片 · 大段文本自动存为附件 · Enter 发送）',
  short: '输入任务…（Enter 发送 · @ 引用文件 · 可粘贴图片）',
}

/** Goal 输入模式（/goal 命令进入）：发送即开启长期目标，占位符刻意短——前缀已有 Goal 徽标。 */
export const HINT_GOAL = '输入你的任务。'

/**
 * 选一条占位提示。
 *
 * @param {{busy?: boolean, narrow?: boolean, goalMode?: boolean}} [opts]
 *   `busy` = 当前回合在跑；`narrow` = 窄屏（手机）；`goalMode` = /goal 输入模式（优先级最高）
 * @returns {string} 占位符文本
 */
export function composerHint({ busy, narrow, goalMode } = {}) {
  if (goalMode) return HINT_GOAL
  const set = busy ? HINT_BUSY : HINT_IDLE
  return narrow ? set.short : set.long
}
