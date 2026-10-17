// Token 用量面板的**状态口径**：空值 / API 映射 / usage 累加 / 汇总。
//
// 从 App.jsx 抽出（那里同一份结构写过三遍：useState 初值、emptyTokens()、
// tokensFromApi() 的 subagent 兜底，外加 usage 事件里的逐字段累加与顶栏的汇总）。
// 三份副本的失效方式**全部静默**：新增一个用量字段时漏改其中一份，
// 症状只是「某个数字恒为 0 或漏算子代理」，不报错、不变红。
//
// 归属这里的判据：**纯数据变换，无 React 依赖**（可被 .test.mjs 直接 import）。
// 展示口径（千分位 / 命中率 / 时长）在 `format.js`；本文件只管结构与人读文案的组装。

/// 空面板。含 `subagent` 子段——结构必须与有值时一致，
/// 否则 `sessionTokens.subagent.xxx` 在「还没有任何用量」时会抛。
export function emptyTokens() {
  return {
    prompt_tokens_billed: 0,
    completion_tokens: 0,
    current_prompt_tokens: 0,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    subagent: emptySubagent(),
  }
}

/// 子代理段的空值。`tokensFromApi` 在缺少 subagent 字段时也要用它兜底。
/// **每次返回新对象**：共享同一份会让「复位一个会话」把别处的一起清零。
///
/// 不导出：外部没有单独构造子段的场景（`emptyTokens` 与 `tokensFromApi` 各自带出完整结构）。
/// 导出面越小，别处就越不会去手拼一个「看起来一样」的子段副本。
function emptySubagent() {
  return {
    prompt_tokens_billed: 0,
    completion_tokens: 0,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
  }
}

/// 把 `GET /api/sessions/:id/tokens` 的响应映射为面板状态。
///
/// 顶层三段 = 主会话（流式期间在其上累加），`subagent` 段单独存放（仅 DB 权威值，
/// 因为子代理用量不经主会话 SSE 下发）。缺字段一律回落 0 / 空子段——
/// 老版本后端少给一个字段不该让整个面板变成 NaN。
export function tokensFromApi(t) {
  return {
    prompt_tokens_billed: t?.prompt_tokens_billed || 0,
    completion_tokens: t?.completion_tokens || 0,
    current_prompt_tokens: t?.current_prompt_tokens || 0,
    cache_read_tokens: t?.cache_read_tokens || 0,
    cache_write_tokens: t?.cache_write_tokens || 0,
    subagent: t?.subagent || emptySubagent(),
  }
}

/// 把一条 `usage` 事件**增量累加**进面板。
///
/// 一轮对话可能触发多次 LLM 调用（工具回合），因此是累加而不是覆盖；
/// 恢复重放时同样从这里累加，终态再由 `tokensFromApi` 以 DB 汇总统一刷新（不会重复）。
///
/// `current_prompt_tokens` 例外：它是**当前上下文占用**的瞬时读数，不是累计量，
/// 所以取事件里的新值（旧实现还认 `prompt_tokens` 别名）。
export function addUsage(prev, ev) {
  const t = prev || emptyTokens()
  return {
    ...t,
    prompt_tokens_billed: (t.prompt_tokens_billed || 0) + (ev?.prompt_tokens_billed || 0),
    completion_tokens: (t.completion_tokens || 0) + (ev?.completion_tokens || 0),
    current_prompt_tokens: ev?.current_prompt_tokens || ev?.prompt_tokens || 0,
    cache_read_tokens: (t.cache_read_tokens || 0) + (ev?.cache_read_tokens || 0),
    cache_write_tokens: (t.cache_write_tokens || 0) + (ev?.cache_write_tokens || 0),
  }
}

/// 顶栏面板的**汇总读数**：主会话 + 子代理合并，并给出「是否含子代理」判据。
///
/// 为什么合并：用户关心的是「这个会话一共花了多少」，拆成两个数字只会让人自己加。
/// `cacheHitRate` 的分母必须是合并后的三者之和，否则含子代理时命中率虚高。
export function tokenTotals(tokens) {
  const t = tokens || emptyTokens()
  const sa = t.subagent || {}
  const billed = (t.prompt_tokens_billed || 0) + (sa.prompt_tokens_billed || 0)
  const completion = (t.completion_tokens || 0) + (sa.completion_tokens || 0)
  const cacheRead = (t.cache_read_tokens || 0) + (sa.cache_read_tokens || 0)
  const cacheWrite = (t.cache_write_tokens || 0) + (sa.cache_write_tokens || 0)
  const subagentBilled = sa.prompt_tokens_billed || 0
  const subagentCompletion = sa.completion_tokens || 0
  return {
    billed,
    completion,
    cacheRead,
    cacheWrite,
    current: t.current_prompt_tokens || 0,
    // 有子代理消耗才打 ♙ 角标：判据是「真的花了」，不是「字段存在」（空子段恒存在）
    hasSubagent: subagentBilled + subagentCompletion > 0,
    subagentBilled,
    subagentCompletion,
  }
}

/// 面板是否该显示。三项全零即「这个会话还没花过 token」，不占顶栏位置。
export function tokenPanelVisible(tokens) {
  const x = tokenTotals(tokens)
  return !(x.billed === 0 && x.completion === 0 && x.current === 0)
}
