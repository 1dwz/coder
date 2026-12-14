import { useEffect, useMemo, useRef, useState } from 'react'

import type { CommandRow } from '@/state/query'
import { describeError } from '@/live/finalize'
import { isPolishAborted, usePolishAction } from '@/state/polish'
import { useCommands, useFiles, useMessages, useQueue, useSessions, useSkills } from '@/state/query'
import { useUi, type PendingImage } from '@/state/ui'
import { Bar, Button, Row, Toolbar } from '@/ui'
import { SessionModelPicker } from '@/features/panels/SessionModelPicker'
import { RoleSwitcher } from '@/features/composer/RoleSwitcher'
import { useComposerActions } from '@/features/thread/hooks'
import { useRunActions, usePasteActions } from '@/state/actions'
import { canApplyPolish, polishNotes, validatePolishInput } from '@/features/composer/polishModel'
import { useNotice } from '@/state/notify'
import { QueueBar } from '@/features/composer/QueueBar'
import {
  begin as compactBegin,
  compactNoteText,
  isNoteForSession,
  reject as compactReject,
  settle as compactSettle,
  type CompactPlan,
} from '@/features/composer/compactModel'
import {
  ACCEPT_IMAGE_ATTR,
  MAX_TOTAL_IMAGE_BYTES,
  fileToImage,
  pickImageFiles,
} from '@/features/composer/images'
import {
  SLASH_GROUPS,
  buildFileCandidates,
  buildSlashCandidates,
  detectTrigger,
  spliceTrigger,
  type Candidate,
  type Trigger,
} from '@/features/composer/mention'
import { decidePaste, spillInsertText, spillNotice } from '@/features/composer/pasteModel'
import { isImeComposing } from '@/text/keyboard'

/**
 * `@` 候选一次展示几条。
 *
 * 与 `mention.ts::buildFileCandidates` 的缺省值**必须相等**（那边不传就按 8 切）：
 * 这里用它判「列表是不是被截了」，两边漂移就会在「刚好 8 条」时静默不提示。
 * `mention.test.ts` 的「缺省上限与界面判据同值」钉住这一对。
 */
const FILE_CANDIDATE_LIMIT = 8

/**
 * 后端 `GET /api/files` 单次返回上限（`routes/files.rs::FILE_LIST_LIMIT`）。
 *
 * 前端拿不到这份清单的完整度：超过 200 个工作区里，靠后的文件**搜名字也搜不到**。
 * 两个用途：① `@` 无匹配时把它写进提示（否则用户会把「没列进来」当成「真没有」）；
 * ② 它是**展示**值，不参与筛选；真的需要改它时先改后端。
 */
const FILE_LIST_LIMIT = 200

/**
 * 输入区：Enter 发送 / Shift+Enter 换行 / Esc 停止 / @ 引用文件 / / 命令与技能 / 图片三入口。
 *
 * 五条关键判据（都来自旧实现的真实踩坑）：
 * 1. **草稿按会话分桶**：切走再切回不能丢，也不能串到别的会话（`state/ui.ts`）。
 * 2. **有活跃会话时按钮语义明确**：`发送` / `排队` / `停止` 是三个不同动作，
 *    不合成一个「发送」——用户必须能预知点下去会发生什么。
 * 3. **失败必须可归因**：409（会话忙）、413（太大）、断网各给一句可执行的提示。
 * 4. **图片三条入口共用一条链路**（见 `images.ts` 文件头）：粘贴 / 拖拽 / 「+」按钮
 *    最终都调 `addImageFiles`。任何一条走别的路，压缩与大小校验就会在入口之间分叉。
 * 5. **`/` 候选必须含技能**：`/` 是「我能叫谁干活」的入口，技能（`use_skill`）与流程命令
 *    （`use_command`）是同一套能力的人机两个入口，只列其中一个另一个就只能背名字手打。
 */
export function Composer({ sessionId, cwd }: { sessionId: string; cwd: string }) {
  const draft = useUi((s) => s.drafts[sessionId] ?? '')
  const setDraft = useUi((s) => s.setDraft)
  const clearDraftIfUnchanged = useUi((s) => s.clearDraftIfUnchanged)
  const images = useUi((s) => s.draftsImages[sessionId] ?? EMPTY_IMAGES)
  const addDraftImages = useUi((s) => s.addDraftImages)
  const removeDraftImage = useUi((s) => s.removeDraftImage)
  const actions = useComposerActions(sessionId)
  const runActions = useRunActions()
  /** 长文本粘贴落盘（`POST /api/paste`，与创建任务无关的写动作） */
  const pasteActions = usePasteActions()
  const polish = usePolishAction(sessionId)
  const { data: files, error: filesError } = useFiles(sessionId)
  const filesErrorDismissed = useUi((s) => s.filesErrorDismissed[sessionId] ?? false)
  const dismissFilesError = useUi((s) => s.dismissFilesError)
  const { data: commands } = useCommands(cwd)
  const { data: skills } = useSkills(cwd)
  const { data: messages } = useMessages(sessionId)
  const { data: queue, error: queueError } = useQueue(sessionId)
  // 会话列表用来读当前会话的 `active_run`（「↑ 插入」的可用性）与 `model`
  // （输入区上方的会话模型切换）。与侧栏同源：再自己算一次「在不在跑」就一定会分叉。
  const { data: sessions = [] } = useSessions()
  const session = sessions.find((s) => s.id === sessionId)
  /**
   * 本地插入回执。3 秒后自动消失：它是「刚刚那一下的确认」，不是持续状态。
   * 不设成持久值——否则真进历史后它还在，会让人以为还有东西没生效。
   *
   * **必须绑会话**：`Composer` 不带 `key`（`App.tsx` 与 `switchRemount.test.tsx` 都
   * 明确要求不重挂），组件实例会跟着切会话一路活下去。只存一个数时，在 A 会话插入后
   * 3 秒内切到 B，B 的输入区上方就凭空出现「已插入 1 条」——而 B 一条都没插过
   * （2026-12 审查 P3）。与 `compact` 回执同一把尺（`isNoteForSession`）。
   */
  const [justInserted, setJustInserted] = useState<{ sessionId: string; n: number } | null>(null)
  const insertedHere = justInserted?.sessionId === sessionId ? justInserted.n : 0
  useEffect(() => {
    if (!justInserted) return
    const t = setTimeout(() => setJustInserted(null), 3000)
    return () => clearTimeout(t)
  }, [justInserted])
  /**
   * 「已插入、模型还没看到」的条数。
   *
   * 两个数据源取**较大值**，各自覆盖对方的盲区：
   *
   * 1. 后端 `pending_inputs`（`run_inputs` 里 `consumed=0`）：权威、跨 F5，
   *    但**窗口极短**——实测插一条后几秒内就被下一轮边界消费，`pending` 归 0。
   * 2. 本地确认（`justInserted`）：提交成功即出现，不依赖那次重拉能否赶上窗口。
   *
   * 为何必须补第二路（2026-10-29 操作者报「插入完全看不到，实际已经插入了！」）：
   * 只靠后端那路时，用户看到提示的前提是「重拉恰好落在几秒的 pending 窗口内」。
   * 插入往往发生在刚写完一句话的时候，而那一轮很可能马上就结束——于是提示
   * 从头到尾没出现过。对「发出去就改不了」的写入动作，「刚才那一下成没成」
   * 必须给个确定的回执，不能赌时序。
   */
  const pendingCount = Math.max((messages?.pending_inputs ?? []).length, insertedHere)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  /**
   * 手动压缩的会话级状态（三条并发风险见 `compactModel.ts` 文件头）。
   * 归属校验在渲染处再做一次（`isNoteForSession`），不靠「每个切会话路径都记得清」。
   */
  const [compact, setCompact] = useState<CompactPlan | null>(null)
  /** 有活跃任务时不许压：后端会 400，按钮应提前说清原因。 */
  const compactBusy = actions.running
  const compactPhase = isNoteForSession(compact, sessionId) ? compact?.phase ?? 'idle' : 'idle'
  /**
   * 压缩回执改走**全局提示通道**（2026-10-31 操作者报「这个压缩消息这么不消失」）。
   *
   * 旧实现自己在输入区上方渲染一行 `<p>`，且没有清除路径——于是「已折叠 1197 条…」
   * 一旦出现就永久占据输入区上方，直到刷新页面。
   *
   * 现在按语义分级，判据与全文其它提示同一把尺：
   * - 成功 / 没压成 = `info`：5 秒自动消失（`INFO_NOTICE_MS`）；
   * - 失败 = `error`：常驻到人点 ✕（失败原因不该自动消失）。
   * 展示位置统一在 `NoticeHost`，本组件不再自己画回执。
   */
  const writeNotice = useNotice((s) => s.notify)
  /**
   * 执行一次手动压缩。
   *
   * 先 `begin` 占位（连点保护：后端没有去重，两次并发摘要会把同一批历史压两遍），
   * 成功后 `settle`、失败 `reject`。重拉消息由 `runActions.compact` 内部完成
   * （被折叠的行不再可见、多出一条检查点卡）。
   */
  const runCompact = async () => {
    const prev = compact
    const next = compactBegin(prev, sessionId)
    if (next === prev) return // 连点：正在跑
    setCompact(next)
    //
    // **必须把 `next`（本次的 running 态）交给 settle/reject，不能传闭包里的 `prev`**
    // （2026-10-31 操作者报「运行了压缩上下文失败了？没有变化 没有反应」的真因）：
    // `settle` / `reject` 的第一句都是「不是 running 就原样返回」。首次点击时
    // `prev === null`，于是 `settle(null, …)` 返回 **null**，`reportCompact(null)`
    // 又被 `isNoteForSession` 挡下 —— 成功与失败**都写不出一条提示**，界面全程沉默。
    // 而压缩其实成功了（实测 220k → 56.1k，库里多出一条 `role='summary'`）。
    // `setCompact(next)` 是异步的，本次闭包里读 `compact` 仍是旧值，所以只能显式传下去。
    try {
      const raw = await runActions.compact(sessionId)
      const after = compactSettle(next, sessionId, raw)
      setCompact(after)
      reportCompact(after)
    } catch (e) {
      const after = compactReject(next, sessionId, describeError(e))
      setCompact(after)
      reportCompact(after)
    }
  }
  /**
   * 把压缩结算结果写成一条全局提示。
   *
   * 为何拿返回值而不从 state 再读：`setCompact` 是异步的，读完拿到的是**旧值**，
   * 提示会晚一拍甚至不出现。直接上报返回值，两件事就解耦了。
   */
  const reportCompact = (p: CompactPlan | null) => {
    if (!isNoteForSession(p, sessionId)) return
    const text = compactNoteText(p)
    if (!text) return
    // `running` 不上报：按钮上已有「压缩中…」，再弹一条只是噪声
    if (p!.phase === 'running') return
    if (p!.phase === 'failed') writeNotice(p!.error || text, 'error')
    else writeNotice(text, 'info')
  }
  const [pop, setPop] = useState<Trigger | null>(null)
  /** 当前高亮的候选下标（分组渲染后仍是**一个**连续下标：键盘上下移动跨组连续） */
  const [pick, setPick] = useState(0)
  const [dragOver, setDragOver] = useState(false)
  /** 长文本落盘中（防止边写边再粘一次造成两次写入） */
  const [spilling, setSpilling] = useState(false)
  const ta = useRef<HTMLTextAreaElement | null>(null)
  const fileInput = useRef<HTMLInputElement | null>(null)
  /**
   * 在飞的「优化指令」请求的取消句柄——**只给「再点一次」用**。
   *
   * 2026-12 操作者报告：「切会话会把优化请求中断」。旧实现把 abort 挂在
   * `useEffect(..., [sessionId])` 的清理里，于是「点完优化 → 去看另一个会话」等于把这次
   * 几十秒的调用直接扔掉：上游钱花了、结果没了，切回来草稿还是旧的。而当初挂 abort 的
   * 理由（“回填会写进另一个会话”）并不成立：回填走的是 `setDraft(发起时的 sessionId, …)`，
   * 草稿本来就按会话分桶。所以切会话不再中止，只保留「重开一次时取消上一次」。
   *
   * 用 `useRef` 而不是 state：它只在事件处理里读写，不参与渲染。
   */
  const inFlight = useRef<AbortController | null>(null)
  /**
   * 「用户此刻在看哪个会话」的快照（每渲染更新）。
   *
   * 回填发生在 `await` 之后，那时闭包里的 `sessionId` 是**发起优化那一刻**的那个，
   * 而用户可能已经在别处。用它分两种情形：同一个会话 → 就地报错/提示；已切走 → 改用
   * 全局提示（否则一个属于别的会话的错误会弹在你当前正在做的事上）。
   */
  const sessionNow = useRef(sessionId)
  sessionNow.current = sessionId
  /**
   * 「发起这次调用的那个组件实例还活着吗」。
   *
   * 为什么 `sessionNow` 单独不够：它只回答「现在看的是不是同一个会话」，而真实结构里
   * 切走 = **卸载**（`App.tsx` 给 `SessionPane` 挂了 `key={sessionId}`，整块重建）。
   * 已卸载的实例不会再渲染，它的 `sessionNow.current` 永远停在发起那一刻的 id，
   * 于是 `sessionNow.current === sessionId` **恒真**：失败提示走 `setError` 写进已卸载
   * 组件被 React 静默丢弃，兜底的全局提示分支永远走不到——用户看到的是
   * 「点了一下、失败了、界面上什么也没有」。
   *
   * 反向对照：去掉 `failToUser` 里的 `alive.current &&` → `Composer.test.tsx` 的
   * 「优化失败时若已切走（组件卸载），提示转成全局提示」红（notice 始终为空）。
   */
  const alive = useRef(true)
  useEffect(() => {
    // StrictMode 下挂载会被跑两次：进来先置回 true，清理时才是准确的「已卸载」。
    alive.current = true
    return () => {
      alive.current = false
    }
  }, [])
  // 自增高：最多 40vh，再高就内部滚动（否则输入区会把对话区顶没）
  useEffect(() => {
    const el = ta.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, Math.round(window.innerHeight * 0.4))}px`
  }, [draft])

  /**
   * 把 `File` 列表加进待发送图。
   *
   * **三条入口的唯一汇合点**（粘贴 / 拖拽 / 「+」按钮）。超限与解码失败在这里统一
   * 冒一条可读的横幅：静默丢弃会让用户以为「选了没反应」。
   *
   * 两道校验，判据都必须**先于**请求发生：
   * ① 单图上限 → `fileToImage` 内部；
   * ② 已选图片的 base64 **总和** → 这里。后端 `MAX_CHAT_IMAGE_BYTES` 是总和上限，
   *    不在这里挡的话，用户会在点发送后才收到一条与图片无关的错误提示。
   */
  const addImageFiles = async (list: FileList | File[] | null | undefined) => {
    const arr = list ? Array.from(list) : []
    if (arr.length === 0) return
    const added: PendingImage[] = []
    const errors: string[] = []
    for (const f of arr) {
      const r = await fileToImage(f)
      if (!r) continue
      if ('error' in r) {
        errors.push(r.error)
        continue
      }
      added.push(r)
    }
    if (added.length > 0) {
      /*
       * 追加而不是整体覆盖，总量在**写入前现读 store** 重算。
       *
       * 为何不能用渲染期的 `images` 快照（2026-11 实测）：`fileToImage` 要解码、压缩，
       * 还带 3 秒超时，await 窗口够长；用户在这期间再粘/拖第二张，两个调用各自持有
       * 同一份旧快照。后完成的那个以「旧快照 + 自己的」整体写回，先完成的一批就被
       * 静默抹掉（没有任何提示，内容已经丢了）。总量按旧快照算还会让上限判定偏松——
       * 放过去之后才在后端 `validate_input` 报 413，那条错误与图片无关、用户无法归因。
       *
       * `draftImagesBytes` 与 `addDraftImages` 之间没有 await：这两个调用在同一个
       * 同步片段里，别的批次插不进来，因此预算判定与写入看到的是同一份数据。
       */
      let total = draftImagesBytes(sessionId)
      const fit: PendingImage[] = []
      for (const r of added) {
        if (total + r.data.length > MAX_TOTAL_IMAGE_BYTES) {
          errors.push(
            `图片总大小超过上限（${(MAX_TOTAL_IMAGE_BYTES / 1048576).toFixed(0)}MB），请先移除部分图片再添加`,
          )
          continue
        }
        total += r.data.length
        fit.push(r)
      }
      if (fit.length > 0) addDraftImages(sessionId, fit)
    }
    setError(errors.length > 0 ? errors.join('；') : null)
  }

  const candidates = useMemo<Candidate[]>(() => {
    if (!pop) return []
    if (pop.kind === '@') return buildFileCandidates(pop.query, files ?? [])
    return buildSlashCandidates(
      pop.query,
      skills?.skills ?? [],
      (commands?.commands ?? []) as CommandRow[],
    )
  }, [pop, files, skills, commands])

  /**
   * `@` 候选的两种「空」必须分开报（判据只在这里算一次）：
   * - `filesFailure` 非空：**文件清单拉取失败**（会话 cwd 被删 / 改名 / 网络共享受断开），
   *   后端已经给出带路径与 OS 原因的可执行文案，原样透出；
   * - 否则才是真的「没有匹配」。
   *
   * 合成一句话（都说成「没有匹配」）的代价是**把人送去改关键词**，而真正要改的是工作区。
   * 与右栏「还没建清单 / 读取失败」两种空态分开同一把尺。
   */
  const filesFailure = pop?.kind === '@' && filesError ? describeError(filesError) : null
  /** 用户已主动关掉失败提示：此时**什么也不说**——「没有匹配」在这时是谎话。 */
  const filesFailureMuted = filesFailure !== null && filesErrorDismissed

  /**
   * 长文本粘贴落盘（`POST /api/paste`）。
   *
   * 为何必须有一条落盘的路径（而不是搮着大文本发）：单条消息正文上限是 1 MiB，
   * 而 `/api/paste` 是 5 MiB——两个上限差 5 倍，中间那一段内容**既发不出去、
   * 也没有任何入口**. 旧实现让用户直接撞 413，而那条错误文案又写着「长文本请改用
   * 大文本粘贴」——一个界面上不存在的功能。
   *
   * 成功后把 `@相对路径` 插到**光标处**（而不是追加到末尾）：用户可能已经写了一半，
   * 粘贴的内容正好该出现在那里。
   */
  const spillPaste = async (text: string, at: number) => {
    setSpilling(true)
    setError(null)
    try {
      const r = await pasteActions.savePaste(sessionId, text)
      const insert = spillInsertText(r.path)
      const cur = useUi.getState().drafts[sessionId] ?? ''
      // 用**当前**草稿重算插入位置：落盘是异步的，这期间用户可能又敲了几个字。
      // 光标越界时尾部插入（不报错：内容已经落盘了，丢位置信息比丢内容严重得多）。
      const pos = Math.min(Math.max(at, 0), cur.length)
      setDraft(sessionId, `${cur.slice(0, pos)}${insert}${cur.slice(pos)}`)
      writeNotice(spillNotice(r.path, r.bytes), 'info')
      requestAnimationFrame(() => {
        const el = ta.current
        if (!el) return
        const caret = pos + insert.length
        // **只在用户本来就在这个输入框里时才接管焦点与光标**。
        //
        // 落盘是异步的（写盘 + 一次 HTTP），这期间他可能已经点开别的输入、去看历史、
        // 甚至切到别的应用再回来。无条件 `focus()` 会把他从正在做的事里拽回来，
        // 并把光标钉在一个他并没打算继续输入的位置——而界面看起来「什么都没发生」。
        // 焦点在 `body`（没有任何输入被激活）时仍然接管：那是他刚粘贴完、正要接着写。
        const active = document.activeElement
        if (active && active !== el && active !== document.body) return
        el.focus()
        el.setSelectionRange(caret, caret)
      })
    } catch (e) {
      setError(describeError(e))
    } finally {
      setSpilling(false)
    }
  }

  // 候选集变化（继续打字/换了来源）时把高亮拉回第一条：否则下标可能越界，
  // Enter 会选中一个已经不在列表里的项（表现为「按 Enter 没反应」）。
  useEffect(() => {
    setPick(0)
  }, [candidates.length, pop?.kind, pop?.query])

  /** 选中一个候选：用 `insert` 替换掉「触发符 + query」那一段。 */
  const applyCandidate = (c: Candidate) => {
    if (!pop) return
    const next = spliceTrigger(draft, pop, c.insert)
    setDraft(sessionId, next)
    setPop(null)
    const caret = pop.at + c.insert.length
    requestAnimationFrame(() => {
      const el = ta.current
      el?.focus()
      el?.setSelectionRange(caret, caret)
    })
  }

  const submit = async (mode: 'send' | 'queue' | 'input') => {
    const text = draft.trim()
    // 只有图片没有文字也允许发送（后端 `validate_input` 接受「空正文 + 有图」）
    if ((!text && images.length === 0) || busy) return
    setBusy(true)
    setError(null)
    // 提交前的**快照**：`send` 是一次真实 HTTP 往返，而输入框在等待期间没有 disabled
    // （只挂 `aria-busy`）。用户在窗口里接着写的字 / 粘的图既没发出去、又会被清掉——
    // 两道都不对（2026-12 审查 P1）。快照用**未 trim 的原文**：store 里存的就是它。
    const snapshotText = draft
    const snapshotImages = images.length
    try {
      const payload = images.map(({ mime, data }) => ({ mime, data }))
      if (mode === 'send') await actions.send(text, payload)
      else if (mode === 'queue') await actions.queue(text, payload)
      else {
        await actions.input(text, payload)
        // 只有**真的提交成功**才给回执（抛错会走下面的 catch，不给假确认）。
        // 累加而非置 1：连插两条时显示“2 条”，与服务端口径一致。
        setJustInserted((prev) =>
          // 累加而非置 1：连插两条时显示「2 条」，与服务端口径一致。累加只在**同一会话**里
          // 做；换会话后从头算（切回来时旧回执早已过期）。
          prev && prev.sessionId === sessionId
            ? { sessionId, n: prev.n + 1 }
            : { sessionId, n: 1 },
        )
      }
      // 只清「仍是本次提交那一份」：与 `polishDraft` 同一把尺（那边也有同样的比较）。
      // 不等就什么都不动——新写的字与刚粘的图留在输入框，用户看得出来它们没发出去。
      clearDraftIfUnchanged(sessionId, snapshotText, snapshotImages)
      setPop(null)
    } catch (e) {
      setError(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  const canSubmit = Boolean(draft.trim()) || images.length > 0
  const queued = queue?.queue ?? []
  /**
   * 当前会话**正在执行**的 run id（队列条上的「↑ 立刻插入」靠它）。
   *
   * 取自会话列表的 `active_run`（与侧栏运行中圆点同源，已有 3s/15s 轮询与 SSE 兜底）。
   * 只认 `status === 'running'`：`pending`（已建行未开跑）与终态都不能插入——
   * 后端 `POST /api/runs/:id/input` 对非活跃 run 回 409。
   */
  const activeRunId =
    sessions.find((s) => s.id === sessionId)?.active_run?.status === 'running'
      ? (sessions.find((s) => s.id === sessionId)?.active_run?.id ?? null)
      : null
  /**
   * `/` 补全里出现了几个不同来源（命令 / 技能）。
   *
   * 组标题的价值是**区分来源**；只有一组时它既不区分任何东西、又白吃掉一行
   * 候选的高度（本机 `/api/commands` 返回 0 条，屏幕上只有技能一组）。
   * 判据取「实际渲染出的分组数」而不是「命令数是否为 0」：后者在
   * 「有命令但全被 query 过滤掉」时会让标题又长回来。
   */
  const slashGroupCount = useMemo(() => new Set(candidates.map((c) => c.group)).size, [candidates])
  /**
   * 「优化指令」：把草稿交后端改写一次，结果**回填输入框**（不发送）。
   *
   * 六条判据，都来自「这个按钮会把用户正在写的字换掉」这个事实：
   * 1. **回填前判可回填**（`canApplyPolish`）：空串或与原文逐字相同时不动输入框——
   *    点一下按钮就把正文清空，比不点更糟。
   * 2. **回填不抢焦点、不移动光标**：用户可能正在别处看一眼，回来时字已经变了但不该被
   *    打断。所以只 `setDraft`，不 `focus()`。
   * 3. **失败必须可归因**：走与发送同一个 `error` 横幅（上限/未配置模型/上游失败文案由
   *    后端给出，`describeError` 负责把 `ApiError` 变成人话）。
   * 4. **忙态互斥**：优化期间按钮禁用（再点一次只是再花一次上游的钱）；但它**不与发送互斥**
   *    ——会话正在跑时也能先把自己的下一句话改好（后端该端点不碰 run 活跃位）。
   * 5. **草稿在等待期间被改过就不回填**（2026-11 实测缺陷）：旧实现拿 `text`（点击那一刻
   *    的快照）与结果比较后直接 `setDraft`。而这次调用可能几十秒——用户等不及、继续往下写，
   *    结果一到就把**他新写的字整段覆盖掉**，且没有任何提示（界面表现是「字自己变了」）。
   *    判据取「此刻的草稿仍等于快照」：不等就**不动输入框**，只说明「原文已变，结果未回填」。
   * 6. **切会话不中止**（2026-12 操作者报告）：旧实现把 abort 挂在 `[sessionId]` 的清理里，
   *    于是「点完优化 → 去看另一个会话」就把这次几十秒的调用连同结果一起扔掉。改为：请求
   *    跑完，结果回填到**发起优化的那个会话**（草稿按 `sessionId` 分桶，不会串会话），
   *    用户不在那儿时用一条全局提示说一句。中止只剩一个入口：再点一次按钮。
   */
  /**
   * 把「这次点击的结果不如预期」告诉用户——**说在对的地方**。
   *
   * 用户可能在等结果时切走了：那时把横幅弹在当前组件上，等于把一个属于别的会话的失败
   * 算在他正在做的事头上（而且他根本不知道那是哪一次点击的回声）。切走了就转成全局提示，
   * 并点名它来自「优化指令」。
   */
  const failToUser = (msg: string) => {
    // 两个判据都要：还活着（否则 `setError` 会被 React 丢掉）**且**用户还看着这个会话
    // （否则一个属于别的会话的错误会弹在他当前正在做的事上）。
    if (alive.current && sessionNow.current === sessionId) setError(msg)
    else writeNotice(`「优化指令」：${msg}`, 'info')
  }

  const polishDraft = async () => {
    const text = draft.trim()
    // 只有图片没文字时也要允许优化（用户往往先拖进截图再打「按这个改」）。
    // 判据与 `submit` 同形：`validatePolishInput` 只看文字，所以空文字 + 有图这里直接放行。
    const invalid = text ? validatePolishInput(text) : images.length > 0 ? null : '先写点内容再优化'
    if (invalid) {
      setError(invalid)
      return
    }
    setError(null)
    // 每次点击一个新的 controller：同时只允许一个（按钮已禁用，这是兵底）。
    // **这是唯一的 abort 入口**：切会话 / 卸载都不再中止（见 `inFlight` 的注释）。
    inFlight.current?.abort()
    const ac = new AbortController()
    inFlight.current = ac
    try {
      // **草稿里的图一起交**：截图 + 「按这个改」是最常见的用法，只发文字时模型
      // 根本不知道「这个」是什么。`url` 只是本地预览用，只传 `mime` / `data`。
      const r = await polish.mutateAsync({
        instruction: text,
        images: images.map(({ mime, data }) => ({ mime, data })),
        signal: ac.signal,
      })
      if (!canApplyPolish(r.instruction, text)) {
        failToUser('模型没有给出可用的改写（返回空或与原文相同），输入框内容未改动')
        return
      }
      // 判据 5：此刻的草稿必须仍是发出去的那份（trim 后），否则用户已经改过了。
      // 读的是 store 里的**现值**而不是闭包里的 `draft`：闭包可能是几秒前的渲染帧。
      // 注意读的是**发起会话**的草稿（`sessionId` 是闭包里的旧值）：用户切走过也不影响。
      const current = (useUi.getState().drafts[sessionId] ?? '').trim()
      if (current !== text) {
        failToUser('等待期间你已经改过草稿，改写结果没有回填（避免覆盖你新写的内容）')
        return
      }
      setDraft(sessionId, r.instruction)
      /*
       * 「结果可用但有代价」的说明，**合成一条**提示写出。
       *
       * `useNotice` 只有一个槽（`notice: Notice | null`）：分两次写，后写的立刻把前一条
       * 盖掉（`notify` 是 `set`，不是队列）——用户只会看到一半，且看到的哪一半取决于
       * 两次写的先后。拼装规则因此抽到 `polishNotes`（纯函数，有单测）：它覆盖
       * 「上下文为空」「上游不认强制工具」「有句子被当成提问删掉」「有模型自述身份行被删」
       * 四类降级，都是真实降级，不该白报。
       */
      const notes = polishNotes(r)
      // 用户已经切到别的会话：结果仍然回填到**发起优化的那个会话**（草稿按会话分桶），
      // 但必须说出来——否则「点了按钮什么也没发生」与「结果跑到别的会话」不可区分。
      if (sessionNow.current !== sessionId) {
        notes.push('改写已完成并回填到发起优化的那个会话的输入框（你当前在看另一个会话）')
      }
      if (notes.length > 0) writeNotice(notes.join('。另有：'), 'info')
    } catch (e) {
      // 主动取消不是错误（用户点了第二次按钮会让旧的作废）。
      if (isPolishAborted(e)) return
      failToUser(describeError(e))
    } finally {
      if (inFlight.current === ac) inFlight.current = null
    }
  }
  const polishing = polish.isPending

  return (
    <div
      className={`f-composer${dragOver ? ' f-composer--drag' : ''}`}
      onDragOver={(e) => {
        // 必须 preventDefault，否则浏览器会用「打开这个文件」接管 drop（图根本到不了这里）
        e.preventDefault()
        if (!dragOver) setDragOver(true)
      }}
      onDragLeave={(e) => {
        // 只在真正离开输入区时清高亮：子元素之间移动也会触发 dragleave
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragOver(false)
      }}
      onDrop={(e) => {
        e.preventDefault()
        setDragOver(false)
        void addImageFiles(pickImageFiles(e.dataTransfer))
      }}
    >
      {error ? (
        <Bar tone="err" role="alert" action={<Button size="sm" tone="ghost" onClick={() => setError(null)}>知道了</Button>}>
          {error}
        </Bar>
      ) : null}

      {/* 待执行队列：贴输入区上方，与对话流严格分开（那里只放已发生的事） */}
      <QueueBar sessionId={sessionId} items={queued} error={queueError} activeRunId={activeRunId} />

      {images.length > 0 ? (
        <div className="f-composer__images">
          {images.map((im, i) => (
            <div key={`${im.data.length}-${i}`} className="f-composer__thumb" title="点击放大预览">
              <img
                src={im.url}
                alt="待发送图片"
                onClick={() => window.open(im.url, '_blank')}
              />
              <button
                type="button"
                className="f-composer__thumb-del"
                aria-label={`移除第 ${i + 1} 张图片`}
                title="移除"
                onClick={() => removeDraftImage(sessionId, i)}
              >
                ×
              </button>
            </div>
          ))}
        </div>
      ) : null}

      {pop && candidates.length > 0 ? (
        <>
          {/*
            **截断提示放在列表外面、列表之前**（而不是列表末尾）：
            ① 它是「列表被截了」的说明，不是一条候选（在列表里会被读屏读成第 N 项）；
            ② 列表已在底部贴输入区，再在它下面插一行会把候选挤动（输入区高度的即时变化比
               一行提示更刺眼）。放上面只在「候选从不满到满」时跳一次。
          */}
          {pop.kind === '@' && candidates.length === FILE_CANDIDATE_LIMIT ? (
            /*
             * `useMemo` 里已 `slice(0, 8)`：一个常见关键词（`src` / `test`）能匹配上百个文件，
             * 而列表没有任何提示——用户会以为「就这 8 个」，分不清「清单不全」与「真只有这几个」。
             * `↑`/`↓` 的循环边界同样在这个上限上（`candidates.length`）。
             * 与 `list_dir` 的「共见 N / 已列出 M」同一把尺：截断必须给可执行出口。
             */
            <div className="f-composer__pop-note" role="status">
              只显示前 {FILE_CANDIDATE_LIMIT} 条：继续输入以缩小范围，或直接手写 @相对路径
            </div>
          ) : null}
          <ul className="f-composer__pop" role="listbox" aria-label={pop.kind === '@' ? '引用文件' : '命令与技能'}>
          {/*
            分组渲染：`/` 的候选来自两个来源（流程命令 / 技能），混成一列就分不清
            「点下去会发生什么」。分组顺序与 `SLASH_GROUPS` 同源。
            `@` 只有一个来源，不显示组标题（多一行标题只会挤掉一条候选）。
          */}
          {pop.kind === '/'
            ? SLASH_GROUPS.map(([group, label]) => {
                const rows = candidates
                  .map((c, i) => ({ c, i }))
                  .filter((x) => x.c.group === group)
                if (rows.length === 0) return null
                return (
                  <li key={group} className="f-composer__pop-group">
                    {/* 只有一组时不画组标题（见 `slashGroupCount` 的注释） */}
                    {slashGroupCount > 1 ? <div className="f-composer__pop-label">{label}</div> : null}
                    <ul>
                      {rows.map(({ c, i }) => (
                        <li key={`${group}-${i}`}>
                          {/*
                            key 用**全局下标**而不是名字：技能可以重名（备份目录/符号链接会把
                            同一个技能报两次，`.coder/memory/前端流式与消息流.md` 记过这条），
                            按名字做 key 会触发 React 重复 key 警告，且可能让某条候选被静默吞掉。
                            下标必须是 `candidates` 里的位置（不是组内位置），否则高亮与选中错位。
                          */}
                          <button
                            type="button"
                            role="option"
                            aria-selected={i === pick}
                            onMouseEnter={() => setPick(i)}
                            // mousedown 而不是 click：click 前 textarea 会先失焦，
                            // 光标的 selectionStart 归零，插入位置随之错位。
                            onMouseDown={(e) => {
                              e.preventDefault()
                              applyCandidate(c)
                            }}
                          >
                            <span className="f-composer__pop-key">{c.title}</span>
                            <span className="f-composer__pop-hint">{c.hint}</span>
                          </button>
                        </li>
                      ))}
                    </ul>
                  </li>
                )
              })
            : candidates.map((c, i) => (
                <li key={`${c.key}-${i}`}>
                  <button
                    type="button"
                    role="option"
                    aria-selected={i === pick}
                    onMouseEnter={() => setPick(i)}
                    onMouseDown={(e) => {
                      e.preventDefault()
                      applyCandidate(c)
                    }}
                  >
                    <span className="f-composer__pop-key">{c.title}</span>
                    <span className="f-composer__pop-hint">{c.hint}</span>
                  </button>
                </li>
              ))}
        </ul>
        </>
      ) : pop && candidates.length === 0 && filesFailure && !filesFailureMuted ? (
        /*
         * 文件清单**拉取失败**与「真的没有匹配」是两件事，不能都说成「没有匹配」。
         *
         * 2026-12 真实缺陷：会话 cwd 被删 / 改名 / 网络共享受断开时，`GET /api/files` 回
         * 400「工作区不可访问: <路径>（原因）」，而这里只看 `data`（没有数据）——于是
         * 用户打 `@` 看到的是「没有匹配「」的文件」，意思是「这个工作区一个文件都没有」。
         * 两者要求的行为完全不同：一个是「换个词」，另一个是「工作区出事了」，而用户会
         * 去改关键词，永远改不好。错误原因必须原样透出（后端那句话已经带路径与 OS 原因）；
         * 同时给一个关闭入口——这个会话可能还留着旧历史，用户有权继续用它。
         */
        <div className="f-composer__pop f-composer__pop--empty" role="status">
          <span>{filesFailure}</span>
          <button type="button" onClick={() => dismissFilesError(sessionId)}>
            关闭提示
          </button>
        </div>
      ) : pop && candidates.length === 0 && !filesFailure ? (
        // 「打了 / 却什么都没有」必须说出来：本机可能确实没有命令定义（`/api/commands`
        // 返回空数组），此时静默无反应会被当成功能坏了。
        <div className="f-composer__pop f-composer__pop--empty" role="status">
          {pop.kind === '/'
            ? `没有匹配「/${pop.query}」的命令或技能`
            : `没有匹配「${pop.query}」的文件（清单最多列 ${FILE_LIST_LIMIT} 条，可直接手写 @相对路径）`}
        </div>
      ) : null}

      <div className="f-composer__box">
        {/*
          工具栏：**发送前的整理动作**，与「提交」是两类东西，放在同一水平线上会误触。
          2026-11 操作者指出「功能按钮和输入框挤在同一水平线」——实际是四类语义
          （附件 / 模型标识 / 整理草稿 / 提交与中断）共享一行。现在按语义分两段：
          上段 = 对**草稿本身**做的事（附件、模型、优化指令、压缩上下文），
          下段 = 对**会话**做的事（插入 / 排队 / 停止 / 开启目标 / 发送）。
          两段的误触代价完全不同：点错「优化指令」只多花一次上游调用，点错「停止」
          会打断正在跑的任务。

          结构判据由 `gates/layoutContract.test.mjs` 的 ⑥ 走 AST 核对（顺序必须是
          工具栏 → 输入框 → 动作行）——**不要**用字符串位置来判，那个按钮上方的注释
          里也有「优化指令」四个字，`indexOf` 会命中注释而假绿（本轮实测踩到）。
        */}
        <Toolbar>
          {/*
            「+」附件按钮：**移动端唯一的图片入口**。移动端没有粘贴/拖拽，而桌面端
            它也等价于另外两条路径。必须留在可见处，不要挪进窄屏会 `display:none`
            的提示行里。
          */}
          <input
            ref={fileInput}
            type="file"
            accept={ACCEPT_IMAGE_ATTR}
            multiple
            className="f-composer__attach-input"
            aria-label="选择图片"
            onChange={(e) => {
              void addImageFiles(e.target.files)
              // 复位：不清空的话**再次选择同一文件不触发 change**（传第二张相同图无反应）
              e.target.value = ''
            }}
          />
          <Button
            size="sm"
            tone="ghost"
            aria-label="添加图片"
            title="添加图片（也可以直接粘贴或拖拽图片到输入区）"
            onClick={() => fileInput.current?.click()}
          >
            ＋
          </Button>
          {/*
            顺序固定为 **＋ → 角色 → 模型**：角色紧跟在附件入口后面，模型标识在后。
            两者都向上弹出，避免被贴底的屏幕边缘裁掉。
            没有会话行时（首帧读数未到）不渲染，避免出现一个无法切换的空控件。
          */}
          <RoleSwitcher sessionId={sessionId} />
          {session ? <SessionModelPicker session={session} /> : null}
          <span className="f-composer__grow" />
          {/*
            「优化指令」：它是发送前的整理动作。

            **必须放在 running 三元之外**（2026-10-28 线上实测踩到）：它原本写在
            `actions.running ? 停止/排队 : 优化/目标/发送` 的空闲分支里，于是会话有活跃
            任务时它整个消失——而用户此刻最可能正在写下一句话。后端该端点不建 run、
            不占活跃位、不写消息，运行时点它完全合理；用户报「刷新也看不到按钮」时，
            health 里 `runs.active_entries=1`，正是这个分支把它藏了。

            为什么需要 `aria-busy` + 文案变化：一次上游调用可能几十秒，按钮自己不说
            在忙，用户唯一的解释就是「点了没反应」，于是再点（= 再花一次钱）。
          */}
          <Button
            size="sm"
            tone="ghost"
            /*
              `aria-busy` 只在**真的在忙**时才写。
              写成 `aria-busy={polishing}` 会把 `false` 落成字符串 `"false"`（React 对
              `aria-*` 一律序列化），而样式/读屏判据写的是 `[aria-busy='true']`——
              于是"没在忙"的按钮在 DOM 里也带着 busy 状态，任何按 aria 属性做的检查
              都会认为它处于未知态。不忙时**整个属性不出现**才是正确语义。
            */
            aria-busy={polishing || undefined}
            title="让模型结合本工作区的 AGENTS.md、规则、记忆与最近对话，把你的输入改写成更可执行的指令（只回填输入框，不发送）"
            onClick={() => void polishDraft()}
            disabled={!draft.trim() || polishing}
          >
            {polishing ? '优化中…' : '优化指令'}
          </Button>
          {/*
            「压缩上下文」（`POST /api/sessions/:id/compact`）：把早期消息折叠成一份检查点。

            为何必须有这个按钮（2026-10-29 排查）：后端端点完整实现且带 9+ 条测试，
            但新前端树重建时**一个调用点都没移植**——`docs/CONFIGURATION.md` §2.4/§2.5
            早写了这个胶囊，代码里却不存在。上下文涨到很高、而当前任务还很长时，
            用户没有任何手段主动压，只能等自动阈值或真的溢出。

            位置在 running 三元**之外**：该端点不建 run、不占活跃位、不写消息，
            但它要求会话**没有活跃任务**（有则 400 并给原因）。放进三元里会让它在
            任务跑着时整个消失——而那时用户恰恰最想压。

            按不动时必须说得出原因：有活跃任务时禁用并带 title，而不是点了没反应。
          */}
          {/*
            **与「优化指令」之间加一道分隔**（2026-11-17 用户评审：两者性质完全不同——
            改写输入 vs 丢弃历史，并列易误点）。不移到别处，是因为两者的**前置条件**相同
            （都在输入区、都在 running 三元之外），移走会让「上下文涨了想压一下」这个
            动作离开它该在的位置；一道竖线 + 更淡的说明足够让人在按下前停半秒。
          */}
          <span className="f-composer__sep" aria-hidden="true" />
          <Button
            size="sm"
            tone="ghost"
            /* 同上：不忙时整个属性不出现（`false` 会被序列化成字符串 `"false"`）。 */
            aria-busy={compactPhase === 'running' || undefined}
            title={
              compactBusy
                ? '会话执行中：等本次任务结束后再压缩（运行中压会让内存与库分叉）'
                : '把早期消息折叠成一份检查点，腾出上下文（会调用模型；被折叠的原文可在检查点卡上展开查看）'
            }
            onClick={() => void runCompact()}
            disabled={compactBusy || compactPhase === 'running'}
          >
            {compactPhase === 'running' ? '压缩中…' : '压缩上下文'}
          </Button>
        </Toolbar>

        <textarea
          ref={ta}
          className="f-composer__input"
          value={draft}
          rows={1}
          /**
           * 落盘期间给个可观测的忙态：>256K 字符的正文写盘 + 一次往返可能几百毫秒，
           * 这期间用户又粘一次就会触发第二次写入（两个临时文件、两个 @ 引用）。
           * 用 `aria-busy` 而不是 `disabled`：禁用会让正在编辑的输入框失焦，
           * 光标位置与选区都会丢——而用户此刻正在打字。
           */
          aria-busy={spilling || undefined}
          placeholder={
            actions.running
              ? '会话执行中：Enter 排队 · Ctrl+Enter 立即补入当前会话'
              : 'Enter 发送 · Shift+Enter 换行 · @ 引用文件 · / 命令与 /goal · 可直接粘贴图片'
          }
          aria-label="输入消息"
          onChange={(e) => {
            const v = e.target.value
            setDraft(sessionId, v)
            const caret = e.target.selectionStart ?? v.length
            // 判据在 `mention.ts::detectTrigger`（唯一实现）：`/` 只认**行首**且 query
            // 不含 `/`——否则 `/api/health` 这类路径会被当成命令补全，而 Enter 是
            // 「选中候选」的键，实测会把整段路径替换掉（丢输入，不是多弹一个框）。
            setPop(detectTrigger(v.slice(0, caret)))
          }}
          onPaste={(e) => {
            // 剪贴板里的截图 / 复制来的图片文件。用 `pickImageFiles` 兼容 `File.type` 为空
            // 的形态（截图工具、Office、部分浏览器都不填 type，只能靠扩展名判定）。
            const picked = pickImageFiles(e.clipboardData)
            if (picked.length > 0) {
              // **仅拦截图片粘贴**：纯文本粘贴必须保持浏览器默认行为，否则长文本粘贴
              // 与光标位置都会被这段代码改掉。
              e.preventDefault()
              void addImageFiles(picked)
              return
            }
            /**
             * 文本粘贴：**只处理「不落盘就一定发不出去」的那一部分**。
             *
             * 判据在 `pasteModel.decidePaste`（唯一实现），三条分流：
             * - `inline`：不拦，交给浏览器默认行为（光标位置、撤销栈都保持原生）；
             * - `spill`：拦住并 `POST /api/paste` 落盘，再把 `@相对路径` 插到光标处；
             * - `reject`：超过 5 MiB 连落盘都不行，当场说清原因（不能等到点发送再 413）。
             *
             * 为何不等提交时再看：落盘是**用户可见的一次动作**（会得到一条提示、一个
             * 文件、一个可编辑的 @ 引用），而 413 是一条事后才知道、且无法自行归因的失败。
             */
            const raw = e.clipboardData?.getData('text/plain') ?? ''
            if (!raw) return
            const decision = decidePaste(raw)
            if (decision.kind === 'inline') return
            // 只在有内容要处理时才 `preventDefault`：`inline` 分支不能拦，否则原生
            // 粘贴的撤销栈与光标行为都会被这段代码接管。
            e.preventDefault()
            if (decision.kind === 'reject') {
              setError(decision.error)
              return
            }
            void spillPaste(raw, e.currentTarget.selectionStart ?? raw.length)
          }}
          onKeyDown={(e) => {
            /**
             * 输入法组字期间**一律不接管按键**（判据在 `text/keyboard.ts::isImeComposing`）。
             *
             * 本仓界面全是中文，而输入法上屏候选词时那一下仍会派发 `keydown`。
             * 不看这条标记的后果按入口分级，两种都是「发出去就改不了」：
             * - Enter 上屏 → 把半截话当消息发出去；
             * - Esc 取消候选 → **停掉正在跑的任务**。
             *
             * 必须放在**所有分支之前**：这条判据管的是「这一下到底算不算按键」，
             * 而不是「哪一种按键该被拦」——放进某个分支里，其它分支照样误触。
             */
            if (isImeComposing(e)) return
            // 补全层优先：它开着时方向键 / Enter / Tab / Esc 只作用于候选，
            // 不能穿透成「发送」或「停止」（旧实现就踩过：Esc 顺手把任务取消了）。
            if (pop && candidates.length > 0) {
              if (e.key === 'ArrowDown') {
                e.preventDefault()
                setPick((i) => (i + 1) % candidates.length)
                return
              }
              if (e.key === 'ArrowUp') {
                e.preventDefault()
                setPick((i) => (i - 1 + candidates.length) % candidates.length)
                return
              }
              if (e.key === 'Enter' || e.key === 'Tab') {
                e.preventDefault()
                const c = candidates[pick]
                if (c) applyCandidate(c)
                return
              }
            }
            if (e.key === 'Escape') {
              if (pop) {
                setPop(null)
                return
              }
              if (actions.running) {
                e.preventDefault()
                void actions.stop()
              }
              return
            }
            if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey) {
              e.preventDefault()
              void submit(actions.running ? 'queue' : 'send')
              return
            }
            if (e.key === 'Enter' && e.ctrlKey && actions.running) {
              e.preventDefault()
              void submit('input')
            }
          }}
        />
        {/*
          动作行：**只放会改变服务端状态的动作**。
          与上段（整理草稿）分开，是因为它们误触的代价完全不同——见 `.f-composer__box`
          开头的注释。
        */}
        <Row className="f-composer__actions">
          <span className="f-composer__grow" />
          {actions.running ? (
            <>
              <Button size="sm" tone="danger" onClick={() => void actions.stop()}>
                停止
              </Button>
              {/*
                「插入」（`POST /api/runs/:id/input`）：不打断当前任务，在下一个轮边界并入上下文。

                为何必须有个按钮（2026-10-29 操作者报「插入完全看不到，实际已经插入了！」）：
                它此前**只有 Ctrl+Enter 一个入口**，输入区那行小字提示虽写了快捷键，
                但一个行为只能靠快捷键到达时，用户无法确认「我刚才那一下到底有没有生效」——
                而这里恰好是「发出去就改不了」的写入动作。排队有按钮、插入没有，
                这个不对称本身就是反馈缺失的根源之一。

                与「排队」并列而不是取代它：两者语义不同（插入=并入**本次**任务，
                排队=等本次结束后**新开**一个任务），合并成一个按钮会迫使二者之一消失。
              */}
              <Button size="sm" onClick={() => void submit('input')} disabled={!canSubmit || busy}>
                插入
              </Button>
              <Button size="sm" onClick={() => void submit('queue')} disabled={!canSubmit || busy}>
                排队
              </Button>
            </>
          ) : (
            <>
              <Button size="sm" tone="primary" className="f-composer__send" aria-label="发送" title="发送（Enter）" onClick={() => void submit('send')} disabled={!canSubmit || busy}>
                {/*
                  圆形主操作的图标：可访问名由 `aria-label` 给出（仍是「发送」），
                  箭头本身 aria-hidden —— 读屏/e2e 拿到的名字不会变成「↑」。
                  文字标签用 `sr-only` 留在无障碍树与 DOM 里（e2e 按名字定位也靠它）。
                */}
                <span aria-hidden="true">↑</span>
                <span className="f-composer__send-label">发送</span>
              </Button>
            </>
          )}
        </Row>
      </div>

      {/*
        插入回执。与排队那栏一样是**高亮条**，而不是一行哀弱的小字——
        两者都是「东西已收下、还在等」的状态，视觉份量不应该差一个数量级。

        为何仍不进对话流：对话流只放**已发生**的事（见 `Thread.tsx` 的同名注释），
        而插入在轮边界前尚未成为消息。

        `role="status"` + `aria-live`：提交后焦点通常还在输入框，读屏也得收到回执。
      */}
      {pendingCount > 0 ? (
        <p className="f-composer__pending" role="status">
          ✓ 已插入 <b>{pendingCount}</b> 条 · 模型走到下一轮边界时并入对话，不会丢
        </p>
      ) : null}

      {/*
        压缩回执**曾在这里常驻**一行 `<p class="f-composer__pending">`。
        2026-10-31 操作者报「这个压缩消息这么不消失」：全仓没有清除路径，
        于是那行一旦出现就永久占据输入区上方。

        现在改走全局提示通道：成功/没压成 = info（5s 自动消失）、失败 = error
        （常驻到人点 ✕）。展示位置统一在 `NoticeHost`，本组件不再自己画回执。
      */}
    </div>
  )
}

/** 稳定的空数组：`useUi` selector 每次返回新数组会让组件无限重渲染。 */
const EMPTY_IMAGES: PendingImage[] = []

/**
 * 某个会话待发送图片的 base64 总字节数，读 store 的**现值**。
 *
 * 预算判定不能用渲染期的 `images` 闭包：`fileToImage` 的 await 期间可能已有另一批
 * 图片写进来了（见 `addImageFiles`）。
 */
function draftImagesBytes(sessionId: string): number {
  return (useUi.getState().draftsImages[sessionId] ?? EMPTY_IMAGES).reduce(
    (n, im) => n + im.data.length,
    0,
  )
}
