// 清单按「定义所在层」分组的纯逻辑 —— 设置页「模式」与「子代理」两个分区共用。
//
// 为什么必须分组，而不是只在每行末尾挂一个徽标：两个分区顶部的作用域切换（项目级 / 全局）
// 决定的是「新建 / 保存 / 删除写哪一层」，而列表却把两层的条目混在一起平铺。既成事实的误读是
// 「我选了全局，但列表里第一条其实是项目级的」——行末那两个徽标此前都是 `.badge ok`，
// 而 `.badge.ok` 在 styles.css 里**根本没有样式**（全仓只有 `.badge` 一条规则），
// 于是「项目」与「全局」两者肉眼完全同色；220px 宽的侧栏里它们还会被挤到省略。
// 用户既看不出某条属于哪层，也看不出当前作用域是哪个。
//
// 分组的判据**与「同层同名」判定同源**（`definitionNames.js::scopeKeyOfItem`）：两处各判一次
// 就会出现「分组把它放在本层、查重说它在另一层」这种自相矛盾的界面。
import { scopeKeyOfItem } from './definitionNames.js'

// 判据同源：调用方需要「这一条属于哪一层」时一律用本文件的导出，不要自己再判一次
// （`scopeKeyOfItem` 从「同层同名」查重那里转出，两处各判一次会让分组与查重自相矛盾）。
export { scopeKeyOfItem }

/// 分组顺序 = 优先级顺序（项目级覆盖全局，两者都覆盖内置）。
/// `builtin` 是「没有文件载体」的那一组：它永远不可能是写入目标。
export const SCOPE_GROUP_KEYS = ['project', 'global', 'builtin']

/// 分组标题文案（组头直接渲染它）——**两个分区共用同一份**：
/// 各写一份就会出现「同一层在模式页叫项目级、在子代理页叫项目」，而用户是靠这两行文字在认层的。
export const SCOPE_GROUP_LABEL = {
  project: '项目级 · 本工作区',
  global: '全局 · 所有工作区',
  builtin: '内置 · 不可改',
}

/// 层名的短形式（用于编辑器标题旁的徽标与提示文案）。
export const SCOPE_SHORT_LABEL = { project: '项目级', global: '全局', builtin: '内置' }

/// 把清单按层分组：返回 `[{ key, items }]`，顺序固定为 [`SCOPE_GROUP_KEYS`]。
///
/// **空组也返回**：当前作用域那一层为空时必须能看见「本层还没有条目」——
/// 否则「新建写到哪一层」这件事在界面上没有任何落脚点（用户只看到一份混在一起的清单）。
/// 非数组入参（清单还没读回来）按空清单处理，调用方不必先判类型。
export function groupItemsByScope(items) {
  const buckets = { project: [], global: [], builtin: [] }
  for (const it of Array.isArray(items) ? items : []) {
    if (!it) continue
    const key = scopeKeyOfItem(it)
    const bucket = buckets[key] || buckets.builtin
    bucket.push(it)
  }
  return SCOPE_GROUP_KEYS.map((key) => ({ key, items: buckets[key] }))
}

/// 一条清单项**此刻归属的层**（`'project'` / `'global'` / `'builtin'`）的人读名。
/// 与 [`groupItemsByScope`] 同一判据，供行内徽标与编辑器标题使用。
export function scopeNameOfItem(item) {
  return SCOPE_SHORT_LABEL[scopeKeyOfItem(item)]
}

/// 某条定义是否可在**某一作用域**下编辑/删除（即该层是否有文件）。
///
/// 这是设置页两个分区**共用的唯一一份**判据：模式侧 `modeEditor.js::editableInScope` 与
/// 子代理侧 `agentEditor.js::agentEditableInScope` 都转发到这里。此前两份实现逐字相同，
/// 改一处漏一处就会出现「同一个作用域在一个分区能存、在另一个分区按钮是灰的」。
export function isEditableInScope(item, scope) {
  if (!item) return false
  if (item.builtin === true && !item.file) return false
  const layer = scopeKeyOfItem(item)
  // `builtin` 无文件那份已在上面拦掉；到这里 layer 非 project 即 global。
  return layer === (scope === 'global' ? 'global' : 'project')
}

/// 编辑器里与作用域有关的**视图状态**（两个分区共用一份，避免各写一遍后分叉）。
///
/// 返回：
/// - `layer` / `layerName`：详情属于哪一层（供标题旁徽标与提示文案）；
/// - `editableHere`：当前的保存/删除是否会作用到**它自己所在的那一层**；
/// - `offScope`：详情在另一层（要显示「非当前层」+ 一键切层按钮）；
/// - `fileInScope`：与旧字段同名，含「新建草稿恒算在当前层」。
export function scopeViewState(detail, scope, isNew = false) {
  const layer = detail ? scopeKeyOfItem(detail) : null
  const editableHere = !!isNew || isEditableInScope(detail, scope)
  return {
    layer,
    layerName: layer ? SCOPE_SHORT_LABEL[layer] : '',
    editableHere,
    offScope: !isNew && !!detail && layer !== (scope === 'global' ? 'global' : 'project'),
    fileInScope: editableHere,
  }
}
