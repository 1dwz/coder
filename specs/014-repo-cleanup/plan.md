# 实施计划：仓库级冗余清理

**特性目录**：`specs/014-repo-cleanup/` ｜ **对应规范**：`spec.md`（FR-1..FR-5）

## 技术上下文（已查证的事实）

| 事实 | 证据 |
|---|---|
| 两处 `validate_tools` 逐字近同、**拒绝文案已漂移** | `.tmp/diff_validate.py` 输出：`逐字相同: False`，diff 命中错误消息三段 |
| 两处通配判定：`is_external_wildcard`（返回 bool）⇄ `wildcard_prefix`（返回 Option） | `agents_admin.rs:296-305` / `modes_admin.rs:791-806` |
| `tool_catalog.rs` 已是「工具名集合」的唯一出处 | 其模块注释与 `catalog_names()` / `protocol_names()`；`is_protocol()` 的注释写明「两处各自写一份字面量迟早只改一处」 |
| `tools/restriction.rs::pattern_matches` 管**运行期匹配**；白名单**校验**是另一层 | 它不含 `catalog_names()`，也无法回答「这个名字是不是外部前缀」 |
| 调用点各 2 个 | `agents_admin.rs:565`、`modes_admin.rs:847`（+ `modes_admin` 内部 `render_mode_file` 调用链） |
| 既有测试 3 处，语义必须保持 | `modes_admin.rs::协议工具与脚本白名单都能通过校验`、`::通配项只认外部来源前缀`、`agents_admin/tests.rs::工具建议的通配项与模式同口径` |

## 结构决策

**落到 `crates/app/src/tool_catalog.rs`**，两个公开函数：

```
pub fn wildcard_prefix(name: &str) -> Option<&str>    // 形态判定（唯一）——从 modes_admin 迁入
pub fn validate_whitelist(tools: &[String]) -> Result<(), String>  // 白名单校验（唯一）
```

**为什么不是 `tools/restriction.rs`**：`wildcard_prefix` 要判「前缀是不是 `mcp__` / `ex__`」，
`restriction.rs` 当前不认识这两个前缀（它只认 `WILDCARD_SUFFIX`），放过去会新增
`restriction → mcp/plugins` 的依赖边。而 `tool_catalog.rs` 已经同时依赖两者（`catalog_names()`
里就引用了 `crate::mcp::…`），且它的模块定位就是「工具名相关判定的唯一出处」。

**为什么不是把 `modes_admin::validate_tools` 提成 `pub(crate)` 让 `agents_admin` 调**：
那会让「子代理写入」依赖「模式写入」模块（原注释正是以此为由另写了一份）。两者是**同级的
兄弟路由**，共同依赖一个下层的判定模块才是正确方向。

**调用点处理**：两处路由里各自的 `fn validate_tools` 整体删除，改调
`crate::tool_catalog::validate_whitelist`。测试里的 `validate_tools(...)` 调用改为同一个名字
（**不做同义别名**，避免「看起来还是本地函数」的错觉）。

## 数据与契约

- **无契约变化**：`PUT /api/modes/:name` 与 `PUT /api/agents/:name` 的请求/响应结构、
  状态码都不变；只有「拒绝文案」在两处之间统一（原本就不同，属缺陷收敛）。
- **无数据结构变化**、**无落盘格式变化**（白名单写回 frontmatter 的路径未触碰）。

## 测试策略

1. **搬迁**：`modes_admin.rs::通配项只认外部来源前缀` 里的**语法组**（合法通配 / 非法通配）迁到
   `tool_catalog.rs` 的 `#[cfg(test)]`，因为那是判定本身；`modes_admin.rs` 侧**保留**
   写-读往返与 `permits()` 生效断言（那是路由/模式层的职责）。
2. **去重**：`agents_admin/tests.rs::工具建议的通配项与模式同口径` 与上面那条语法组是同义重复，
   删除后者在 agents 侧的语法断言，改为一条**跨入口一致性**断言（同一个函数，两处必然同口径）。
3. **新增防复发断言**（A3）：在 `tool_catalog.rs` 测试里用 `include_str!` 读两个路由源码，
   断言其中不再出现本地定义：
   ```rust
   let modes = include_str!("routes/modes_admin.rs");
   assert!(!modes.contains("fn validate_tools("), "副本不得长回来");
   ```
4. **反向对照**：把任一副本塞回去 → 该用例必须红（实测记录进 `tasks.md`）。

## 宪法检查

| 条款 | 判定 | 说明 |
|---|---|---|
| I 代码与实测是唯一事实源 | 符合 | 「已漂移」由 diff 实测得出，不是读注释推断 |
| II 判据唯一 | **符合（本次正是修它）** | 消掉两处各判一次，改为一处实现 + 两处共用 |
| III 长期存活的资源必须有界 | 不适用 | 无新增长期结构 |
| IV 破坏性改动先确认回滚 | 符合 | 改动是纯代码移动，`git checkout` 一条命令可回滚；无数据/落盘改动 |
| V 门禁改动必做反向对照 | 符合 | A3 断言必须做「塞回副本 → 变红 → 还原」实测 |
| VI 改动完整性 | 待核 | 影响面：两个路由 + 一个共享模块 + 两个测试文件；无配置/文档接口变化 |
| VII 验证分级如实标注 | 符合 | tasks.md 逐条记「已通过（附命令）」与「未验证（附原因）」 |

## Complexity Tracking

无违背项，无需记录。

## 取舍记录（明确**不**做的事）

| 候选 | 为什么不删/不合 |
|---|---|
| 117 个「生产代码零引用」的前端导出 | 绝大多数是 `.test.mjs` 的公开接口面（单测 import 它们）。删了 = 拆护栏，违反 FR-4。判据 J3 的读数是「非生产引用」而非「无人引用」 |
| 11 个「未被引用的 CSS 类名」 | 全部误报：`status-*` / `tp-*` 是动态拼接（`goalCard.jsx:103`、`taskPanel.jsx:20`），`.katex-*` 由 katex 产出。判据 J5 |
| 1 条 CSS 死声明（`.conclusion-head .meta` 的 `margin-left`） | **是真的死**，但收益 = 1 行、风险 = 动 `.conclusion-head` 排版。留给前端批次单独处理（记入待办） |
| `goal/mod.rs::db_insert_goal ⇄ db_save_goal` 的 23 行 params | INSERT 与 UPDATE 的列集合本就不同；抽共享函数会让「哪一列对应哪个 `?n`」更难核对。**不改**是正确取舍 |
| `settingsAgents.jsx ⇄ settingsModes.jsx` 的 132 行相似 | 两者是**两个不同设置分区**（子代理 vs 模式），相似来自共用控件形态（筛选条 / 删除确认 / 空态）。抽公共组件会把两个可独立演进的分区绑在一起——`skills.md` 原则 4「维护平衡」明确警告这类「为减少行数而耦合」 |
| `.trae/documents/` 的历史施工设计 | 已标注时效定位、被 `245fbf6` 有意纳入，且是「当时为什么这么做」的唯一记录 |
| `.coder/memory/archive/` | 记忆库的归档层，口径明确（「本文件是归档，日常不要读」），不是冗余 |
