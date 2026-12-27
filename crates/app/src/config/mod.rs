//! 配置：设置读写、模型发现、按会话解析模型与角色。
//!
//! 配置是外部输入；解析结果可以缓存，但不得复制成第二份事实。

/// 会话级模型选择：按会话 / 角色 / 用途解析模型链。
pub(crate) mod session_models;
/// 会话级角色选择：与模型选择同属「按会话解析」。
pub(crate) mod session_roles;
/// 会话级思考等级覆盖（`session_thinking`，与 `session_models` 同形式）。
pub(crate) mod session_thinking;
pub(crate) mod settings;
