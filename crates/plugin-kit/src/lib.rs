//! 插件开发辅助库：一行启动插件 HTTP 服务 + 自动向主进程注册。
//!
//! 环境变量（由主进程拉起插件时注入）：
//! - `CODER_PLUGIN_PORT`：插件 HTTP 服务监听端口
//! - `CODER_MAIN_URL`：主进程基地址，用于注册

use std::pin::Pin;
use std::{future::Future, sync::Arc, time::Duration};

use axum::routing::{get, post};
use axum::{Json, Router};
use common::{ExecuteRequest, ExecuteResponse, RegisterRequest, ToolManifest};

/// 工具执行函数：入参 (tool_name, args)，返回执行结果
pub type ExecuteFn = Arc<
    dyn Fn(String, serde_json::Value) -> Pin<Box<dyn Future<Output = ExecuteResponse> + Send>>
        + Send
        + Sync,
>;

/// 启动插件 HTTP 服务并向主进程注册，阻塞直至服务退出。
pub async fn run(manifest: ToolManifest, execute: ExecuteFn) -> anyhow::Result<()> {
    let port: u16 = std::env::var("CODER_PLUGIN_PORT")
        .expect("CODER_PLUGIN_PORT 未设置：插件必须由 coder 主进程拉起")
        .parse()?;
    let main_url = std::env::var("CODER_MAIN_URL")
        .expect("CODER_MAIN_URL 未设置：插件必须由 coder 主进程拉起");
    let base_url = format!("http://127.0.0.1:{port}");

    // 异步注册：不阻塞服务启动，主进程心跳未上线前会自动重试
    {
        let manifest = manifest.clone();
        let main_url = main_url.clone();
        tokio::spawn(async move {
            let client = reqwest::Client::new();
            let req = RegisterRequest { manifest, base_url };
            for _ in 0..120 {
                match client
                    .post(format!("{main_url}/internal/register"))
                    .json(&req)
                    .timeout(Duration::from_secs(3))
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => {
                        tracing::info!(main_url, "插件注册成功");
                        return;
                    }
                    Ok(resp) => tracing::warn!("注册被拒绝: {}", resp.status()),
                    Err(e) => tracing::warn!("注册失败，1s 后重试: {e}"),
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            tracing::error!("注册重试超限，放弃（主进程可能未启动）");
        });
    }

    let manifest_router = manifest.clone();
    let app = Router::new()
        .route(
            "/manifest",
            get(move || async move { Json(manifest_router.clone()) }),
        )
        .route(
            "/healthz",
            get(|| async { "ok" }),
        )
        .route(
            "/execute",
            post(
                move |Json(req): Json<ExecuteRequest>| async move {
                    let result = execute(req.tool, req.args).await;
                    Json(result)
                },
            ),
        );

    let addr = format!("127.0.0.1:{port}");
    tracing::info!("插件 {} 监听 {addr}", manifest.name);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
