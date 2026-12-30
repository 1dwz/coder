//! 基础设施：持久化、路径、时钟、文本 / 编码、日志、共享状态、常驻任务。
//!
//! 不含业务规则；需要业务类型时由调用方注入，不在本层反向依赖领域模块。

pub(crate) mod clock;
pub(crate) mod compaction_gate;
pub(crate) mod db;
/// 文件读取的编码探测与转换（UTF-8 / BOM / GBK 等）：纯函数，按内容猜不按扩展名猜。
pub(crate) mod encoding;
pub(crate) mod frontmatter;
/// Glob 模式匹配（Cursor 规则的 `globs` 用同一套语法）：纯字符串判据，不碰文件系统。
pub(crate) mod glob;
pub(crate) mod hot_reload;
pub(crate) mod logging;
pub(crate) mod panic_guard;
pub(crate) mod paths;
pub(crate) mod resident;
pub(crate) mod session_slot;
pub(crate) mod state;
/// 临时落盘的按时间窗回收（`out-*.txt` / `paste*.txt`）——**唯一实现**。
///
/// 曾经两份逐行重复的副本在两个模块里各自演化，漏改一侧的症状是
/// 「一类文件被正确回收、另一类永不回收」。判据收在这里一份。
pub(crate) mod tempfiles;
pub(crate) mod text;
pub(crate) mod win_dialog;
