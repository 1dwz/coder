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

/// **磁盘余量不足时的文案不得劝用户删除回滚副本**。
///
/// 反例（修前）：`ensure_free_space_for_snapshot` 的报错写的是
/// 「请清理数据目录下的 data.db.rebuild-* 归档后重试」——即在唯一会看到这句话的时刻
/// （磁盘满、迁移被拒、用户正在慌）**指导用户删掉唯一的回滚点**，与 `AGENTS.md` /
/// `.coder/rules/数据库升级.md` 的硬要求（绝不删除 / 移动 `data.db.rebuild-*`、
/// `data.db.premigrate-*`）直接冲突。删掉之后一旦迁移失败，数据就真的没了。
///
/// 反向对照：把文案改回「请清理…归档」→ 本用例红（`清理` 与 `不要删除` 两条都红）。
#[test]
fn 余量不足的文案不劝删除回滚副本() {
    let msg = super::schema::insufficient_space_message(
        std::path::Path::new(r"D:\data\coder"),
        1024,
        2 * 1024,
        1536,
        512,
    );

    // 必须给出可执行的替代动作：移到别的盘，而不是删。
    assert!(
        msg.contains("移到别的盘"),
        "文案必须告诉用户「移走」这个既不丢回滚点又能腾地方的动作。实际: {msg}"
    );
    assert!(
        msg.contains("不要删除"),
        "文案必须显式禁止删除（否则用户第一反应就是删掉那个大文件）。实际: {msg}"
    );
    assert!(
        !msg.contains("清理"),
        "文案不得出现「清理」——它在本仓语境里等于删掉唯一的回滚点。实际: {msg}"
    );
    // 两个前缀都要点名：只提 rebuild-* 会让刚迁移过的用户找不到真正该移的那份。
    for prefix in ["data.db.rebuild-*", "data.db.premigrate-*"] {
        assert!(
            msg.contains(prefix),
            "文案应点名 `{prefix}`（两种副本的语义不同，见 db/stats.rs 的字段说明）。实际: {msg}"
        );
    }
    // 读数必须落进文案：没有数字用户无法判断差距，只能瞎猜。
    for needle in ["1024", "2048"] {
        assert!(
            msg.contains(needle),
            "文案应报出真实字节数（{needle}）。实际: {msg}"
        );
    }
}
