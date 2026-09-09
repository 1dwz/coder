# Coder 全量代码审查报告（历史基线）

> **历史说明（2026-09-09）：** 本报告基于旧版“外部插件 + memory 记忆工具”架构生成。当前版本已将 fs/shell 工具编译为主程序内置工具，并删除整个 memory 功能；报告中关于 `plugin_manager`、`plugin-kit`、`addons/`、插件注册与 memory API 的条目仅保留作历史风险记录，不代表当前代码路径。当前实现应以源码、`docs/CONFIGURATION.md` 和最新测试结果为准。
> 
> 审查范围：历史版本的 Rust 后端、构建脚本、配置、前端源码、插件体系及依赖配置。  
> 结论性质：本报告为历史代码审查与修复方案，不代表当前版本的完整审查结果。  
> 生成文件：`docs/FULL_CODE_REVIEW.md`

## 1. 执行摘要

当前项目是一个 Rust 后端 + React/Vite 前端 + 本地插件/命令执行器的开发工具。核心测试和构建均能通过，但安全边界、插件信任链、文件访问权限、命令执行隔离、任务生命周期、并发一致性和资源上限仍存在重大缺口。

**当前不建议：**

- 绑定到非本机地址或通过反向代理直接暴露；
- 在共享机器上运行并把本机客户端视为可信；
- 让不可信 LLM、仓库内容、规则文件或插件调用 shell/fs 工具；
- 以现有的 `guard.rs` 黑名单作为安全隔离方案。

### 风险评级

| 区域 | 评级 | 主要原因 |
|---|---:|---|
| 主 API / 插件 API 鉴权 | 严重 | 无认证，loopback 不是安全边界 |
| 插件注册与 `base_url` | 严重 | 可伪造注册、SSRF、工具流量劫持 |
| fs-tool 文件访问 | 严重 | 支持任意绝对路径和 `..` 越界写入 |
| shell-tool | 高 | 本质为当前用户权限下任意命令执行 |
| 进程/任务资源管理 | 高 | 无界并发、输出增长、取消不可靠 |
| 数据库一致性 | 高 | ID 冲突、非事务更新、缺少外键/迁移 |
| 前端流式状态 | 高 | 会话切换串流、工具结果处理运行时异常 |
| 工程质量与可维护性 | 中 | 缺少限制、测试、依赖审计和统一错误模型 |

## 2. 审查范围与验证结果

### 2.1 覆盖范围

- `crates/app/src/*.rs`
- `crates/common/src/lib.rs`
- `crates/plugin-kit/src/lib.rs`
- `addons/fs-tool/src/main.rs`
- `addons/shell-tool/src/*.rs`
- `frontend/src/*`
- `frontend/package.json`、`package-lock.json`、`vite.config.js`
- `Cargo.toml`、`Cargo.lock`、`build.ps1`、`.gitignore`
- `docs/`

生成物 `target/`、`node_modules/` 和大部分构建产物不作为源码问题主体审查，但核对了前端嵌入和发布流程。

### 2.2 已执行验证

| 命令 | 结果 |
|---|---|
| `cargo test --workspace` | 通过：50 + 1 个测试通过，无失败 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 未发现失败输出；建议在 CI 中固化为门禁 |
| `cargo fmt --all -- --check` | 通过 |
| `npm run build` | 通过；Vite 产物 JS 约 508 KB，gzip 约 159 KB |
| 静态检索危险调用/配置 | 发现下述问题 |

测试通过只说明当前覆盖的正常路径可用，不能证明认证、沙箱、并发、超时、取消和恶意输入安全。

## 3. 必须立即修复的问题（P0）

### P0-1：主 API、插件执行 API 和注册 API 缺少认证

**位置：**

- `crates/app/src/main.rs:64-74`
- `crates/app/src/routes.rs:17-37, 371-390`
- `crates/plugin-kit/src/lib.rs:39-84`
- `addons/fs-tool/src/main.rs:141-145`
- `addons/shell-tool/src/main.rs:134-145`

**证据：**服务和插件绑定 `127.0.0.1`，但主要路由没有 bearer token、能力令牌或 CSRF/Origin 防护；插件 `/execute` 可直接接收请求。

**影响：**本机其他进程、浏览器恶意页面或恶意扩展可读取/修改会话和设置、启动任务、调用文件工具和 shell 工具、读取其他任务输出，甚至伪造插件。

**修复方案：**

1. 启动时生成高熵随机主 API token，所有非健康接口强制认证。
2. `/execute` 使用每个插件独立的 capability token；不要共用全局密钥。
3. `/internal/register` 使用一次性、按插件和启动 generation 绑定的 token。
4. 修改型浏览器请求增加 Origin/Host 校验和 CSRF token；不要把 CORS 当作鉴权。
5. 设置接口永不返回明文 API Key，仅返回 `configured` 和脱敏值。
6. 更高安全级别使用 Windows named pipe/ACL，避免开放 loopback HTTP。

### P0-2：插件注册接受任意 `base_url`，存在伪造、SSRF 和工具流量劫持

**位置：** `crates/app/src/routes.rs:371-385`、`crates/app/src/plugin_manager.rs:152-181, 328-348`

**证据：**仅使用 `starts_with("http")` 检查；注册后主进程按客户端提供的地址发送 heartbeat 和 `/execute` 请求。

**影响：**攻击者可注册同名插件、覆盖工具清单，让主进程访问任意本机/局域网/公网 HTTP 服务，并将工具参数和敏感内容发送出去。

**修复方案：**

- 不信任客户端提供的 URL；由主进程根据预分配端口生成地址。
- 使用 URL 解析器，严格限制 `http://127.0.0.1:<预分配端口>` 或 `[::1]`。
- 禁止 DNS 主机名、外部地址和重定向；若允许重定向，必须重新校验目标。
- 注册必须绑定插件名、PID、随机 nonce 和 generation。
- 拒绝未授权覆盖现有插件；工具名全局唯一或强制 `plugin.tool` 命名空间。

### P0-3：fs-tool 可读写工作区外任意文件

**位置：** `addons/fs-tool/src/main.rs:5, 46-65, 75-107`

**证据：**绝对路径直接使用，相对路径未规范化，`..` 可越界；写入会创建父目录并覆盖目标。

**影响：**可读取 SSH 私钥、云凭据和浏览器数据，覆盖 Git hooks、配置、启动脚本及其他用户可写文件。

**修复方案：**

- 默认拒绝绝对路径。
- `cwd` 必须来自经过认证的 session，不允许工具调用者自行指定。
- 对工作区和目标父目录做 `canonicalize`，验证结果仍在允许根目录内。
- 默认拒绝 symlink、junction 和 Windows reparse point 越界。
- 不要只依赖 denylist；高安全场景使用安全文件句柄/受限子进程处理 TOCTOU。
- 写入增加 capability 和用户确认，限制单文件大小、文件名、目录深度。

### P0-4：插件目录扫描后自动执行任意 `.exe`

**位置：** `crates/app/src/plugin_manager.rs:57-111, 116-150, 230-297`

**证据：**扫描 addon 目录的 `.exe` 并启动；`.exe.new` 出现后自动替换，没有签名、哈希、发布者或 ACL 校验。

**影响：**任何可写 addon 目录的进程都能持久化执行任意代码，替换期间还可注入恶意插件。

**修复方案：**

- 改为显式安装清单，不因文件存在就执行。
- 使用签名 manifest、二进制 hash、版本和发布者校验。
- 更新包先验证签名，再原子替换；生产模式默认关闭热替换。
- addon 目录仅允许受信任安装器写入。
- 记录并校验实际 executable 路径、PID、hash 和 generation。

### P0-5：shell-tool 的 guard 不是安全隔离

**位置：** `addons/shell-tool/src/exec.rs:181-221`、`guard.rs:20-94`

**证据：**命令通过 `pwsh -Command`、`cmd.exe /C` 或 `bash -c` 执行；调用者可以使用管道、重定向、命令替换、编码、二次 shell 和脚本。

**影响：**一旦调用路径可达，即获得当前用户权限下的任意命令执行。黑名单有明显漏报和误报，不能抵抗恶意输入。

**修复方案：**

- 若产品确实需要 shell：明确标记为高权限本地执行器，要求用户确认，做审计，并使用低权限 Windows token、Job Object、AppContainer 或其他 OS 级沙箱。
- 更安全的替代是 argv 数组 + 预定义命令 allowlist，禁止解释器、脚本文件和二次 shell。
- 不能把字符串黑名单作为权限控制。

## 4. 高风险问题（P1）

### P1-1：shell 环境变量可控，可能造成程序劫持与数据外传

**位置：** `addons/shell-tool/src/exec.rs:187-211`、`tasks.rs:164-181`

`env` 任意键值传给子进程，包含 `PATH`、`PATHEXT`、`COMSPEC`、`PSModulePath`、代理和云凭据相关变量。应使用最小环境和 allowlist，固定系统程序绝对路径，拒绝路径、解释器、代理及凭据变量覆盖。

### P1-2：stdout/stderr 在命令结束前无界增长

**位置：** `addons/shell-tool/src/exec.rs:233-244`

`read_to_end` 直到进程结束才截断；`MAX_BYTES` 只限制最终结果。短时间大量输出或并发任务可耗尽内存。

**修复：**使用有界 reader；超限后继续 drain 但丢弃，或终止任务并报告 output limit；限制每插件并发和请求体。

### P1-3：后台任务无界增长且终态记录永久保留

**位置：** `addons/shell-tool/src/tasks.rs:105-158, 207-235, 313-353, 404-431`

任务永久存在于 `HashMap`，无全局并发、数量、输出、磁盘和 TTL 配额；单任务可运行 24 小时。

**修复：**全局/插件/session semaphore，任务数和并发上限，终态 TTL 清理，环形输出缓冲或磁盘配额，插件退出时统一清理。

### P1-4：取消和超时无法证明进程树已终止

**位置：** `addons/shell-tool/src/exec.rs:28-43, 218-260`、`tasks.rs:243-270, 439-450`

Windows 使用外部 `taskkill`，非 Windows 只杀单 PID；子进程可脱离进程树。kill 结果被忽略，状态先标记终态，可能出现“显示 killed 但进程仍在运行”。

**修复：**Windows 使用 Job Object + kill-on-close；Unix 使用 process group/cgroup；引入 `cancelling` 状态，由唯一 reaper 确认退出后写入 `killed/timed_out`。

### P1-5：临时输出文件可预测、无清理且可能泄密

**位置：** `addons/shell-tool/src/exec.rs:108-160`、`main.rs:57`

固定目录 + 毫秒时间戳文件名，普通写入无 `create_new`/ACL/随机名，响应还返回宿主绝对路径。

**修复：**每次启动使用随机私有目录和不可预测文件名，设置 ACL、配额和 TTL；默认不落盘，不返回绝对路径，对命令和输出脱敏。

### P1-6：数据库 session ID 存在并发碰撞

**位置：** `crates/app/src/db.rs:43-55, 103-115`

ID由 cwd hash + 秒级本地时间组成，同一 cwd 同一秒并发创建会产生主键冲突。

**修复：**使用 UUID v4/v7 或随机 128 位 ID；cwd hash 只作为独立索引/分组字段。

### P1-7：数据库缺少外键、事务和版本化迁移

**位置：** `crates/app/src/db.rs:61-93, 150-155` 及 autopilot/subagent schema 初始化

消息、任务与 session 依赖字符串引用；删除和设置保存均为多条非事务语句；各模块分散 `CREATE TABLE IF NOT EXISTS`，无法升级已有 schema。

**修复：**启用 `PRAGMA foreign_keys=ON`，增加 `ON DELETE` 策略和组合索引；多步写入使用事务；引入版本化 migration；删除 session 通过级联或事务完成。

### P1-8：同一 session 可并发 chat，消息上下文可能交错

**位置：** `crates/app/src/routes.rs:95-110`、`agent.rs:200-390`

每次请求都后台 spawn，没有 session 级锁。两个 Agent 的 user/assistant/tool 消息可能交叉写入，污染 LLM 上下文。

**修复：**按 session 建 `Mutex`/协调器；同一 session 串行或返回 409；不同 session 仍可并行。

### P1-9：SSE/LLM 没有 idle timeout 和可靠取消

**位置：** `crates/app/src/llm.rs:172-178, 527-558`、`routes.rs:99-110`

流式 chunk 可无限等待；客户端断开后后台 Agent 和 reader 可能继续调用 LLM、工具和数据库。

**修复：**chunk idle timeout + 总 deadline + 最大响应字节；SSE 断开传播 cancellation token，Agent、LLM、工具和子代理均检查并清理 JoinHandle。

### P1-10：任意 `cwd` 可读取规则、记忆和文件列表

**位置：** `crates/app/src/routes.rs:213-344`

部分接口直接接受请求体/查询参数中的 cwd，只检查目录存在；文件遍历使用 `metadata()` 跟随符号链接。

**修复：**cwd 只能来自 session 或授权 workspace；canonicalize 后做根目录校验；跳过 symlink/junction/reparse point；统一 workspace authorization。

## 5. 中风险问题（P2）

1. **插件注册任务约两分钟后永久放弃**：`crates/plugin-kit/src/lib.rs:32-63`。改为持续指数退避，或失败退出让主进程重启。
2. **plugin-kit 对环境变量使用 `expect`**：`lib.rs:26-30`。改为带上下文的 `Result`，避免配置错误 panic。
3. **工具参数未校验 manifest schema**：`plugin_manager.rs:302-348`。执行前使用 JSON Schema 校验 required、类型、长度和 additional properties。
4. **请求体与字段无大小上限**：主服务、plugin-kit、shell/fs 均需限制 JSON、命令、stdin、文件、manifest、工具结果和 JSON 深度。
5. **消息/插件响应无上限，列表无分页**：`db.rs:177-229`。加 limit/cursor、组合索引和字节/token 双限制。
6. **Agent 忽略部分消息持久化错误**：`agent.rs:219-226, 362-365`。关键持久化必须返回错误；assistant/tool round 应使用事务。
7. **配置保存不是事务且读取静默吞错**：`settings.rs:28-78`、`routes.rs:151-194`。统一事务写入，损坏配置应明确告警/返回错误。
8. **API Key 明文返回**：`routes.rs:125-145`。使用脱敏和 unchanged 语义。
9. **时间和哈希标识不适合作稳定协议**：`db.rs:43-59`。ID 使用 UUID，时间统一 UTC 或 Unix milliseconds。
10. **同步 SQLite 操作阻塞 Tokio worker**：`db.rs:16`。使用专用 DB worker/异步连接池，避免在 async handler 直接持有同步锁。
11. **插件生命周期存在 heartbeat、热替换、旧注册竞态**：`plugin_manager.rs:185-322`。按插件加锁，建立 Starting/Running/Stopping/Replacing 状态机，kill 后 wait，使用 generation。
12. **错误模型不统一**：`anyhow`、字符串、Option、mock 文本和空 `done.text` 混用。统一 `AppError/LlmError/PluginError/AgentError`，SSE 用显式 `error` 事件。
13. **后台 autopilot/subagent 任务缺少总量、deadline、graceful shutdown**：引入 JoinSet、registry、semaphore、取消和 shutdown drain。

## 6. 前端专项问题

### 6.1 确定性运行时异常

**位置：** `frontend/src/App.jsx:607-610`

`const ti = ...` 后在 `ti < 0` 时重新赋值，触发 `Assignment to constant variable`。工具 call_id 缺失或关联失败时会中断流式 UI。

**修复：**改为 `let ti`，并在找不到关联项时创建明确的 failed/unknown 工具状态，不要按工具名称盲匹配为唯一兜底。

### 6.2 会话切换未取消旧流

**位置：** `App.jsx:501-505, 548-640`

切换 session 时未 abort 旧 `fetch/SSE`；旧事件会写入当前全局 messages，产生跨会话污染。

**修复：**切换、删除、新建前 abort；为每轮生成 requestId，事件应用前验证 requestId 和 sessionId。

### 6.3 SSE 结束和异常语义不可靠

**位置：** `frontend/src/api.js:52-68`、`App.jsx:624-633`

残余 buffer 和 TextDecoder 未 flush；连接异常结束可能被当成正常完成；未验证收到 `done`。

**修复：**支持 `\n\n`/`\r\n`，flush 最后一段；以 `receivedDone` 判定成功，否则标记 interrupted/failed 并提供重试。

### 6.4 异步请求过期覆盖和静默吞错

**位置：** `App.jsx:428-431, 445, 463-466, 642-657`

多个 `catch(() => {})` 隐藏错误；切换 workspace/session 后旧 getMessages/getRules/getMemories 响应可能覆盖当前状态。

**修复：**统一 `{data, loading, error}` 状态，使用 AbortController/版本号；显示重试和错误原因。

### 6.5 构建使用过期 frontend/dist 的风险

**位置：** `build.ps1:22-40`、`routes.rs:396-422`

`-SkipFrontend` 直接使用磁盘已有产物，而后端编译期嵌入 `frontend/dist`；源码、UI 和发布包可能不一致。`.gitignore` 又忽略 `dist/`，策略不统一。

**修复：**发布/CI 用 `npm ci` 后构建；跳过时校验 commit 标识和产物完整性；明确 dist 是否入库，不要两种策略并存。

### 6.6 可访问性缺口

**位置：** `frontend/src/App.jsx:221-232, 304, 703, 712, 793-798, 845, 858, 925`

大量用 div/span + onClick，缺少键盘操作、语义、`aria-expanded`；modal 没有 dialog 语义、焦点管理和 Escape；错误栏缺少 live region。

**修复：**优先使用原生 button；modal 加 `role=dialog`、`aria-modal`、焦点陷阱；折叠控件增加 aria；错误使用 `role=alert`。

### 6.7 前端性能与网络健壮性

- 每个 delta 复制完整 messages 并 smooth scroll：用 `requestAnimationFrame` 合批、仅接近底部时滚动、`React.memo`/虚拟列表。
- 普通 fetch 无 timeout/cancel/retry：使用 `AbortSignal.timeout()` 和有限退避。
- 输入无 maxLength：前后端均限制字符/字节/token。
- 模型名称作为 ID：增加稳定 model id，避免重复名称导致选择歧义。
- 自定义 Markdown heading renderer 拼接 HTML：严格 ASCII slug、去重，并显式限制 DOMPurify 标签/属性；考虑 CSP、禁用或限制远程图片。

## 7. 构建、依赖和发布优化

### 必须优化

1. `build.ps1` 用 `npm ci` 替代 `npm install`，确保 lockfile 可复现。
2. 增加 `.node-version`/`engines`、`rust-toolchain.toml`，固定 Node/npm/Rust 版本。
3. CI 固定执行 `cargo fmt --check`、`cargo clippy -D warnings`、`cargo test --workspace`、`npm ci`、`npm run build`。
4. 增加 `cargo audit`、`cargo deny check`、`npm audit --omit=dev`，不能以当前未取得审计结果宣称依赖安全。
5. 统一 npm registry（当前 lockfile 使用镜像地址），配置内部代理和缓存。
6. 构建后检查 `frontend/dist/index.html` 引用的 JS/CSS/字体均存在，并运行 smoke test。
7. 生产日志采用固定安全过滤器，避免环境变量提高日志等级后泄露命令、路径、token 和输出。

### 性能优化

- addon 按需启用 Tokio feature，避免 workspace 所有 crate 都使用 `full`。
- 数据库使用专用线程/连接池，开启 WAL、busy timeout 和明确的同步策略。
- 为 `messages(session_id, id)`、任务状态/更新时间建立组合索引。
- 历史消息、工具结果在持久化前和送入 LLM 前分别进行字节/token 截断。
- LLM client 统一连接池、retry、Retry-After、总 deadline 和响应大小限制。
- 前端按需加载 KaTeX 字体，分析 bundle，考虑 Brotli；约 508 KB JS 应列为性能预算项。

## 8. 推荐修复路线图

### 阶段一：止血（P0，发布前）

1. 主 API、插件执行和注册认证。
2. fs-tool workspace 沙箱和 symlink/reparse point 防护。
3. 禁止任意插件自动执行，建立签名/哈希安装链。
4. 明确 shell-tool 是高权限工具；加入用户确认和 OS 级隔离，至少限制环境和资源。
5. 请求体、输出、文件、任务、并发和 timeout 上限。
6. 修复前端 `const ti`、旧流串会话、SSE 中断误判。

### 阶段二：一致性与生命周期（P1）

1. UUID session ID、session 级 Agent 锁。
2. 外键、事务、schema migration、分页和组合索引。
3. 插件 generation 状态机、kill + wait、健康检查和旧注册拒绝。
4. cancellation token 贯穿 SSE → Agent → LLM → tool → subprocess。
5. Windows Job Object / Unix process group/cgroup。
6. 统一错误模型和脱敏日志。

### 阶段三：工程化（P2）

1. 构建可复现、固定工具链和依赖审计。
2. 增加 ESLint、Vitest、React Testing Library、Playwright、axe。
3. 完善 API schema 校验和版本化插件协议。
4. 建立性能预算、压测和资源配额监控。
5. 完成安全部署文档、威胁模型和事件审计规范。

## 9. 必须补充的回归测试

### 安全

- 未认证访问主 API、`/execute`、`/internal/register`；
- 伪造同名插件、恶意 URL、重定向、非 loopback host、旧 generation 注册；
- `../`、绝对路径、symlink、junction、reparse point 越界；
- shell 的编码、别名、二次 shell、环境变量和脚本执行；
- 命令/JSON/文件/插件响应超过大小限制；
- 临时文件并发创建、权限和自动清理。

### 并发与生命周期

- 同一 cwd 同一时刻创建多个 session；
- 同一 session 并发 chat；
- heartbeat 与热替换同时发生；
- kill 失败、子进程逃逸、取消后确认进程树退出；
- 客户端断开后所有下游任务均停止；
- shutdown 时后台任务 graceful drain。

### 数据与前端

- 外键级联、事务中断和损坏配置恢复；
- 配置并发 PUT 的版本冲突；
- SSE 最后一行无换行、CRLF、断流、错误事件和重连；
- 工具 call_id 缺失/重复；
- 切换/删除/新建 session 时旧事件不能污染新状态；
- Markdown XSS、heading slug 重复、远程图片策略；
- axe 键盘、焦点、对比度和 modal 行为测试。

## 10. 最终结论

项目当前具备可运行的核心功能，测试和生产构建基础正常；但现有安全模型仅适合**单用户、本机、完全可信输入的开发原型**。最关键的系统性问题是：认证缺失导致所有后续权限控制失效；fs-tool 和 shell-tool 权限过高且没有 OS 级隔离；插件注册和自动执行破坏了信任链；后台任务和流式请求缺少资源、取消与生命周期控制。

在完成 P0 修复并补齐安全回归测试前，不应将服务暴露到局域网/公网，也不应把不可信内容交给具有 shell/fs 能力的 Agent。