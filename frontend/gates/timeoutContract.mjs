// 跨端超时契约的**判据实现**（不是门禁，`run-all.mjs` 只收集 `*.test.mjs`）。
//
// 为什么单独成文件：现在有两个端点守着同一条判据——「服务端有硬时限的交互式 LLM 端点，
// 客户端的等待上限必须**更晚**到期」。抄两份判据就会改一处漏一处，而漏掉的那一侧
// 正是用户看到「请求超时：服务在期限内没有响应」的地方（2026-11-22 实测：
// 压缩端点客户端 20s、服务端无限，先到期的必然是浏览器）。
//
// 与 `rustConsts.mjs` 同一形态：共享实现放非 `*.test.mjs` 文件，各门禁自己解析两侧常量。

/**
 * 断言「客户端晚于服务端到期，且留足回程余量」。
 *
 * 为什么方向不能反（这是全部推导的核心）：HTTP 状态码只能由**服务端**发出。
 * 客户端若先放弃，fetch 被 abort → `kind='transport'`、`code='timeout'`，
 * 于是「上游模型慢」被归因成「服务没响应」，用户被送去重启一个完全正常的进程。
 * 反方向的后果更静默：客户端等得比服务端久，服务端 504 早已发出，
 * 而用户对着一个已经失败的请求继续等——等待时间白给。
 *
 * @param {object} p
 * @param {string} p.label 端点的人话名字（失败信息里显示，如「优化指令」）
 * @param {number} p.serverSecs 服务端硬时限（秒），来自后端常量
 * @param {number} p.clientMs 客户端等待上限（毫秒），来自 client.ts 常量
 * @param {number} [p.marginMs] 客户端必须比服务端多出的余量（默认 10s）
 */
export function assertClientOutlastsServer({ label, serverSecs, clientMs, marginMs = 10_000 }) {
  // 三条自检先跑：解析失配时数字会是 NaN，而 NaN 参与任何比较都是 false——
  // `clientMs > serverSecs * 1000` 在含 NaN 时恒假，看起来像「断言生效」，
  // 实际是在拿一个不存在的读数比对。必须显式判有限性。
  if (!Number.isFinite(serverSecs) || serverSecs <= 0) {
    throw new Error(
      `${label}：没解析到合理的服务端时限（得到 ${serverSecs}）——正则失配，或后端把常量改名/删除了`,
    )
  }
  if (!Number.isFinite(clientMs) || clientMs <= 0) {
    throw new Error(
      `${label}：没解析到合理的客户端超时（得到 ${clientMs}）——正则失配，或前端把常量改名/删除了`,
    )
  }
  // 上层 `llm::REQUEST_TIMEOUT_SECS` 是 300s：服务端时限超过它就意味着「单请求上限先到期」，
  // 那条硬墙永远轮不到生效，两个上限互相遮蔽。
  if (serverSecs >= 300) {
    throw new Error(
      `${label}：服务端时限 ${serverSecs}s 必须小于单请求上限 300s，否则硬墙不会生效`,
    )
  }

  if (!(clientMs > serverSecs * 1000)) {
    throw new Error(
      `${label}：客户端超时（${clientMs}ms）必须**大于**服务端总时限（${serverSecs}s）。\n` +
        '否则先到期的是浏览器，用户看到的永远是「请求超时：服务在期限内没有响应」' +
        '而不是服务端那句能说清原因的话。',
    )
  }
  const margin = clientMs - serverSecs * 1000
  if (margin < marginMs) {
    throw new Error(
      `${label}：客户端只比服务端多 ${margin}ms，容不下回程耗时与错误体序列化；至少留 ${marginMs}ms。`,
    )
  }
}
