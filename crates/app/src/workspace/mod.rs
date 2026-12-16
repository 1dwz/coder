//! 工作区：目录、置顶别名、git 读数。
//!
//! 按会话 cwd 解析，不把「启动时那一个根」当成全局事实。

pub(crate) mod folders;
pub(crate) mod git;
pub(crate) mod pins;
pub(crate) mod workspaces;
