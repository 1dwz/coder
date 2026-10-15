// 设置页「子代理」分区的状态簇：清单 / 选中详情 / 生效预览 / 在途 / 错误 / 成功说明。
//
// 为什么抽成 hook（本文件从 App.jsx 抽出，行为逐条对应）：
// 这一簇共 8 个 useState + 6 个 handler，而它们要在**五处**被触碰：进入分区时拉清单、
// 切会话时随工作区失效、选条目读详情、保存/删除后回填、以及「删除一份不生效的文件」的
// 复用路径。散在 App 的四千行里时，任何一处漏掉「作废预览」都会留下陈旧读数
// （2026-10-15 实测过一次：保存后指令预览仍是改前那份 system，用户以为改动没生效）。
// 收拢到一处后，「选中 / 保存 / 删除」三条路径的作废口径可以在同一个文件里对齐。
//
// 与「模式」分区**同构**（同一套作用域/选中/保存/删除语义），因为两者回答的是同一类问题：
// 一份文件式定义的增删改查。差别只在字段集与保留名（内置类型不可改写）。
import { useState } from 'react'
import { getAgentsByCwd, getAgent, getAgentEffective, putAgent, deleteAgent } from './api.js'
import { errorMessage } from './toolsCatalog.js'

/// `currentCwdRef` = 当前会话的工作区（ref 形态：切会话路径上读它拿到的必须是**当下**值）；
/// `setPromptPreview` = 指令预览的作废入口（两分区**共用**同一份 state，由宿主持有）；
/// `onDeleteShadowed` 复用 `removeAgentDef`，因此两者必须在同一个 hook 内。
export function useAgents({ currentCwdRef, setPromptPreview }) {
  // 「子代理」分区：与「模式」分区同构（自定义类型定义文件的读写）。
  const [agentList, setAgentList] = useState([])         // 全部类型（内置 + 全局 + 项目级）
  // 被忽略的定义文件（同名冲突，如手写的 general.md）。**不是可选装饰**：
  // 子代理的内置类型不可被文件覆盖，被挡掉的文件若不在界面上说出来，
  // 用户看到的就是「我改了那个文件，一点变化都没有」。
  const [agentShadowed, setAgentShadowed] = useState([])
  // 子代理类型的生效预览（只读端点）：派给它一个任务时实际能调用哪些工具。
  // 与 `agentCurrent`（定义长什么样）分开：任一失败都不该让另一个消失。
  const [agentEffective, setAgentEffective] = useState(null)
  const [agentPreviewBusy, setAgentPreviewBusy] = useState(false)
  const [agentCurrent, setAgentCurrent] = useState(null) // 当前选中类型的完整详情（含 instructions 正文）
  const [agentBusy, setAgentBusy] = useState('')          // 分区的读/写在途（'load'|'save'|'delete'|''）
  const [agentErr, setAgentErr] = useState('')            // 错误条
  const [agentSaved, setAgentSaved] = useState('')        // 保存/删除成功的一行说明
  const [agentGlobalDir, setAgentGlobalDir] = useState('') // 全局层落点（后端下发）

  // ---------------- 设置页「子代理」分区：自定义子代理类型 ----------------
  //
  // 与「模式」分区**同构**（同一套作用域/选中/保存/删除语义），因为两者回答的是同一类问题：
  // 一份文件式定义的增删改查。差别只在字段集与保留名（内置类型不可改写）。

  /// 拉该 cwd 的子代理类型清单。**切换会话时选中态作废**（同模式分区的理由：
  /// 残留上一个工作区的正文会把改动写进别人的 `.coder/agents/`）。
  const loadAgents = async (cwd) => {
    setAgentCurrent(null)
    // 预览与详情同生命周期：切会话/切工作区时一并作废，避免显示上一个工作区的读数。
    setAgentEffective(null)
    setAgentErr('')
    setAgentSaved('')
    // **不再因 cwd 为空而清空清单**（与 `loadModes` 同一处修改）：`/api/agents` 不带 cwd
    // 也返回内置 + 全局两层，故「没打开任务」时照样能看、能改全局定义。
    setAgentBusy('load')
    try {
      const r = await getAgentsByCwd(cwd)
      setAgentList(Array.isArray(r?.agents) ? r.agents : [])
      setAgentShadowed(Array.isArray(r?.shadowed) ? r.shadowed : [])
      setAgentGlobalDir(typeof r?.global_dir === 'string' ? r.global_dir : '')
    } catch (e) {
      // 读失败就清空：宁可列表空着，也不要把上一次的成功读数当成「这个工作区的现状」。
      setAgentList([])
      setAgentShadowed([])
      setAgentGlobalDir('')
      setAgentErr(errorMessage(e, '子代理清单读取失败'))
    } finally {
      setAgentBusy('')
    }
  }

  /// 读取单个类型的完整详情（含 instructions 正文）。编辑器初始化用。
  ///
  /// `scope` 是该条定义**自己所在的层**（理由同 `loadMode`：两层同名时按名读会拿到另一层的内容）。
  /// **内置层例外**：内置定义没有层文件，`scope` 只认 project/global，传 `builtin`/`project`
  /// 在无工作区会话下会吃一个「需要 cwd」的 400——内置条目直接不带 scope（读生效层那份）。
  const loadAgent = async (name, scope) => {
    const cwd = currentCwdRef.current || ''
    if (!name) return
    setAgentErr('')
    setAgentSaved('')
    try {
      const r = await getAgent(cwd, name, scope === 'project' || scope === 'global' ? scope : '')
      setAgentCurrent(r)
      // 顺带算一遍生效预览（只读端点）：这个类型的 `tools`（**真门禁**）实际拦住了什么。
      // 与详情同一个来源、同一次刷新，因此不会出现「编辑器显示 A、预览算的是 B」。
      loadAgentEffective(name)
      // 换类型时清掉上一个的指令预览（刷新按钮会重取）。
      setPromptPreview(null)
    } catch (e) {
      setAgentCurrent(null)
      setAgentErr(errorMessage(e, '子代理详情读取失败'))
    }
  }

  /// 子代理类型的生效预览（只读端点）：派给它一个任务时实际能调用哪些工具。
  ///
  /// 与模式预览的差别不只是"名字不同"——**入参不同**：子代理跑在 `default` 模式
  /// （父模式不传染）、限深 1（不派生子代理），因此它看到的清单可能比父任务更宽或更窄。
  /// 与模式侧同一条纪律：只在选中/保存后拉取，不在草稿变化时自动重算（端点算的是已保存的定义）。
  const loadAgentEffective = async (name) => {
    const cwd = currentCwdRef.current || ''
    if (!name) { setAgentEffective(null); return }
    setAgentPreviewBusy(true)
    try {
      const r = await getAgentEffective(cwd, name)
      setAgentEffective(r)
    } catch (e) {
      // 预览失败不写全局错误条（与模式侧同口径）：清空并让面板显示「尚未读取」。
      setAgentEffective(null)
    } finally {
      setAgentPreviewBusy(false)
    }
  }

  /// 删除一份**不会生效**的定义文件（`shadowed` 告警块里的按钮）。
  ///
  /// `scope` 由后端下发（`GET /api/agents` 的 `shadowed[].scope`），**不从文件路径反推**：
  /// 反推需要前端知道数据目录的绝对位置并做前缀匹配，两处判据必然漂移，而漂移的后果是删错层。
  /// 它复用同一个 `DELETE` 端点，因此删除后必须**把当前选中作废**——用户正在编辑的可能
  /// 正是刚被删掉的那一份（它的生效来源会回落到下一层，详情已经变了）。
  const removeShadowedAgent = async (entry) => {
    if (!entry || !entry.name || !entry.scope) return
    const label = entry.file || `${entry.name}（${entry.scope}）`
    await removeAgentDef(entry.name, entry.scope, label)
  }

  /// 保存子代理类型（新建或编辑；后端整份覆盖该层级的 .md）。`scope` 决定写哪一层。
  /// **用响应里的 agents 回填列表**，不只回显草稿——后端会压平 description、
  /// 归一 tools 顺序，界面显示的必须是落盘那一份。
  const saveAgentDef = async (name, payload, scope) => {
    const cwd = currentCwdRef.current || ''
    if ((!cwd && scope !== 'global') || !name) return
    setAgentBusy('save')
    setAgentErr('')
    setAgentSaved('')
    try {
      const r = await putAgent(cwd, name, payload, scope)
      if (Array.isArray(r?.agents)) setAgentList(r.agents)
      if (Array.isArray(r?.shadowed)) setAgentShadowed(r.shadowed)
      // **按刚写入的那一层读回**：两层同名时按名读会拿到生效的那一份，
      // 于是「保存全局那份」之后编辑器显示的是项目级那份——界面与磁盘因此分叉。
      const fresh = await getAgent(cwd, name, scope)
      setAgentCurrent(fresh)
      // 保存后立即重算预览：面板显示的必须是**刚落盘**那一份定义算出来的结果。
      // 与模式侧（`loadModeEffective` 里那句）**必须同口径**：只算生效预览、不先作废指令预览，
      // 就会把上一份 system 全文留在面板里 —— 而端点（`GET /api/prompt/preview`）
      // 是**按已保存定义即时重算**的（2026-10-15 实测：保存前后 system 长度 48120 → 48138，
      // 新增的那句立刻出现在返回值里），因此“不刷新”就是看到改前那份，
      // 面板旁边还写着“保存成功”——用户会以为自己刚写的指令已经生效。
      setPromptPreview(null)
      loadAgentEffective(name)
      const where = r?.file || (scope === 'global' ? `<数据目录>/agents/${name}.md` : `.coder/agents/${name}.md`)
      setAgentSaved(`已写入 ${where}，改动从下一个任务起生效`)
    } catch (e) {
      setAgentErr(errorMessage(e, '保存失败'))
    } finally {
      setAgentBusy('')
    }
  }

  /// 删除该类型在指定作用域层的定义文件（内置类型无文件时后端返回 404）。
  ///
  /// `label` 可覆盖成功文案（「删除一份不生效的文件」要说明它从来没生效过，否则用户会以为
  /// 自己删掉了一个正在用的类型）。选中态一律作废：被删的正是当前编辑的那一份时，
  /// 它的生效来源已回落到下一层，继续显示旧详情就是界面与磁盘分叉。
  const removeAgentDef = async (name, scope, label = null) => {
    const cwd = currentCwdRef.current || ''
    if ((!cwd && scope !== 'global') || !name) return
    setAgentBusy('delete')
    setAgentErr('')
    setAgentSaved('')
    try {
      const r = await deleteAgent(cwd, name, scope)
      if (Array.isArray(r?.agents)) setAgentList(r.agents)
      if (Array.isArray(r?.shadowed)) setAgentShadowed(r.shadowed)
      setAgentCurrent(null)
      setAgentEffective(null)
      // 定义没了，指令预览也必须跟着消失（与模式侧同口径）：留着会显示一份已不存在的定义
      // 算出来的 system 全文，而面板里那个「刷新」按钮会去拉一个 404 的名字。
      setPromptPreview(null)
      const where = r?.file || (scope === 'global' ? `<数据目录>/agents/${name}.md` : `.coder/agents/${name}.md`)
      setAgentSaved(label ? `${label}：已删除 ${where}` : `已删除 ${where}`)
    } catch (e) {
      setAgentErr(errorMessage(e, '删除失败'))
    } finally {
      setAgentBusy('')
    }
  }

  return {
    agentList, agentShadowed, agentGlobalDir,
    agentCurrent, agentEffective, agentPreviewBusy,
    agentBusy, agentErr, agentSaved,
    loadAgents, loadAgent, loadAgentEffective, saveAgentDef, removeAgentDef, removeShadowedAgent,
  }
}
