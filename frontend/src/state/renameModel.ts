/**
 * 会话标题的**编辑态**（纯逻辑，无 DOM / 无 React）。
 *
 * # 为什么需要一份共享的编辑态
 *
 * 文档 §2.11 写明「侧栏会话行的铅笔图标，或**聊天顶栏的标题**（同样带铅笔）」，
 * 而新树两处都没有——`POST /api/sessions/:id/rename` 在前端搜不到调用点。
 *
 * 两处入口共用一份编辑态的理由很具体：它们编辑的是**同一个字段**。
 * 各持一份 state 时，顶栏开着编辑框、用户又在侧栏点了一下铅笔，就会出现
 * 两个 `autoFocus` 的输入框同时抢焦点——输入的字会随机落到其中一个，
 * 另一个看起来「没反应」。
 *
 * ⚠️ 它住在 `state/` 而不是 `features/sidebar/`：`state/**` 与 `features/**`
 * 是不同层（ADR-11），而这份编辑态既要被顶栏（`app/App.tsx`）用、
 * 又要被侧栏用，还要住在状态层——放在 `features/` 下会让 `state/` 反向依赖组件层。
 *
 * # 编辑态只需要「起始入口」+「会话 id」
 *
 * 输入框渲染在**发起入口**那一处（由 `origin` 决定），另一处只显示铅笔。
 * 这样任何时候界面上只有一个可编辑的标题框，且它就在用户刚点的那一格。
 *
 * # 为什么不绑双击
 *
 * 这里的单击是「打开会话」，会换草稿、断订阅、清撤销条。双击改名等于顺手切走视图——
 * 用户想改个名字，结果当前正在跑的任务被换掉了关注点。铅笔是显式的。
 */

/** 编辑态的发起入口。 */
export type RenameOrigin = 'head' | 'sidebar'

export type RenameState = {
  sessionId: string
  origin: RenameOrigin
  /** 初始值（打开时填入，Esc 取消时原样丢弃） */
  draft: string
} | null

/**
 * 标题的**归一化**：折叠空白（含换行）为单空格、去首尾。
 *
 * 与后端 `title::normalize_manual_title` 的前两步同源（后端还多一步按 Unicode
 * 字符截断到 60）。**前端只做这两步**：截断交给后端，因为按什么计数（字节 / 字符 /
 * 字素）必须只有一处定义——前端按 `String.length` 截一刀会与后端的结果差几个字符，
 * 用户会看到「保存后尾巴被吃掉了」。
 *
 * 剥引号、剥 Markdown 前缀那些是清洗**模型输出**的规则（`clean_title`），
 * 不适用于用户手打的字符——那是他的原意，不该被改。
 */
export function normalizeTitle(input: string): string {
  return String(input ?? '')
    .replace(/\s+/g, ' ')
    .trim()
}

/**
 * 能不能提交。
 *
 * 归一后为空 = 不能交（后端会 400「标题不能为空」）。空串在这里就挡住，
 * 用户能在输入框旁边直接看到原因，而不是等一次往返。
 */
export function canSubmitTitle(input: string): boolean {
  return normalizeTitle(input).length > 0
}

/** 打开编辑态。`current` 是当前显示的标题（作初始值）。 */
export function open(state: RenameState, sessionId: string, origin: RenameOrigin, current: string): RenameState {
  // 同一个会话已在编辑中：**不重置草稿**。用户可能刚在顶栏敲了半句又点了下侧栏，
  // 把那半句冲掉是最让人恼火的一种「点了没反应」的反面。
  if (state && state.sessionId === sessionId) return { ...state, origin }
  return { sessionId, origin, draft: current }
}

/** 改草稿。归属不符则原样返回（别把 A 会话的输入写到 B 上）。 */
export function setDraft(state: RenameState, sessionId: string, draft: string): RenameState {
  if (!state || state.sessionId !== sessionId) return state
  return { ...state, draft }
}

/** 关闭（提交成功 / Esc / 失焦放弃）。无状态变化时返回 `null`。 */
export function close(): RenameState {
  return null
}

/**
 * 提交的返回值：`null` = 本会话没在编辑（调用方不该发请求）。
 *
 * **与当前标题逐字相同就不提交**：后端会写库并返回 200，`sessions` 被失效、
 * 侧栏重排——用户什么都没改却看到列表动了一下。
 */
export function submitPayload(
  state: RenameState,
  sessionId: string,
  current: string,
): { title: string } | null {
  if (!state || state.sessionId !== sessionId) return null
  const title = normalizeTitle(state.draft)
  if (!title) return null
  if (title === normalizeTitle(current)) return null
  return { title }
}

/**
 * 该不该在**这一处**渲染输入框。
 *
 * 两处入口都调用它，传入自己是谁：只有发起入口渲染输入框，另一处保持铅笔。
 * 这条判据挡的就是「两个 `autoFocus` 同时抢焦点」。
 */
export function shouldEdit(state: RenameState, sessionId: string, here: RenameOrigin): boolean {
  return Boolean(state && state.sessionId === sessionId && state.origin === here)
}

/**
 * 按 Enter / Esc / 失焦的行为表。
 *
 * 抽成纯函数是因为三个键 + 一个失焦的语义很容易在各处写成不同样子：
 * - Enter：提交（**不带 Shift**——带 Shift 的 Enter 应当是换行，虽然这一格是单行输入）；
 * - Esc：**取消**，不提交（这是「我改错了」的出路，不是「提交一半」）；
 * - 失焦：**提交**（与设置页「改完就落盘」同一口径。若失焦即取消，
 *   用户点一下别处就白敲了——而这里没有「保存」按钮可点）。
 */
type RenameKeyAction = 'submit' | 'cancel' | 'ignore'

export function keyAction(key: string, shiftKey: boolean): RenameKeyAction {
  if (key === 'Escape') return 'cancel'
  if (key === 'Enter' && !shiftKey) return 'submit'
  return 'ignore'
}
