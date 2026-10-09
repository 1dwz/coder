// scrollStick 的不变式与边界单测。运行：node src/scrollStick.test.mjs
import {
  STICK_THRESHOLD_PX, distanceFromBottom, isAtBottom, shouldFollow, shouldJumpOnReplace, nextAtBottom,
} from './scrollStick.js'

let passed = 0
let failed = 0
function ok(name, cond) {
  if (cond) { passed++; console.log(`  ok  ${name}`) }
  else { failed++; console.error(`  FAIL ${name}`) }
}

console.log('scrollStick')

// ---- distanceFromBottom ----
ok('无滚动条（内容短于容器）距离为 0',
  distanceFromBottom({ scrollTop: 0, scrollHeight: 100, clientHeight: 200 }) === 0)
ok('完全贴底距离为 0',
  distanceFromBottom({ scrollTop: 500, scrollHeight: 1000, clientHeight: 500 }) === 0)
ok('离底 100px',
  distanceFromBottom({ scrollTop: 400, scrollHeight: 1000, clientHeight: 500 }) === 100)
ok('负距离被 clamp 到 0（亚像素/缩放导致的越界）',
  distanceFromBottom({ scrollTop: 600, scrollHeight: 1000, clientHeight: 500 }) === 0)

// ---- isAtBottom：阈值边界（防止「明明在底部却不跟随」的主路径回归）----
ok('完全贴底 → 贴底', isAtBottom({ scrollTop: 500, scrollHeight: 1000, clientHeight: 500 }))
ok('贴底误差 1px → 仍算贴底（亚像素取整容差）',
  isAtBottom({ scrollTop: 499, scrollHeight: 1000, clientHeight: 500 }))
ok('贴底误差恰好等于阈值 → 算贴底',
  isAtBottom({ scrollTop: 500 - STICK_THRESHOLD_PX, scrollHeight: 1000, clientHeight: 500 }))
ok('超出阈值 1px → 不算贴底',
  !isAtBottom({ scrollTop: 500 - STICK_THRESHOLD_PX - 1, scrollHeight: 1000, clientHeight: 500 }))
ok('滚到顶部 → 不算贴底',
  !isAtBottom({ scrollTop: 0, scrollHeight: 1000, clientHeight: 500 }))
ok('阈值可覆盖（传 0 时只认严格贴底）',
  !isAtBottom({ scrollTop: 499, scrollHeight: 1000, clientHeight: 500 }, 0))

// ---- shouldFollow：核心需求 —— 往上看时绝不被拽回去 ----
ok('此前贴底 → 跟随（新内容自动滚下来）', shouldFollow(true) === true)
ok('此前在看历史 → 不跟随（用户往上翻时不被拽回底部）', shouldFollow(false) === false)
ok('undefined（尚未测量）→ 不跟随（不猜，避免误拽）', shouldFollow(undefined) === false)
ok('null → 不跟随', shouldFollow(null) === false)
ok('shouldFollow 只认严格 true，其他真值不跟随', shouldFollow(1) === false)

// ---- shouldJumpOnReplace：整体替换语义与「跟随」不同 ----
ok('整体替换恒为强制贴底（换列表后旧滚动位置无意义）', shouldJumpOnReplace() === true)

// ---- 组合场景：模拟一次流式追加序列 ----
{
  // 场景 A：用户一直没动，视口贴底 → 每次追加都应跟随
  let atBottom = isAtBottom({ scrollTop: 500, scrollHeight: 1000, clientHeight: 500 })
  const follows = []
  for (let i = 0; i < 3; i++) {
    follows.push(shouldFollow(atBottom))
    // 内容增长后仍然贴底（因为跟随了）
    atBottom = isAtBottom({ scrollTop: 500 + 20 * (i + 1), scrollHeight: 1000 + 20 * (i + 1), clientHeight: 500 })
  }
  ok('场景A：全程贴底 → 每次都跟随', follows.every(Boolean))

  // 场景 B：用户在追加发生后往上滚 → 之后不再跟随
  const followsB = []
  let atBottomB = true
  for (let i = 0; i < 4; i++) {
    followsB.push(shouldFollow(atBottomB))
    if (i === 1) atBottomB = false   // 第 2 次追加后用户往上滚
  }
  ok('场景B：往上滚之后不再跟随', followsB.join(',') === 'true,true,false,false')

  // 场景 C：用户滚回底部 → 恢复跟随
  let atBottomC = false
  const followsC = []
  for (let i = 0; i < 3; i++) {
    followsC.push(shouldFollow(atBottomC))
    if (i === 1) atBottomC = true   // 用户又滚回底部
  }
  ok('场景C：滚回底部后恢复跟随', followsC.join(',') === 'false,false,true')
}

// ---- 时序回归：内容增长**之前**的测量次序是硬契约 ----
//
// 反例（已在浏览器实测复现）：先让内容长高，再拿新度量去算「是否贴底」，
// 会把「本来贴底」误判成「用户看着历史」→ 自动滚动失效。
{
  const beforeGrowth = { scrollTop: 500, scrollHeight: 1000, clientHeight: 500 }
  const afterGrowth = { scrollTop: 500, scrollHeight: 1600, clientHeight: 500 }   // 内容长了 600px
  ok('增长前测量：判定贴底（正确次序）', isAtBottom(beforeGrowth))
  ok('增长后测量：被误判为「不贴底」（错误次序的反例，必须避免）', !isAtBottom(afterGrowth))
  ok('因此 shouldFollow 必须基于「增长前」的测量结果', shouldFollow(isAtBottom(beforeGrowth)) === true)
}

// ---- nextAtBottom：程序性滚动不得把「贴底」误判成「用户在看历史」----
//
// 这是「在底部却不再自动滚动」的根因回归用例：`scrollToBottom` 触发的 scroll 事件
// 会在内容又长了之后被测量；若据此覆盖状态，就会把贴底打成 false，之后所有增长都不再跟随。
// 反向对照：把 `nextAtBottom` 改回「无条件 isAtBottom 覆盖」，下面第 2、3 条即红。
ok('nextAtBottom：贴底 → true', nextAtBottom({ scrollTop: 500, scrollHeight: 1000, clientHeight: 500 }, 480) === true)
ok('nextAtBottom：程序性贴底后内容增长（scrollTop 不掉）→ 不改判（null，保持贴底）',
  nextAtBottom({ scrollTop: 500, scrollHeight: 1600, clientHeight: 500 }, 500) === null)
ok('nextAtBottom：用户往回翻（scrollTop 变小）→ false',
  nextAtBottom({ scrollTop: 300, scrollHeight: 1000, clientHeight: 500 }, 500) === false)
ok('nextAtBottom：prevTop 缺失（首次测量）→ 不贴底时也不改判（不猜）',
  nextAtBottom({ scrollTop: 300, scrollHeight: 1000, clientHeight: 500 }, undefined) === null)
ok('nextAtBottom：1px 级抖动不算「往回翻」（亚像素）',
  nextAtBottom({ scrollTop: 500, scrollHeight: 1000, clientHeight: 500 }, 500.5) === true)

// 组合：模拟连续流式追加 12 帧（每帧内容长高），全程贴底 → 状态必须一直是贴底。
{
  let atBottom = true
  let prevTop = 500
  const states = []
  for (let i = 0; i < 12; i++) {
    // 程序性贴底：滚到新的底部（scrollTop 变大）
    const scrollHeight = 1000 + 120 * (i + 1)
    const scrollTop = scrollHeight - 500
    const next = nextAtBottom({ scrollTop, scrollHeight, clientHeight: 500 }, prevTop)
    if (next !== null) atBottom = next
    prevTop = scrollTop
    states.push(atBottom)
  }
  ok('连续 12 帧流式追加：全程保持贴底（不被自己的滚动事件打成 false）',
    states.every(Boolean))
}

console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed > 0 ? 1 : 0)
