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
import {
  assignTaskView,
  dismissTeammateView,
  getTeammateTranscriptView,
  listTeammatesView,
  mcpReconnectView,
  requestTeammateView,
  todoView,
  useCommandView,
  useSkillView,
  waitTeammateView,
} from '@/features/thread/toolview/presenters/protocol'
import { commandView } from '@/features/thread/toolview/presenters/shell'
import { searchView } from '@/features/thread/toolview/presenters/search'
import { goalView } from '@/features/thread/toolview/presenters/goal'
import { ahkDiagnosticsView } from '@/features/thread/toolview/presenters/diag'
import { parseEnvelope } from '@/features/thread/toolview/types'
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
  request_teammate: requestTeammateView,
  assign_task: assignTaskView,
  wait_teammate: waitTeammateView,
  get_teammate_transcript: getTeammateTranscriptView,
  list_teammates: listTeammatesView,
  dismiss_teammate: dismissTeammateView,

  // 目标类：三件套共用一份实现（靠 `name` 区分动词）
  create_goal: (a, r) => goalView('create_goal', a, r),
  update_goal: (a, r) => goalView('update_goal', a, r),
  get_goal: (a, r) => goalView('get_goal', a, r),

  ahk_diagnostics: ahkDiagnosticsView,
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
  const v = pick(key, args, result)
  return withFailureFallback(v, result)
}

/**
 * 兜底：**后端说这次调用失败了（`ok:false`），胶囊就不能显示 `ok`**。
 *
 * # 为什么必须有这一层（2026-11 实测缺陷）
 *
 * `ToolCard::resolveState` 的缺省是 `{label:'ok', tone:'ok'}`——展示器不自报
 * `state` 时，组件**假定成功**。而这条假定在历史重放路径上会给用户看假话：
 * `Thread.tsx` 的历史分支只传 `result`、不传 `error`（那个只有 live 块的
 * `block.status==='error'` 才有），展示器 `fs.ts` / `search.ts` 又从不设 `state`，
 * 于是「读取/写入/编辑/搜索失败」在 F5 之后渲染成绿色 `ok`——左侧语义条也灭着。
 * live 期间同一条调用显示正确，刷新后变成成功：这正是本仓最忌讳的
 * 「刷新后样子不一样」与「胶囊说 ok、读数说失败」两种形态的叠加。
 *
 * # 为什么放在唯一入口、而不是逐个展示器补
 *
 * 「成败」的权威来源是信封里的 `ok`（后端 `ExecuteResponse` 的同一个字段，
 * `run_command` 也是 `ok = exit == Some(0)`），19 个展示器读的是同一个字符串。
 * 逐个补 `state` 是 19 份手抄的同一判据，漏一个就复现本缺陷（`external.ts`
 * 上一轮已经漏过一次）。这里只判一次。
 *
 * # 为什么只补缺、不覆盖
 *
 * 展示器自报的 `state` 携带**更多信息**（`退出 1` / `已连接` / `无效`），
 * 那比一个「失败」准；只在它没自报时补。`sev` 同理，取较高档。
 *
 * # 为什么不判 `ok:true` 就不成立
 *
 * `ok:true` 不等于「命令成功」——`run_command` 的非零退出码由 `shell.ts` 单独
 * 判（`exit !== 0`），它给了 `state`，上面「只补缺」的规则保证不覆盖它。
 */
function withFailureFallback(v: ToolView, result: string | undefined): ToolView {
  if (v.state !== undefined) return v
  const env = parseEnvelope(result)
  if (env.ok) return v
  return {
    ...v,
    state: { label: '失败', tone: 'fail' },
    // 3 是最高档（失败）；展示器自报的档位只可能是 0/1/2，取 3 即「取较高档」。
    sev: 3,
  }
}

/** 查表分派（原 `present` 的函数体，唯一入口在 [`present`]）。 */
function pick(view: string, args: unknown, result: string | undefined): ToolView {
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
