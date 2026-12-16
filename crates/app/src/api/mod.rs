//! HTTP 面：路由装配、响应出口、健康读数。
//!
//! 只做「解析请求 → 调领域 → 组装 DTO」；不写 agent 逻辑、不直接操作别的模块内部。

pub(crate) mod health;
pub(crate) mod respond;
pub(crate) mod routes;
