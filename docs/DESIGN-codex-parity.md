# codex 对标矩阵

**时效定位**：**决策依据**（取证于 2026-10-22，本仓侧的「现状」描述此后已多次漂移）。
codex 侧事实的唯一来源是 `.tmp/codex-mechanisms.md`（a–l 十二节，不随仓库发布）。
**本仓侧按符号名寻址，不引用行号**：行号在每次重构后都会失效，而读者按行号定位会摸空
（2026-11 核对时发现 13 处行号已全部漂移）。要判断某项「现状」，请以代码为准；
真实边界（「工作目录不是沙箱」、口令才是措施）见 `docs/CONFIGURATION.md` §1.5。

**怎么用这篇**：这是后续多个工作项的导航地基。每一行给「codex 做了什么（含关键常量）→ 本仓此刻是什么样（文件:行号）→ 差距 → 结论 → 落点」。
结论只能是三种：**已有** / **部分有** / **没有**——没有「待定」，没做的写「没有」并给出落点。§2 记录**明确不做**的两条及重新评估条件，§3 给实施顺序与依赖，§4 列本文所有「只靠注释/README 自述」与「未编译未运行」的部分。

阅读者：决定「下一步做哪个工作项、为什么是这个顺序」的人。配置用法见 [CONFIGURATION.md](./CONFIGURATION.md)，代码分层见 [DESIGN-architecture.md](./DESIGN-architecture.md)。

---

## 1. 主矩阵（12 个机制）

行号是本轮静态读码的现状快照；codex 侧路径均带 `codex-rs/` 前缀与本仓文件区分。

| 机制 | codex 语义（含关键常量） | 本仓现状（文件:行号） | 差距 | 结论 | 落点工作项 |
| --- | --- | --- | --- | --- | --- |
| ① 工具审批策略 approval policy | 四档：untrusted / on-request（**缺省**）/ granular / never。granular 的 5 个子开关语义反直觉：`true` 才允许弹审批，`false` **自动拒绝**（用户看不到）。apply_patch 在 on-request 下「全部写入落在可写路径内 且 沙箱可用 ⇒ 自动批准」，只有越界才问人；untrusted 下**无条件问人**（连上面那条快速通道都跳过，源码里作者自己留了 TODO 怀疑这是错的）。codex 侧 `codex-rs/protocol/src/protocol.rs`、`codex-rs/core/src/safety.rs` | 没有工具调用审批门。全仓只有一个阻塞式交互工具：`ask_user_question`（`ask.rs`，等待上限 `ANSWER_TIMEOUT_SECS`=1800 秒于 `ask.rs`，同时挂起上限 `MAX_PENDING_ASKS`=64 于 `ask.rs`；跨会话唤醒轮曾钳到 120 秒，该子系统已移除）。工具层只有能力闸：`MUTATING_TOOLS` 名单（`pipeline.rs::MUTATING_TOOLS`）判「能不能做」，判不了「问不问人」 | 无档位概念、无 per-call 判决、无「越界才问」的判据；破坏性动作（删库、强推、批量删文件）没有任何确认门槛，全靠提示词纪律 | 没有 | B1 |
| ② sandbox mode（可写路径 + 网络默认） | 三档：read-only（**缺省**）/ workspace-write / danger-full-access。workspace-write 的可写根 = cwd + 额外 writable_roots + 默认把 `$TMPDIR` 与 `/tmp` 计入（各有一个 exclude 开关），而 `.git` / `.agents` / `.codex` / `.aws` 四个元数据名**恒只读**（即使父目录可写）；网络在 read-only 与 workspace-write 下**默认禁用**，必须显式置 true。Windows 上「配了 workspace-write 但 Windows 沙箱未开」**静默降级 read-only**。codex 侧 `codex-rs/protocol/src/protocol.rs`、`codex-rs/protocol/src/permissions.rs`、`codex-rs/config/src/config_toml.rs` | **没有路径级限制**：`write_file` / `edit_file` 的写入目标经 `tools/fs/mod.rs` 的 `resolve_path` 解析后**原样使用**（相对路径按 cwd 拼接、绝对路径直接使用），没有任何越界判定；`read_file` / `list_dir` 读侧同样开放；**`run_command` 不受约束**——cwd 走带外 `ToolContext`，命令内部可 `cd` 出去或用绝对路径写任意位置。（2026-11-06 移除了此前短暂存在的可选设置 `write_sandbox`。） | 仍缺三类：① 没有可写根 / 只读子路径（codex 的 `.git` / `.agents` / `.codex` / `.aws` 恒只读）与额外可写根（`writable_roots`）；② 没有 read-only / danger-full-access 档位，只读模式仍是**能力级**（工具名白名单，见 `pipeline.rs::MUTATING_TOOLS`）而不是路径级；③ 网络没有任何默认限制（理由见 §2.2）。 | 没有 | B2（写路径边界未做；只读子路径 / 额外可写根 / 审批闸见 §2.1、§3） |
| ③ apply_patch | 单工具 `apply_patch`，**FREEFORM**（不裹 JSON），用 Lark 文法下发：Begin Patch / Add File / Delete File / Update File / Move to / @@ / End of File / End Patch；对所有模型**一律宽松解析**。回给模型的是 A/M/D 清单（`Success. Updated the following files:` + 状态字母），**不含 diff 正文**；失败文案 `apply_patch verification failed: {err}`，权限拒绝是 `patch rejected: {reason}`。codex 侧 `codex-rs/core/assets/tools/apply_patch.lark`、`codex-rs/apply-patch/src/lib.rs` | 两个写工具。`write_file` 整文件覆盖（上限 `MAX_WRITE_BYTES`=2 MiB 于 `tools/fs/mod.rs`，原子写 `:466`）；`edit_file` 逐处替换（`path`+`old_string`/`new_string`，或批量 `edits[{oldText,newText,occurrence}]` 与 `files[]`；`fuzzy` 三档 off/auto/aggressive、`dryRun`、`requireAll`）。回给模型只有成败与行号：`✓ edit #{i} → line {N} (exact|fuzzy)`（`tools/edit/mod.rs`）、`已写入 {path}（{bytes} 字节）`（`tools/fs/mod.rs`） | ① 无统一 patch 语法：跨文件改动要逐处拼 old/new，且必须逐字复制原文，老代码迁移代价高；② 无「整份补丁一次校验后原子落盘」——多文件是**逐文件**写，中途失败会部分落盘（只有 `requireAll=true` 才是全或无）；③ 模型侧同样拿不到 diff（与 codex 同，不算差距） | 部分有 | C1 |
| ④ unified exec | `exec_command` + `write_stdin` 两个工具，**不是持久 shell**：cwd 与 env **不跨命令保留**（`workdir` 缺省取「本回合 cwd」，不是上一条命令的 cwd；env 每次按会话策略重建）。yield 时间窗 250–30000 ms（Windows 先抬到 ≥10000 再夹）；外层后台终端上限默认 300 s；单次输出预算 10000 token、保留缓冲 1 MiB 头尾各半；进程表上限 64 条按「最久未用/已退出」淘汰。`timeout_ms` 在 Rust 结构体里有但**不在下发 schema**，模型无法指定命令超时。codex 侧 `codex-rs/core/src/tools/handlers/shell_spec.rs`、`codex-rs/core/src/unified_exec/mod.rs` | 同步 `run_command`（`tools/exec/mod.rs`）：下发参数只有 command / timeout_secs / input / env（schema 见 `tools/mod.rs`），cwd 走带外；超时 `SYNC_DEFAULT_TIMEOUT`=60 秒、`SYNC_HARD_LIMIT`=300 秒（`tools/exec/mod.rs`）；输出头尾截断 2000 行 / 50 KB，采集上限 `MAX_CAPTURE_BYTES`=8 MiB（`:36-40`）；超时先杀进程树（`kill_tree`，`:213`）。后台 `run_background` 上限 3600 / 86400 秒（`:33-34`） | ① **无同一进程续写 stdin 的会话能力**：`input` 是一次性投喂，交互式程序（y/n 提示、REPL）只能一次给全，否则必然卡到超时；② 无 per-command workdir，临时换目录只能写进命令行（cd 链）；③ 输出预算是行/字节，不是 token | 部分有 | C2 |
| ⑤ AGENTS.md 发现 | 从**项目根**（向上找 `project_root_markers`，缺省 `.git`）**逐级向下到 cwd** 收集每一层 `AGENTS.md` 并拼接，**不越过项目根**；同目录优先 `AGENTS.override.md`（存在即完全取代同目录那份）；总预算 32 KiB，**超出静默截断**（只有一条 warn 日志）；未受信项目整份跳过；另有 `$CODEX_HOME` 级一份。codex 侧 `codex-rs/core/src/agents_md.rs`、`:158-170` | 只读**工作区根**一份 `AGENTS.md`（常量 `AGENTS_FILE` 于 `rules/mod.rs`，读取 `:131-140`），不解析 frontmatter、恒全量注入。**不向上找项目根、不向下递归子目录、无 override 语义**。另有全局层 `<数据目录>/rules/`（`paths::rules_dir`）与工作区 `.coder/rules/`。上限：**正文不设长度上限**（2026-11 起，`PER_RULE_MAX_BYTES` / `TOTAL_MAX_BYTES` 已删除），只有条数 50（`MAX_RULE_COUNT` 于 `rules/mod.rs`） | ① monorepo 子目录的 `AGENTS.md` 不生效（只能靠换工作目录）；② 无 override 覆盖语义；③ 本仓旧实现有「截断 + 结构化标志」，但 2026-11 已按要求整族删除——现在两边都不截断（仅总量上限不同） | 部分有 | D1 |
| ⑥ real-token compaction | 触发用**真实 usage**：服务端回报的最近一次 total_tokens 打底 + 「最后一条模型消息之后新增项」的估算，不是纯本地估算。缺省阈值 = 模型上下文 **90%**，配置只能更早触发（取 min），不能晚于 90%；另有 95% 折算硬顶与可选的「回合末阈值」。压缩产物是**模型生成的自由文本摘要**（结构化 bullet），并落 rollout + 压缩检查点元数据；窗口 id 可回溯「压了几次、窗口怎么串起来」。codex 侧 `codex-rs/core/src/context_manager/history.rs`、`codex-rs/protocol/src/openai_models.rs` | 全启发式估算：每条固定 4 + 字符数/2 + 每图 `PER_IMAGE_TOKENS`=800（`context/mod.rs`、`:47`，模块文档自述「±30% 级误差」于 `:13`）。触发判据 `needs_compaction`（`:151-161`）比较估算总量与 `窗口 − reserve_tokens`，小窗口有 85% 地板防空转（`:167-177`）。`CompactionConfig` 缺省 reserve=16384 / keep_recent=20000 / enabled=true（`:72-80`，键名对齐 pi），而**三处调用点全部取默认**：`agent/mod.rs`（自动）、`agent/compaction.rs`（摘要）、`agent/manual_compaction.rs`（手动预览）——**不可配**。真实 usage 已解析并落库（`TokenUsage` 于 `llm/mod.rs` → `persist_usage` 于 `agent/mod.rs`），但**不参与触发判据** | ① 阈值来源是估算而非真实 usage；② 阈值是绝对预留（窗口 − 16384）而不是窗口比例，大窗口下压得过晚、小窗口靠 85% 地板兜；③ 三个键写了 serde 默认值却无任何写入入口，等于常量 | 部分有 | D2 |
| ⑦ session resume / fork | 每会话一个 JSONL rollout 文件（`sessions/年/月/日/rollout-<时间戳>-<会话id>.jsonl`），归档移到 `archived_sessions/`；`resume [ID] [--last]` 续跑，`fork [ID]` **分叉**并记 `forked_from_id` / `parent_thread_id`；`thread/revert` 产出**新的不可变文件**而保持 thread id。codex 侧 `codex-rs/rollout/src/lib.rs`、`codex-rs/rollout/src/recorder.rs` | 「续跑」有、「分叉」没有。任务级恢复：进程重启后 `recover_runs`（`main.rs`）把 pending/running 的 run 重新派发，上下文由 DB 消息重建（`agent/mod.rs`）；（`/goal` 提供目标级 `/goal resume`；2026-11-26 按 Qoder 复刻后**重启不再自动续跑目标**，与会话分叉是两件事，见 `DESIGN-goal.md`。）会话与消息在 SQLite（`sessions` / `messages` 表，`db/mod.rs`、`:2541`），**无 forked_from / parent 字段，无分叉端点**（会话路由全表 `routes/mod.rs`） | 不能「从第 N 条消息开一个新分支继续试」，只能新建会话从头复述；也没有 lineage，事后无法回答「这个会话是从哪个分的叉」。另注：任务级重启续跑与「会话分叉」是两件事，前者已有、不构成差距 | 部分有 | D3 |
| ⑧ image input | 两条通路：输入里直接带图（本地路径在序列化时转 data URL）+ 专门的读图工具 `view_image`，可按 `detail: high / original` 拉不同分辨率（high 2048 px / 2500 patches，original 6000 px / 10000 patches）；超限或不支持时用**占位文本**替换，模型看到的是明确告知（不是静默丢掉）；另有 1 GiB 输入上限与 64 MiB 图片缓存。codex 侧 `codex-rs/protocol/src/user_input.rs`、`codex-rs/utils/image/src/lib.rs` | 有。提交侧 `images`（`ChatReq.images` 于 `routes/mod.rs`，总上限 `MAX_CHAT_IMAGE_BYTES`=8 MiB 于 `:697`，正文上限 `MAX_CHAT_CONTENT_BYTES`=1 MiB 于 `:694`）；工具侧 `read_file` 能读图（`read_image_file` 于 `tools/fs/mod.rs`：魔数优先、扩展名兜底，模型不支持图片时**明确报错**而不是静默丢）；历史重建带回图片（`parse_message_images` 于 `agent/mod.rs`，调用点 `:798`） | ① 无 detail 档位（要原图就是原图）；② 无缩放/重编码，原图 base64 直传，靠 8 MiB 硬上限拦——一张超限的图会整条请求被拒，而不是降质通过；③ 图片 token 估算固定 800/张，与分辨率无关，压缩触发对多图会话会系统性偏晚 | 部分有 | E1 |
| ⑨ web search | **服务端托管工具**（不是本地工具、也不是 MCP server）。四档：disabled / **cached（缺省）**/ indexed / live——缺省就有搜索能力，但**禁外部实时访问**；cached→external_web_access=false，indexed/live→true。工具形态带 filters / search_context_size / 内容类型，另有 WebSearchBegin/End 事件。codex 侧 `codex-rs/protocol/src/config_types.rs`、`codex-rs/core/src/tools/hosted_spec.rs` | 内置工具集里没有联网搜索：装配只有 fs 三件 + `edit_file` + `search_code` + shell 五件（`run_command` / `run_background` / `wait_task` / `get_task_output` / `kill_task`）+ `ask_user_question`（`tools/mod.rs`、`:389-496`）；`web_search` 字样在 `crates/app/src` 下 0 命中。`search_code` 只搜本地仓库（`tools/search.rs`）。联网只能经 MCP server 或 `run_command` 里起 curl | 无内置搜索；无「默认具备但禁实时外访」的分档；模型能否联网取决于 MCP server 是否已配置且已连接（lazy server 还要先 `mcp_reconnect`），而不是一条确定的能力 | 没有 | E2 |
| ⑩ diff 视图 | 客户端展示**整回合聚合的 unified diff**（`TurnDiffEvent { unified_diff }`），由累加器逐次 patch 累加、100 ms 超时退化为粗粒度内容级 diff（不阻塞工具完成）；该事件**不回给模型**（模型只看到 patch 的成败文本）；另有 `/diff` 命令直接跑 `git diff` 且禁 hooks 与外部 diff filter。codex 侧 `codex-rs/protocol/src/protocol.rs`、`codex-rs/core/src/turn_diff_tracker.rs` | 后端结果**不含 diff**（`tools/edit/mod.rs`、`tools/fs/mod.rs`），diff 由**前端从工具参数现算**（`frontend/src/features/thread/toolview/diff.ts`，数据来源是工具参数、不是后端结果）。任务级撤销（git 还原点）曾实现过，已于 2026-11-21 整份删除，现无对应能力 | ① 无 unified diff 事件（客户端与模型两侧都没有）；② 前端现算的天花板就是「参数里有什么」——`write_file` 只能整份显示、`edit_file` 只有 old/new 文本对照，拿不到真实文件的行号上下文；③ 无「整回合聚合」这一层（跨多次写同一文件看不出净效果） | 部分有 | F1 |
| ⑪ OS 级沙箱（Windows 手段） | Windows 走**受限令牌 + ACL 授予 + 专用本地账户**：受限令牌用 DISABLE_MAX_PRIVILEGE + LUA_TOKEN + WRITE_RESTRICTED 创建，ACL 层用 deny ACE（排 allow 之前，符合 Windows「deny 优先」）；建两个专用账户（离线/在线），另有 MSVC MXC/PSEC 一条更严格的路径。**Job Object 存在但不承担路径策略**（只做 KILL_ON_JOB_CLOSE 进程树终止）；**AppContainer 被明确排除**（MXC 侧注释与其 README 都写不碰 AppContainer 后端）。沙箱不可用则降级：workspace-write → read-only，再不行只靠审批层。codex 侧 `codex-rs/windows-sandbox-rs/src/token.rs`、`codex-rs/windows-sandbox-rs/src/setup.rs`、`codex-rs/mxc-sandbox/src/lib.rs` | 无。全仓没有 Win32 安全 API：`crates/app/Cargo.toml` 里 windows-sys 的 features 只有 Foundation / UI / Storage / Com / Threading / ProcessStatus，**没有 Win32_Security**（即从未引入受限令牌/ACL 能力）；进程树终止用 `kill_tree`（`tools/exec/mod.rs`，taskkill /F /T），与路径策略无关 | 没有进程级文件系统/网络边界，一切读写按服务器进程账户权限发生——这条已如实写在 `docs/CONFIGURATION.md` §1.5（「工作目录不是沙箱」「唯一的安全措施是访问口令」） | 没有 | F2（结论：不做，理由见 §2.1） |
| ⑫ config profiles | **三套并存**：① 旧 `[profiles.<名>]`（字段白名单、**无继承**、`deny_unknown_fields` 严格校验、项目级配置里禁用 `profile`/`profiles` 理由写在注释里：仓库内容不该决定凭据发往哪）；② 新 profile-v2 `$CODEX_HOME/<名>.config.toml` 作为**独立配置层**参与分层合并，位置排在 user 之后、cwd 之前，与旧机制同名时**直接报错**；③ 权限 profile `[permissions]` 支持 `extends` 继承链，父先合并、子覆盖父、检测环，内置 `:read-only` / `:workspace` / `:danger-full-access`。codex 侧 `codex-rs/config/src/config_toml.rs`、`codex-rs/config/src/loader/mod.rs`、`codex-rs/config/src/permissions_toml.rs` | 分层配置有，**「命名 profile」没有**。现有三层：设置表 key/value（`PUT /api/settings`，写入结构体 `SettingsPut` 于 `routes/settings.rs`）、模型配置数组（`ModelCfg` 于 `settings/mod.rs`，键 llm_models，再按用途绑定）、工作区级文件（`.coder/rules/`、`.coder/mcp.json`、`.coder/commands/`；角色预设住 `<数据目录>/Models/<id>/`）。无 `--profile`、无 profile 层叠合并、无 `extends` 继承、无「项目级禁用某些键」的清单 | ① 换一套环境（不同网关 + 不同角色预设 + 不同工具集）要逐项改且不可回退；② 无继承，只能复制粘贴整份配置；③ 项目级配置没有「哪些键不许由仓库决定」的黑名单——本仓的 `.coder/mcp.json` 是被仓库内容直接驱动的 | 部分有 | F3（层叠与继承）+ F4（严格校验与项目级禁用清单） |

---

## 3. 子代理（2026-11-29 新增，与 codex 的 subagent 不同构）

本仓的 `run_subagent`（`crates/app/src/subagent/`）**不自研 agent 循环**，而是把任务派给
外部 `codex exec` 进程。理由与边界：

- **取舍**：不共享父会话历史、不把中间事件流回注父会话——只交付一段最终正文。
  codex 侧用 parent-history 引用与 zstd 压缩会话日志做同一件事，但那是它的内部实现，
  本仓既拿不到也不该抄（抄一半就是第二套上下文装配，那正是 2026-11-28 删除的成因）。
- **为什么必须另起进程**：`idx_runs_one_active` 决定「同一会话至多一个活跃 run」，
  子代理若复用父会话就必然与父 run 抢槽（见 `.coder/memory/agent-任务生命周期.md`）。
- **不开放 `danger-full-access`**：`sandbox` 只接受 `read-only` / `workspace-write`。
  §2.1 已判定本仓不做 OS 级沙箱；把 full-access 开放给模型在运行期选，等于绕过那个结论。
- **四个实测陷阱**（`.cmd` 包装 / stdin 必须 null / 正文取事件流非空尾条 / 非 git 需
  `--skip-git-repo-check`）记在 `.coder/memory/codex-CLI子代理调用.md`，改之前先读。

---

## 2. 明确不做

两条都是**决定过的不做**，不是「还没做」。每条写清理由、替代方案与重新评估条件——否则下一个人会把它当成遗漏重做一遍。

### 2.1 OS 级沙箱：不做

**理由**

- Windows 上没有 Landlock / Seatbelt 的对应物。codex 的可用路径是「受限令牌 + ACL + 专用本地账户」，本质是一次**安装级**动作（建账户、改 ACL、要求进程具备相应特权）；在 7x24 常驻服务器上，这类改动一旦失败就是「整个服务起不来」或「ACL 写坏机器上的目录」，与 `.coder/rules/7x24服务器标准.md` 要求的「状态可自愈」直接冲突。
- 唯一看起来轻的路子是 AppContainer，而 codex 自己就**明确排除**了它（MXC 的注释与 README 都写「never invokes ... AppContainer dispatcher」）——没有可借鉴的成熟实现，自研等于从零做一个安全边界。
- 威胁模型不成立：本仓是**单用户自托管**服务，服务器进程跑在运维者自己的账户上。沙箱要防的「agent 越权」在这里与「运维者本人越权」同构——边界只能由**换进程账户/容器/虚拟机**给出，那不是本仓的能力，已在 `docs/CONFIGURATION.md` §1.5 如实写明。

**替代方案（组合，缺一个都不算替代）**

1. **路径校验**（B2，**未做**）：2026-11-06 起，此前可选的 `write_sandbox` 已整体移除；
   当前 `write_file` / `edit_file` 的绝对路径经 `resolve_path` 原样使用，没有任何写路径判定。
   若重新做，它需要产出「可写根 + 越界判定 + 归一与符号链接解析」三样判据。
2. **审批闸**（B1）：越界即问人，never 档直接拒绕（对齐 codex 的 on-request/never 语义）——**未做**。
3. ~~任务级文件快照与撤销~~：已于 2026-11-21 整份删除（`db/snapshots.rs`、`restore_point`、`restore_undo` 均不存在）。

组合的边界必须说清：**它把「不可挽回」降级成「可回退」，但不提供真正的隔离**。任何文档与界面都不得声称「已沙箱化」。
当前只有第 3 条在运行（任务级快照与撤销）：`write_file` / `edit_file` / `run_command` 都能写到
工作区外的任意位置，没有路径边界；第 1、2 条均未做。

**何时该重新评估**

- 服务要开到公网，或多租户/多人共用一台服务器（威胁模型从「自己防自己」变成「A 防 B」）；
- 需要在无人值守下跑**不可信仓库**里的脚本（脚本本身就是攻击面）；
- Windows 出现不需要建账户/改 ACL 的轻量隔离（稳定可用的 AppContainer 语义，或 job object 级的文件系统限制）——那时 2.1 的前提消失。

### 2.2 网络默认禁用：不做

**理由**

- 本仓的网络身份是**进程级**的，进程内没有任何隔离手段（没有沙箱，`run_command` 起的子进程直接继承服务器的网络令牌）。「默认禁用网络」只剩两条实现路径：提示词纪律，或对命令行的字符串拦截（拦 `curl` / `Invoke-WebRequest`）。两者都是**假保证**——换工具名、编码、走脚本都能绕，而写下「已禁用」只会让运维者以为有边界。
- 更硬的一条：本仓的主功能**本身就要网络**。同一进程里跑着 LLM 网关调用、models.dev 目录拉取、MCP streamable HTTP 连接、插件 HTTP 调用。按进程一刀切会直接杀死服务，做成「白名单放行」又等于把真正的边界交给网关侧，而不是 agent 侧。

**替代方案与真实风险**

- **工作区只读回退**（已有）：工作区缺失时 `run_command` / `run_background` 属 `MUTATING_TOOLS`（`pipeline.rs::MUTATING_TOOLS`）被整体禁用。它管的是「这个工作区还能不能跑 shell」，不是「shell 能不能出网」。
- **审批闸**（B1，未做）：可对出网命令要求确认——这是「提高阻力」，不是「禁用」。
- **出站域名白名单**交给 MCP server / 插件自己管（那是它们的能力，本仓不介入也不假装有）。
- **必须继续写下的真实风险**：拿到访问口令的设备等价于拿到这台机器的命令行（`docs/CONFIGURATION.md` §1.5 已写）；agent 与运维者共享同一个网络出口。

**何时该重新评估**

- 引入 OS 级沙箱（§2.1 重新打开）——那时「网络默认禁用」才有落点；
- 服务多租户化，需要按调用方区分出网权限；
- 合规/上游要求可证明的出站审计——那一层更该放在网关或防火墙侧，而不是 agent 进程内。

---

## 3. 实施顺序

编号沿用上层计划的 B / C / D / E / F 分组；「覆盖行」是本文 §1 的行号。**若上层编号的语义与此处不同，以「覆盖行」为准**（分组语义由覆盖范围反推，见 §4-d）。

| 序 | 工作项 | 覆盖行 | 前置依赖 | 为什么排在这里 |
| --- | --- | --- | --- | --- |
| 1 | B2 路径边界 | ② | 无 | 其它一切的前置。它产出三个判据：可写根、只读子路径、越界判定——B1 的「越界才问」直接吃它，C1 的 patch 落盘也要走它。纯函数级改动、无界面变化，可以独立验证完再动别处。**现状：未做**（2026-11-06 移除了此前短暂落地的可选 `write_sandbox`；只读子路径与额外可写根也未做） |
| 2 | B1 审批闸 | ① | B2 | 没有「可写根」就无从判「越界」，所以必须在 B2 之后；投递通道复用既有的 `ask.rs` 机制（`ask.rs`）。它是 C1/C2 的安全前置：给「写文件」「跑命令」加确认门之前，得先有「什么算危险」的判据 |
| 3 | C1 apply_patch | ③ | B2、B1 | patch 是最需要路径判定与审批的写入口；实现上复用 `edit_file` 的匹配与原子落盘。排在 C2 之前，是因为「写文件」比「跑命令」更容易做到一次校验 + 全或无 |
| 4 | C2 unified exec | ④ | B1 | 执行任意命令是风险最高的一类动作，先有审批再扩能力（stdin 会话 = 更强的交互能力）。与 C1 无代码依赖，可并行，但排在后面以免 patch 的失败重试语义与长交互进程互相干扰 |
| 5 | D1 AGENTS.md 发现 | ⑤ | 无 | 独立，但**必须早于 D2**：子目录规则会线性吃掉上下文预算，先把「每层规则的真实字节数」量化出来，D2 的预留与切点才有依据 |
| 6 | D2 real-token compaction | ⑥ | D1 | 依赖 D1 的体积口径与既有的 usage 落库链路（`persist_usage`）。它改的是「什么时候压」，必须在 D3 之前落地——否则分叉/续跑拿到的是旧判据产出的检查点 |
| 7 | D3 resume/fork | ⑦ | D2 | 分叉出来的会话要重建上下文，压缩检查点的语义必须已经稳定。DB 侧只要「按行 id 切一刀 + 记 lineage」，`messages` 表已有 `supersede` / `surface_seq` / `kind` 三类结构可用 |
| 8 | E1 image input | ⑧ | D2 | detail 档位要求按分辨率估 token，而现在的 `PER_IMAGE_TOKENS`（`context/mod.rs`）是与分辨率无关的常量——先有 D2 的估算口径，档位才有意义。其余部分独立 |
| 9 | E2 web search | ⑨ | 无 | 与 E1 无依赖，可并行；排在 E1 之后只因为两者会碰同一片「工具描述 + 模式 roster」 |
| 10 | F1 diff 视图 | ⑩ | C1 | 若 apply_patch 落地，diff 的数据源要从「前端从参数现算」改成「后端产生 diff 事件」；先做 C1 才不会做两遍 |
| 11 | F3 profile 层叠与继承 | ⑫ | B1、B2、C1、C2 | profile 的本质是「打包既有配置键」。键还没定型就打包，等于把未定值固化成契约。等 B/C 两组的配置项全部落定再做 |
| 12 | F4 profile 严格校验 + 项目级禁用清单 | ⑫ | F3 | 先有层叠与继承，才谈得上「哪些键不许由仓库内容决定」。本仓的 `.coder/mcp.json` 正是被仓库直接驱动的配置，这条有真实落点 |
| 13 | F2 OS 级沙箱 | ⑪ | B1、B2、C1 | **无代码改动**，决策已由本文 §2.1 承接。放在最后是刻意的：要判断「路径校验 + 审批 + 快照」这套替代组合够不够，得等 B1/B2/C1 都落地之后再看 |

依赖链主干：**B2 → B1 →（C1 ∥ C2）→（D1 → D2 → D3）→（E1 ∥ E2）→ F1 → F3 → F4 → F2**。
读法：B 组是安全地基（其余所有写操作都依赖它），C 组是「写什么/怎么执行」的能力面，D 组是上下文与历史，E 组是输入与联网，F 组是展示与配置收口。

---

## 4. 未取证的假设

以下都没有经过运行验证。引用本文的结论时，把它们当作「静态读码的置信度上限」。

**a. codex 侧只靠注释 / README 自述的部分**

- 「AppContainer 被明确排除」：证据是 `codex-rs/mxc-sandbox/src/lib.rs` 的注释与 `codex-rs/mxc-sandbox/README.md:5-7` 的自述，未运行验证其选路行为。
- granular 档「`true` 才弹审批、`false` 自动拒绝」：证据是枚举字段上的注释，未见调用方把这两个布尔接进实际弹框路径的证据。
- AGENTS.md「超出 32 KiB 静默截断」：证据是配置 schema 的 default 值 + 一处注释明确写「silently truncated」，未实测截断边界与日志输出。
- 项目级禁用 `profile`/`profiles` 的**理由**（仓库内容不该决定凭据发往哪）：来自源码注释，不是可验证的行为。
- 审批档位给模型的说明文本：模板文件存在，实际渲染结果与拼装顺序未取。
- Windows 沙箱的**降级**行为：判据在配置层，未验证运行时是否还有第二道判断。

**b. 未编译未运行（全部为静态读码）**

- Windows 受限令牌与 ACL 授予是否真能在普通账户下生效、是否留下可恢复的痕迹。
- Job Object 的 KILL_ON_JOB_CLOSE 在进程树终止上的实际行为。
- `resume` / `fork` 的实际产物形态（文件命名、lineage 字段写入时机）。
- WebSearch 托管工具的服务端语义与配额（本地只能看到它下发的工具形态）。
- 图片缩尺的实际输出尺寸与缓存命中率。
- unified exec 的时间窗在真机上的表现（尤其 Windows 那 10000 ms 地板）。

**c. 本仓侧**

- 全部为静态读码 + 既有测试与文档的现状核对（`ANSWER_TIMEOUT_SECS` / `MUTATING_TOOLS` / `CompactionConfig` 默认值 / 路由全表 / windows-sys features 均逐条查过源码行号），**本轮不做运行时验证**：不改源码、不跑服务。
- `ask.rs` 的等待确实基于 oneshot（`ask.rs`、`:433`、`:511`），「阻塞式交互工具」是按「会阻塞住工具轮等人」判定的；`todo_write` / `finish_task` 不阻塞。
- 少数「没有」的判定基于**全仓检索**（例如 `web_search` 在 `crates/app/src` 下 0 命中、windows-sys 无 `Win32_Security` feature），而不是「读完了所有代码」。若某能力藏在动态下发路径里，检索式判定可能漏。

**d. 工作项编号**

B1/B2/C1/C2/D1/D2/D3/E1/E2/F1–F4 的编号来自上层计划，本文的「覆盖行」是按分组语义反推的（B=安全地基、C=编辑与执行、D=上下文与历史、E=输入与联网、F=展示与配置）。⑫ 一行挂了两个编号（F3 层叠与继承、F4 严格校验与项目级禁用清单），是因为 codex 侧这两件事本来就是分开的两套机制。**若上层编号含义与此不同，以「覆盖行」为准，不要改本文的行号。**
