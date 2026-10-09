// 「新建定义」时的**名字占用判定**——模式与子代理类型共用同一份实现。
//
// 为什么必须共用：两个分区的表单是同一套交互（新建 / 同层覆盖 / 保留名），而这条判据一旦
// 各写一份就会出现「同一个名字在 A 分区能建、在 B 分区被拦」的错位；反过来，两份都对但都错
// 得更隐蔽——**拦住了后端口允许的操作**，用户看到的只是「这个按钮点不了」。
//
// 后端的事实（写侧唯一权威）：
// - 写入落点是**目标作用域**那一层：`<cwd>/.coder/modes|agents/<name>.md`（项目级）
//   或 `<数据目录>/modes|agents/<name>.md`（全局）。
// - 所以「另一层有同名」**不构成冲突**：在本层新建一份就是合法的**覆盖/优先**操作
//   （模式是覆盖内置与全局；子代理是工作区覆盖全局）。旧实现拿全量清单查重、把这种
//   合法操作也拦了，还给了个「会覆盖同层同名文件」的错误说法。
// - 内置名一律 400（模式与子代理都不可经接口改写），与「同层同名会被覆盖」是**两回事**：
//   旧实现对内置名复用了「会覆盖」的文案，等于告诉用户一件不会发生的事。

/// 一条清单项所在的作用域。后端三种来源标记统一收敛到这里。
/// `builtin` 表示「没有文件载体」（内置定义），因此永远不可能是「本层已有同名」。
export function scopeKeyOfItem(item) {
  if (item?.source === 'global') return 'global'
  if (item?.source === 'workspace') return 'project'
  return 'builtin'
}

/// 作用域的人读名（提示文案用）。
export function scopeLabelOf(scope) {
  return scope === 'global' ? '全局层' : '项目级'
}

/// 新建定义时的名字判定。
///
/// 返回 `null`（无冲突）或 `{ kind, blocking, message }`：
/// - `kind: 'reserved'`，blocking —— 命中保留名（内置），后端必然 400；
/// - `kind: 'taken'`，blocking —— **目标作用域**里已有同名，保存会整份覆盖它；
/// - `kind: 'shadows'`，**不** blocking —— 另一层已有同名，本层新建一份是合法且常见
///   （「给这个工作区单独改一份」）。只提示后果，不拦。
///
/// `opts.reservedMessage` 由调用方给（模式与子代理的保留名集合与后续动作不同），
/// 但**判定本身**只有这一处。
export function definitionNameConflict(name, opts = {}) {
  const n = String(name || '').trim()
  if (!n) return null
  const items = Array.isArray(opts.items) ? opts.items : []
  const scope = opts.scope === 'global' ? 'global' : 'project'
  const reserved = Array.isArray(opts.reservedNames) ? opts.reservedNames : []
  if (reserved.includes(n)) {
    return {
      kind: 'reserved',
      blocking: true,
      message: opts.reservedMessage || `「${n}」是内置保留名，不可改写；想定制请换一个不重名的名字新建一份`,
    }
  }
  const hit = items.find((it) => String(it?.name || '') === n)
  if (!hit) return null
  const hitScope = scopeKeyOfItem(hit)
  if (hitScope === scope) {
    return {
      kind: 'taken',
      blocking: true,
      message: `${scopeLabelOf(scope)}已有同名定义，保存会整份覆盖它（想改它请直接从左侧选中它编辑）`,
    }
  }
  if (hitScope === 'builtin') return null // 内置名已在上面拦掉；这里只是防御
  return {
    kind: 'shadows',
    blocking: false,
    message: `另一层（${scopeLabelOf(hitScope)}）已有同名定义：在本层新建会在本层多出一份，` +
      `本层优先（想就地改那一层，请先切换作用域）`,
  }
}
