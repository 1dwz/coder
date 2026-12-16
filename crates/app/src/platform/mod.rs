//! 基础设施：持久化、路径、时钟、文本 / 编码、日志、共享状态、常驻任务。
//!
//! 不含业务规则；需要业务类型时由调用方注入，不在本层反向依赖领域模块。

pub(crate) mod clock;
pub(crate) mod db;
pub(crate) mod encoding;
pub(crate) mod frontmatter;
pub(crate) mod glob;
pub(crate) mod hot_reload;
pub(crate) mod logging;
pub(crate) mod panic_guard;
pub(crate) mod paths;
pub(crate) mod resident;
pub(crate) mod session_slot;
pub(crate) mod state;
pub(crate) mod tempfiles;
pub(crate) mod text;
pub(crate) mod win_dialog;
