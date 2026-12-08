//! **启动期可用性**的护栏（与 `tests.rs` 的「db 行为」分开成文件）。
//!
//! 关心点只有一条：**`Db::open` 里哪些失败该让进程起不来，哪些不该**。
//! 这一条决定了故障形态是「服务可用、日志里一条 warn」还是「进程退出、看门狗按同一
//! 条件无限重启」——后者没有任何自愈路径，用户唯一出路是手工清盘。
//!
//! 为什么单独成文件：`tests.rs` 的 70 条用例已经超过
//! `.coder/rules/测试与记忆的准入淘汰.md` 的切分阈值（单文件 > 40 条），
//! 新加的护栏不再往它里面堆；后续按关心点继续切。

/// **启动维护失败不得阻断启动**（结构级断言）。
///
/// 反例（修前，2026-12 复核）：`Db::open` 里三段启动维护都是硬 `?`——
/// `prune_stale_run_events(&conn)?` / `reclaim_free_pages(&conn)?`。其中
/// `reclaim_free_pages` 会在空闲页占比 ≥ 25% 时执行 `VACUUM`，而 `VACUUM` 要写一份
/// 与库同量的临时副本，**磁盘余量不足时返回 `database or disk is full`**。这个 Err 一路
/// 穿过 `Db::open` → `boot::bootstrap` → 进程退出；看门狗重启后磁盘还是满的、`VACUUM`
/// 还是失败，服务从此起不来——而它本来完全可用（`VACUUM` 只是把空闲页还给文件系统）。
///
/// 触发序列：删掉一个大会话（或大批量裁剪历史）→ 空闲页占比越过 25% → 某次磁盘紧张时
/// 撞上重启（`build.ps1` 部署 / 看门狗拉起 / 断电恢复）→ 永久 crash-loop。
///
/// **为何用结构断言而不是运行时断言**：`Db::open` 自己开连接，测试无法把「VACUUM 会失败」
/// 注入进去。可守卫的是结构：这三步必须是 `match`/`warn` 形态，不得出现 `?` 上抛。
/// 判据是「函数体里不许出现这三条特定的 `?` 形态」，不是「不许有任何 `?`」——同函数里
/// `create_schema` / pragma / `quick_check` 的 `?` 都是**该**阻断启动的。
///
/// 反向对照：把三段 `match` 任一改回 `xxx(&conn)?` → 本用例红并点名那一行。
#[test]
fn 启动维护失败不得阻断启动() {
    let src = include_str!("sessions.rs");
    let start = src
        .find("pub fn open(data_dir: &Path) -> anyhow::Result<Self> {")
        .expect("Db::open 必须存在（启动路径的唯一入口）");
    // 只取 `open` 的函数体：到同文件的下一个 `pub fn` 为止。
    let end = src[start..]
        .find("pub fn create_session(")
        .expect("`Db::open` 之后应紧跟 `create_session`（文件布局变了就更新本用例的切片点）")
        + start;
    let body = &src[start..end];

    // 三段启动维护：各自只允许「不许出现 `?` 上抛」这一种写法。
    for (call, why) in [
        (
            "prune_stale_run_events(&conn)?",
            "清理终态 run 事件失败会让进程起不来",
        ),
        (
            "reclaim_free_pages(&conn)?",
            "空闲页回收（含 VACUUM）在磁盘不足时失败，会让进程永久 crash-loop",
        ),
        (
            "prune_tool_images_on(&conn, TOOL_IMAGE_KEEP_LAST)?",
            "工具图片回收失败会让进程起不来",
        ),
    ] {
        assert!(
            !body.contains(call),
            "`Db::open` 的启动维护不得用 `?` 上抛：{why}。\n\
             改成 `match … Err(e) => tracing::warn!(…)`，与运行期 `maintain_storage`\n\
             的「逐项独立成败」同口径；判断库能不能用的是 `quick_check`。\n\
             命中片段: {call}"
        );
    }

    // 另一方向：别为了过上面的断言把维护删掉（空转也是缺陷——磁盘慢慢长满）。
    for call in [
        "prune_stale_run_events(&conn)",
        "prune_tool_images_on(&conn, TOOL_IMAGE_KEEP_LAST)",
        "reclaim_free_pages(&conn)",
    ] {
        assert!(
            body.contains(call),
            "启动维护应被调用（`{call}`）：删掉它等于让「进程中途被杀留下的终态 run」\n\
             与空闲页永远没人回收，磁盘无界增长。要停用某一步请在本用例里写明理由"
        );
    }
}
