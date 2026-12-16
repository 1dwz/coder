//! HTTP 面：路由装配、响应出口、健康读数。
//!
//! 只做「解析请求 → 调领域 → 组装 DTO」；不写 agent 逻辑、不直接操作别的模块内部。

pub(crate) mod health;
/// HTTP 响应构造与错误出口（与路由表无关）：`security::auth` 与 `routes` 共用，避免两者成环。
pub(crate) mod respond;
pub(crate) mod routes;
