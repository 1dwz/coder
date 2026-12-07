//! `db` 模块的单元测试（按关心点分片）。
//!
//! 原单文件 `db/tests.rs` 已超过 `.coder/rules/测试与记忆的准入淘汰.md` 的切分阈值
//! （单文件 > 40 条用例）。2026-12 按关心点切成 8 片，**只搬位置、断言一行未改**——
//! 切前切后用例数必须逐字相等（70 → 70），凭证是同一批用例名全都在。
//!
//! 分片依据是「这条用例在守哪个失败模式」，不按代码位置切：同一失效路径的用例（例如
//! 压缩语义、孤儿回收）必须住同一片，否则改一处要跨三片找证据。
//!
//! 共享夹具（`tool_image` / `msgstats_*` / `seed_orphans` / `count_where`）跟着**用它的
//! 用例**走，所以它们在分片文件里而不在这里。
/// `auto_vacuum` 的「增量」取值（`PRAGMA auto_vacuum` 返回 2）。
///
/// 跨片共享：定义原本在 `bounds` 那批用例里，使用者在 `storage`——切分时搬到父模块，
/// 免得两个分片各写一份常量（抄两份就会改一处漏一处）。
pub(super) const AUTO_VACUUM_INCREMENTAL: i64 = 2;
mod bounds;
mod compaction;
mod messages;
mod orphans;
mod runs;
mod sessions;
mod storage;
mod upgrade;
