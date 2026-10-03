// `GET /api/runs/:id/changes` 返回行的**显示投影**（纯函数，可单测）。
//
// 为什么单独成模块：撤销条上「会波及哪些文件」这句话必须由**真实数据**算出来。
// 后端已经把每个文件的 `path` 与 `kind` 都给了，前端却只数了个数量就丢掉——
// 用户在点「撤销」之前看不到清单，等于让他对一个覆盖磁盘的动作盲签。

/** `kind` → 界面短语。取值集合与后端 `snapshots::KIND_*` 一一对应，不得自造。 */
const KIND_LABEL = {
  overwrite: '改写',
  create: '新建',
  skipped_large: '未镜像（超限）',
  failed: '未镜像',
}

/** 当初镜像成功、撤销能恢复回去的两种 kind（与后端 `undoable` 判据同源）。 */
const RECOVERABLE = new Set(['overwrite', 'create'])

/** Windows 与 POSIX 两种分隔符都要认：会话 cwd 可能带正斜杠，拼接后是混合路径。 */
function splitPath(p) {
  const s = String(p || '')
  const i = Math.max(s.lastIndexOf('/'), s.lastIndexOf('\\'))
  return { name: i >= 0 ? s.slice(i + 1) : s, dir: i >= 0 ? s.slice(0, i) : '' }
}

/**
 * 把登记行投影成界面要用的清单。
 *
 * 保持**后端返回的顺序**（= 任务动文件的先后），不排序：撤销本身是按登记逆序应用的，
 * 清单顺序与用户看到的执行顺序一致才好核对。
 *
 * 每条附 `willChange`（三态：true / false / null=后端判不了）——撤销**会不会真的改动这个文件**。
 * 这是按下按钮之前唯一有用的信息：内容与镜像一致时撤销是空操作，偏离时撤销会吃掉其后的手工编辑。
 *
 * @returns {{files: Array<{path,name,dir,kind,label,recoverable,willChange}>,
 *            mirrored: number, unmirrored: number, drifted: number, unchanged: number,
 *            undoable: boolean}}
 */
export function summarizeChanges(rows) {
  const list = Array.isArray(rows) ? rows : []
  const files = list.map((r) => {
    const kind = String(r?.kind || '')
    const recoverable = RECOVERABLE.has(kind)
    const { name, dir } = splitPath(r?.path)
    return {
      path: String(r?.path || ''),
      name,
      dir,
      kind,
      label: KIND_LABEL[kind] || kind || '未知',
      recoverable,
      // 后端缺该字段（旧服务）时保持 null：未知就是未知，不得默认成「不会改动」。
      willChange: r?.will_change === true ? true : (r?.will_change === false ? false : null),
    }
  })
  const mirrored = files.filter((f) => f.recoverable).length
  return {
    files,
    mirrored,
    unmirrored: files.length - mirrored,
    // 只在「可撤销」的行里数：没镜像成的行撤销本来就碰不到它们。
    // 计数取名 `drifted`/`unchanged`，与每行的三态 `willChange` 区分开——
    // 同一个名字既当布尔又当数量，读 `sum.willChange > 0` 时只能靠猜。
    drifted: files.filter((f) => f.recoverable && f.willChange === true).length,
    unchanged: files.filter((f) => f.recoverable && f.willChange === false).length,
    undoable: mirrored > 0,
  }
}

/**
 * 按「撤销会不会真的改动这个文件」把可撤销的行分成两堆，供**子集撤销**选路。
 *
 * `ok` = 当前内容与任务开始前一致（撤销它不会吃掉任何东西）；
 * `keep` = 此后又被改过（撤它会吃掉那些改动，所以要留着）。
 * 判不了（`willChange === null`）与没镜像成的行**两堆都不进**：宁可不给按钮，
 * 也不要在后果不明时替用户按下覆盖磁盘的动作。
 *
 * @param {Array<{path:string, recoverable:boolean, willChange:boolean|null}>} files
 * @returns {{ok: string[], keep: string[]}}
 */
export function splitByDrift(files) {
  const list = Array.isArray(files) ? files : []
  return {
    ok: list.filter((f) => f.recoverable && f.willChange === false).map((f) => f.path),
    keep: list.filter((f) => f.recoverable && f.willChange === true).map((f) => f.path),
  }
}

/**
 * 撤销条是否属于**当前**会话（渲染处的唯一准入判据）。
 *
 * 撤销条绑定的是「某条 run 改动过的文件」，而 run 属于某一个会话。把它渲染到别的会话上，
 * 用户会把它当成自己当前任务的改动 —— 按下去覆盖的是**另一个会话那个任务**动过的文件，
 * 是真的会改磁盘。因此这条判据必须由渲染处强制，不能只靠「切换会话时记得清空」：
 * 切换路径每加一条就会漏一次（新建会话 `startSession` 就漏过，已实测复现）。
 *
 * `sessionId` 缺失（旧数据/未登记）时返回 `false`：宁可不显示，也不给一个不知道会做什么的按钮。
 *
 * @param {{sessionId?: string}|null|undefined} undoInfo
 * @param {string|null|undefined} sessionId 当前会话 id
 */
export function isUndoForSession(undoInfo, sessionId) {
  if (!undoInfo || !sessionId) return false
  return !!undoInfo.sessionId && undoInfo.sessionId === sessionId
}

/**
 * 撤销条的一句话摘要。
 *
 * 措辞必须跟着 `drifted` 走，不能永远写「改动了 N 个文件」：
 *  - 全部与镜像一致时，撤销其实**什么都不会改动**，此时吓用户「会覆盖磁盘」是虚假警告；
 *  - 有文件此后又被改过时，必须说清「撤销会吃掉那些改动」，这才是按下之前该看到的话。
 * 后端判不了（null）时不猜：明说「判不了」，而不是默认成撤销安全。
 */
export function undoSummaryText(sum) {
  const n = sum?.mirrored ?? 0
  const suffix = sum?.unmirrored ? `（另有 ${sum.unmirrored} 处未镜像，撤销不回来）` : ''
  if (n === 0) return `上一条任务没有改动文件${suffix}`
  if (sum.drifted > 0) {
    return `上一条任务改动了 ${n} 个文件，其中 ${sum.drifted} 个此后又被改过 —— 撤销会覆盖掉那些改动${suffix}`
  }
  if (sum.unchanged === n) {
    return `上一条任务改动的 ${n} 个文件当前内容与任务开始前一致，撤销不会改动任何文件${suffix}`
  }
  return `上一条任务改动了 ${n} 个文件，是否又被改过判不了（撤销可能覆盖掉其后的编辑）${suffix}`
}
