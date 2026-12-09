/**
 * 「同步本机网关」按钮：读本机网关的 `/v1/models`，只把**有真实元数据**的条目
 * 只补不覆盖地并进模型列表，并打上 `local_gateway` 来源标记（列表里显示为「自动发现」）。
 *
 * # 为什么单独一个文件
 *
 * 它是「模型库」分区里唯一一个**发网络请求并写库**的动作（其余动作都在改内存里的
 * 列表再整份 PUT）。把它留在 `Models.tsx` 里会让那个文件越过 1200 行棘轮——而棘轮
 * 存在的意义正是「新逻辑不要塞进超长文件」。切分只搬代码，语义一行未改。
 *
 * # 为什么由服务端做这件事
 *
 * key 不进前端（本机网关的 key 是后端常量）；字段映射只有一份（`context_length` →
 * `context_window` 这类映射写在两处必然漂移）；局域网访问时 `127.0.0.1` 指向手机自己。
 * 完整理由见 `crates/app/src/settings/discovery/mod.rs` 的模块文档。
 */
import { useState } from 'react'

import type { Settings } from '@/api/types'
import { useSettingsActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Button } from '@/ui'
import { errText } from '@/features/settings/ui'

export function DiscoverModelsButton(props: {
  /** 正在保存别的改动时禁用：并发两次写 `llm_models` 会互相覆盖（整份覆盖语义）。 */
  disabled: boolean
  /** 成功后把提示语交给分区统一展示（与其它动作同一条通道）。 */
  onSaved: (msg: string) => void
  /** 通知“有东西在跑”，让分区把其它按钮一起禁用。 */
  onBusy: (busy: boolean) => void
  settings: Settings
}) {
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)
  const [localBusy, setLocalBusy] = useState(false)
  const busy = props.disabled || localBusy

  const run = async () => {
    setLocalBusy(true)
    props.onBusy(true)
    try {
      const r = await actions.discoverLocalModels()
      const skipped = r.skipped.length
      const tail = skipped > 0 ? `（跳过 ${skipped} 个占位项）` : ''
      props.onSaved(
        r.added > 0
          ? `已从 ${r.endpoint} 同步 ${r.usable} 个模型，新增 ${r.added} 个（标记为本机网关）${tail}`
          : `本机网关的 ${r.usable} 个模型都已在列表中${tail}`,
      )
    } catch (e) {
      // 不吞错：`errText` 给出「端点 + 状态码」，用户据此判断是网关没起来还是 key 不对。
      notifyError(e, `同步本机网关失败：${errText(e)}`)
    } finally {
      setLocalBusy(false)
      props.onBusy(false)
    }
  }

  return (
    <Button size="sm" disabled={busy} onClick={run} title="读取本机网关的 /models，只补不覆盖；导入的条目标记为「自动发现」">
      同步本机网关
    </Button>
  )
}
