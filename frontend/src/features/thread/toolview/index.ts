/**
 * 工具展示注册表：**唯一入口** `present(view, args, result)`。
 *
 * ## 一条判据、一处实现
 *
 * 前端**不自己猜「该用哪种卡片」**，也**不自己归一化工具名**：`view` 是后端声明的
 * 展示器键（`agent::message_view` 的 `RenderIntent::view` / 运行期
 * `block_start.data.view`），已由服务端那把模型幻觉出的 `Read-File` / `read_file_tool`
 * 归一成 `read_file`。
 *
 * 此前这里另有一份 `normalizeToolName`，与后端 `normalize_fs_tool_name` 是同一判据的
 * 两份实现——两份会在新增工具或改容错规则时静默分叉，而症状只是「同一个工具在历史里
 * 是读取卡、流式期是通用卡」。现在只做一次精确查表：
 *
 * - 内置工具 → `PRESENTERS` 里的展示器；
 * - 外部工具（`mcp__` / `ex__`）→ `externalView`（拆命名空间显示族名）；
 * - 其余 → `generic`（键值兜底，**不会**回落到 JSON）。
 *
 * `gates/toolView.test.mjs` 会把「后端声明的内置工具名」逐个拿来核对，漏配即红。
 *
 * ## 不在这里的工具
 *
 * `ask_user_question` / `finish_task`
 * 已有各自的人读卡片（`AskCard` / `FinishCard`），
 * 由 `ToolRow.tsx` 在**调用 `present` 之前**分派掉。这张表不接管它们，
 * 也不提供「半张卡」的降级形态。
 */

import { genericView, externalView, splitExternalName } from '@/features/thread/toolview/presenters/external'
import { editFileView, listDirView, readFileView, writeFileView } from '@/features/thread/toolview/presenters/fs'
import { mcpReconnectView, todoView, useCommandView, useSkillView } from '@/features/thread/toolview/presenters/protocol'
import { commandView } from '@/features/thread/toolview/presenters/shell'
import { searchView } from '@/features/thread/toolview/presenters/search'
import type { ToolView } from '@/features/thread/toolview/types'

/** 一个展示器：吃参数与结果字符串，产出渲染描述。**不许读外部状态。** */
type Presenter = (args: unknown, result: string | undefined) => ToolView

/**
 * 内置工具的展示器表。
 *
 * 键必须是**规范工具名**（与后端 `ToolDef.name` 逐字一致）。
 * 命令类共用一份实现（靠 `name` 区分动词），所以它们是包装函数而不是独立实现。
 */
export const PRESENTERS: Record<string, Presenter> = {
  read_file: readFileView,
  write_file: writeFileView,
  edit_file: editFileView,
  list_dir: listDirView,

  search_code: searchView,

  run_command: (a, r) => commandView(a, r, 'run_command'),
  run_background: (a, r) => commandView(a, r, 'run_background'),
  wait_task: (a, r) => commandView(a, r, 'wait_task'),
  get_task_output: (a, r) => commandView(a, r, 'get_task_output'),
  kill_task: (a, r) => commandView(a, r, 'kill_task'),

  todo_write: todoView,
  use_skill: useSkillView,
  use_command: useCommandView,
  mcp_reconnect: mcpReconnectView,
}

/**
 * 唯一入口。
 *
 * `view` 必须是**后端声明的展示器键**（已归一化）。这里不做归一化、不做模糊匹配：
 * 查不到就是通用卡——「解析不出来」不是一种展示形态，它是缺陷，而缺陷该在服务端修。
 *
 * 返回的 `ToolView` 一定完整（`generic` 兜底），调用方不需要判空。
 */
export function present(view: string, args: unknown, result: string | undefined): ToolView {
  const key = String(view ?? '')
  if (!key) return genericView(key, args, result)
  const fn = PRESENTERS[key]
  if (fn) {
    try {
      return fn(args, result)
    } catch {
      // 展示器自己炸了：**不能**让整条对话流炸掉（一张卡解析失败
      // 不该连累其它消息）。退化成兜底形态，内容照常给出去。
      return genericView(key, args, result)
    }
  }
  // 外部工具（MCP / 插件）：拆命名空间，让折叠态显示 `MCP  github/search_code`
  // （族名进定宽短词列，server 名随目标走——见 `external.ts::FAMILY_OF`）
  if (splitExternalName(key)) return externalView(key, args, result)
  return genericView(key, args, result)
}

/** 已配置专属展示器的工具名清单（门禁与测试引用）。 */
export function presenterNames(): string[] {
  return Object.keys(PRESENTERS)
}
