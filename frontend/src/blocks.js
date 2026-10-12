// 工具卡与消息块的**纯逻辑**（无 JSX、无 DOM），供 node 单测直接 import。
//
// 为什么单独成文件：本项目前端测试跑在纯 Node 下（见 package.json 的 test 脚本，
// 无 JSX 转译、无 jsdom），因此需要被单测覆盖的纯函数必须放在 `.js` 里。
// `toolCards.jsx` 与 `messages.jsx` 从本模块导入，保证「被测的就是线上跑的那份」。

/// 外部工具全名 → 可读标题。
///
/// `TOOL_META` 只覆盖内置工具，MCP / 插件工具此前直接回落成**裸全名**
/// （如 `mcp__browser__browser_status`），既长又难读，也无法区分同名来源。
/// 命名空间前缀是**契约**（`mcp/mod.rs::TOOL_PREFIX`=`mcp__`、`plugins/mod.rs::TOOL_PREFIX`=`ex__`，
/// 分隔符均为 `__`），因此按前缀拆分，而不是在前端硬编码工具清单——
/// server / 插件名由用户配置（`mcp.json` / `plugins.json`），写死必然过期。
///
/// 返回 `null` 表示不是外部工具（调用方回落原行为）。
/// 按**首个** `__` 切分来源：与后端 `mcp/mod.rs::split_full_name` 口径一致
/// （server 名不可含 `__`，tool 名可以）。
export function parseExternalToolName(full) {
  const m = /^(?:mcp|ex)__(.+?)__(.+)$/.exec(String(full ?? ''))
  if (!m) return null
  const namespace = String(full).slice(0, String(full).indexOf('__'))
  return { namespace, source: m[1], tool: m[2], label: `${m[1]} · ${m[2]}` }
}

/// 把 UI block 的 `data.result` 归一成 `ToolRow` 期望的**已序列化 JSON 文本**。
///
/// 必须区分两种形态（实测线上缺陷）：`persist_tool_results` 写进 `BlockDone.data.result`
/// 的是**已经序列化好的字符串**，而 subagent 进度块给的是**对象**。
/// 旧实现无条件 `JSON.stringify(d.result)`，对字符串即**二次编码** →
/// `parseJson(msg.tool_result)` 得到字符串而非对象 → `res.output` 为 `undefined`
/// → 卡片正文渲染成 `""`（用户看到的空内容体）。
export function blockResult(result, status) {
  if (result == null) return status === 'done' ? '' : undefined
  return typeof result === 'string' ? result : JSON.stringify(result)
}

/// 合并「可见消息」与「待生效补入输入」，得到视图用的列表。
///
/// 为什么需要：`POST /api/runs/:id/input` 只写 `run_inputs`，真正的 messages 行要等
/// agent 走到轮边界才插入。这段窗口里刷新页面，历史重建拿不到任何痕迹 ——
/// 用户刚敲的纠偏内容凭空消失，且无从判断「没提交成功」还是「还没生效」。
///
/// 待生效项由后端以 `-run_inputs.id` 为 id 下发（负值天然不与任何真实消息 id 相撞，
/// 避免 React key 冲突导致的 DOM 迁移闪屏）。
///
/// 同时给它们打上 `mid_turn`：它们是**本轮之后**的上下文（真正生效要等到下一次轮边界），
/// 若不标记，`ThreadPane` 会把最后一条当成「本轮用户输入」——那样本轮已产生的输出会被
/// 截断在它之前，而 DB 里它明明排在那一轮输出之后。
export function mergePendingInputs(messages, pendingInputs) {
  const base = Array.isArray(messages) ? messages : []
  const pend = Array.isArray(pendingInputs) ? pendingInputs : []
  if (!pend.length) return base
  const existing = new Set(base.map((m) => m.id))
  const pending = pend
    .filter((m) => m && !existing.has(m.id))
    .map((m) => ({ ...m, pending: true, mid_turn: true }))
  return pending.length ? [...base, ...pending] : base
}
