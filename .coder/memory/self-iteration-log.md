# 自迭代日志

目标：在早上 6:00 前循环「改 → 构建 → 看门狗重启 → 恢复续跑」，每轮做一处可验证的真实改进。
停止条件：每轮完成后检查时间，到达 06:00 即停止循环，不再发起新一轮。

续跑须知（重启后读这里）：若最新一轮标记为「进行中」，则当前进程是被看门狗重启后由
`recover_runs` 恢复的——继续完成该轮（跑测试确认 → 记录结果 → 判断是否还有下一轮）。

## 构建/重启机制（重要，2026-09-14 更新）

用户改进了看门狗机制：**看门狗监控 `dist\coder\coder.exe.new`**。构建产物写到 `.new` 文件，
看门狗检测到后替换 `coder.exe` 并重启服务器（也可手动触发）。

- 好处：`.new` 不被运行进程占用，**构建无需停进程/停看门狗**，彻底绕开 exe 文件锁。
- build.ps1 因此简化为两件事：① 编译并复制到 `dist\coder\coder.exe.new`；② 强制等 5 秒。
- 教训（已踩过）：早期用「停进程 + 抢窗口复制」甚至 rename `.old` 的做法都不可靠，
  且 `.old` 残留会让看门狗找不到 `coder.exe` 而无法恢复。勿再用此类做法。

---

## 轮次记录

### 第 29 轮 — 2026-09-14 05:54 ~ 05:56（完成）

**目标**：修正会话标题清理 `title::clean_title` 的 **Markdown 前缀误剥离**——合法标题的首字符被吃掉。

**依据**（读码核对）：
- 旧代码 `t = t.trim_start_matches(['#', '*', '-', ' ']).trim();`
- `trim_start_matches` 传**字符类**会把开头所有 `#`/`*`/`-`/空格**一路吃光**，而不是
  只剥「一个 Markdown 标记」。模型只要给出以 `-`/`#`/`*` 开头但**并非标记**的标题
  （CLI 参数、负数区间、tag），首字符就被截掉：
  `-c 参数说明` → `c 参数说明`、`--help 用法` → `help 用法`、`-1 到 1 的区间` → `1 到 1 的区间`。

**改动**：
- `title.rs`：新增 `strip_md_prefix(t)` —— **只剥一层**前缀，且要求「标记 + 空格」
  （`#`..`######` + 空格、`- `/`* `/`+ `）；`-c`/`--help`/`-1`/`#tag`（无空格）一律原样保留；
  裸标记（整行只有 `#`/`-`/`*`）判为空标题。`clean_title` 改用它。
- 新增测试 `清理_只剥一个markdown前缀`：断言 5 种正常前缀被剥离、4 种非标记前缀
  **原样保留**、双重前缀只剥一层、3 种裸标记得空串。

**验证**：
- `cargo test -p app --bins` → 275 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:56:15）→ 看门狗替换并重启，
  新 coder PID 17644（05:56:17）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。（05:56，下一轮将跨越 06:00 期限，按约定停止迭代。）

### 第 28 轮 — 2026-09-14 05:50 ~ 05:53（完成）

**目标**：修正 `list_dirs`（`/api/dirs`）的**盘根判定**——相对路径被误判为盘根，
导致网页文件夹选择器的「↑ 上级」被错误禁用。

**依据**（读码核对）：
- 旧实现 `is_drive_root(p) = p.parent().map(|par| par.as_os_str().is_empty()).unwrap_or(true)`。
- `list_dirs` 的路径来自 `folders::normalize_dir_input(&q.path)`，**可以是相对路径**
  （如 `path=target`）。相对路径 `target` 的 `parent()` 是 `Some("")` → 判定为盘根 →
  `parent = null`、`is_root = true`，前端因此禁用上溯按钮，用户被困在该目录。
- 同一路径若父为空串还会走 `path.parent().map(to_string_lossy)`，把父路径渲染成
  **空串**（非 `null`）——前端 `navigate("")` 会得到无意义地址。

**改动**：
- `routes.rs::is_drive_root`：先要求 `p.is_absolute() || p.has_root()`，否则一律 `false`；
  真盘根（`D:\` → `Some("")`、Unix `/` → `None`）仍判为根。
- `list_dirs` 计算 `parent` 时加 `.filter(|p| !p.is_empty())`：相对路径不再产出空串父路径，
  统一给出 `null`（前端表现为「无上级」而非导航到空地址）。
- 新增测试 `盘根判定与相对路径`：断言 `D:\` 为根、`D:\x`/`D:\x\y` 非根、
  相对路径 `target` **非根**、且相对路径的 `parent` 为 `None`（不是空串）。

**验证**：
- `cargo test -p app --bins` → 274 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:53:16）→ 看门狗替换并重启，
  新 coder PID 17032（05:53:17）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

### 第 27 轮 — 2026-09-14 05:48 ~ 05:50（完成）

**目标**：给 `read_file` 加**正文上限**——无上限时一次读取可把超大文件整段灌进
工具结果（落库 + 进入每轮 LLM 请求）。

**依据**（读码 + 与同项目其它注入路径对比）：
- `fs::read_file` 把解码后的**全文**作为工具结果返回，**没有任何大小上限**。
- 工具结果会 ① 作为 tool 消息**落库**（DB 暴涨）② 进入 `messages` 并随**后续每一轮**
  LLM 请求发出（一条结果即可挤爆上下文，触发压缩甚至溢出）。
- 项目其它所有「外部内容进上下文」的路径都有同类上限：`@引用`单文件 100KB、
  规则单条 64KB、技能正文 30KB、MCP/插件工具结果 100K 字符、命令输出有落盘截断——
  **只读工具本身是唯一例外**（内部不一致）。

**改动**：
- `fs.rs`：新增 `MAX_READ_BYTES = 256 KiB` 与 `truncate_read_text(text, full_len)`——
  超限时在 **UTF-8 字符边界**截断，并附说明（已截断 / 仅返回前 N 字节 / 共 M 字节 /
  建议用 `run_command`(grep/sed) 定向读取或 `edit_file` 定点修改）；`read_file` 文本
  分支改用之。未超限时行为与原先**逐字节一致**（不追加任何文字）。
- 同步更新 `read_file` 的工具描述，说明超限截断行为。
- 新增测试 `read_large_file_truncated`：构造远超上限的中文文件，断言
  ① `ok` + 含「已截断」与原始字节数 ② **不含 U+FFFD**（边界安全）
  ③ 正文部分 ≤ 上限且确为原文前缀 ④ 小文件完整返回且**不含**「已截断」（非误伤）。

**验证**：
- `cargo test -p app --bins` → 273 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:50:24）→ 看门狗替换并重启，
  新 coder PID 15036（05:50:28）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 26 轮 — 2026-09-14 05:45 ~ 05:47（完成）

**目标**：给 `/api/chat` 的**消息正文与随附图片**加上限（第 25 轮同类问题的**主写入路径**）。

**依据**（读码核对）：
- `chat` 只校验「正文非空或含图」，随后把 `content` 与 base64 图片
  一并写入 SQLite（`runs.images` + user 消息），且**每轮 LLM 请求都带上**。
- 全仓只有 `/api/paste` 有上限（第 25 轮刚加），`/api/chat` 是**无界**的——
  一次请求即可写入任意大文本/图片：撑大 DB、挤爆每轮上下文（图片还会按
  `PER_IMAGE_TOKENS` 计入估算），局域网开启时同网段设备皆可发。

**改动**：
- `routes.rs`：新增 `MAX_CHAT_CONTENT_BYTES = 1 MiB` 与 `MAX_CHAT_IMAGE_BYTES = 8 MiB`
  （图片按 base64 总字节计）；`chat` 在空值校验后加两道上限校验，超限返回
  **413 PAYLOAD_TOO_LARGE**，错误文案分别提示「改用大文本粘贴或 @引用文件」与
  「图片总大小过大」。上限内的请求行为完全不变。
- 新增测试 `消息正文与图片有上限`：正文超限 → 413 + 文案含「过大」；
  图片总量超限 → 413 + 文案含「图片」；上限内 → **202** 受理（确认非误杀）。

**验证**：
- `cargo test -p app --bins` → 272 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:47:50）→ 看门狗替换并重启，
  新 coder PID 16064（05:47:55）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 25 轮 — 2026-09-14 05:43 ~ 05:45（完成）

**目标**：给 `/api/paste`（大剪贴板文本落盘）加上**大小上限**，堵住无界写盘。

**依据**（读码 + 与同项目其它预算上限对比）：
- `save_paste` 只校验 `content` 非空，**无任何大小上限**：把 `req.content` 原样
  `std::fs::write` 到 `<cwd>/.coder/tmp/paste<ns>.txt`。
- 该目录**没有自动清理**（项目的回收只覆盖 `%TEMP%\coder-shell-tool` 的命令输出，
  第 2 轮所加），且局域网开启时服务绑 `0.0.0.0`，同网段任何设备都能反复请求 →
  单次请求即可写入任意大文件、反复请求可撑爆工作区所在磁盘。
- 对比：同项目其它「外部输入进持久化」的入口都有字节/条数上限
  （rules 单条/总量、memory 条数、agents 条数+正文、skill 正文、MCP/插件工具结果
  `MAX_RESULT_CHARS`），paste 是遗漏点。

**改动**：
- `routes.rs`：新增常量 `MAX_PASTE_BYTES = 5 MiB`；`save_paste` 在空值校验后加超限校验，
  超限返回 **413 PAYLOAD_TOO_LARGE** + `粘贴内容过大（N 字节，上限 M 字节）`，**不落盘**。
  （前端本就只在超阈值时才走该接口，5MiB 远超实际粘贴需求。）
- 新增测试 `粘贴落盘有大小上限`：超限请求断言 413 + 错误含「过大」+ `.coder/tmp` 无文件；
  上限内请求断言 200 + 返回相对路径 + 文件确实落盘。

**验证**：
- `cargo test -p app --bins` → 271 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:45:24）→ 看门狗替换并重启，
  新 coder PID 15792（05:45:26）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 24 轮 — 2026-09-14 05:40 ~ 05:42（完成）

**目标**：修复 autopilot HTTP API 把**内部错误原文**回显给客户端（信息泄露，
与第 5 轮 `routes::server_err` 同族，但 autopilot 的路由此前未被覆盖）。

**依据**（读码逐处核对）：
- `autopilot.rs` 的四个 HTTP 处理器（`create_task` / `list_tasks_handler` /
  `get_task_handler` / `cancel_task`）在 `Err(e)` 分支一律 `{\"error\": e.to_string()}`。
- `e` 来自 anyhow 包装的 rusqlite / 文件系统错误，可能含 **DB 绝对路径、锁状态文案、
  SQL 片段**；而 autopilot router 被 `merge` 进监听 `0.0.0.0:7610` 的主服务，
  同网段任何设备都能看到响应体。
- 对比：同类「对外统一文案 + 日志记详情」的加固已在 `routes.rs::server_err` 落地
  （第 5 轮），autopilot 是遗漏点（两个模块的错误出口策略不一致）。

**改动**：
- `autopilot.rs`：新增 `internal_error(scope, &anyhow::Error) -> Response`——
  对外固定 `{\"error\":\"服务端内部错误\",\"id\":\"err-...\"}`，详情带同一 err_id 经
  `tracing::error!` 落日志（便于把前端看到的 id 与日志对上）。
- 四处 `Err(e)` 分支改为调用 `internal_error`；**保留**确定性的客户端校验文案
  （cwd/input 为空、工作目录不存在、任务不存在、已终态无法取消）——这些不是内部细节。
- 新增测试 `内部错误响应不回显原文`：构造含「数据库连接锁已中毒」的 anyhow 错误，
  断言响应体为固定文案、不含「中毒」字样、且带 `err-` 前缀的 id。

**验证**：
- `cargo test -p app --bins` → 270 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:42:45）→ 看门狗替换并重启，
  新 coder PID 2824（05:42:48）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 23 轮 — 2026-09-14 05:38 ~ 05:40（完成）

**目标**：修复 BOM / UTF-16 编码的 `plugins.json` 导致**整个插件配置被静默丢弃**
（与第 22 轮 mcp.json 同族，插件子系统是另一个遗漏点）。

**依据**（全仓 `read_to_string` 扫描 + 逐个判断）：
- `PluginManager::load` 用 `std::fs::read_to_string(&path)` 读 `plugins.json`：
  UTF-16LE（记事本「Unicode」）→ 直接 Err；UTF-8+BOM → serde_json 拒绝。
  两条路径都让 `plugins` 为空 → 用户配的全部 HTTP 插件凭空消失，仅一行 error 日志。
- 扫描确认这是**生产代码里最后一处** 未走 `decode_file_bytes` 的配置文件读取
  （其余 read_to_string 命中项都在测试代码里）。

**改动**：
- `plugins.rs::PluginManager::load`：`read_to_string` → `std::fs::read` + `decode_file_bytes`，
  补全两个 match 分支的大括号。
- 新增测试 `bom与utf16编码的插件配置可加载`：UTF-8+BOM 与 UTF-16LE(+BOM) 各写一份
  `plugins.json`，断言都能加载出 1 个插件（旧实现在两种编码下均为 0 个）。

**验证**：
- `cargo test -p app --bins` → 269 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:40:23）→ 看门狗替换并重启，
  新 coder PID 2992（05:40:27）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 22 轮 — 2026-09-14 05:36 ~ 05:38（完成）

**目标**：修复 BOM / UTF-16 编码的 `mcp.json` 导致**整个 MCP 配置被静默丢弃**。

**依据**（读码对比 rules/identity/agents/skills 的解码口径）：
- `McpManager::load` 用 `std::fs::read_to_string(&path)` 读 `mcp.json`：
  - **UTF-16LE**（Windows 记事本「Unicode」编码）→ `read_to_string` 直接 Err（非法 UTF-8）；
  - **UTF-8 + BOM** → 字节流含 `EF BB BF`，`serde_json` 解析失败（BOM 不是合法 JSON 开头）。
  两条路径都走进 error 分支 → `servers` 为空 → **用户配的全部 MCP server 凭空消失**，
  前端只看到「无 server」，日志里仅一行 error，用户极难联想到「文件编码」。
- 项目内其它配置文件读取（rules / identity / agents / skills）早已统一走
  `tools::encoding::decode_file_bytes`（支持 BOM/UTF-16/GBK），mcp.json 是唯一遗漏点。

**改动**：
- `mcp.rs::McpManager::load`：`read_to_string` → `std::fs::read` + `decode_file_bytes`，
  并为两个 match 分支补全大括号（原为单表达式分支）。
- 新增测试 `bom与utf16编码的mcp配置可加载`：分别写 UTF-8+BOM 与 UTF-16LE(+BOM) 的
  `mcp.json`，断言两种编码下都加载出 1 个 server（旧实现在两种编码下都会得到 0 个）。

**验证**：
- `cargo test -p app --bins` → 268 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:38:01）→ 看门狗替换并重启，
  新 coder PID 14956（05:38:04）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 21 轮 — 2026-09-14 05:33 ~ 05:35（完成）

**目标**：修复 openssl 的**非交互**口令写法 `-passin pass:xxx` 被误拦（假阳性）。

**依据**（读码比对 + 用例推演）：
- `check_interactive` 的口令白名单是 `passphrase_ok = contains("--passphrase") || contains("-pass ")
  || contains("--batch") || contains("--no-tty")`。
- `"-pass "` 要求 `pass` 之后紧跟**空格**；而 openssl 推荐的现代写法是 `-passin pass:secret`，
  其 `-pass` 后紧跟 `i`（`-passi`），**匹配不上**。
- 后果：`openssl enc -d -aes-256-cbc -in a.enc -out a -passin pass:secret` 这条**完全不需要任何
  交互输入**的解密命令被判定为「可能需要交互式输入口令」而拦截。用户/模型只能绕开该工具
  （改写成两步、或不用 openssl），防护从「防交互」异化成了「禁止该命令」。
  `-passin env:MY_PASS` / `-passin file:key.txt` / `-passin stdin:` 同样漏网。

**改动**：
- `guard.rs::check_interactive`：`passphrase_ok` 增加 `contains("-passin")`，
  并补注释说明「`-pass ` 只覆盖 `-pass` 作独立参数，`-passin` 必须显式识别」。
- 新增测试 `openssl_passin_非交互口令放行`：3 个真放行（`pass:` / `env:` / `file:`）
  + 3 个假阳性护栏（无任何口令标记的 openssl 仍拦、gpg `-d` 仍拦、非语句首的
  `-passin` 不改变判定）。

**验证**：
- `cargo test -p app --bins` → 267 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:35:26）→ 看门狗替换并重启，
  新 coder PID 15500（05:35:29）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 20 轮 — 2026-09-14 05:31 ~ 05:33（完成）

**目标**：修复 `augment_user_content` 把 `/` 开头的 **Unix 绝对路径**误判为技能调用，
向提示词注入一条误导性的「该技能不存在」提示。

**依据**（读码 + 端到端复现）：
- `augment_user_content` 的判据只有「消息以 `/` 打头」→ 把首个空白分隔 token 当技能名。
- 于是 `/etc/hosts 看一下内容`、`/usr/local/bin 权限` 这类**绝对路径**会被解析成技能名
  `etc/hosts` / `usr/local/bin`，`load_body` 必然返回 None，于是往发给 LLM 的消息里追加：
  「[提示] 用户输入了 /etc/hosts，但该技能不存在（可用技能见系统提示清单），请向用户确认。」
- 后果：与用户意图完全无关的误导提示进入上下文（模型可能真的去追问「技能不存在」）；
  技能名来自技能目录名 / frontmatter，**不可能包含路径分隔符**，因此这条提示纯属噪音。

**改动**：
- `agent.rs`：新增判别函数 `is_skill_token(name)`——非空、不含 `/` 与 `\`、不以 `~` 开头、
  且不是 `.` / `..` 时才算「像技能名」；`/技能` 分支仅在通过该判别时才尝试 `load_body`。
  路径形态输入因此既不查技能、也不注入任何提示（原文照常发往模型）。
- 新增测试 2 项：
  - `斜杠前缀路径不当作技能调用`：7 个路径/边界 token 判否 + 3 个正常技能名（含连字符、
    下划线、中文）判是。
  - `斜杠路径消息不注入误导提示_技能名缺失仍提示`：端到端断言 `/etc/hosts 看一下内容`
    原样保留且不含「技能」字样；同时断言 `/no-such-skill 干活` 的「该技能不存在」提示
    **仍然保留**（提示本身对拼写错误有用，不能一并削弱）。

**验证**：
- `cargo test -p app --bins` → 266 passed / 0 failed / 3 ignored ✔（新增 2 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:33:06）→ 看门狗替换并重启，
  新 coder PID 11724（05:33:08）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 19 轮 — 2026-09-14 05:28 ~ 05:30（完成）

**目标**：补上「按进程名杀 python/node」防护的**第二类绕过缺口——引号与空白的等价写法**
（承接第 11 轮的管道/wmic 缺口）。

**依据**（读 `guard.rs::check_blocked_kill` 逐模板比对）：
- 匹配模板把形态写死为「无引号 + 单空格」的字面串。
- 于是同一危险操作的等价写法整体漏网：加单引号、加双引号、`-Name` 与进程名之间夹引号、
  多空格、反引号包裹。举例（均在旧代码下返回「未拦截」）：
  - 单引号包裹进程名
  - 双引号包裹、且引号夹在 `-Name` 与进程名之间（第 11 轮补的管道形式也漏此变体）
  - 参数之间多个空格
  - 反引号包裹进程名
- 后果：模型只要随手加个引号或多敲个空格，就能绕过这条本应强制生效的防护，
  把系统里全部受保护进程一次杀光。

**改动**：
- `guard.rs`：新增归一化探针 `kill_probe(s)`——小写 + 去掉引号（双引号/单引号/反引号）+
  连续空白折叠为单空格；`check_blocked_kill` 改用 `kill_probe(t)` 作为匹配串，
  各模板相应简化为无引号单空格形态（`-name {stem}`、`/im {stem}`、`get-process {stem}`、
  `name={full}` 等）。
- 去引号对这批模板安全：受保护名是纯字母词（python/node），不会与相邻词意外粘连成新词；
  归一化只可能让**更多**等价写法落入既有模板，不会引入跨词误判。
- 新增测试 `阻断的按名杀进程_引号与空白等价写法不绕过`：9 个真阳性（单/双/反引号、多空格、
  大小写混合、通配 `-name python*`、wmic 双引号变体）+ 4 个假阳性护栏（chrome 管道、
  只查询不终止、按 PID、`nodejs.exe` 仅前缀相近不误伤）。

**验证**：
- `cargo test -p app --bins` → 264 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:30:12）→ 看门狗替换并重启，
  新 coder PID 4808（05:30:15）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 1 轮 — 2026-09-14 04:03 ~ 04:27（完成）

**目标**：消除全部 clippy 警告 + 清理生产代码的 `unused_qualifications` 冗余路径限定。

**依据**（先自主调研再动手）：
- 全仓扫描确认无 TODO/FIXME 等标记（值 0）。
- `cargo clippy --workspace --all-targets` 默认仅 3 条 `doc_overindented_list_items`（`plugins.rs:31-33`）。
- `-W unused_qualifications`（opt-in）生产代码 9 处。

**改动**：
1. `crates/app/src/plugins.rs:29-33`：文档列表续行缩进 4 → 2 空格，消除 3 条 doc 警告。
2. `cargo clippy --fix -p app --bin coder -- -W unused_qualifications`：9 处冗余路径
   - `rules.rs`：`std::path::Path::new` → `Path::new`
   - `runs.rs`：3 处 `std::sync::Arc/std::sync::Mutex` → `Arc/Mutex`
   - `main.rs`：`crate::mcp::` / `crate::plugins::` → `mcp::` / `plugins::`
3. `build.ps1`：按新的 `.new` 机制重写（编译 → 复制到 `coder.exe.new` → 等 5 秒）。

**验证**：
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- `cargo clippy -p app --bin coder -- -W unused_qualifications` → 0 警告 ✔
- `cargo test -p app --bins` → 248 passed / 0 failed / 3 ignored ✔
- 构建部署：`.new` 被看门狗消费，新 coder 进程启动，`http://127.0.0.1:7610` HTTP 200 ✔
- 本轮源码改动已进入运行的 exe（经 build.ps1 部署）。

**状态**：完成。

### 第 2 轮 — 2026-09-14 04:28 ~ 进行中

**目标**：修复命令输出落盘文件（`%TEMP%\coder-shell-tool\out-*.txt`）无清理导致的磁盘无限增长。

**依据**（先自主调研 + 亲自核实）：
- 子代理调研发现 `crates/app/src/tools/exec.rs::spill` 每次超长命令输出写一个文件，全仓库无清理。
- 亲自核实：`%TEMP%\coder-shell-tool` 已累积 265 文件 / 23MB，9-07 至 9-14 只增不减。
- 与项目既有风格不一致：DB 侧有 `prune_stale_run_events` / `reclaim_free_pages` 启动回收，文件侧零管理。

**改动**：
1. `exec.rs`：新增 `spill_dir()` 与 `cleanup_spill_dir(older_than)`（删除 >24h 的 `out-*.txt`，
   失败/目录不存在静默跳过）；清理逻辑抽成纯函数 `purge_spill_in(dir, cutoff)` 便于测试。
   `spill` 文件名加进程内单调序号，避免同毫秒并发覆盖。
2. `main.rs::bootstrap`：启动时调用 `cleanup_spill_dir(24h)`（放在打开 DB 之后），不放进
   `Db::open`（避免测试打开 DB 时误删真实用户文件；SRP）。
3. `exec.rs` 新增测试 `cleanup_spill_只删过期out文件`（用可控 cutoff 覆盖边界）。

**验证**：
- `cargo test -p app --bins` → 249 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署后预期：`%TEMP%\coder-shell-tool` 中 207 个 >24h 文件（16MB）被清理，59 个新文件保留。

**状态**：完成（2026-09-14 04:36 部署验证通过）。

**部署实测**：构建 → `.new` 被看门狗替换 → 新 coder（PID 5780，4:35:43 启动）执行启动清理，
`%TEMP%\coder-shell-tool` 从 **266 文件 / 23MB → 59 文件 / 6.57MB**，
删除 207 个 >24h 文件（与预测一致），保留 59 个新文件。修复真实生效 ✔

### 第 3 轮 — 2026-09-14 04:36 ~ 进行中

**目标**：修复「进程重启后子代理子任务的 run 被当作主任务恢复执行」的真实缺陷。

**依据**（子代理调研 + 亲自核实）：
- `main.rs::recover_runs` 用 `agent::run_chat`（`agent.rs:28` 注释：主会话入口，allow_subagents=true）
  恢复**所有** pending/running run。
- `db.rs::list_recoverable_runs` 的 SQL 无任何子代理过滤（对比 `list_sessions_with_runs` 有）。
- 后果：被中断的子代理任务重启后以 allow_subagents=true 重跑，**突破「子代理不能再派生子代理」
  的限深 1 约束**；且其产出无处回填（父任务 tool 结果已由 heal_orphan_tool_calls 补插）；
  同时状态自相矛盾（subagent_runs 已 failed，runs 却重新 running）。

**改动**：
1. `db.rs::list_recoverable_runs`：增加 `AND session_id NOT IN (SELECT session_id FROM subagent_runs ...)`
   过滤（带 `table_exists` 旧库兼容分支），与 `list_sessions_with_runs` 同款判据。
2. `subagent.rs::recover_stale`：同步把子代理子会话遗留的活跃 run 终态化为 `interrupted`，
   避免它们永久停留 running 成为僵尸（占 idx_runs_one_active 活跃位）。
3. `db.rs` 新增测试 `恢复列表排除子代理子会话`。

**验证**：
- `cargo test -p app --bins` → 250 passed / 0 failed / 3 ignored ✔（新增 1 项，且单跑新测通过）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔

**状态**：完成（2026-09-14 04:39 部署验证通过：新 coder PID 12836，HTTP 200）。

**下一轮候选**（若时间允许，且未到 06:00）：
- 测试代码的 `unused_qualifications`（18 处，价值低）。
- `routes.rs:385-463`：不存在 run_id 的 SSE 永久轮询（候选 E，低风险）。
- 或另选一处真实改进（先调研）。

### 第 4 轮 — 2026-09-14 04:40 ~ 进行中

**目标**：修复 `GET /api/runs/:id/events` 对**不存在的 run_id** 永久轮询（每 300ms 查 DB、永不退出）。

**依据**（子代理调研 + 亲自实测）：
- `routes.rs::is_terminal` 对不存在的 run 返回 false（`is_some_and(None)`）→ 实时段 `loop`
  只在 `is_terminal` 或客户端断开时退出，故永久轮询。
- **实测确认**：旧代码下请求 `/api/runs/no-such-run-xyz/events` 挂起不返回（30s 命令超时才终止）。

**改动**：
- `routes.rs::run_events`：进入重放/实时逻辑前先 `get_run`；`Ok(None)` → 立即发一条
  `error` 事件并结束流；`Err` 同样立即结束。不再进入轮询循环。

**验证**：
- `cargo test -p app --bins` → 250 passed / 0 failed ✔；`cargo clippy` → 0 警告 ✔
- 部署实测（2026-09-14 04:42 通过）：新 coder PID 6908；对不存在 run_id 的请求
  **92ms 立即返回**（旧代码永久挂起），内容 `data: {"type":"error","message":"任务不存在"}` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：
- `routes.rs:1332`：`server_err` 把内部错误原文透给客户端（候选 A）。
- 测试代码 `unused_qualifications`（18 处，价值低）。

### 第 5 轮 — 2026-09-14 04:43 ~ 04:45（完成）

**目标**：修复 `server_err` 把内部错误原文（DB 路径/锁状态/SQL 片段）透给客户端（信息泄露）。

**依据**（子代理调研候选 A + 亲自核实）：
- `routes.rs::server_err` 原文 `{"error": e.to_string()}`，`e` 来自 anyhow 包装的 rusqlite 错误，
  可能含 `数据库连接锁已中毒`、DB 绝对路径、SQL 片段。
- 前端 `api.js:12` 用 `body.error` 作提示 → 局域网（已 bind 0.0.0.0:7610）同网段设备可见内部信息。

**改动**：
- `routes.rs::server_err`：对外只返回固定文案 `{"error":"服务端内部错误","id":"err-..."}`，
  详情经 `tracing::error!` 进日志（带同一 err_id 便于关联定位）。

**验证**：`cargo test -p app --bins` → 250 passed ✔；clippy → 0 警告 ✔；
部署通过（新 coder PID 8880，4:44:45，health ok）。

**状态**：完成。

### 第 6 轮 — 2026-09-14 04:46 ~ 进行中

**目标**：修复 `edit_file` 对**混合行尾**文件做编辑时会静默把纯 LF 行改成 CRLF 的缺陷。

**依据**（子代理调研候选 2 + 亲自核实）：
- `encoding::decode_file_bytes` 把 CRLF/CR 全部归一化为 LF（`normalize_newlines`）；`edit.rs` 写回
  时按 `raw` 检测一个**全局**行尾，再 `next.replace('\n', ending)` 整篇转换。
- 后果：文件若部分 CRLF、部分 LF（真实仓库常见），改一行的编辑会把所有 LF 行改成 CRLF，
  产生整文件级伪 diff，且模型不知情。

**改动**：
- `edit.rs`：`detect_line_endings(raw)` 返回 (主导行尾, 是否混合, **逐行行尾序列**)；
  新增 `restore_line_endings`：统一行尾文件维持原行为；**混合行尾文件按行还原原文行尾**；
  编辑增删行导致行数对不齐时退化为主导风格（保守）。
- `edit.rs` 新增 2 个测试：`混合行尾编辑不整篇改写`、`多行插入换行转为文件行尾`。

**验证**：
- `cargo test -p app --bins` → 252 passed / 0 failed ✔（新增 2 项；
  `original_offset_matches_reference` 等价性红线仍通过）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔

**状态**：完成（2026-09-14 04:48 部署验证通过）。

### 第 7 轮 — 2026-09-14 04:50 ~ 04:52（完成）

**目标**：`write_file` 改为原子写（写源码途中被杀不留半截文件）+ 修 `write_atomic` 的临时文件名缺陷。

**依据**（子代理调研候选 3/4 + 亲自核实）：
- `fs.rs::write_file` 直接用 `tokio::fs::write`，非原子。本工作区是自迭代场景（agent 改源码 →
  build.ps1 杀进程重启），「写源码途中被杀」是真实高频路径，半截 `.rs` 会导致下轮编译失败。
- `text.rs::write_atomic` 用 `path.with_extension("tmp")`（**替换**扩展名）：`a.json`/`a.toml`
  会争用同一 `a.tmp`；`data.db` → `data.tmp` 语义可疑。当前两个调用方恰好不碰撞，属侥幸。

**改动**：
- `text.rs`：新增 `temp_sibling()`（`<名>.<pid>.<seq>.tmp` 追加式，不替换扩展名）与
  `write_atomic_async()`（async 版原子写，rename 失败清理临时文件）；`write_atomic` 改用 `temp_sibling`。
- `fs.rs::write_file`：`tokio::fs::write` → `text::write_atomic_async`。
- `text.rs` 新增 2 个测试：`临时名不替换扩展名`、`异步原子写覆盖且不留临时文件`。

**验证**：
- `cargo test -p app --bins` → 254 passed / 0 failed ✔（新增 2 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔

**状态**：完成（2026-09-14 04:52 部署验证通过，新 coder PID 14420，health ok）。

### 第 8 轮 — 2026-09-14 04:53 ~ 04:58（完成）

**目标**：把 `edit_file` 模糊匹配的位置映射 `original_offset` 从 O(n²) 降到 O(n)。

**依据**（子代理调研 + 亲自实测基准）：
- `original_offset` 对每个字符位置重新 `norm(&original[..i])`（O(i)）→ 整体 O(n²)；每次模糊编辑调用**两次**。
- 亲自基准（Auto 模式）：10KB ≈ 173ms、80KB ≈ 10.6s、400KB 直接超时；80KB 一次模糊编辑 ≈ 20s+。
  大文件模糊编辑是真实用例（本项目源码文件就有数百 KB）。

**改动**：
- `edit.rs`：`original_offset` 按 fuzzy 分流——`Auto` 走新增 `original_offset_auto`（单遍 O(n) 累加器），
  `Aggressive` 保留原 `original_offset_scan`（O(n²)，见下「为何不统一优化」）。
- `original_offset_auto` 逐行累加归一化前缀长度：`closed`（已闭合行含分隔符）+ `open`（当前行 trim_end 后长度）
  + `trail`（当前行尾随空白，trim_end 丢弃）；前缀以换行结尾时最后一段空行被 `lines()` 丢弃，
  故探针取 `closed-1`；智能标点折叠为 1 字节；`is_whitespace()` 与 `trim_end` 同口径。

**为何 `Aggressive` 不优化**：`to_lowercase` 不保长（`İ`/`ß` 等），且 Unicode 大小写映射对部分字符
上下文相关，无法用逐字符累加器精确复现。保留参考扫描，正确性优先（该模式非默认，用例少）。

**验证**：
- **等价性红线** `original_offset_matches_reference`：8 → 16 个样本（新增孤立 CR、混合行尾、空行、
  行内空白后再接内容、仅标点、中文混合等）× 2 种 fuzzy × 全部偏移，逐点与参考实现比对 → 全绿 ✔
  （过程中该红线**成功捕获**两处偏差：换行结尾处探针应减 1、智能标点长度折 1 字节，均已修正。）
- **性能实测**（同一测试机，Auto 模式，结果与参考逐点相等 eq=true）：
  10KB：**173ms → 23µs**；80KB：**10.6s → 158µs**（约 6 万倍）；400KB 原实现超时、新实现即时。
- `cargo test -p app --bins` → 254 passed / 0 failed / 3 ignored ✔
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：`coder.exe.new` 被看门狗消费，新 coder PID 10956（04:58:52），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：
- `routes.rs` `list_dir` 对目录 junction/符号链接的分类（低风险、价值中等）。
- 或另选一处真实改进（先调研）。

### 第 9 轮 — 2026-09-14 04:59 ~ 05:02（完成）

**目标**：修复 `list_dir` 把符号链接/目录联接（junction）误报为普通 file/dir。

**依据**（亲自构造探针实测，非猜测）：
- 在 `%TEMP%` 建 junction→目录、symlink→文件、悬空 symlink，用当前 `list_dir` 口径跑一遍：
  实际输出 `jdir → file 0`、`flink.txt → file 0`、`broken.txt → file 0`（**全部错**）；
  只有普通 `real` 正确报 `dir`。
- 根因：`entry.metadata()` 对链接不跟随（Windows），`is_dir()` 恒 false → 一律落 `file`。
  另实测 `std::fs::symlink_metadata().file_type().is_symlink()` 对 junction 与 symlink **均为 true**，
  `std::fs::metadata()`（跟随）可解析目标类型、悬空返回 Err。

**改动**：
- `fs.rs::list_dir`：抽出 `entry_line`——先用 `symlink_metadata` 判链接；链接标 `type:"link"`，
  跟随 `metadata` 得 `target`（"dir"/"file"，悬空 "?"）与目标 `size`；非链接维持原 dir/file/? 口径。
- 更新 `list_dir` 工具描述与 `defs()` 文档，说明 `link`/`target` 字段。
- 新增测试 `list_dir_识别链接与联接`（无建链权限时自动跳过，避免环境相关假失败）。

**验证**：
- `cargo test -p app --bins` → 255 passed / 0 failed / 3 ignored ✔（新增 1 项，新测实跑通过）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 11192（05:02:08），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：
- `read_file`/`list_dir` 对链接目标的一致性；或另选一处真实改进（先调研）。

### 第 10 轮 — 2026-09-14 05:02 ~ 05:05（完成）

**目标**：`TaskManager` 的互斥锁容忍中毒，避免一次持锁 panic 让**整个后台任务功能报废**。

**依据**（读码 + 亲自核实调用点）：
- `tasks.rs` 有 13 处 `xxx.lock().unwrap()`（任务注册表 + 每个任务的状态锁）。
- Rust `Mutex` 在「持锁线程 panic」后进入**中毒**态，此后每次 `.lock().unwrap()` 都 panic。
- 后果：采集线程/看门狗/结束回收三者任一在持锁时 panic（如缓冲裁剪越界、OOM），
  会永久毒化该锁 → 之后所有 `wait_task`/`get_task_output`/`kill_task`/`summary` **全部级联 panic**，
  后台任务功能在进程余下生命周期内完全不可用（只能重启）。这是「单点失败放大为全局失效」。

**改动**：
- `tasks.rs`：新增 `lock_ok(&Mutex<T>) -> MutexGuard<T>`（`lock().unwrap_or_else(|e| e.into_inner())`）；
  把 13 处生产代码 `.lock().unwrap()` 全改为 `lock_ok(&x)`。
- 理由（写进函数文档）：任务状态是纯内存数据，无「中毒即不可用」的不变式，最坏只是某字段停在旧值，
  恢复使用远优于级联 panic。测试代码里的 `.lock().unwrap()`（`context.rs`/`db.rs`/`llm.rs`）保留不动。
- 新增 2 个测试：`lock_ok_容忍中毒`（持锁 panic 后仍可读写）、
  `中毒后后台任务查询不panic`（毒化任务状态锁后 `wait_task` 仍正常返回）。

**验证**：
- `cargo test -p app --bins` → 257 passed / 0 failed / 3 ignored ✔（新增 2 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 12384（05:05:22），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 18 轮 — 2026-09-14 05:24 ~ 05:26（完成）

**目标**：修复技能（Skill）**列表与正文读取解码口径不一致**（GBK 技能列表可见但正文读不出）。

**依据**（读码对比）：
- `skills::list` 用 `encoding::decode_file_bytes`（支持 GBK/BOM），注释明确「GBK 编码的
  SKILL.md 若走 read_to_string 会被整体静默丢弃」。
- 但 `load_body` / `execute_use_skill` 却用 `std::fs::read_to_string`——在 GBK 文件上返回 Err：
  `load_body` 静默丢技能，`execute_use_skill` 报「读取技能失败」。造成「列表里有、加载正文失败」
  的自相矛盾，且与 list 的既有修复（同一批 GBK 口径修复）不一致。

**改动**：
- `skills.rs`：新增 `read_body_file(path)`（走 `decode_file_bytes`），`load_body` 与
  `execute_use_skill` 统一改用它。
- 新增测试 `gbk技能_列表与正文读取一致`：写一个 GBK 编码的 SKILL.md，断言 list 能列出、
  `execute_use_skill` 能读出正确中文正文且无 U+FFFD。

**验证**：
- `cargo test -p app --bins` → 263 passed / 0 failed / 3 ignored ✔（skills 6 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 16128（05:26:56），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 17 轮 — 2026-09-14 05:22 ~ 05:24（完成）

**目标**：修复 autopilot 失败路径会**覆盖用户取消**（把 cancelled 记成 failed）的不对称缺陷。

**依据**（读码对比）：
- `run_with_retry` 的 **done 分支**显式有「尝试执行期间若已取消 → 按 cancelled 收尾」护栏；
  但**循环耗尽后的失败分支**没有：`attempt==MAX_ATTEMPTS` 失败时直接
  `finalize_task(Failed)`，若此前用户已取消（DB 标 cancelled），会被 **failed 覆盖 cancelled**。
- 后果：用户取消一个正在执行且最终失败的任务 → 任务被记成 failed（且写 failed 结果文件），
  取消被静默吞掉，与 done 分支行为不一致。

**改动**：
- `autopilot.rs::run_with_retry`：循环结束后、落 Failed 之前，加与 done 分支同一护栏——
  `is_cancelled` 为真则按 Cancelled 收尾。
- 扩展测试 `取消竞态_执行中取消不被done覆盖`：用同一已注册 runner（RUNNER 是 OnceLock）按 input
  区分——成功路径断言 cancelled 不被 done 覆盖，失败路径（FAIL-ME）断言 cancelled 不被 failed 覆盖。
  （同一测试内复用 runner，避免两个用例各注册一次导致 OnceLock 只生效其一。）

**验证**：
- `cargo test -p app --bins` → 262 passed / 0 failed / 3 ignored ✔（autopilot 4 项全绿，含两条路径断言）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 11360（05:24:14），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 16 轮 — 2026-09-14 05:19 ~ 05:21（完成）

**目标**：修复 `RunManager::sink_for_session` 返回的 sink 携带**死取消通道**（取消检测永不触发）。

**依据**（读码 + 核实调用点）：
- `sink_for_session` 用 `let (_, cancel_rx) = watch::channel(false);` **新建**一个恒为 false 的
  watch 通道，故返回 sink 的 `cancelled()`/`cancelled_changed()` 永远返回 false / 永远不唤醒。
- 现存唯一调用点（`agent.rs::title`）只用 `emit`，未暴露；但这等于给接口埋雷——
  任何基于该 sink 的取消协作（等待主任务取消）都会永久挂起或永远判为未取消。

**改动**：
- `runs.rs::sink_for_session`：取消接收端改用 entry 真实的 `entry.cancel.subscribe()`，
  使旁路 sink 如实反映主任务取消状态；补文档说明。
- 新增测试 `sink_for_session_反映真实取消信号`：取旁路 sink → 挂起其 `cancelled_changed()` →
  触发 `request_cancel` → 断言 `cancelled()==true` 且挂起 future 被唤醒（旧实现会失败/挂起）。

**验证**：
- `cargo test -p app --bins` → 262 passed / 0 failed / 3 ignored ✔（runs 3 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 8504（05:21:29），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 15 轮 — 2026-09-14 05:17 ~ 05:19（完成）

**目标**：修复 `apply_compaction` 审计记录区间端点依赖入参顺序的潜在错误。

**依据**（读码）：
- `start_id = shadowed_ids.first()`、`end_id = shadowed_ids.last()`——**假定**调用方传入的
  被取代 id 列表已按升序排列。
- 当前调用方（`agent.rs`）确实按区间顺序构造，故未暴露；但这是隐式契约：任何乱序传入
  （例如后续接入批量压缩、并发合并）都会写出 `start_id > end_id` 的荒谬审计记录，
  且 `compactions` 表无校验，错误会静默落库。

**改动**：
- `db.rs::apply_compaction`：区间端点改为 `shadowed_ids.iter().min()/max()`，**与传入顺序无关**。
- 新增测试 `compaction_audit_range_is_order_independent`：故意以乱序 [中,小,大] 传入，
  断言审计 `start_id`/`end_id` 取到 min/max 且 `start ≤ end`。

**验证**：
- `cargo test -p app --bins` → 261 passed / 0 failed / 3 ignored ✔（db 23 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 3540（05:19:06），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 14 轮 — 2026-09-14 05:15 ~ 05:16（完成）

**目标**：修复 `text::write_atomic`（同步版）在 rename 失败时**不清理临时文件**的不一致。

**依据**（读码对比）：
- `write_atomic_async`（async 版）在 rename 失败时 `remove_file(tmp)` 清理；`write_atomic`（同步版）
  直接 `?` 返回，**残留 `<名>.<pid>.<seq>.tmp`**。
- 两版本应同语义（第 7 轮已统一命名与语义），失败清理不一致会在 rename 失败（目标被占用/是目录）时
  持续堆积 `.tmp` 垃圾。

**改动**：
- `text.rs::write_atomic`：rename 失败时 `remove_file(&tmp)` 后再返回错误，与 async 版完全对齐。
- 新增测试 `原子写_rename失败不留临时文件`：以「目标路径是已存在的目录」确定性制造 rename 失败，
  断言失败后无 `.tmp` 残留。

**验证**：
- `cargo test -p app --bins` → 260 passed / 0 failed / 3 ignored ✔（text 23 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 10720（05:16:46），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 13 轮 — 2026-09-14 05:11 ~ 05:14（完成）

**目标**：修复 `context.rs` 压缩预算计算的 u64 乘法**溢出隐患**（debug 下 panic，release 下回绕）。

**依据**（读码 + 亲自验证等价性）：
- `trigger_budget`：`context_window * 85 / 100`；`trim_hard_report`：`context_window * 3 / 4`。
- 两处都是「先乘后除」，当窗口极大（如误配 `u64::MAX`、配置解析异常）时 `w*85` 溢出 u64 →
  debug 构建 panic、release 回绕成错误预算（可能为 0 → 每轮空转压缩，与第 8/此前修的地板问题同源）。

**改动**：
- `context.rs`：`trigger_budget` 地板改为 `(w/100)*85 + (w%100)*85/100`；
  `trim_hard_report` 预算改为 `(w/4)*3 + (w%4)*3/4`。先除后乘 + 余数补偿，**数学上与原式完全等价**
  且不再可能溢出（乘数 ≤ w/100 或 w/4，乘后 < w）。
- 新增测试 `触发预算溢出安全且等价`：证明地板口径与朴素式在常规窗口逐值相等、极端大窗口不 panic。
- 用独立探针程序穷举 0..200000 + 边界值验证两种写法**逐值完全等价**（bad=0）。

**验证**：
- `cargo test -p app --bins` → 259 passed / 0 failed / 3 ignored ✔（context 16 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
  （过程中 clippy 抓到测试里一处恒真断言 `b <= u64::MAX`，已改为等价性断言。）
- 部署：新 coder PID 17136（05:14:33），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 12 轮 — 2026-09-14 05:08 ~ 05:10（完成）

**目标**：`spawn_subagent` 增加一次调用的子任务数上限，防止模型一次派发成百上千子任务耗尽资源。

**依据**（读 `subagent.rs` + 核实执行路径）：
- `execute` 会为**每个**子任务**立即**创建子会话 + DB 运行记录 + future，`Semaphore(5)` 只限制
  「同时执行数」，**不限制入队数**。
- `parse_args` 只校验「非空数组」，无数量上限 → 模型一次传 500 个子任务，会瞬间创建 500 个会话/行/任务，
  耗尽文件句柄与内存。工具描述写着「并发上限 5」，但未说明总数上限，模型无从规避。

**改动**：
- `subagent.rs`：新增常量 `MAX_TASKS = 25`；`parse_args` 在数组非空校验后加数量上限校验，
  超出时明确报错并提示「拆分批次派发」；同步更新工具描述「一次调用最多 25 个子任务」。
- `parse_args` 测试新增：恰好 25 通过；26 报错且错误信息含上限。

**验证**：
- `cargo test -p app --bins` → 258 passed / 0 failed / 3 ignored ✔（subagent 5 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 15724（05:10:18），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 11 轮 — 2026-09-14 05:05 ~ 05:07（完成）

**目标**：补齐「按进程名杀 python/node」防护的**绕过缺口**（管道惯用形式与 wmic）。

**依据**（读码 + 亲自复刻逻辑做行为探测）：
- `guard.rs::check_blocked_kill` 只识别 `taskkill /IM`、`Stop-Process -Name`。
- 实测探测（复刻同一逻辑跑输入）发现以下**危险形式全部绕过**（返回未拦截）：
  - `Get-Process python | Stop-Process` ← **最常见的 PowerShell 惯用管道写法**（不带 -Name）
  - `Get-Process -Name python | Stop-Process -Force`
  - `gps node | Stop-Process`（gps 是 Get-Process 别名）
  - `wmic process where "name='python.exe'" delete`
- 后果：模型/用户可用最自然的写法把系统里**所有** python/node 进程一次性杀掉（正是该防护要防的事）。

**改动**：
- `guard.rs::check_blocked_kill`：新增两类识别——① 管道形式：同现 `stop-process/spps` 与
  `get-process/gps <受保护名>`；② `wmic … delete` 且 name 为受保护进程。均只针对受保护名，
  非受保护进程与「只查询不终止」保持放行。
- 新增测试 `阻断的按名杀进程_含管道与wmic形式`：覆盖 4 个新真阳性 + 5 个假阳性护栏
  （chrome 管道、只 Get-Process、taskkill /PID、wmic chrome 等）。

**验证**：
- `cargo test -p app --bins` → 258 passed / 0 failed / 3 ignored ✔（新增 1 项，9 个 guard 测试全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 17032（05:07:46），health `ok` ✔
- 部署后实测：向运行中的服务发 `Get-Process python | Stop-Process` → **被拦截**并返回端口终止建议 ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。
