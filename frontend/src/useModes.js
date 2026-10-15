// 设置页「模式」分区的**编辑态状态簇**：选中详情 / 在途 / 错误 / 成功说明 / 生效预览。
//
// 为什么抽成 hook：与 `useAgents.js` 同一理由（两者同构）——这簇共 7 个 state + 7 个 handler，
// 要在「进分区拉清单、切会话失效、选条目读详情、保存/删除回填、删除不生效文件」五处被触碰；
// 散在 App 的三千行里时，任一处漏掉「作废预览」都会留下陈旧读数。
//
// **两个符号刻意留在宿主**（不由本 hook 拥有）：
//  - `modes`（清单）：输入框的模式选择器、侧栏徽标、模式锁定判据都在读它——同一份
//    `GET /api/modes` 读数，两处各存一份必然漂移；
//  - `promptPreview` / `promptPreviewBusy`（指令预览）：**两个分区共用**的 state
//    （子代理侧也用），宿主传 setter 进来由本 hook 负责作废。
import { useState } from 'react'
import { getModes, getMode, getModeEffective, putMode, deleteMode } from './api.js'
import { modesPayloadRows } from './modeEditor.js'
import { errorMessage } from './toolsCatalog.js'

/// `currentCwdRef`：当前会话的工作区（ref 形态 —— 切会话路径上读到的必须是**当下**值）；
/// `setModes`：清单是宿主持有的共享件，本 hook 只负责写；
/// `setPromptPreview`：指令预览的作废入口（两分区共用）；
/// `refreshTools`：保存/删除后输入框的工具清单要跟着更新（模式改了白名单）。
export function useModes({ currentCwdRef, setModes, setPromptPreview, refreshTools }) {
  // 「模式」分区：新建/编辑/删除模式定义文件。**两层载体**：项目级
  // `<工作区根>/.coder/modes/<name>.md`（只属本工作区）与全局 `<数据目录>/modes/<name>.md`
  // （所有工作区共用）。目标工作区恒为当前会话那个；全局层不依赖工作区。
  // 注意：清单本身复用输入框模式选择器那份 `modes` 状态（同一份 GET /api/modes 读数，
  // 两处各存一份必然漂移）。这里只新增编辑器需要的那几个。
  const [modeCurrent, setModeCurrent] = useState(null)  // 当前选中模式的完整详情（含 prompt 正文）
  const [modeBusy, setModeBusy] = useState('')          // 分区的读/写在途（'load'|'save'|'delete'|''）
  const [modeErr, setModeErr] = useState('')            // 错误条
  const [modeSaved, setModeSaved] = useState('')        // 保存/删除成功的一行说明
  const [modeGlobalDir, setModeGlobalDir] = useState('') // 全局层落点（后端下发，供提示/新建路径展示）
  // 生效预览（只读端点）：该模式下**实际会下发**哪些工具、被哪一层拦下。
  // 与 `modeCurrent` 分开：详情是「定义长什么样」，预览是「按它实际会发生什么」，
  // 两者按同一次读取同步刷新，但任一失败都不该让另一个消失。
  const [modeEffective, setModeEffective] = useState(null)
  const [modePreviewBusy, setModePreviewBusy] = useState(false)

  // ---------------- 设置页「模式」分区：自定义运行模式 ----------------
  // 每个模式对应 `<工作区根>/.coder/modes/<name>.md`，整份覆盖写入。
  // 目标工作区**恒为当前会话的工作区**（同旧工具开关面板的理由：让「改哪个项目」
  // 变成一个可以忘记的状态会静默写错文件）；「选哪个项目」由切会话表达。

  /// 拉该 cwd 的模式清单。**切换会话时选中态作废**：编辑器的 prompt/tools 必须跟着
  /// 正在编辑的工作区走，残留上一个工作区的正文会把改动写进别人的 `.coder/modes/`。
  const loadModes = async (cwd) => {
    setModeCurrent(null)
    // 预览与详情同生命周期：切会话/切工作区时一并作废，避免显示上一个工作区的读数。
    setModeEffective(null)
    setModeErr('')
    setModeSaved('')
    // **不再因 cwd 为空而清空清单**（2026-10-10 改）：`/api/modes` 不带 cwd 也返回
    // 内置 + 全局两层。旧实现这里 `setModes([])` 直接返回，于是「没打开任务时」
    // 设置页永远只有一句「先打开任务」——前面几轮重做列表/两栏/三层导航用户全都没看见。
    setModeBusy('load')
    try {
      const r = await getModes(cwd)
      // 生效清单 + **被更高优先层覆盖的那一份**（见 `modesPayloadRows` 的说明）。
      setModes(modesPayloadRows(r))
      // 全局层落点由后端下发（不硬编码数据目录），供作用域提示与新建路径展示用。
      setModeGlobalDir(typeof r?.global_dir === 'string' ? r.global_dir : '')
    } catch (e) {
      // 读失败就清空：宁可列表空着，也不要把上一次的成功读数当成「这个工作区的现状」。
      setModes([])
      setModeGlobalDir('')
      setModeErr(errorMessage(e, '模式清单读取失败'))
    } finally {
      setModeBusy('')
    }
  }

  /// 读取单个模式的完整详情（含 prompt 正文）。编辑器初始化用。
  ///
  /// `scope` 是该条定义**自己所在的层**：两层同名时按名读只能拿到此刻生效的那一份
  /// （项目级优先），于是「点全局那行的编辑」会加载到项目级的内容——用户既改不到、
  /// 也看不到自己要点的那条。传了 scope 就精确读该层。
  /// **内置层例外**（与 `loadAgent` 同一处修复）：内置定义没有层文件，
  /// 传 `project` 在无工作区会话下会吃一个「需要 cwd」的 400——不带 scope 读生效层。
  const loadMode = async (name, scope) => {
    const cwd = currentCwdRef.current || ''
    if (!name) return
    setModeErr('')
    setModeSaved('')
    try {
      const r = await getMode(cwd, name, scope === 'project' || scope === 'global' ? scope : '')
      setModeCurrent(r)
      // 顺带算一遍生效预览：它按**已保存的**定义计算，与详情同一个来源，因此不会出现
      // 「编辑器显示 A、预览算的是 B」。失败不阻断详情（预览是辅助信息，不是编辑的前提）。
      loadModeEffective(name)
    } catch (e) {
      setModeCurrent(null)
      setModeErr(errorMessage(e, '模式详情读取失败'))
    }
  }

  /// 生效预览（**只读**端点）：该模式下实际会下发哪些工具、被哪一层拦下。
  ///
  /// 有意**不**在草稿变化时自动重算：端点算的是**已保存**的定义，草稿未保存时重算只会
  /// 得到同一份旧读数，却让人以为「我改了它没反应」。因此只在选中 / 保存后拉取，
  /// 面板里另有「刷新」按钮与「草稿未保存」提示。
  const loadModeEffective = async (name) => {
    const cwd = currentCwdRef.current || ''
    if (!name) { setModeEffective(null); return }
    setModePreviewBusy(true)
    // 换模式时清掉上一个模式的指令预览，避免显示陈旧读数（刷新按钮会重取）。
    setPromptPreview(null)
    try {
      const r = await getModeEffective(cwd, name)
      setModeEffective(r)
    } catch (e) {
      // 预览失败不写全局错误条（会与保存/删除的错误混在一起）：清空并让面板显示「尚未读取」。
      setModeEffective(null)
    } finally {
      setModePreviewBusy(false)
    }
  }


  /// 取一份模式详情**但不改动任何界面状态**——供「新建时以某个模式为模板」用。
  ///
  /// 为什么不能复用 `loadMode`：那个会把详情写进 `modeCurrent`，于是「正在编辑的那个模式」
  /// 会被模板的内容顶掉。列表行也不能替代它：`GET /api/modes` 刻意不返回 `prompt` 正文
  /// （只给 `has_prompt`），拿列表行当模板会得到一个正文被静默清空的副本。
  const fetchModeTemplate = async (name, scope) => {
    const cwd = currentCwdRef.current || ''
    if (!name) return null
    // 模板按它**自己那一层**取：同名两层时按名读会拿到生效的那一份，
    // 于是「以全局那份为模板」实际复制的是项目级的内容（用户无从察觉）。
    return getMode(cwd, name, scope)
  }

  /// 保存模式（新建或编辑；后端整份覆盖该层级的 .md）。`scope` 决定写哪一层（缺省项目级）。
  /// **用响应里的 modes 回填列表**，不只回显草稿——后端可能压缩 description、
  /// 归一 tools 顺序，界面显示的必须是落盘那一份。
  const saveMode = async (name, payload, scope) => {
    const cwd = currentCwdRef.current || ''
    // 全局层不依赖工作区（cwd 可空）；项目级必须有工作区。
    if ((!cwd && scope !== 'global') || !name) return
    setModeBusy('save')
    setModeErr('')
    setModeSaved('')
    try {
      const r = await putMode(cwd, name, payload, scope)
      setModes(modesPayloadRows(r))
      // 回填当前详情（保留服务端算出来的字段：file / source / 内部字段）。
      // **按刚写入的那一层读回**：两层同名时按名读会拿到另一层的内容，
      // 于是「保存全局那份」之后编辑器显示的是项目级那份——界面与磁盘因此分叉。
      const fresh = await getMode(cwd, name, scope)
      setModeCurrent(fresh)
      // 保存后立即重算预览：面板显示的必须是**刚落盘**那一份定义算出来的结果
      // （否则用户改完白名单看不到效果变化，只能靠猜）。
      loadModeEffective(name)
      const where = r?.file || (scope === 'global' ? `<数据目录>/modes/${name}.md` : `.coder/modes/${name}.md`)
      setModeSaved(`已写入 ${where}，改动从下一个任务起生效`)
      // 作用域变了（全局写会改变输入框选择器的清单无关，但刷新一次更稳）
      refreshTools()
    } catch (e) {
      setModeErr(errorMessage(e, '保存失败'))
    } finally {
      setModeBusy('')
    }
  }

  /// 删除该模式在指定作用域层的定义文件（`scope` 缺省项目级；内置无文件时后端返回 404）。
  const removeMode = async (name, scope) => {
    const cwd = currentCwdRef.current || ''
    if ((!cwd && scope !== 'global') || !name) return
    setModeBusy('delete')
    setModeErr('')
    setModeSaved('')
    try {
      const r = await deleteMode(cwd, name, scope)
      setModes(modesPayloadRows(r))
      setModeCurrent(null)
      // 定义没了，预览也要跟着消失（留着会显示一份已不存在的定义的读数）
      setModeEffective(null)
      // 指令预览同理：它的 data 是上一次选中时拉的，删除后已无对象可刷新。
      setPromptPreview(null)
      const where = r?.file || (scope === 'global' ? `<数据目录>/modes/${name}.md` : `.coder/modes/${name}.md`)
      setModeSaved(`已删除 ${where}`)
      // 被删的可能正是当前会话用的模式，输入框选择器的清单要跟着更新
      refreshTools()
    } catch (e) {
      setModeErr(errorMessage(e, '删除失败'))
    } finally {
      setModeBusy('')
    }
  }

  return {
    modeCurrent, modeBusy, modeErr, modeSaved, modeGlobalDir,
    modeEffective, modePreviewBusy,
    loadModes, loadMode, loadModeEffective, fetchModeTemplate,
    saveMode, removeMode,
  }
}
