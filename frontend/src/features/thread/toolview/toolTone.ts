/**
 * 一次工具调用的**状态色调**：`running` / `ok` / `fail` → CSS 修饰词。
 *
 * 同一份映射在两处用到——名册条的车道（`features/team/TeamBar`）与委派卡片的展开体
 * （`features/thread/toolview/TeamView`）。两处各写一份会被门禁
 * `uiCopy.test.mjs` 判为「同一段小函数在多个 .tsx 里重复实现」。
 *
 * 判据只有这三档，**未知值退化成中性**（`pending`）而不是绿色：把「还没结束」画成
 * 成功对勾，就是把未知压成成功。
 */
export function toolTone(state: string): string {
  if (state === 'fail') return 'fail'
  if (state === 'running') return 'run'
  return state === 'ok' ? 'ok' : 'pending'
}