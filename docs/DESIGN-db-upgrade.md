# 数据库升级（迁移链）设计

> 定位：**现状描述**（2026-11-26 落地）。本文描述的迁移链已在 `db/migrations/mod.rs` 实现，
> `Db::open` 按 §5 的五条分流执行；`db/schema.rs` 的 `create_schema` 仍是唯一的权威 DDL，
> 迁移只负责「老库缺什么」，迁移后的结构与全新安装逐列一致（由用例把守）。
>
> 关联：`DESIGN-architecture.md` §11 三条不变式、`docs/README.md` 的登记表、
> 门禁 `frontend/gates/schemaVersion.test.mjs`、可执行动作 `.coder/rules/数据库升级.md`。

---

## 0. 结论先行

1. **走逐次迁移链，不是一次到位。** 起点版本 `v`、目标 `SCHEMA_VERSION = N`，
   库依次经过 `v → v+1 → … → N`，每一步都是一个可单独测试、单独回滚的迁移单元。
   **绝不存在 `v8 → v10` 的直连跳板**。
2. 每条链的**两端都必须有守卫用例**：`v → v+1` 单步、`v → N` 全链跑完全部步骤，
   外加一条「只许前进」的静态检查（不得出现 `from` 跨级、不得出现重复 `from`）。
3. **前向不兼容的改动（删列、改类型、改主键、拆表）不走迁移**，仍走归档重建
   （§9 判据表）。这是硬边界，不是偏好——`row_to_*` 按列下标取值，形状不明的行只会
   把错误推到运行期。
4. 数据只保留**当前形态**：`v8` 及以前的归档副本（`data.db.rebuild-*`）不提供导入通道，
   从当前状态干净开始。归档仍会在每次结构性重建时落一份，但它是**回滚点**，不是可导入资产。
5. 升级在**启动期一次性完成**，作为启动闸门的一部分；迁移失败的库**保留原文件、拒绝启动**，
   由看门狗把失败外显成可观测状态，不允许「带着半套结构继续跑」。

---

## 1. 现状与动机

今天（`SCHEMA_VERSION = 14`）的启动闸门在 `Db::open`（`db/sessions.rs`）里有五条分流：

| 分支 | 条件 | 行为 |
|---|---|---|
| ① | `user_version == SCHEMA_VERSION` | 直接用 |
| ② | 版本号 0 且一张用户表都没有 | 直接建表（全新安装，不落归档） |
| ③ | 版本不同、库能读、有数据 | `VACUUM INTO` 归档成 `data.db.rebuild-<stamp>`，删三件套，重建空库 |
| ④ | 读不出 `user_version` / 不是 SQLite | `Err` 上抛，保留原文件，拒绝启动 |

分支 ③ 的代价在 2026-11-26 已经付过一次：09:44 那次重建产出了
`data.db.rebuild-20261126-094418241`，历史会话在活库里归零。
分支 ④ 与「归档失败必须上抛」是这套设计里**唯二不能动的部分**——它们把
「读不出来」与「版本是 0」彻底分开，是 2026-11-20 数据丢失事故的判据。

**动机**：单人自托管也要长期用下去，`messages` 里是真实的对话与工具记录。
每加一个字段就清空一次历史，会让人不敢改 schema，最终反过来固化住数据结构。
迁移链要解决的就是「加列不再等于删数据」。

---

## 2. 关键决策：为什么是逐链

### 2.1 三条路径语义对比（以 v8 → v10 为例）

| 路径 | 需要的迁移单元 | 中间版本库的存在 | 判据 |
|---|---|---|---|
| **逐链** `v8→v9→v10` | `8→9`、`9→10` 两条，各写一次 | 存在（`v9`） | 每条单元只管「上一版结构 → 下一版结构」 |
| 直跳 `v8→v10` | 一条 `8→10`，跨两版 | 不存 | 需要同时理解 v8 与 v10 两种形状 |
| 每版一份全量 | `any→v10` 一条 | 不存 | 与「一份权威 schema」的意图冲突 |

直跳的问题是**测试覆盖的组合爆炸**：支持 `8→10`、`9→10`、`10→10`，日后加 `v11`
就要维护 `8→11`/`9→11`/`10→11` 三条跨级路径，任一条漏测就是一条只有老机器才会踩到的故障。
逐链把「组合数」压成「线性数」：`N` 个版本只需 `N-1` 个单元，任何起点都走同一条主链。

### 2.2 逐链的两个代价与对应约束

- **代价一：跨很多版本时串行执行多条语句。** 缓解：迁移总条数是有界常量，
  且有「距上一版超过 K 版就不迁、直接归档重建」的兜底（§5 的 `MAX_MIGRATION_STEPS`）。
  **这条代价到底有多大，2026-11-26 已实测，见 §2.3。**
- **代价二：必须能严格判定「库到底在哪个版本」。** 逐链的正确性完全依赖
  `user_version` 的可信度。因此 §3 把「版本读数」单列成一条契约，并要求每一步迁移
  在**同一个事务里**同时完成「改结构」+「写新 `user_version`」——版本号与结构必须原子。

### 2.3 「很多版本」会不会有性能问题：实测结论

**结论：步数本身不是风险，风险只集中在两件具体的事上——建索引、迁移前的副本。**
一步迁移的开销 ≈ 一条 DDL，和它跨了几个版本**几乎无关**。

实测环境：SQLite 3.53.4 / Windows / WAL + `synchronous=NORMAL`（与本仓 `Db::open` 同档位），
200,000 行、821 MB 的 `messages` 表（远大于真实自托管库）；另加一个贴近真实的库
（1000 会话 / 15,000 消息 / 62 MB）。

| 操作 | 实测 | 随行数增长 | 结论 |
|---|---|---|---|
| `ALTER TABLE … ADD COLUMN`（可空，无默认值） | **3.7 ms** | **否**（只改表元数据） | 完全无感 |
| `ALTER TABLE … ADD COLUMN … DEFAULT ''`（非空 + 常量默认值） | **1.1 ms** | **否** | 同上；非空列可以放心加 |
| `ALTER TABLE … ADD COLUMN … DEFAULT (datetime('now'))` | 直接报错 | — | **SQLite 禁止非常量默认值**，这条在 C4 里要写明，否则链会在运行期炸 |
| `CREATE INDEX`（2 列，20 万行） | **675 ms** | **线性**（≈ 3.4 µs/行） | **唯一的行数量级开销**，每步最多加一次 |
| `PRAGMA user_version = n` | **2.0 ms** | 否 | 每步一次，可忽略 |
| `VACUUM INTO`（落 premigrate 副本，821 MB） | **2.1 s** | 线性，且 ≈ 库大小的磁盘占用 | 迁移**前**一次性开销，不在链内 |
| 空库连续 10 步 | **39 ms**（≈ 3.9 ms/步） | 否 | 全新链路本身的成本可忽略 |
| **真实形态库：加 2 列 + 建 1 索引 + 打版本号（= 一次完整迁移）** | **58 ms** | — | **用户感知不到**（重启本来就要数百毫秒） |

由此得到三条对本设计的直接影响：

1. **`MAX_MIGRATION_STEPS` 不该按「步数」拍，而应同时看「本次链上有没有建索引」。**
   10 步纯加列（≈ 40 ms）远比 1 步在 800 MB 表上建索引（≈ 700 ms）便宜。
   原稿把 K 定成 3 是凭直觉的保守值；按实测，纯加列的链可以直接放宽到
   **`MAX_MIGRATION_STEPS = 10`**，而「本链含索引」时再收紧。简化做法：保留一个常量
   `MAX_MIGRATION_STEPS = 10`，并在 §10 门禁里加一条「索引必须建在最后一步」的静态检查——
   这样即使中途某步失败，代价也只付到最后一次索引之前。
2. **真正会拖慢启动的是副本，不是迁移。** 821 MB 的库 `VACUUM INTO` 要 2.1 s
   **外加 821 MB 磁盘**。而 §5 的分支③（重建）本来也要 `VACUUM INTO`，代价在同一量级，
   所以迁移并没有让启动变差——它只是把「丢历史」换成了「同样 2 s 但数据还在」。
   若将来库很大，再把 C7 改成「磁盘余量不足时拒绝迁移并提示」而不是硬跑。
3. **单步失败重试的代价极低**：因为每步只有几毫秒，`Db::open` 里对
   `SQLITE_BUSY` 做一次重试（等待旧进程退干净）是划算的；重试 3 次 = 多等 10 ms 量级，
   远小于一次看门狗重启周期。**但重试次数必须有界**，否则违反 `DESIGN-architecture.md` 不变式 3。
   超过有界重试仍失败 → C6 拒绝启动（不静默）。

**不会随版本数增长的东西**（这也是选逐链的关键理由）：`create_schema` 永远只有一份
当前的 DDL；`MIGRATIONS` 是一张只追加的静态数组，编译期常量，运行期只做一次线性扫描；
每次启动读一个 pragma，与版本号数值大小无关。

---

## 3. 契约（必须逐条满足）

### C1 版本号即结构指纹

`PRAGMA user_version` 是唯一的版本判据，**不引入 `schema_version` 表**。
理由：表可以缺失（旧库没有它）、可以被误删（一次 `DELETE` 就回退全部结构判定），
而 `user_version` 是数据库文件头里的字段，与库同生共死。

### C2 一步一事务，版本号与结构同生共死

```
BEGIN IMMEDIATE
  <本步的 DDL / DML>
  PRAGMA user_version = <目标版本>
COMMIT
```

- 必须 `BEGIN IMMEDIATE`（`Connection::transaction_with_behavior(Immediate)`）：
  迁移是写事务，用 deferred 会在升级途中才拿写锁，冲突时表现为「读到旧结构再写」。
- **版本号必须在事务内写**。`PRAGMA user_version` 是事务性写入（会进 WAL），
  因此「结构变了但版本没变」这种半成品状态在提交点不可见；进程在中途被杀则整体回滚。
- 任一步失败 ⇒ 该步回滚、全链中止、**不自动降级成重建**（见 C6）。

### C3 每一步只依赖「上一版」的结构

第 `n` 步的输入形状是「`v(n-1)` 的 schema」，不是「历史上的某种形状」。
禁止写 `if column_exists(…)` 之类的兼容分支——那是直跳方案的遗迹，
一旦允许它出现，链里就会有第二个事实源。

### C4 迁移只增不删（前向兼容范围内）

迁移单元内**允许**：`CREATE TABLE`、`CREATE INDEX`、`ALTER TABLE ... ADD COLUMN`
（新列必须 `NULL` 或带 `DEFAULT`；带 `DEFAULT` 的非空列在 SQLite 里是纯元数据操作，不重写表）。

- `DEFAULT` **必须是常量**：`DEFAULT (datetime('now'))` 会被 SQLite 直接拒绝
  （`Cannot add a column with non-constant default`，2026-11-26 实测）。
  需要「按行填值」就走两步：先加可空列（元数据操作，毫秒级），
  再 `UPDATE … WHERE 新列 IS NULL`（这一步**随行数线性增长**，属本设计里第二个
  行数量级操作，需要在迁移体里显式写明预计耗时）。

迁移单元内**禁止**：`DROP COLUMN`、改列类型、改主键、表重建（`CREATE new AS SELECT`）、
`DROP TABLE`。需要这类变更 ⇒ 走 `MIN_MIGRATABLE_VERSION` 重设 + 归档重建（§9）。

> 这条不是保守，是**可回滚性的必要条件**：删列之后旧二进制读新库会直接 `no such column`，
> 而「回滚到上一个 exe」是本仓唯一的现场回滚手段（看门狗只认 `dist/coder/coder.exe`）。

### C5 迁移必须幂等到「可重放」级别

虽然有 C2 的事务保证，仍要求每一步对「已经跑过」的库不产生副作用
（`CREATE TABLE IF NOT EXISTS` / `ADD COLUMN` 前查 `PRAGMA table_info`）。
理由：备份副本经人工 SQL 修过、`user_version` 被手改过的库在自托管环境下真实存在，
幂等能把「版本号落后于结构」这种形态救回来，而不是让它撞 `duplicate column name`。

### C6 迁移失败 = 拒绝启动，不静默重建

失败分三类，处理各不相同：

| 失败形态 | 处理 | 理由 |
|---|---|---|
| 单步 SQL 报错（约束冲突、磁盘满、锁超时） | 该步回滚 → 全链中止 → **保留原库、拒绝启动**，错误里带上「库版本 / 目标版本 / 卡在第几步 / 副本路径」 | 迁移失败通常是**可修的数据问题**，直接重建等于把可救的数据扔掉 |
| 归档副本写不出来（`VACUUM INTO` 失败） | 不进入迁移，拒绝启动 | 没有回滚点就不许改原库 |
| 链上缺一步（`from` 断层，属代码缺陷） | 拒绝启动，`bail!` 里点名缺失的 `from` | 这是发布事故，必须立刻可见 |

拒绝启动后进程退出 → 外部看门狗重启 → 依然拒绝 → `/api/health` 不可达。
**这就是期望的可观测形态**：一个持续重启的服务比一个「启动了但数据被清空」的服务安全得多。

### C7 迁移前必须落一份回滚副本

每次**实际执行迁移**（即 `found != SCHEMA_VERSION` 且需要迁移）前，先
`VACUUM INTO 'data.db.premigrate-<stamp>'`。迁移成功后可保留（不按数量回收：
它是这台机器上唯一含迁移前数据的副本）。`/api/health` 的 `db.last_premigrate_stamp` 报出它。

> 归档命名与 `data.db.rebuild-<stamp>` **必须区分**：`rebuild-*` 意味着「历史已弃」，
> `premigrate-*` 意味着「结构变过、数据还在」。混用会让排查者误判。

### C8 迁移不重打版本号

`Db::open` 末尾现有的 `pragma_update(user_version, SCHEMA_VERSION)`（`sessions.rs:200`）
在新的闸门下**只能对「本来是当前版本」与「全新安装」两种情况执行**；
迁移路径的版本号由每一步自己写（C2）。否则一次失败的迁移会被这行代码「盖章」成成功。

---

## 4. 数据结构

```rust
// crates/app/src/db/migrations.rs（新增）

pub(crate) struct Migration {
    /// 本步的**起点**版本（= 上一步的终点）。
    pub from: i64,
    /// 与 `SCHEMA_VERSION` 的历史条目一一对应的原因，只为人读。
    pub why: &'static str,
    /// 单步迁移体。**不得**在这里写 `user_version`（由驱动统一写，保证 C2 的形状一致）
    /// 也不得提交事务（驱动持有事务）。
    pub apply: fn(&Transaction<'_>) -> anyhow::Result<()>,
}

/// 按 `from` 升序排列，且 `m[i].from + 1 == m[i+1].from`（门禁 `chainContinuity` 守，§10）。
pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration { from: 8, why: "…", apply: v9_xxx },
    // 示例：v9 → v10
];
```

**为什么 `apply` 收 `&Transaction` 而不是 `&Connection`**：让「有没有在迁移体里偷偷提交」
成为**类型层面**不可能的事，而不是靠评审。

驱动：

```rust
/// 返回实际执行到的版本。不负责落副本、不负责报错文案（调用方 `Db::open` 负责）。
pub(crate) fn migrate_to(conn: &mut Connection, from: i64, to: i64) -> anyhow::Result<i64> {
    let path = chain(from, to)?;                     // 静态校验：连续、无断层、不跨级
    for step in path {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        (step.apply)(&tx)?;                           // 失败 → 回到这里，tx drop 即回滚
        tx.pragma_update(None, "user_version", step.from + 1)?;
        tx.commit()?;
    }
    Ok(to)
}
```

**需要验证的实现细节**（写代码前先跑一条小用例，别假设）：
`PRAGMA user_version` 在 rusqlite 0.41 / SQLite 3.53 里是否确实随事务回滚。
**已实测（2026-11-26，Python sqlite3 / SQLite 3.53.4 同一底层库）**：
开事务 → `PRAGMA user_version = 9` → 撤销事务，之后读到的是**原值 8**，
即 `PRAGMA user_version` 是**事务性写入**，C2 的形状成立，不需要退化方案。
落地时仍要在 Rust 侧补一条等价用例（`db/tests.rs` 用例 4 已覆盖该语义，
但建议单独加一条最小断言，避免未来 rusqlite 升级悄悄改变行为）。

---

## 5. `Db::open` 的新分流

```
读 user_version（失败 → Err，保留原文件）                     ← 分支④不变
if found == SCHEMA_VERSION              → 分支①：直接用
if found == 0 && 库内无用户表           → 分支②：建表，打版本号
if found >  SCHEMA_VERSION              → 分支⑤：拒绝启动（库比程序新）
if found <  SCHEMA_VERSION:
    if found < MIN_MIGRATABLE_VERSION   → 分支③：归档重建（历史不保留）
    if found 与 SCHEMA_VERSION 相距 > MAX_STEPS(10) → 分支③：归档重建
    if 库不是 SQLite                     → 分支④：Err
    else                                → 分支⑥：落 premigrate 副本 → migrate_to()
                                            └ 成功 → 建索引 → quick_check → 继续
                                            └ 失败 → Err（C6），保留原库
```

新增两个常量，与 `SCHEMA_VERSION` 同在 `sessions.rs`：

- `MIN_MIGRATABLE_VERSION: i64 = 8`：低于此版本一律重建。
  升到 11 之后仍保 8，因为 `8→9→10→11` 三步都在 §3 C4 的允许集内；
  只有出现**首个前向不兼容变更**（§9）时才把它抬到那一版的下一版。
- `MAX_MIGRATION_STEPS: i64 = 10`：超过 10 步直接重建。
  **这个数由实测定，不是拍的**：纯加列一步约 3.7 ms、且不随行数增长（§2.3 表），
  10 步 ≈ 40 ms；真正的量级开销只有「建索引」（20 万行 ≈ 675 ms）与
  「迁移前的 `VACUUM INTO` 副本」（821 MB ≈ 2.1 s），两者都与步数无关。
  配套一条静态门禁：**索引必须建在链的最后一步**（§10），
  这样中途失败时代价只付到索引之前。
- 若某次迁移只涉及**加列、无索引**，可以放心让链长到 10 步；反之链里含索引时，
  更该关注的是那次 `VACUUM INTO` 的磁盘余量（C7），而不是步数。

分支⑤（降级）**必须显式拒绝**，不能落进 ③：库比程序新意味着用户的 exe 被换回了旧版，
重建会把新版数据全部归档掉。这一条今天在代码里是「`found != SCHEMA_VERSION` 全覆盖」，
迁移链引入后必须拆开，否则一次误装旧包就清库。

---

## 6. 升级在什么时机发生

**只发生在进程启动时的 `Db::open` 里，只有一次。** 不在运行期检查、不做后台迁移。
理由（沿用 `DESIGN-architecture.md` §11 不变式 3「有界」）：

- 运行期迁移意味着迁移期间有「半新半旧结构 + 正在跑的 run」，而 `run_events` 是逐条写的，
  窗口内的写入落在哪套结构上是竞态。
- 启动期迁移时**没有并发**：`Db::open` 在 `Sessions`/`RunManager` 之前完成，
  同步进行，唯一的前置是看门狗重启（会打断正在跑的 run，而 `recover_runs` 接着跑完）。

「每次服务器重启先检查数据库版本，不符合就升级」——正是这条：检查是每次启动都做（O(1) 读一个 pragma），
升级只在 `found < SCHEMA_VERSION` 时进行，已经是当前版本则完全不走迁移路径。

---

## 7. 与「重建」并行存在的两套命名

| 产物 | 触发 | 语义 | 谁报出 |
|---|---|---|---|
| `data.db.premigrate-<stamp>` | 迁移前 | 结构将变，**数据保留** | `db.last_premigrate_stamp` |
| `data.db.rebuild-<stamp>` | 重建前 | 历史已弃，仅作人工排查/回滚点 | `db.last_rebuild_stamp` |

两者**都不按数量回收**（`archive_for_rebuild` 的既有理由：可能是这台机器上最后一份用户数据）。
但新增一条**可见性义务**：`/api/health` 的 `db` 块同时报出两个 stamp 与当前 `schema_version`，
前端的「服务状态」块在 `last_rebuild_stamp` 早于 `last_premigrate_stamp` 时不需要任何特殊处理，
只要把三个值都显示出来——人一眼就能看出「这个库最近被重建过」。

---

## 8. 用户可见行为

- 升级**无感**：会话、消息、待办、目标、设置全部保留，仅新增字段取默认值。
- 升级**只有一次**：同一版本再次启动不会重复执行（`found == SCHEMA_VERSION` 直接返回）。
- 升级**失败可见**：服务起不来，日志里有一行点名「卡在第几步 / 副本在哪」，
  原库完好，换回旧 exe 即可回到迁移前状态（副本在手，或旧 exe 直接读原库）。
- **重建仍会发生**，但只在三种情况下：全新安装、库比程序新以外的结构性变更（§9）、
  以及跨越超过 `MAX_MIGRATION_STEPS` 步的老库。发生时会照旧报 `last_rebuild_stamp`。

---

## 9. 前向不兼容变更：重设基线（唯一允许「清历史」的路径）

以下变更**不得**写进迁移链（C4），必须走「重设基线」：

- `DROP COLUMN` / 改列类型 / 改列名（SQLite 无法原地改，只能建新表 + 拷数据 + 换名）
- 改主键、加/删 `UNIQUE` 约束（需重建索引语义）
- 表拆分或合并（如 `runs` 的 `user_content` 拆到 `run_inputs`）
- 任何会让 `row_to_*` 的**取值下标**变化的重排（本仓 `messages` 的 `MESSAGE_COLUMNS` 是硬编码清单）

流程：

1. `SCHEMA_VERSION += 1`，`MIN_MIGRATABLE_VERSION = SCHEMA_VERSION`；
2. 版本历史里写明「此版起旧库一律重建」及原因；
3. 同一条提交里更新 §9 的判据表与 §10 的用例清单。

代价明确：**在那一刻之前的库会丢历史**（归档副本仍在，但不提供导入通道，见 §11）。

---

## 10. 门禁与测试清单（落地时的验收判据）

原有 `frontend/gates/schemaVersion.test.mjs` 的两条判据**都要改**，且不许只删不加：

| 现有判据 | 改法 |
|---|---|
| 「改了 DDL 就必须升 `SCHEMA_VERSION`」 | **保留**（这条仍有价值），但报错文案里的「在 schema.rs 的 MIGRATIONS 里加一步迁移」要改成「在 `db/migrations.rs` 里加一步」。 |
| 「迁移层已删除，不得只加回一半」 | **整条替换**为四条新判据（下）：<br>① `chainContinuity`：`MIGRATIONS` 的 `from` 必须从 `MIN_MIGRATABLE_VERSION` 连续到 `SCHEMA_VERSION - 1`，无重复、无断档、无跨级；<br>② `noDestructiveMigration`：迁移体里不得出现 `DROP`/`ALTER TABLE … RENAME`/`CREATE TABLE` 后接 `INSERT INTO`（表重建特征），命中即红；<br>③ `versionWriteOnlyInDriver`：`migrations.rs` 以外的迁移体不得出现 `user_version`；<br>④ `indexLast`：`CREATE INDEX` 只许出现在链的**最后一步**（§2.3 实测：建索引是唯一的行数量级开销，放最后能让中途失败的代价最小）。 |

`db/tests.rs` 新增用例（每条都要有反向对照，照本仓既有惯例写明「把哪行改回什么 → 哪条红」）：

1. **单步正确性**：造一个 `v8` 形状的库（含 1 会话 / 3 消息 / 1 run / 2 事件）→ `Db::open`
   → `user_version == 9`、行数一条不少、新列取默认值。
2. **多步串联**：同上但 `SCHEMA_VERSION` 已到 10 → 断言**两步都跑过**（用 §4 示例里
   `why` 对应的结构变化各查一处）。
3. **幂等**：跑完之后把 `user_version` 手动改回 `9` → 再 `open` → 不报错、数据不变。
4. **事务原子性**：注入一个必定失败的迁移体 → `open` 返回 `Err`、**原库文件仍在**
   （`data.db` 与 `premigrate-*` 都在）、`user_version` 仍是 8、没有 `rebuild-*` 产出。
5. **降级拒绝**：造 `user_version = SCHEMA_VERSION + 1` 的库 → `open` 返回 `Err`，
   错误文案含「比程序新」，**没有**任何归档或删除。
6. **超步数重建**：造 `user_version = MIN_MIGRATABLE_VERSION - 1` → 归档重建，`last_rebuild_stamp` 非空。
7. **副本先落盘**：迁移前 `VACUUM INTO` 失败（用只读目录制造）→ `open` 返回 `Err`，原库未被修改。
8. **`/api/health` 读数**：`schema_version` / `last_premigrate_stamp` / `last_rebuild_stamp` 三键就位，
   且读不到时为 `null` 而不是 0（§11 不变式 1）。
9. **大数据量耗时护栏**（§2.3 的实测值转成用例）：造 10 万行 `messages` →
   链上「加 2 列 + 建 1 索引」→ 断言总耗时 < 2 s（本机实测约 0.4 s，留 5 倍余量）。
   这条不是为了跑得快，而是为了**捕获退化**：如果有人把 `ADD COLUMN` 写成
   「建新表 + 拷数据 + 换名」，耗时立刻从毫秒跳到秒级，用例即红。

---

## 11. 明确不做

- **不提供从 `data.db.rebuild-*` 导入历史的通道。** 归档是回滚点与人工排查材料，
  不是可编辑的数据源；给一条导入路径等于承诺跨版本列映射长期可用，而列映射正是最易漂移的东西。
  当前决定是「从现状干净开始」，将来的重建也不承诺回填。
- **不引入 schema 版本表**（C1）。
- **不做运行期/后台迁移**（§6）。
- **不写 `down` 迁移。** 本仓没有「降级 exe 并存」的部署形态，回滚手段是
  「`premigrate-*` 副本 + 旧 exe」（C4 的禁止清单保证旧 exe 能读懂新库——
  只要没删列，旧 exe 读新库是兼容的）。

---

## 12. 风险与待验证项

| # | 风险 | 处置 |
|---|---|---|
| R1 | ~~`PRAGMA user_version` 是否随事务回滚~~ | **已实测：随事务回滚**（开事务 → 改版本 → 撤销事务后读到原值）。C2 成立，无需退化方案（§4） |
| R2 | 迁移期间持写锁，若另一进程（旧实例未退干净）占着库 | `busy_timeout` 已 5s；再叠加**有界**重试（≤3 次，总等待 ≤15 s，单步只花几毫秒，§2.3）。仍失败 → C6 拒绝启动，不静默 |
| R3 | `MAX_MIGRATION_STEPS` 触发重建时用户无感丢历史 | 重建前日志 `warn!` 明确点名「跨 N 版，超过上限，历史归档」；`/api/health` 报 `last_rebuild_stamp` |
| R4 | 新列 `DEFAULT` 与 `row_to_*` 下标假设不一致 | 新增列**一律追加到末尾**（`create_schema` 既有约定），`MESSAGE_COLUMNS` 显式清单与 DDL 由用例 1 同时钉住 |
| R5 | 迁移链与 `create_schema` 的 DDL 漂移（两处描述同一结构） | 用例 1 的终态断言等价于「从 v8 迁到 vN 后的结构与全新安装建出的结构一致」——这条用 `PRAGMA table_info` 逐列比对实现，是本设计里**最重要的一条**用例 |
| R6 | **迁移前的 `VACUUM INTO` 副本随库增长**（821 MB ≈ 2.1 s + 821 MB 磁盘） | 这是迁移路径上**唯一的行数量级开销**。落地时先查磁盘余量：不足 1.2× 库大小时**拒绝迁移并明确报错**（提示用户清理 `rebuild-*` 归档），而不是赌一次写满盘 |
| R7 | 迁移体里写 `UPDATE … WHERE 新列 IS NULL` 回填数据（§3 C4 的第二步） | 该操作随行数线性增长，与「加列本身只有毫秒级」相反。迁移体必须在 `why` 里写明它、并用例 9 的耗时护栏覆盖；能靠 `DEFAULT` 解决就不要回填 |

---

## 13. 落地记录（2026-11-26）

按下列顺序已全部落地；日后加版本时只需重复第 1、2、4 步：

1. `db/migrations/mod.rs`（`Migration` / `MIGRATIONS` / `migrate_to` / `add_column_if_missing`），链尾当前为 `13 → 14`（验证门禁的 blocked 逃生口）。
2. `db/sessions.rs`：`SCHEMA_VERSION = 14`、`MIN_MIGRATABLE_VERSION = 8`、`MAX_MIGRATION_STEPS = 10`，
   五条分流；迁移路径不重打版本号（C8）。
3. `db/stats.rs::DbFileStats` 加 `last_premigrate_stamp` / `schema_version`；`/api/health` 的 `db` 块下发。
4. `frontend/gates/schemaVersion.test.mjs`：保留第一条、新增四条（链连续 / 只增不删 / 版本号只在驱动 / 索引在链尾）。
5. `db/migrations/tests.rs`：§10 清单的 8 条 + `chain` 静态判定 + `user_version` 随事务回滚，共 10 条。
6. `db/schema.rs` 文件头、`docs/CONFIGURATION.md` §8.1、`README.md`、`.coder/memory/数据与回收.md` 口径已同步。
