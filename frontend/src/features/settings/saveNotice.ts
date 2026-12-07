import { useNotice } from '@/state/notify'
import { useSettingsActions } from '@/state/actions'
import type { SettingsPatch } from '@/api/types'

/**
 * 一次设置保存的公共包装：写回 + 提示。
 *
 * # 为什么必须只有一份（从 `sections/General.tsx` 提出来）
 *
 * 「保存失败后**不动本地读数**」这条纪律是**行为契约**，不是写法偏好：设置靠 Query 缓存
 * 显示，保存失败时不写缓存，于是界面下一次渲染读到的还是服务端的旧值——用户不会看到
 * 一个「界面上改了、实际库里没改」的假状态。
 *
 * 两个分区各写一份时，漏掉这条的那个分区会让失败看起来像成功（输入框里是新值，
 * 库里是旧值，而提示条只闪一下）——那种不一致没有测试能发现，只能靠同源。
 */
export function useSaveWithNotice() {
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  /**
   * 返回**是否真的存上了**。
   *
   * 为何必须把结果告诉调用方：数字框提交后就直接把新值显示出来（用户不能对着一个
   * 自己刚敲的数字还被显示成旧值），而保存一失败，框里就留着一个库里不存在的值，
   * 与文件头那条「保存失败后不动本地读数」正好相反。上层据此把框退回服务端读数。
   * 失败已经在这里报过，所以**不抛**——抛了会变 unhandled rejection。
   */
  return async (patch: SettingsPatch, what: string): Promise<boolean> => {
    try {
      await actions.save(patch)
      notifyInfo(`${what}已保存`)
      return true
    } catch (e) {
      // 只写错误这一条。旧实现在这之后还跟了一句 `notify('')`——那是**清空**通道，
      // 会把刚写进去的失败原因当场抹掉（`makeNotice` 对空串返回 null），于是用户
      // 看到的是「保存失败」四个字之后什么都没有。删掉它就是修复。
      notifyError(e, `${what}保存失败`)
      return false
    }
  }
}