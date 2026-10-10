// 清单按「自定义 / 内置」两节组织的纯逻辑 —— 设置页「模式」与「子代理」两个分区共用。
//
// # 为什么是两节而不是三组（2026-10-11 第四次重写）
//
// 用户拍板的方向：**扁平列表**。旧的「项目级 / 全局 / 内置」三组把界面的组织结构
// 建立在一个实现细节（层叠覆盖顺序）上——而那个细节对「我要用哪个模式 / 哪个类型」
// 的选择毫无帮助：挑的人只需要知道「哪些是我自己配的（可改）、哪些是系统给的（只读）」。
// 层信息没有消失，它降级为行内小徽标（`项目级` / `全局`），想看时还在。
//
// # 「层」是每条定义自带的属性，不是编辑器顶部的一个全局开关
//
// 用户在列表里点某一条即**打开那一条**，保存/删除恒作用在**它自己那一层**。
// 层只有在**新建**时才需要用户选（那时还没有「它自己那一层」可言）。
// 旧形态（编辑页顶部一个作用域切换决定「保存 / 删除写哪一层」）的教训：
// 编辑器明明知道答案，却要求用户先把开关拨对——用户原话「项目级别和全局这个很混乱」。
//
// # 条目身份是 (层, 名字)
//
// 两层可以各有一份同名定义（那是**合法且常见**的用法——「给这个工作区单独改一份」）。
// 选中态、删除确认、React key 都必须按 (层, 名字) 定位，否则「点全局那行的删除」
// 会删掉项目级那份。分隔符用 `\u0000`：名字只允许字母数字与 `- _ .`，不会与它撞。
import { scopeKeyOfItem } from './definitionNames.js'

// 判据同源：调用方需要「这一条属于哪一层」时一律用本文件的导出，不要自己再判一次
// （`scopeKeyOfItem` 从「同层同名」查重那里转出，两处各判一次会让分组与查重自相矛盾）。
export { scopeKeyOfItem }

/// 两节的键：自定义在前（它是用户来这里要管的东西），内置在后（只读、不挡路）。
export const SECTION_KEYS = ['custom', 'builtin']

/// 两节的标题文案——**两个分区共用同一份**：各写一份就会出现「同一节在模式页叫自定义、
/// 在子代理页叫我的类型」，而用户是靠这两行文字在认节的。
export const SECTION_LABEL = {
  custom: '自定义',
  builtin: '内置 · 只读',
}

/// 把清单分进两节：返回 `[{ key, items }]`，顺序固定为 [`SECTION_KEYS`]。
///
/// **非数组**入参（清单还没读回来）按空清单处理，调用方不必先判类型。
/// 空节**不**在这里造空壳：两节都空时（后端至少会返回内置项，这是异常态）由
/// 调用方先给一句总说明；自定义节为空是正常态，由调用方给一句引导。
export function groupItemsBySection(items) {
  const buckets = { custom: [], builtin: [] }
  for (const it of Array.isArray(items) ? items : []) {
    if (!it) continue
    const key = scopeKeyOfItem(it) === 'builtin' ? 'builtin' : 'custom'
    buckets[key].push(it)
  }
  return SECTION_KEYS.map((key) => ({ key, items: buckets[key] }))
}

/// 一条清单项**此刻归属的层**（`'project'` / `'global'` / `'builtin'`）的人读名。
/// 行内层徽标用（自定义行右侧的小字）。
export function scopeNameOfItem(item) {
  const key = scopeKeyOfItem(item)
  return key === 'project' ? '项目级' : key === 'global' ? '全局' : '内置'
}

/// 清单条目的**身份**：层 + 名字（两层同名时两条是两个不同的条目）。
export function itemKeyOf(item) {
  return `${scopeKeyOfItem(item)}\u0000${String(item?.name || '')}`
}

/// 一份定义**此刻归不归某层管**（即：那一层有没有它的文件载体）。
///
/// 这是设置页两个分区**共用的唯一一份**判据：模式侧 `modeEditor.js::editableInScope` 与
/// 子代理侧 `agentEditor.js::agentEditableInScope` 都转发到这里。此前两份实现逐字相同，
/// 改一处漏一处就会出现「同一件事在一个分区能存、在另一个分区按钮是灰的」。
///
/// 内置无文件那份返回 false——它的值属于宿主代码，界面不提供改写入口（后端 PUT 同样 400）。
export function isEditableInScope(item, scope) {
  if (!item) return false
  if (item.builtin === true && !item.file) return false
  const layer = scopeKeyOfItem(item)
  // `builtin` 无文件那份已在上面拦掉；到这里 layer 非 project 即 global。
  return layer === (scope === 'global' ? 'global' : 'project')
}

/// 编辑器里与层有关的**视图状态**（两个分区共用一份，避免各写一遍后分叉）。
///
/// 返回：`layer` / `layerName`（详情属于哪一层）；`editableHere`（`scope` 就是该定义
/// 自己所在的那一层；新建草稿恒为真）；`offScope` 恒为 false（旧语义「详情不在当前作用域」
/// 已随开关删除，字段保留供旧解构）；`fileInScope` 与 `editableHere` 同值（旧字段名）。
export function scopeViewState(detail, scope, isNew = false) {
  const layer = detail ? scopeKeyOfItem(detail) : null
  const editableHere = !!isNew || isEditableInScope(detail, scope)
  return {
    layer,
    layerName: layer ? scopeNameOfItem(detail) : '',
    editableHere,
    offScope: false,
    fileInScope: editableHere,
  }
}
