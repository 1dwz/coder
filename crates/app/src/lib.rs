//! coder 的库根：全部模块按子系统分组，`main.rs` 只是调用 [`run`] 的薄壳。
//!
//! 为什么要有 lib：60+ 个 `#[cfg(test)] mod tests` 与产品代码同属一个编译单元。bin 作为
//! crate 根时它们只能以 `cargo test --bins` 执行；拆出 lib 后 `cargo test -p app --lib`
//! 是语义正确的单测入口。
//!
//! **这不减少重编量**：35k 行测试仍随产品代码一起过 `cfg(test)`，改一行产品代码依旧要让
//! 整个 lib-test 单元过期。提速靠 `[profile.test] debug = 1` 与「内层循环只跑筛选用例」，
//! 不靠这次拆分——别把两件事混成一条因果。
//!
//! 顶层目录是**子系统**，不是技术分层：
//! - [`boot`] 进程装配（启动顺序、HTTP 应用、监听、常驻任务、重启恢复）
//! - [`api`] HTTP 面（路由 / 响应出口 / 健康读数）
//! - [`contracts`] 跨层契约（工具定义、run 事件）
//! - [`engine`] 任务执行（run / agent / 上下文 / 目标 / 定时 / 子代理 / 交付读数）
//! - [`prompt`] 模型看到的提示词与工作区注入源（身份 / 规则 / 记忆 / 技能 / 命令）
//! - [`model`] 模型调用（llm / thinking / title / polish）
//! - [`config`] 配置（settings / session_models / session_roles）
//! - [`integrations`] 外部能力（MCP / 插件 / hooks）
//! - [`workspace`] 工作区元数据（目录 / 置顶 / git）
//! - [`platform`] 基础设施（db / 日志 / 路径 / 文本 / 共享状态）
//! - [`security`] 访问控制与秘钥遮蔽
//! - [`tools`] 内置工具与装配
//!
//! 启动流程与参数分流见 [`boot::run`] 的文档。

mod api;
mod boot;
mod config;
mod contracts;
mod engine;
mod integrations;
mod model;
mod platform;
mod prompt;
mod security;
mod tools;
mod workspace;

#[cfg(test)]
mod meta_tests;

#[cfg(test)]
mod test_support;

/// 进程入口：参数解析、server / headless 分流、HTTP 服务驱动。
pub async fn run(args: Vec<String>) -> anyhow::Result<()> {
    boot::run(args).await
}
