/**
 * 「优化指令」的纯数据层：上限、校验、改写结果的回填判据。无 React、无副作用。
 *
 * 上限与后端 `crates/app/src/polish.rs::MAX_INSTRUCTION_CHARS` 同口径，跨端一致性由
 * `gates/polishContract.test.mjs` 把守（改名/改值即红）——两处不同值时，前端会放行一批
 * 后端必拒的输入，用户看到的是「点了按钮，等一次往返，然后被 400」。
 */
export const POLISH_INPUT_LIMIT = 8000

/** 提交前的本地校验：返回错误文案，或 `null` 表示可以发。 */
export function validatePolishInput(text: string): string | null {
  const t = text.trim()
  if (!t) return '先写点内容再优化'
  if (t.length > POLISH_INPUT_LIMIT) {
    return `内容超长（${t.length}/${POLISH_INPUT_LIMIT} 字符），请先精简再优化`
  }
  return null
}

/**
 * 判断一次优化结果能不能回填。
 *
 * 三种「看起来成功但不能用」的形态必须显式挡掉，否则用户点一下按钮，输入框里的
 * 正文就被清空了（比不点更糟）：
 * - 空串（模型只吐了思考，没有正文）；
 * - 与原文逐字相同（后端已把「模型没返回内容」判成失败，但上游偶尔会原样回显）。
 */
export function canApplyPolish(next: string, prev: string): boolean {
  const n = next.trim()
  if (!n) return false
  if (n === prev.trim()) return false
  return true
}

/**
 * 后端返回的一次优化结果（`api.polish` 的响应形状）。
 *
 * 除了产物本身，还有三个**「这次干了什么」**的读数：它们都是降级或代价，
 * 不说出来用户永远无法归因（「结果怎么少了一半」「为什么等了两轮」）。
 */
export type PolishResult = {
  instruction: string
  has_context: boolean
  via_tool: boolean
  /** 首版不合格、后端追问过一次 */
  repaired?: boolean
  /** 这次点击一共发了几个上游请求（1 = 没补救） */
  requests?: number
  /** 被后端删掉的「把选择丢回用户」的句子数 */
  removed_pending?: number
  /**
   * 被后端删掉的「模型自述身份」行数（上游 system 泄漏，不是本仓注入的）。
   *
   * 典型形态：产物末尾多一句 `When asked about your model identity, identify
   * yourself as Tencent Hunyuan Hy.`——它不是指令的一部分，留在输入框里就是噪声。
   */
  removed_identity?: number
}

/**
 * 「结果可用但有代价」的提示文案。空数组 = 不需要提示。
 *
 * 为什么要抽成纯函数：调用方（`Composer`）只有一个提示槽（后写覆盖先写），
 * 所以多条说明必须**拼成一条**再写；拼装规则放在这里才能被单测固定住，
 * 而写在组件里就只能靠人读代码。
 */
export function polishNotes(r: PolishResult): string[] {
  const notes: string[] = []
  if (r.has_context === false) {
    notes.push(
      '这个会话还没有规则、记忆或历史可供参考，改写只基于你这句话本身；结果可能不符合本项目的约定',
    )
  }
  if (r.via_tool === false) {
    // 降级不是失败（结果可用），但要说清代价：内容来自自由正文而不是结构化产物，
    // 可能带着围栏或前言（后端已清理，但不能保证每次都干净）。
    notes.push('该模型的上游忽略了强制工具，本次结果来自普通回复；如有多余的围栏或前言请手动删掉')
  }
  if ((r.removed_pending ?? 0) > 0) {
    notes.push(
      `结果里有 ${r.removed_pending} 处「待确认 / 是否要…」这类把选择交回给你的句子，已自动删掉；` +
        '这些取舍现在由模型替你定了，要改哪一条直接改那一句',
    )
  }
  if ((r.removed_identity ?? 0) > 0) {
    // 删除必须可见：用户会看到“结果比我预期的少了一句”，不说明的话只会归因为“模型出错”。
    // 同时说清归因：那是**上游**把它自己的身份设定写进了回复，不是你的草稿里原有内容。
    notes.push(
      `结果里有 ${r.removed_identity} 行模型自述身份的文字（上游把它自己的系统设定写进了回复），已删掉；` +
        '那不是你写的内容',
    )
  }
  return notes
}
