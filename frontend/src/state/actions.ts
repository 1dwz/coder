import { useQueryClient } from '@tanstack/react-query'

import { api } from '@/api/client'
import type { AskSubmission, ScheduleDraft, SettingsPatch } from '@/api/types'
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

export function useSettingsActions() {
  const qc = useQueryClient()
  const markSaved = useUi((s) => s.markSettingsSaved)
  return {
    /**
     * 保存设置（**只发改动的那几项**）。
     *
     * 五个后果必须一起发生，否则界面与库会分叉：
     * 1. 失效 `settings`（该工作区的分桶）；
     * 2. 失效 `prompt`（system 里含模型身份行与记忆/规则，换模型后预览会过期）；
     * 3. 失效 `sessions`（会话级模型标签、队列状态跟随）；
     * 4. 失效 `sessionTokens`（底栏「上下文 N / M」的分母是**服务端解析出的窗口**：
     *    改了模型的上下文窗口而不重拉，顶栏会继续显示旧分母，用户看到的是
     *    「改了不生效」——而真正的执行侧早已按新值判定压缩）；
     * 5. 打一个「已保存」时间戳：设置弹窗在**背后**，全局提示条看不见，
     *    底栏那颗 `✓ 已自动保存` 就是弹窗内唯一能回答「落盘了吗」的东西。
     */
    async save(patch: SettingsPatch) {
      await api.putSettings(patch)
      markSaved()
      await qc.invalidateQueries({ queryKey: ['settings'] })
      await qc.invalidateQueries({ queryKey: ['prompt'] })
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
      // 前缀失效（`['sessionTokens']`）：设置是全局动作，这里不知道当前打开的是哪个会话，
      // 而只有被订阅的那一份会真的重拉，代价可忽略。
      await qc.invalidateQueries({ queryKey: ['sessionTokens'] })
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
    /**
     * 从网关发现模型并落库（设置弹窗「模型」分区的「同步本机网关」）。
     *
     * **必须刷 `settings`**：这个动作改的是 `llm_models`（整份列表），不刷就得到
     * 「提示说加了 50 个，列表里一个都没有」——服务端已经写好了，界面还停在旧快照。
     * 也要刷 `prompt`：系统提示词里的模型身份行跟着变。
     */
    async discoverLocalModels(opts: { baseUrl?: string; apiKey?: string } = {}) {
      const r = await api.discoverLocalModels(opts)
      await qc.invalidateQueries({ queryKey: ['settings'] })
      await qc.invalidateQueries({ queryKey: ['prompt'] })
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
 * 定时任务的写动作。
 *
 * 与其他写动作同一纪律：`features/**` 不直接摸 `api`，缓存失效只在这里做一次。
 *
 * 每个动作之后都要失效 `sessions`：一次触发会**建出一条会话**（首次触发时）并改变
 * 它的活跃态，只刷 `schedules` 会让侧栏停在旧列表上——用户点「立即运行」后侧栏没反应，
 * 只能以为没生效。
 */
export function useScheduleActions() {
  const qc = useQueryClient()
  const invalidate = async () => {
    await qc.invalidateQueries({ queryKey: queryKeys.schedules })
    await qc.invalidateQueries({ queryKey: queryKeys.sessions })
  }
  return {
    async create(draft: ScheduleDraft) {
      const task = await api.createSchedule(draft)
      await invalidate()
      return task
    },
    async update(id: string, patch: Partial<ScheduleDraft>) {
      const task = await api.updateSchedule(id, patch)
      await invalidate()
      return task
    },
    async remove(id: string) {
      await api.deleteSchedule(id)
      await invalidate()
    },
    /** 立即跑一次；返回新建的 run / 会话 id（调用方据此给回执）。 */
    async runNow(id: string) {
      const r = await api.runScheduleNow(id)
      await invalidate()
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
/**
 * 角色读写：清单走 query（`useAgents`），这里只放写动作。
 *
 * 失效面必须一起刷：`agents`（选中态与锁定）与 `prompt`（预览里的 role 段）——
 * 只刷前者会出现「切换器已经变了、预览还是旧身份」。
 */
export function useAgentActions() {
  const qc = useQueryClient()
  return {
    select: async (id: string, sessionId?: string | null) => {
      const r = await api.selectAgent(id, sessionId)
      await qc.invalidateQueries({ queryKey: ['agents'] })
      await qc.invalidateQueries({ queryKey: ['prompt'] })
      return r
    },
    body: (id: string) => api.agentBody(id),
    importYaml: async (yaml: string, overwrite = false) => {
      const r = await api.importAgents(yaml, overwrite)
      await qc.invalidateQueries({ queryKey: ['agents'] })
      await qc.invalidateQueries({ queryKey: ['prompt'] })
      return r
    },
    exportYaml: (id: string) => api.exportAgent(id),
    remove: async (id: string) => {
      const r = await api.deleteAgent(id)
      await qc.invalidateQueries({ queryKey: ['agents'] })
      await qc.invalidateQueries({ queryKey: ['prompt'] })
      return r
    },
  }
}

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
    /**
     * 重新生成会话标题（`POST /api/sessions/:id/title`）。
     *
     * 与 `rename` 共用同一个失效面（只刷 `sessions`）：它改的也是元数据，不是一次活动
     * （写入走 `rename_session_if_default`，不碰 `updated_at`，所以列表顺序不变）。
     *
     * **不做乐观更新**：新标题是上游模型写的，前端猜不出来——猜一个放上去就是伪造服务端
     * 事实，F5 后会凭空消失。等待期间由调用方的忙态说话。
     */
    async regenerateTitle(id: string) {
      const r = await api.regenerateTitle(id)
      await qc.invalidateQueries({ queryKey: queryKeys.sessions })
      return r
    },
    async newWorkspace() {
      const r = await api.newWorkspace()
      return r.cwd
    },
  }
}
