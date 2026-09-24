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
 * @returns {{files: Array<{path,name,dir,kind,label,recoverable}>, mirrored: number, unmirrored: number, undoable: boolean}}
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
    }
  })
  const mirrored = files.filter((f) => f.recoverable).length
  return {
    files,
    mirrored,
    unmirrored: files.length - mirrored,
    undoable: mirrored > 0,
  }
}
