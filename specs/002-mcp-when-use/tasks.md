# Tasks: MCP server 的 `whenUse` 适用场景提示

**Spec**: [`spec.md`](./spec.md) | **Plan**: [`plan.md`](./plan.md) | **Created**: 2026-10-13

**状态标记**：`[ ]` 未开始 → `[~]` 进行中 → `[X]` 已通过验证（改 `[X]` 时附一行验证记录：跑了什么、看到什么）。
`[P]` = 可并行（不同文件、无共享状态）。`[USx]` = 所属用户故事。

**反向对照**（宪法 V）：凡新增或修改断言，必须做一次「改坏被测行为 → 确认断言真的变红 → 还原」并记录；
没做这一步的条目不标 `[X]`。

---

## 共享前置：字段与单一判据落地（US1/US2/US3 都依赖）

**做完这一段意味着**：`whenUse` 能被读进 `McpServerConfig`，并有一个唯一实现把「原始配置值」变成
「可进提示词的文本」（空 → 空串）；上限常量只有一处。此段完成前，任何故事都不能开工。

- [X] T001 [US1] `crates/app/src/mcp/mod.rs`：给 `McpServerConfig` 加 `pub when_use: Option<String>`
      （`#[serde(skip_serializing_if = "Option::is_none")]`，注释写明「写给模型看的选型提示，不参与连接/超时/生命周期」）；
      加 `pub const MAX_WHEN_USE_CHARS: usize = 200`（注释写明是提示词预算上限、与 `MAX_SKILL_DESC_CHARS` 同值）；
      加 `fn when_use_text(&self) -> String`：`trim` + 空白折叠（`split_whitespace().join(" ")`），无配置 = 空串。
      **验证**：`cargo build -p app` 退出码 0。（FR-001 / FR-002 / FR-004）
      验证：`cargo test -p app --bins mcp::` 27 passed；`clippy -D warnings` 零告警。
- [X] T002 [US1] `crates/app/src/mcp/mod.rs::loadable_servers()` 改返回 `Vec<(String, String, String)>`
      （名称 / 传输 / `when_use_text()` 结果）；筛选与排序口径**不变**。
      **验证**：`cargo build -p app` 通过，且 T003 用例绿。（FR-005）
      验证：`agent::tests` 99 passed（含依赖该清单的对照用例）。

---

## US1（P1）：配置里的「何时该用」随上下文段送达模型

**做完这一段意味着**：lazy server 在首轮上下文里带上了适用场景提示——本次需求的核心价值已交付
（即使 US2/US3 未做，模型侧也已可用）。

- [X] T003 [P] [US1] `crates/app/src/mcp/tests.rs::按需清单只列未连接的已启用server`：
      配置里给 `lazy-one` 写 `"whenUse": "需要反编译时"`、`lazy-two` 不写；
      断言三元组的第三项分别是该提示与空串（顺序仍按名称）。
      **验证**：`cargo test -p app --bins mcp::按需清单只列未连接的已启用server` 通过。（FR-002 / FR-005）
      验证：通过（`mcp::` 27 passed）；禁用项（带 whenUse）不入选。
- [X] T004 [US1] `crates/app/src/mcp/tests.rs` 新增用例 `whenUse_归一与缺省`（与 T003 同文件，不并行）：
      多行 / 连续空白折叠为单空格；空串 / 纯空白 / 未配置 → 空串。
      **验证**：`cargo test -p app --bins mcp::whenUse_归一与缺省` 通过；
      反向对照：把 `when_use_text()` 的折叠去掉 → 同用例变红 → 还原。（FR-004）
      验证：通过；反向对照 A 实测变红（`left: "  需要\n\n逆向\t时  "`）后还原复绿。
- [X] T005 [US1] `crates/app/src/system_prompt.rs::with_mcp_servers`：改收三元组；
      hint 非空时渲染 `- {name}（{transport}）：{truncate_chars(hint, crate::mcp::MAX_WHEN_USE_CHARS)}`，
      为空时保持 `- {name}（{transport}）`；段首补一句「条目末尾的提示是它的适用场景，据此判断当前任务该不该加载它」。
      **验证**：T006 / T007 用例绿。（FR-003 / FR-004）
      验证：`system_prompt::` 10 passed；实机 preview 段含提示与段首说明。
- [X] T006 [P] [US1] 更新 `system_prompt.rs::mcp清单进上下文段且空清单不产生分段`（改三元组入参）：
      断言条目形如 `- rea（stdio）：<提示>`、段首说明在场、**无提示的条目不带 `：` 尾巴**。
      **验证**：`cargo test -p app --bins system_prompt::mcp清单` 通过；
      反向对照：渲染里去掉提示拼接 → 提示断言变红 → 还原。（FR-002 / FR-003 / SC-002）
      验证：通过；反向对照 B1/B2 实测变红后还原复绿；回滚实测删键后条目为 `- github（http）`。
- [X] T007 [US1] `crates/app/src/system_prompt.rs` 新增断言（与 T006 同文件，不并行）：超长提示（>200 字符）截断后
      字符数 ≤ 200 且以 `…` 结尾。
      **验证**：`cargo test -p app --bins system_prompt::` 通过；
      反向对照：去掉 `truncate_chars` → 长度断言变红 → 还原。（FR-004）
      验证：通过（`mcp提示超长按上限截断`）；反向对照 B1 实测变红后还原复绿。
- [X] T008 [US1] `crates/app/src/agent/mod.rs::build_initial_context` 的调用点改成传三元组
      （`(name, transport, when_use)`），门禁判据不动。
      **验证**：`cargo test -p app --bins agent::` 全绿——特别是依赖 MCP 段的既有对照用例
      （`lazy-s` 在主任务形态在场；极简 / 只读形态均无该段）。（FR-005）
      验证：`agent::` 99 passed。

---

## US2（P2）：设置页与 API 能看到这条提示

**做完这一段意味着**：字段写错 / 写对都能当场看出来（字段闭集对未知键静默忽略，界面是唯一反馈）。

- [X] T009 [US2] `crates/app/src/mcp/mod.rs::status()`：每项新增 `"whenUse"`
      （`s.config.when_use_text()` —— 与上下文段**同一归一实现**，未配置 / 纯空白 = 空串，**字段恒在场**）。
      **验证**：`crates/app/src/mcp/tests.rs` 新增断言（`status()` 里 whenUse 与配置一致、未配置为空串）：
      `cargo test -p app --bins mcp::` 通过。（FR-006）
      验证：通过（`status每项带whenUse且未配置为空串`）；反向对照 C 实测变红后还原复绿；实机响应含该字段。
- [X] T010 [P] [US2] `frontend/src/settingsCards.jsx::McpCard`：`s.whenUse` 非空时多渲染一行
      `<div className="mcp-when" title={s.whenUse}>{s.whenUse}</div>`。
      **验证**：`cd frontend; npm test` 通过（含 T011 的静态断言）。（FR-007）
      验证：`npm test` 退出码 0（含 catalogTab 19/19）。
- [X] T011 [P] [US2] `frontend/src/styles.css`：加 `.mcp-when`（`color: var(--text-dim)`、
      `font-size: 11px`、`margin-top: 5px`、单行省略：`white-space: nowrap; overflow: hidden; text-overflow: ellipsis;`），
      位置挨着既有 `.mcp-*` 样式区。
      **验证**：浏览器实机（T013）里长提示单行省略、悬停出全文。（FR-007）
      验证：浏览器实测 `whiteSpace=nowrap / overflow=hidden / textOverflow=ellipsis`；临时加长后仍单行 18px。
- [X] T012 [US2] `frontend/src/catalogTab.test.mjs` 增补静态断言（依赖 T010 的写法）：McpCard 内出现 `whenUse` 的**条件渲染**
      与 `mcp-when` 类名。
      **验证**：`node frontend/src/catalogTab.test.mjs` 通过；
      反向对照：把条件改成恒渲染（去掉 `s.whenUse &&`）→ 断言变红 → 还原。（FR-007 / SC-005）
      验证：通过（19/19）；反向对照 E 实测变红（1 个用例失败）后还原复绿。
- [X] T013 [US2] 本地真实配置加验收数据：在 `%APPDATA%\coder\mcp.json`（或项目级 `.coder/mcp.json`）
      给某个 server 加 `"whenUse"`，另一个**不加**（用作「不出现该行」的对照）。
      **验证**：见 T018 的接口与浏览器检查。（FR-006 / FR-007 / SC-003）
      验证：4 个 lazy server（browser / github / ida-pro-mcp / rea）加提示，ahk 与 web 不加（对照）；
      备份在 `mcp.json.20261013.bak`，且实测「去掉 whenUse 行后与备份逐字节一致」。

---

## US3（P3）：改配置即生效、写回不丢字段、文档同步

**做完这一段意味着**：改完不用重启，新会话就看到新提示；开关写回不会抹掉这个字段；用户可见文档同步。

- [X] T014 [US3] `crates/app/src/mcp/tests.rs`（与 T003 / T004 / T009 同文件，不并行）：
      ① 现有 `set_enabled_按来源写回` 增补断言——写回文件里 `whenUse` 原样保留、键名仍是 `whenUse`；
      ② 新增热重载断言——只改文件里的 `whenUse`（不改其它字段）→ `reload_if_changed()` 后内存与 `status()` 都是新值。
      **验证**：`cargo test -p app --bins mcp::set_enabled_按来源写回` 与新增用例通过；
      反向对照 ①：给字段加 `#[serde(skip)]` → 写回断言变红 → 还原。（FR-008 / FR-009）
      验证：两条都通过；反向对照 D（恒判未变）与 F（skip 序列化）实测变红后还原复绿。
- [X] T015 [US3] 文档同步（四处，缺一即未完成）：
      ① `docs/CONFIGURATION.md` §7.1 字段闭集加 `whenUse` + 示例 JSON 加一行 + 一段语义说明
      （未配置 / 空白 = 未配置；只影响提示词与界面，不影响连接）；§7.3 的 `/api/mcp/servers` 行提及该字段；
      ② `.coder/rules/mcp配置字段.md` 字段清单加 `whenUse`（注明「只影响 lazy 选型提示，不自动连接」）；
      ③ `.coder/memory/mcp-config.md` 记录该字段与「进上下文段 / 进 API / 不参与连接」的事实；
      ④ `docs/DESIGN-dynamic-mcp-plugin-lifecycle.md` 的「按需加载」入口条目补一句「条目带 `whenUse` 提示」。
      **验证**：`search_code` 在四处都能命中 `whenUse`；`cd frontend; npm test` 的 `architectureDoc` 门禁不红。（FR-010）
      验证：四处均命中；额外同步了 `.coder/rules/系统指令构建.md` 与 `docs/DESIGN-system-instruction.md`（都描述了该段）；
      `npm test` 退出码 0（含 instructionDedup 136 项）。
- [X] T016 [US3] 确认回滚路径：删掉 T013 加的 `whenUse` 键 → 上下文段与 API 回到改动前形态
      （人工做一次并还原，作为「回滚可用」的实测证据；宪法 IV 的核对方式要求回滚步骤被实际执行过一次）。
      **验证**：`GET /api/mcp/servers` 该项 `whenUse` 变空串、上下文段该行无 `：` 尾巴
      ——即 FR-002「未配置时行为与改动前一致」在真实配置上成立。
      验证：`.tmp/verify-rollback.ps1` 三段实测通过（①提示在场 → ②删键后 API 空串 + 行为 `- github（http）` + 对照 rea 不受影响 → ③还原）；
      并实测「去掉 whenUse 行后与插入前备份逐字节一致」。

---

## 收尾

- [X] T017 全门禁：`cargo test -p app --bins` 全绿、`cargo clippy --workspace --all-targets` 零警告、
      `pwsh ./check.ps1` 退出码 0。（SC-004）
      验证：`pwsh ./check.ps1` → 「共 6 项，失败 0 项」，退出码 0（rustfmt / clippy / Rust 测试 / 前端契约 / 前端 e2e / 前端构建）。
- [X] T018 端到端剧本：照 `plan.md` 的「端到端验证剧本」跑一遍（前端 `npm run build` 后 `pwsh ./build.ps1`
      → 看门狗替换 → 接口检查 → 浏览器检查），记录原始响应片段与截图要点。（SC-001 / SC-002 / SC-003）
      验证：`build.ps1 -SkipFrontend` → 看门狗替换（进程 16440，20:47:27 启动）→ `/api/mcp/servers` 含 whenUse
      → `/api/prompt/preview` 段含提示 → 浏览器（900/781px）卡片显示 4 条提示、无控制台错误、无溢出。
- [ ] T019 提交（`feat:` 前缀，一个自洽改动一次提交），确认 `git status --porcelain` 干净；
      清理本轮 `.tmp/` 临时产物。（纪律）
