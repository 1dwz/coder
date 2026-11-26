import { useQueryClient } from '@tanstack/react-query'

import { api } from '@/api/client'
import type { AskSubmission, SettingsPatch } from '@/api/types'
import { useNotice } from '@/state/notify'
import { queryKeys } from '@/state/query'
import { useUi } from '@/state/ui'

/**
 * 写操作集中地（state 层）。
 *
 * 为什么不让 feature 直接 `import { api }`：`features/**` 只能**读**经 state 的 hooks，
 * 写动作也同理——否则「谁在改服务端状态」会散落在几十个组件里，回滚与失效点无处可查。
 * 这一层只做「调用 + 失效相关缓存」，不含任何 UI 逻辑。
 */

/**
 * 通知开关（**服务端事实**）的读写入口。
 *
 * 为何放在 state 层而不在组件里直接调 `api`：`features/**` 不直接拿 `api`（`archBoundary` 把守）；
 * 而且开关是服务端状态，放同一处才能保证多个入口（设置页、将来可能的面板）不会各存一份。
 *
 * 写操作返回服务端回显的**权威读数**：调用方不得乐观写本地值——否则写失败时
 * 界面显示「已开启」而服务端根本没开，用户永远不知道。
 */
export function useNotifyActions() {
  return {
    load: () => api.notifySettings(),
    save: (enabled: boolean) => api.putNotifySettings(enabled),
  }
}

/**
 * 把桌面壳（`pake-coder.exe`）带到前台，必要时拉起它（`POST /api/notify/focus`）。
 *
 * 为什么不进 `useSettingsActions`：它**不改任何服务端状态**（不写库、不改配置），
 * 只让服务端动一下自己的窗口。挂进设置动作会让「谁改了服务端状态」多出一个假条目。
 * 但它仍然是副作用（会 `CreateProcess`），所以同样过 state 层：
 * `features/**` 不直接拿 `api`。
 *
 * 失败**不吞**：调用方（设置页按钮）要按错误文案区分「局域网来源被拒（403）」
 * 与「壳没装（ok:false 但 200 成功返回）」。
 */
export function useShellFocus() {
  return {
    focus: () => api.focusShell(),
  }
}

export function useSettingsActions() {
  const qc = useQueryClient()
  const markSaved = useUi((s) => s.markSettingsSaved)
  return {
    /**
     * 保存设置（**只发改动的那几项**）。
     *
     * 四个后果必须一起发生，否则界面与库会分叉：
     * 1. 失效 `settings`（该工作区的分桶）；
     * 2. 失效 `prompt`（system 里含模型身份行与记忆/规则，换模型后预览会过期）；
     * 3. 失效 `sessions`（会话级模型标签、队列状态跟随）；
     * 4. 打一个「已保存」时间戳：设置弹窗在**背后**，全局提示条看不见，
     *    底栏那颗 `✓ 已自动保存` 就是弹窗内唯一能回答「落盘了吗」的东西。
     */
    async save(patch: SettingsPatch) {
      await api.putSettings(patch)
      markSaved()
      await qc.invalidateQueries({ queryKey: ['settings'] })
      await qc.invalidateQueries({ queryKey: ['prompt'] })
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
    },
    async mcpReload(cwd: string | null) {
      await api.mcpReload(cwd)
      await qc.invalidateQueries({ queryKey: queryKeys.mcp })
      await qc.invalidateQueries({ queryKey: queryKeys.tools })
    },
    async pluginReload() {
      await api.pluginReload()
      await qc.invalidateQueries({ queryKey: queryKeys.plugins })
      await qc.invalidateQueries({ queryKey: queryKeys.tools })
    },
    /**
     * MCP / 插件的**所有**单条操作共走这一支。
     *
     * 五项一致地做完才是完整的：重连 / 断开 / 启停 / 改配置 / 删掉，它们改的都是
     * **能力集合**（`tools`）。只刷状态不刷工具清单，就得到两份自相矛盾的数据：
     * 面板说「已连接」，而下发的 tools 里没有它的工具——症状是模型突然说
     * 「我没有这个工具」，不报错、不弹提示。
     */
    async mcpOp(name: string, op: 'reconnect' | 'stop' | 'enable' | 'disable', cwd: string | null) {
      if (op === 'reconnect') await api.mcpReconnect(name, cwd)
      else if (op === 'stop') await api.mcpStop(name, cwd)
      else await api.mcpSetEnabled(name, op === 'enable', cwd)
      await qc.invalidateQueries({ queryKey: queryKeys.mcp })
      await qc.invalidateQueries({ queryKey: queryKeys.tools })
      await qc.invalidateQueries({ queryKey: ['health'] })
    },
    async pluginOp(name: string, op: 'reconnect' | 'stop' | 'enable' | 'disable') {
      if (op === 'reconnect') await api.pluginReconnect(name)
      else if (op === 'stop') await api.pluginStop(name)
      else await api.pluginSetEnabled(name, op === 'enable')
      await qc.invalidateQueries({ queryKey: queryKeys.plugins })
      await qc.invalidateQueries({ queryKey: queryKeys.tools })
      await qc.invalidateQueries({ queryKey: ['health'] })
    },
    async pluginSave(body: {
      name: string
      url: string
      vars?: Record<string, string>
      enabled?: boolean
      original_name?: string
      remove_vars?: string[]
    }) {
      await api.pluginUpsert(body)
      await qc.invalidateQueries({ queryKey: queryKeys.plugins })
      await qc.invalidateQueries({ queryKey: queryKeys.tools })
    },
    async pluginRemove(name: string) {
      await api.pluginRemove(name)
      await qc.invalidateQueries({ queryKey: queryKeys.plugins })
      await qc.invalidateQueries({ queryKey: queryKeys.tools })
    },
    /** 局域网口令轮换。换完**其它已登录设备会下线**（它们的 Cookie 是旧值）。 */
    async rotateLanToken() {
      const r = await api.rotateLanToken()
      await qc.invalidateQueries({ queryKey: ['settings'] })
      return r
    },
    /** 模型目录刷新（设置弹窗「模型」分区的「刷新候选」）。失败保留现有缓存。 */
    async modelCatalogReload() {
      const r = await api.modelCatalogReload()
      await qc.invalidateQueries({ queryKey: ['modelCatalog'] })
      return r
    },
    /** 终止一个后台任务（进程树）。终态后清单会自己变（有任务在跑时 5s 轮询）。 */
    async cancelTask(id: string) {
      const r = await api.cancelTask(id)
      await qc.invalidateQueries({ queryKey: queryKeys.tasks })
      return r
    },
  }
}

/**
 * 目标（`/goal`）写动作。
 *
 * 与其他写动作同一纪律：`features/**` 不直接摸 `api`，缓存失效只在这里做一次。
 * 一次命令会影响三份读数，各自漏掉的症状不同：
 * - `goal`：目标条停在旧状态（最关键的一份）；
 * - `messages`：`Set` 会建一轮 run、用户消息就是目标正文，不失效就看不到那条气泡；
 * - `sessions`：run 的活跃态/队列状态跟着变。
 */
export function useGoalActions() {
  const qc = useQueryClient()
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const invalidateGoal = async (sessionId: string) => {
    await qc.invalidateQueries({ queryKey: queryKeys.goal(sessionId) })
    await qc.invalidateQueries({ queryKey: queryKeys.sessions })
  }
  return {
    async command(sessionId: string, command: string, tokenBudget?: number | null) {
      const r = await api.goalCommand(sessionId, command, tokenBudget)
      // Qoder 斜杠命令的 info 行：`/goal set|resume|status` 的回执只走这里（服务端不再另发
      // 一条 notice）；`clear|pause` 的提示已由服务端落进会话，这里再弹一次就重复了。
      // 失败与 `Aborted` 由 `notifyError` 分流（取消不弹提示）。
      if (r.notice && !r.replay) notifyInfo(r.notice)
      await invalidateGoal(sessionId)
      if (r.run) {
        await qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
        // 首条消息会锁定角色（与 `useSend` 同一条理由）。
        await qc.invalidateQueries({ queryKey: ['models'] })
      }
      return r
    },
    async clear(sessionId: string) {
      const r = await api.clearGoal(sessionId)
      await invalidateGoal(sessionId)
      return r
    },
  }
}

/** run 级写动作（重试等）。features 通过它触发，不直接摸 api。 */
export function useRunActions() {
  const qc = useQueryClient()
  return {
    async retry(runId: string) {
      await api.retryRun(runId)
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
    },
    async cancel(runId: string) {
      await api.cancelRun(runId)
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
    },
    async queue(sessionId: string, text: string, images?: { mime: string; data: string }[]) {
      await api.queue.add(sessionId, text, images)
      await qc.invalidateQueries({ queryKey: queryKeys.queue(sessionId) })
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
      // 排队任务也会写 user 消息（执行时）——但在**开始执行前**会话还不算开始。
      // 这里不失效 `models`：锁定时机是「消息真正落库」，那由 `useSend` 与事件流
      // 的 `onPersisted` 负责；过早失效会让下拉在一个尚未开始的会话上提前置灰。
    },
    /** 撤销一条排队任务（尚未开始执行）。 */
    async removeQueued(sessionId: string, qid: number) {
      await api.queue.remove(sessionId, qid)
      await qc.invalidateQueries({ queryKey: queryKeys.queue(sessionId) })
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
    },
    /** 编辑一条排队任务的正文（后端保留图片与只读标记）。 */
    async editQueued(sessionId: string, qid: number, content: string) {
      await api.queue.edit(sessionId, qid, content)
      await qc.invalidateQueries({ queryKey: queryKeys.queue(sessionId) })
    },
    /**
     * 运行中补入（不打断当前任务，下一轮边界生效）。
     *
     * **必须失效 `messages`**：插入落在 `run_inputs`，而它是随 `/messages` 响应的
     * `pending_inputs` 一起下发的。输入区那行「N 条已送出」（插入的**唯一**即时反馈，
     * 对话流按设计不显示 pending）就读它。不失效的症状（2026-10-29 操作者报
     * 「运行中插入没有反馈啊 前端看不到」）：输入框清空了、后端也落库了（202），
     * 界面上却什么都没出现，直到别的失效偶然触发重拉——而那往往已是下一轮边界
     * 之后（pending 已被消费，提示从头到尾没出现过）。
     *
     * 与同文件的 `queue`（失效 queue+sessions）/ `send`（失效 messages+sessions）同口径：
     * 每个写动作都得让受影响的那份读数立即重拉。
     */
    async input(
      sessionId: string,
      runId: string,
      text: string,
      images?: { mime: string; data: string }[],
    ) {
      await api.inputToRun(runId, text, images)
      await qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
    },
    async answer(runId: string, body: { call_id: string; cancelled?: boolean; note?: string; answers?: AskSubmission['answers'] }) {
      await api.answerRun(runId, body)
    },
    /**
     * 手动压缩上下文（会话级）。
     *
     * 放在这一层而不是组件里：`features/**` 不得直接 import `api/**`
     * （`gates/archBoundary.test.mjs` 把守），所有写动作统一经 state 层。
     *
     * 成功后必须失效 `messages`：被折叠的行不再可见、多出一条检查点卡
     * （`docs/CONFIGURATION.md` §2.4「后端 → 前端的两处通知」第二条）。
     * **失败不在这里吞**：后端对「有任务在跑」/「未配模型」返回 400 + 原文，
     * 调用方拿它当文案透出，抹成「服务器错误」会让人不知道该等还是该配。
     */
    async compact(sessionId: string) {
      const raw = await api.compactNow(sessionId)
      await qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
      return raw
    },
  }
}

/**
 * 长文本粘贴落盘（`POST /api/paste`）。
 *
 * 为何单开一个 hook 而不塞进 `useRunActions`：它**不建 run、不写消息**，
 * 只往工作区落一个文件——与`发送/排队/插入`那三个「提交类」动作的语义完全不同。
 * 混在一起会让「哪些动作会创建任务」这个问题的答案变模糊。
 *
 * 为何不失效任何 query：落盘只新增一个文件，不影响会话/消息/设置。
 * `@` 补全的候选（`useFiles`）确实多了这个文件，但它的 staleTime 是 15s，
 * 而用户刚插进去的是完整的 `@路径` 文本（不需要补全也能发）——为一次落盘把
 * 整份文件清单重拉一遍（工作区大时是几千条）不划算。
 */
export function usePasteActions() {
  return {
    async savePaste(sessionId: string, content: string) {
      return api.savePaste(sessionId, content)
    },
  }
}

/** 工作区级写动作（置顶按 cwd 存，见 .coder/memory/sidebar-pins.md）。 */
export function useWorkspaceActions() {
  const qc = useQueryClient()
  return {
    async togglePin(cwd: string) {
      const r = await api.togglePin(cwd)
      // 后端返回权威列表，直接覆盖缓存，避免「点了一下但列表没动」的假象
      qc.setQueryData(queryKeys.pins, { pins: r.pins })
      return r
    },
    /**
     * 改工作区别名（侧栏分组标题）。`name` 去空白后为空 = **清除别名**（回落目录名）。
     *
     * 后端返回**权威列表**，直接 `setQueryData` 覆盖缓存：别名住在 settings 表
     * （`workspace_aliases`），是服务端事实——本地乐观改一份，两个标签页会各自
     * 显示不同的名字。
     *
     * 不失效 `sessions`：别名不改会话。侧栏分组是前端按 cwd 拼的，名字一变
     * `groupByWorkspace` 重算就生效。
     */
    async renameWorkspace(cwd: string, name: string) {
      const r = await api.renameWorkspace(cwd, name)
      qc.setQueryData(queryKeys.workspaceNames, { names: r.names })
      return r
    },
  }
}

/** 会话生命周期动作（新建 / 删除 / 选择工作区）。features 通过它触发，不直接摸 api。 */
export function useSessionActions() {
  const qc = useQueryClient()
  return {
    async create(cwd: string) {
      const s = await api.createSession(cwd)
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
      return s
    },
    /**
     * 删除会话。
     *
     * 后端 `DELETE /api/sessions/:id` 成功返回 **204 无体**（`routes/sessions.rs::delete_session`），
     * 由 `api.deleteSession` 的 `allowEmpty` 兜住。
     *
     * 三处缓存必须一起清，否则会出现「删了但界面上还在」：
     * ① 会话列表；② 该会话的消息缓存（否则再点进去会显示已删会话的历史）；
     * ③ 队列缓存。**不要**只清列表然后指望轮询——列表 3~15s 才刷一次，
     * 那段时间里用户看到的是一条点不开的幽灵会话。
     */
    async remove(id: string) {
      await api.deleteSession(id)
      qc.removeQueries({ queryKey: queryKeys.messages(id) })
      qc.removeQueries({ queryKey: queryKeys.queue(id) })
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
    },
    async pickWorkspace() {
      const r = await api.pickWorkspace()
      return r.cwd
    },
    /**
     * 给一个会话指定模型（或清除指定）。
     *
     * `model` 为空串 = **清除本会话的显式指定**，回退到全局默认（`llm_active`）——
     * 这是后端的契约（`routes/sessions.rs::set_session_model` 的“空串表示跟随全局”），
     * 不要在前端改写成“不传这个字段”或“传 undefined”：两者都会让后端把空串当非法值。
     *
     * 为什仅失效 `sessions`：`model` 是会话列表 DTO 的字段，而它是否生效还受
     * `settings::resolve_model` 的“失效跳过”影响（指定的模型被删/停用后实际生效的是下一层）。
     * 失效重拉让界面显示的永远是后端解析后的事实，而不是前端猜的一份。
     */
    async setModel(id: string, model: string) {
      await api.setSessionModel(id, model)
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
    },
    /**
     * 重命名会话（`POST /api/sessions/:id/rename`）。
     *
     * **只失效 `sessions`**，不失效 `messages` / `queue`：
     * 改名是改元数据，不是一次活动。`rename_session` 本身也不刷新 `updated_at`
     * （否则「给一条三个月前的会话补个标题」会把整条顶到列表最前）。
     *
     * 返回值里的 `title` 是**归一化后实际入库**的值（折叠空白 + 按 Unicode 字符截断到 60），
     * 调用方要用它回填输入框/标题栏，而不是用户刚敲进去的原文——两份不一致时，
     * 用户会以为自己没保存成功、再敲一遍。
     */
    async rename(id: string, title: string) {
      const r = await api.renameSession(id, title)
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
      return r
    },
    async newWorkspace() {
      const r = await api.newWorkspace()
      return r.cwd
    },
  }
}

/**
 * 角色预设写动作（`POST /api/models/select`）。
 *
 * 为什么放在 `state/` 而不是组件里：`archBoundary` 要求 `features/**` 不得直接
 * import `api/**` 的运行期值——数据与写动作必须经 `state` 一层。那不是形式主义：
 * 缓存失效（`invalidateQueries`）是「写完以后界面看到什么」的唯一入口，
 * 把它散在组件里，总有一处会漏，而漏掉的表现是「切了但界面没变」。
 *
 * 失效**整族**键：`models`（所有会话的变体一起失效——切换会同时改全局默认与某个会话的绑定，
 * 只失效其中一个会让另一个显示旧值）与 `prompt`（system 全文变了）。
 *
 * `sessionId` 不是可选的修饰：**后端靠它判定「本会话已开始→409」**。不带它时改的是
 * 全局默认（只影响新会话），带它才是「本会话切到 X」。
 */
export function useRoleActions() {
  const qc = useQueryClient()
  return {
    /** `id` 为空串 = 回到内置默认（后端契约，同 `setModel`）。 */
    async select(id: string, sessionId?: string | null) {
      const r = await api.selectModel(id, sessionId)
      await qc.invalidateQueries({ queryKey: ['models'] })
      await qc.invalidateQueries({ queryKey: ['prompt'] })
      // 技能层跟着预设走（`Models/<id>/skills/`）：不失效它，目录列表会显示上一个角色的技能。
      await qc.invalidateQueries({ queryKey: ['skills'] })
      return r
    },
    /**
     * 读一个预设的正文（设置页「看正文」）。
     *
     * 按需调用而不是 `useQuery`：它只在用户点开某一条时才需要，
     * 并且结果不进缓存——预设正文随时可能被用户在外面编辑，
     * 一份陈旧的副本比「再点一次」更坑。
     */
    async body(id: string) {
      return (await api.modelBody(id)).body
    },
  }
}

/**
 * 团队写动作（`/api/teams`）。与 `useRoleActions` 同一理由：缓存失效只在这一层做。
 *
 * 失效 `teams` + `sessionTeam`（成员子会话与任务随团队变）+ `prompt`（队长 system 变了）
 * + `sessions`（会话 DTO 的团队归属）。
 */
export function useTeamActions() {
  const qc = useQueryClient()
  const invalidateAll = async () => {
    await qc.invalidateQueries({ queryKey: ['teams'] })
    await qc.invalidateQueries({ queryKey: ['sessionTeam'] })
    await qc.invalidateQueries({ queryKey: ['prompt'] })
    await qc.invalidateQueries({ queryKey: ['sessions'] })
  }
  return {
    /** `id` 为空串 = 回到单 agent。 */
    async select(id: string, sessionId?: string | null) {
      const r = await api.selectTeam(id, sessionId)
      await invalidateAll()
      return r
    },
    async save(id: string, body: import('@/api/client').TeamSaveReq) {
      const r = await api.saveTeam(id, body)
      await invalidateAll()
      return r
    },
    async remove(id: string) {
      await api.deleteTeam(id)
      await invalidateAll()
    },
  }
}
