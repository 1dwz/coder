import { useEffect, useMemo, useRef, useState } from 'react'

import type { SessionRow } from '@/api/types'
import { navigate } from '@/app/routes'
import {
  groupByWorkspace,
  normalizeWorkspace,
  recentWorkspaces,
  shortTime,
} from '@/features/sidebar/workspaceModel'
import { describeError } from '@/live/finalize'
import { useSessionActions } from '@/state/actions'
import { usePins, useSessions, useWorkspaceNames } from '@/state/query'
import { isImeComposing } from '@/text/keyboard'
import { Badge, Bar, Button, Field, Modal } from '@/ui'

/**
 * 新建会话（绑定到一个工作区目录）。
 *
 * ## 2026-11 重设计：把「一堆长路径」变成可扫、可键盘操作的工作区选择器
 *
 * 旧版的三个实际痛点（操作者截图）：
 * 1. **读不出是哪个工作区**：列表直接铺 `D:\MyFiles\workspace\rust\coder` 这类原始路径，
 *    六行前缀完全相同，只有末尾几个字不同——而侧栏里同一个目录叫 `rust/coder`。
 *    两处对「这是哪个工作区」给出不同答案。现在两侧共用 `workspaceModel` 的判据：
 *    第一行是短名（别名优先），第二行才是完整路径（弱化）。
 * 2. **一行只给一个信息，且没有上下文**：不知道哪个是刚才在用的、哪个目录已经没了、
 *    里面已有几个会话。现在每行带「N 个会话 + 最近使用时间」，目录已不存在时挂红徽标
 *    （读的是服务端 `cwd_exists`；后端 `POST /api/session` 对不存在的目录直接 400，
 *    与其让用户点了才被拒，不如先把事实摆出来）。
 * 3. **只能鼠标点两下**：先点路径填进输入框，再点「创建」。现在列表是 combobox 的候选区，
 *    输入框里 ↑↓ 切换、Enter 直接创建；双击某一行也直接创建。
 *
 * ## 三条与门禁/契约相关的保持项
 *
 * - 输入框仍是 `<Field id="new-session-cwd" label="工作区目录">` 里的那个控件：
 *   自动化验收靠 `getByLabel('工作区目录')` 找它，`Field` 负责
 *   `label[for]`、`aria-describedby` 接线。
 * - 「浏览…」「新建空白工作区」的忙态文案与 `disabled` 形态被
 *   `gates/feedbackVisibility.test.mjs` 逐条把守（两个都有磁盘副作用，连点会留下
 *   不可撤销的目录），改文案前先看那条用例。
 * - **「新建空白工作区」一次点击建完**（目录 → 会话 → 切过去）：它不再只是「建个目录、
 *   把路径填进输入框、等用户再点一次创建」——那条路径上对话框唯一的输入项恒有值，
 *   多出来的那一次点击没有任何信息量。
 * - 说明里的「相对路径」「起始目录」与「不是沙箱」是 `gates/uiCopy.test.mjs` 的判据：
 *   工作目录不是隔离边界，这句话必须**一开始就在屏幕上**，所以走 `hintMode="inline"`
 *   而不是收进 ⓘ（收起来等于没有，用户不会想到去点它）。
 */

/**
 * 列表上限：再多就内滚。
 *
 * 取值不是「重要数字」，而是「弹窗高度不随历史增长」的上界——超出部分仍可通过输入
 * 路径或「浏览…」到达，列表不必无限长。
 */
const RECENT_LIMIT = 8

export function NewSessionDialog({
  open,
  onClose,
  initialCwd,
}: {
  open: boolean
  onClose: () => void
  /** 从某个工作区点「＋」时预填该目录；普通入口不传 */
  initialCwd?: string
}) {
  const actions = useSessionActions()
  const { data: sessions } = useSessions()
  const { data: names } = useWorkspaceNames()
  const { data: pins } = usePins()
  const [cwd, setCwd] = useState(initialCwd ?? '')
  const [busy, setBusy] = useState(false)
  /**
   * 两个磁盘副作用各自的忙态（见按钮处的注释）。
   * 与 `busy`（创建会话）分开：三件事互相独立，合并会让「创建中」把另外两个也禁掉，
   * 而用户完全可以一边等目录对话框、一边不改别的东西。
   */
  const [picking, setPicking] = useState(false)
  const [creating, setCreating] = useState(false)
  const [error, setError] = useState<string | null>(null)
  /**
   * 用户是否亲手改过输入框（打字/清空）。
   *
   * 它是「预选最近工作区」的闸门，只为了挡住一种形态：用户把输入框清空后，会话列表
   * 每 3~15s 轮询一次，若预选不认这个标志，清空后几秒就被填回去 —— 那正是本仓记过的
   * 「有种无形的力量阻止了修改」。反过来，没有这个自动预选也不行：弹窗第一次打开时
   * 会话列表可能还在路上，只在「打开那一瞬」预选会永远落空（冷启动常见）。
   */
  const [dirty, setDirty] = useState(false)
  const listRef = useRef<HTMLUListElement | null>(null)

  const recent = useMemo(
    () => recentWorkspaces(groupByWorkspace(sessions ?? [], names?.names, pins?.pins ?? []), RECENT_LIMIT),
    [sessions, names, pins],
  )

  const selectedKey = normalizeWorkspace(cwd.trim())
  const selectedAt = recent.findIndex((r) => r.key === selectedKey)
  const knownMissing = selectedAt >= 0 && !recent[selectedAt]?.exists

  /**
   * 打开瞬间：清上一轮的报错/忙态/编辑痕迹。
   *
   * 忙态也要清：上一轮点完「创建」后若被误关，残留的 `busy` 会让按钮永久禁用。
   * 输入框**不清**（`initialCwd` 优先）：上次没建成的路径往往就是用户还想建的那个。
   */
  useEffect(() => {
    if (!open) return
    setError(null)
    setBusy(false)
    setPicking(false)
    setCreating(false)
    setDirty(false)
    if (initialCwd) setCwd(initialCwd)
  }, [open, initialCwd])

  /**
   * 预选最近用过的那个工作区：把「最常用」变成 0 次输入（`＋ → Enter` 就该能建成）。
   *
   * 两个前提缺一不可：
   * - 输入框**当前为空**且用户没亲手改过（否则会把用户清空的框填回去、抢方向盘）；
   * - 列表里真有东西（冷启动时会话列表还没到，等它到了再填）。
   */
  useEffect(() => {
    if (!open || dirty) return
    if (cwd.trim()) return
    const first = recent[0]
    if (first) setCwd(first.cwd)
  }, [open, dirty, cwd, recent])

  // 键盘切换候选时把选中行滚进可视区：列表超过一屏时，选中项可能在视口外。
  useEffect(() => {
    const el = listRef.current?.querySelector('.f-newsession__item--active')
    if (el && typeof el.scrollIntoView === 'function') el.scrollIntoView({ block: 'nearest' })
  }, [selectedKey])

  const create = async (target: string) => {
    const path = target.trim()
    // `creating` 也拦：正在建空白工作区时，输入框里可能还是**上一个**目录，
    // 此刻再提交会两个动作同时飞，最后停在哪一个取决于谁先回来。
    if (!path || busy || creating) return
    setBusy(true)
    setError(null)
    try {
      const s = (await actions.create(path)) as SessionRow
      onClose()
      navigate({ view: 'thread', sessionId: s.id })
    } catch (e) {
      setError(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  /** ↑↓：在最近工作区之间移动，并把选中的路径**回填输入框**（看得见选中了什么）。 */
  const moveSelection = (delta: number) => {
    if (recent.length === 0) return
    const next =
      selectedAt < 0
        ? delta > 0
          ? 0
          : recent.length - 1
        : Math.min(recent.length - 1, Math.max(0, selectedAt + delta))
    const hit = recent[next]
    if (hit) setCwd(hit.cwd)
  }

  return (
    <Modal
      open={open}
      title="新建会话"
      onClose={onClose}
      // 760px：一行里同时放「短名 + 会话数/时间」与下面一整条路径，560px 会把路径截得太碎
      size="md"
      // 输入框是首焦点（详见 Modal 的 `initialFocus`）：这个弹窗只有一个输入项，
      // 打开后落在头部的 ✕ 上就等于「想打字先按一次 Tab」。
      initialFocus="#new-session-cwd"
      footer={
        <>
          {/*
            空白工作区：**一次点击建完**（目录 → 会话 → 切过去）。

            为何不再「只建目录、回填输入框」：后端 `POST /api/new-workspace` 建好目录后，
            对话框唯一的输入项（目录）已经恒有值，再让用户点一次「创建会话」只是白多一次
            点击——而万一那一步没做完，磁盘上已经留下一个**不可撤销**的空目录（后端没有
            删除端点），界面上却什么也没多出来。判据与侧栏「在已有工作区 ＋」直建同源。
            忙态文案与 `disabled` 由 `gates/feedbackVisibility.test.mjs` ⑤ 逐字把守。
          */}
          <Button
            size="sm"
            tone="ghost"
            disabled={creating}
            title={creating ? '正在创建目录…' : '在数据目录下新建一个空白工作区'}
            onClick={async () => {
              setError(null)
              setCreating(true)
              try {
                const path = await actions.newWorkspace()
                // 回填一份：万一后面的建会话失败，用户看得见**已经建好**的那个目录，
                // 点一下「创建会话」就能继续（目录已落盘，不能让它凭空消失）。
                setCwd(path)
                const s = (await actions.create(path)) as SessionRow
                onClose()
                navigate({ view: 'thread', sessionId: s.id })
              } catch (e) {
                setError(describeError(e))
              } finally {
                setCreating(false)
              }
            }}
          >
            {creating ? '创建中…' : '新建空白工作区'}
          </Button>
          <span className="f-newsession__foot-grow" />
          <Button onClick={onClose}>取消</Button>
          <Button
            tone="primary"
            // 空路径点它只会换来一次 400 + 一句「请填一个工作区目录」，不如直接说明「还不能点」
            disabled={busy || creating || !cwd.trim()}
            onClick={() => void create(cwd)}
          >
            {busy ? '创建会话中…' : '创建会话'}
          </Button>
        </>
      }
    >
      <div className="f-newsession">
        {error ? (
          <Bar tone="err" role="alert">
            {error}
          </Bar>
        ) : null}

        {recent.length > 0 ? (
          <div className="f-newsession__recent">
            <div className="f-newsession__recent-head">
              <span className="f-newsession__label" id="f-newsession-recent-label">
                最近工作区
              </span>
              <span className="f-newsession__keys" aria-hidden="true">
                ↑↓ 切换 · Enter 创建 · 双击直达
              </span>
            </div>
            {/*
              listbox + option（不是一排 button）：焦点始终留在输入框里，候选不占 Tab 序。
              读屏用户的路径是 input 的 `aria-activedescendant`，鼠标用户的路径是点击。
              选项本身不可聚焦 → 不需要 tabindex，也不该做成 `<button>`（option 里套
              button 是非法嵌套，读屏会重复播报）。
            */}
            <ul
              className="f-newsession__list"
              id="f-newsession-list"
              role="listbox"
              aria-labelledby="f-newsession-recent-label"
              ref={listRef}
            >
              {recent.map((r, i) => {
                const active = r.key === selectedKey
                return (
                  <li
                    key={r.key}
                    id={`f-newsession-opt-${i}`}
                    role="option"
                    aria-selected={active}
                    className={`f-newsession__item${active ? ' f-newsession__item--active' : ''}`}
                    title={`${r.cwd}\n双击直接用这个目录建会话`}
                    // 单击 = 选中并回填（还看得见、改得动），双击 = 直接创建
                    onClick={() => setCwd(r.cwd)}
                    onDoubleClick={() => void create(r.cwd)}
                  >
                    <span className="f-newsession__name">
                      {r.pinned ? (
                        <span className="f-newsession__star" aria-label="已置顶">
                          ★
                        </span>
                      ) : null}
                      {r.label}
                    </span>
                    <span className="f-newsession__meta">
                      {!r.exists ? (
                        <Badge tone="err" title="服务器上这个目录已不存在，创建会话会被拒绝">
                          目录不存在
                        </Badge>
                      ) : null}
                      <span className="f-newsession__count">{r.count > 0 ? `${r.count} 个会话` : '无会话'}</span>
                      {r.lastUsed ? (
                        <time className="f-newsession__time" dateTime={r.lastUsed}>
                          {shortTime(r.lastUsed)}
                        </time>
                      ) : null}
                    </span>
                    <span className="f-newsession__path">{r.cwd}</span>
                  </li>
                )
              })}
            </ul>
          </div>
        ) : (
          <p className="f-newsession__empty">
            还没有用过的工作区：用下面的「浏览…」选一个目录，或者直接建一个空白工作区。
          </p>
        )}

        <Field
          label="工作区目录"
          id="new-session-cwd"
          // 安全语义必须一直在屏幕上：收进 ⓘ 等于没写（用户不会想到去点它）。
          hintMode="inline"
          hint={
            <>
              会话在这个目录里执行：相对路径以它为基准，它也是命令的起始目录。
              <strong>它不是沙箱</strong>——读写与命令都按实际权限走，不做越界判定。
            </>
          }
          control={
            <input
              className="u-input"
              value={cwd}
              onChange={(e) => {
                setDirty(true)
                setCwd(e.target.value)
              }}
              onKeyDown={(e) => {
                // 输入法组字期间不接管：工作区目录可能是中文路径，
                // Enter 的本意是「上屏候选词」——不拦就会用半截路径去建会话（已落库）。
                if (isImeComposing(e)) return
                if (e.key === 'Enter') {
                  e.preventDefault()
                  void create(cwd)
                  return
                }
                if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                  if (recent.length === 0) return
                  e.preventDefault()
                  moveSelection(e.key === 'ArrowDown' ? 1 : -1)
                }
              }}
              placeholder="D:\MyFiles\workspace\my-project"
              spellCheck={false}
              autoComplete="off"
              autoFocus
              // combobox：输入框自己能打字，同时也是下方候选区的控制器
              role="combobox"
              aria-expanded={recent.length > 0}
              aria-controls={recent.length > 0 ? 'f-newsession-list' : undefined}
              aria-activedescendant={selectedAt >= 0 ? `f-newsession-opt-${selectedAt}` : undefined}
            />
          }
          aside={
            // 与输入框同一行：这是「给这个输入框挑一个值」，不是另一个独立动作。
            // 忙态文案/禁用由 `gates/feedbackVisibility.test.mjs` ⑤ 把守。
            <Button
              size="sm"
              disabled={picking}
              title={picking ? '正在等待系统文件夹对话框…' : '打开系统文件夹选择框'}
              onClick={async () => {
                setError(null)
                setPicking(true)
                try {
                  const picked = await actions.pickWorkspace()
                  if (picked) setCwd(picked)
                } catch (e) {
                  setError(describeError(e))
                } finally {
                  setPicking(false)
                }
              }}
            >
              {picking ? '选择中…' : '浏览…'}
            </Button>
          }
        />

        {/*
          已知目录不存在时提前说明：后端 `POST /api/session` 会 400「工作目录不存在」。
          这是**服务端读数**（`SessionRow.cwd_exists`），不是前端猜的——所以文案只说
          「上次读到」，不说「一定失败」：目录可能刚被重新创建。
        */}
        {knownMissing ? (
          <p className="f-newsession__warn">
            上次读到的状态是这个目录已不存在；若确实被删了，创建会被后端拒绝。
          </p>
        ) : null}
      </div>
    </Modal>
  )
}
