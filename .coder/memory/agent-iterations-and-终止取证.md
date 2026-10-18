---
description: Agent 迭代上限与「无原因终止」取证
---
# Agent 迭代上限与「无原因终止」取证

适用条件：用户报告「任务被莫名终止 / 没有终止原因 / 我明明把上限调很大还是被终止」时，
按本文件顺序取证，不要凭直觉猜「计数器算错了」。

## 结论先行：三类「终止」必须分清，症状相似但成因无关

| 表象 | 真实成因 | 判据 |
|---|---|---|
| 任务凭空结束、**无任何原因提示** | 执行期 **panic** 被 `spawn_run` 兜住 | `runs.error` = 「任务执行内部错误（panic）: …」 |
| 秒级就结束（发了继续也立刻死） | **确定性 panic 复现**，每轮都触发 | 同一 `error` 文案反复出现，间隔极短 |
| 任务凭空结束、`error` 为 **NULL** | `RunSink::emit` 写事件日志失败后终止（DB 故障），旧实现不留原因 | `runs.status='error'` 且 `runs.error IS NULL`；见 `agent-run-lifecycle.md` 的「第二类成因」 |

> 「达到最大迭代次数（N）」这一类**已随上限机制删除而消失**（2026-09-18）：现在不存在因轮数被终止的情况。

**实测案例（2026-09-16）**：用户设 `max_iterations=5000` 仍「被终止且无原因」。
取证结果：`runs.error` = `任务执行内部错误（panic）: start of range should be a character boundary`。
与迭代上限**毫无关系**。用户当时怀疑「计数的是整个会话的调用次数」——**该怀疑不成立**（见下）。

> 该文案的真因 2026-09-17 才定位成功（edit 工具旧文本长度口径不一致，非 frontmatter）；
> 关键突破是「用 `catch_unwind` 逐一试 API、确认该文案唯一对应 `replace_range`」。
> 详见下文「已验证的真实 panic（二）」与「排查手法」。
>
> **落库已含位置（2026-09-17 起）**：`agent/mod.rs::install_panic_location_hook` 在 panic 瞬间记
> `文件:行:列`，三处 catch_unwind 收尾写进 `runs.error`（此前只有消息文本，排查只能靠猜）。

## 迭代计数器是 per-run 的，不存在「跨会话累计」

- `agent/mod.rs::run_exec` 内的全部计数器（`continues_used` / `recovery` / `empty_round_retried` /
  `finish_nudge_retried` / `carry`）都是函数内的局部变量；**没有任何跨 run 的轮次累计量**。
  （旧称 `tool_rounds` / `tool_failures` / `iterations` 已不存在 —— 那是已删的迭代上限机制留下的名字。）
- `run_exec` 的唯一生产调用点是 `run_dispatch`（每 run 一次），而 run 与「一次用户输入」一一对应。
- 用户发「继续」= 新建一个 run = 计数器归零。
- 因此「发继续只维持一轮又结束」**不是**计数器没重置，而是那次 run 被 panic 秒杀。

## 迭代次数：**没有上限，也没有设置项**（2026-09-18 改动后）

`max_iterations` 设置项**已彻底删除**（不再提供、不再读取、设置页无此控件）：

- `settings::max_iterations_opt` / `max_iterations_raw` 已删除；`DEFAULT_MAX_ITERATIONS` 也不存在。
- `agent/mod.rs::run_exec` 的轮次循环**没有任何上限**，也**没有 `break` 退出路径**：
  所有退出都是 `return`（成功调用 `finish_task` / 取消 / 各条错误路径 / 追问一次后仍以正文收尾）。
  **不得**把「无工具调用 + 有正文」的**第一轮**当成模型自行结束——那正是旧的静默 done
  （模型常在只说了句开场白时就停）。判据是「先追问一次（`FINISH_NUDGE_HINT`），
  第二轮仍只吐正文才按正文交付」，两条 `done` 来源详见 `agent-run-lifecycle.md`。
- `GET/PUT /api/settings` **不再有** `max_iterations` 字段；`double_option` 反序列化助手已随之删除。
- 旧库里残留的 `max_iterations` 键会被忽略（无读取入口），不影响运行。
- 曾经的「达到最大迭代次数（N）」文案与 `iteration_limit_message` 已一同删除。

> 因此：**任务不会因轮数被宿主终止**。若用户再报「任务莫名结束」，
> 只可能是 panic / 取消 / 上游错误（见下文），**不再有「用尽迭代上限」这一类**。

后端循环位置与调用链（改动时参考）：`run_exec`（`agent/mod.rs`）→ `stream_round` → `execute_tool_round`。

## 错误路径的收尾义务（「没有终止原因」的根因）

- `finalize_run` 对 `None` 返回落库 `status=error` + `error = sink.last_error()`，
  即**取最近一条 error 事件的文案**。
- 若某条路径只 `return None` 而不 `sink.emit(ChatEvent::error(..))`，则 `runs.error` 落 `NULL`
  → 前端「上次任务已中断：」后面是空的，用户看不到任何原因。
- 因此：**任何终止路径都必须 emit 一条带原因的 error 事件**，这是可观测性的硬要求。
- panic 路径由 `agent/mod.rs::spawn_run` / `main.rs::make_autopilot_runner` 的
  `catch_unwind` 补发 `任务执行内部错误（panic）: <载荷>`，并把 panic 载荷写进 `runs.error`。

## 取证脚本模板（只读，避免污染库）

`sqlite3` CLI 在本机被 `interactive-tty` 规则拦截（当时如此；该预拦截已于 2026-09-17 删除），用 Python 只读连接：

```python
import sqlite3, os
db = os.path.join(os.environ['APPDATA'], 'coder', 'data.db')
c = sqlite3.connect('file:{}?mode=ro'.format(db), uri=True)
for r in c.execute("SELECT id,status,phase,error FROM runs WHERE status='error'"):
    print(r)
```

- 出错时先看 `runs.error`，它能直接区分「迭代上限」与「panic」。
- 终端输出含中文/emoji 时用 `io.TextIOWrapper(sys.stdout.buffer, encoding='utf-8')` 包裹，
  否则 GBK 控制台会 `UnicodeEncodeError` 中断脚本。

### 表结构与易错列名

- `runs` 时间列是 `created_at` / `updated_at` / `finished_at`（TEXT，RFC3339），**没有** `created_ms`。
- `run_events` 只有 `id` / `run_id` / `payload` / `created_at`，**没有** `seq` / `kind` / `data`；
  类型要从 `payload`（JSON 字符串）里解析 `type` 字段。
- `messages` 含 `role` / `tool_calls` / `tool_result`，以及 **`prompt_tokens` / `completion_tokens` /
  `total_tokens` / `cache_read_tokens` / `cache_write_tokens`** —— 这是唯一的**持久化** token 账本。

### 已废弃的错误口径（不要再用）

**不要用 `run_events` 统计历史轮数**：`run_events` 被维护任务回收，
实测除当前活跃 run 外**每个历史 run 只剩 1 条**事件（终态事件），
按 `payload LIKE '%usage%'` 计数会一律得到 0，得出「没跑几轮」的错误结论。
（当前活跃 run 不受影响，实测可达 1850 条。）

### 正确的轮数与 token 口径

用 `messages` 表（**按 message id 递增切分 run**）：

- `messages.id` 是 `INTEGER PRIMARY KEY AUTOINCREMENT` → 全局递增，即时间序。
- 每个 run 有 `runs.user_message_id` 作为**起点锚**；下一个 run 的锚即本 run 的终点。
- 工具轮数 ≈ `role='assistant' AND tool_calls` 非空非 `[]` 的行数（也等于 `role='tool'` 行数）。
- token 直接 `SUM(prompt_tokens)` / `SUM(total_tokens)`，按同一区间聚合。

实测该口径能还原出与前端 token 读数一致的数值（见下方案例）。

## 实测案例（a1 任务，2026-09-15/16）

同一会话 `19522e5e-20260915-162616833-0001` 内两次死亡，**症状相似但成因完全不同**：

| run | 起止 | 轮数(assistant/tool) | prompt tokens | 终态 |
|---|---|---|---|---|
| `193930948-0000` | 19:39:30 → 20:56:27 | **200** / 200 | 46,906,509 | `达到最大迭代次数（200）`（真超限） |
| `222115034-0002` | 22:21:15 → 00:08:49（1h47m） | **409** / 407 | 87,086,198 | **panic**（非超限） |
| `001325078-0006` | 00:13:25 → 00:13:31（6s） | 2 / 1 | 369,361 | panic（「继续」被同一毒文件秒杀） |

**推论（关键，用于击穿「设置没生效」的误判）**：
第二个 run 跑了 **409 轮 > 200**，而当时设置已是 5000 ——
**这本身就证明 5000 已生效**；若上限仍是 200，它最多只能跑 200 轮。
因此「我明明调大了还是被终止」的真实成因是 panic，而非设置未生效。

**用户侧的可观测线索**：前端显示的 token 消耗（数千万 prompt tokens 级）
与 `messages` 聚合值同量级，可作为「轮数很高、任务确实跑过很久」的旁证；
但**单看 token 无法区分「超限」与「panic」**，必须查 `runs.error`。

## 已验证的真实 panic：子代理定义 frontmatter 切片越界

- 位置：`agents.rs::parse_frontmatter`（旧实现）。
- 成因：用 `find("\n---")` 定位结束符后按**固定偏移 4** 切片：
  `&after_open[i + 4..]`。当 `\n---` 后紧跟**多字节字符**（如汉字）时，偏移落在字符内部，
  触发 `byte index N is not a char boundary`（旧版 Rust 文案为
  `start of range should be- **通用教训**：任何 `&s[a..b]` 只要 `a`/`b` 来自手写算术（`+4`、`+1`）就有越界风险；
  一律改用 `str::find` / `split_once` / `strip_prefix` 推导下标，或先 `is_char_boundary` 回退。

## 已验证的真实 panic（二）：edit 工具旧文本长度口径不一致（2026-09-17 修复，最常复发的一条）

- **位置**：`tools/edit.rs::run` 的 `exact` 分支（替换循环 `next.replace_range` 处爆）。
- **文案定位法（重要）**：panic 文案本身就能区分来源——
  - `start/end of range should be a character boundary` → **只能**来自 `replace_range`（含 `String::truncate` 是 `assertion failed`）；
  - `byte index N is not a char boundary` / `is inside 'x' (bytes a..b of string)` → 来自**切片** `&s[a..b]` / `split_at`。
  （实测见下「排查手法」；旧记录把本 panic 误归为 frontmatter 切片，就是没做这一步。）
- **成因**：匹配在**归一化文本**上做（`norm(old, Fuzzy::Off)` 把 `\r\n`/`\r` 折叠为 `\n`，每处少 1 字节），
  但替换长度用的是**未折叠的 `e.old.len()`** → 范围右端被推出匹配区间；
  落在多字节字符（汉字）内部时 `replace_range` 直接 panic。
- **触发条件（实测数据形态）**：`oldText` 含 CRLF（模型从 CRLF 文件直接复制）**且其后紧邻汉字**。
  `crates/` 下多数 .rs 是 CRLF（`core.autocrlf=true`），所以极易命中。
- **修复**：长度改用归一化后的 `needle.len()`（与匹配同口径）；替换循环补
  `is_char_boundary` 校验（越界/切断多字节字符时拒绝写入、回滚计数并如实报告该文件未写入）。
- **护栏测试**：`tools::edit::tests::CRLF老文本的长度按归一化算不得panic`
  （已反向验证：还原修复后测试正好在 `replace_range` 处 panic，文案与线上一致）。
- **排查手法（本文件新增，排查同类问题时照做）**：
  1. 不许猜。先写最小 harness 用 `catch_unwind` 逐一试各种字符串操作，
     确认该文案**唯一**对应哪个 API（本次据此排除切片、锁定 `replace_range`，
     再按 `rg replace_range` 列出全仓 6 个候选，逐个看偏移来源）。
  2. 从线上库把**真实参数**（`messages.tool_calls` 的 args）导出来复现，比凭空造例快得多
     （本次靠 `msg 18595` 的 oldText 含 CRLF 直接锁定形态）。
- **同一根因的另一处（已修）**：`agents.rs::parse_frontmatter` 的旧实现用
  `find("\n---")` + 固定偏移 4 切片，偏移落在字符内部即 panic；新实现只在**整行**等于
  `---` 时结束 frontmatter，下标全部由 `str::find` 推导，不做手写算术偏移。
  （**没有** `find_frontmatter_end` 这个函数——判据就在 `parse_frontmatter` 内部。）
- 护栏测试：`agents::tests::行内三横线不触发字符边界panic` /
  `agents::tests::frontmatter结束符必须整行匹配` / `agents::tests::frontmatter解析对多字节正文健壮`。
- **通用教训**：任何 `&s[a..b]` 只要 `a`/`b` 来自手写算术（`+4`、`+1`）就有越界风险；
  一律改用 `str::find` / `split_once` / `strip_prefix` 推导下标，或先 `is_char_boundary` 回退。
