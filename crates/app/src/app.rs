//! HTTP 应用装配与监听器（含局域网防火墙）
//!
//! **这里用 `use crate::*` 而不是 `use super::*`**：本模块声明在 `lib.rs`
//! （library crate 根）下，`crate::` 直接可达根上的条目，与子模块的私有绑定无关。

use crate::*;
/// 对外 HTTP 应用：合并全部路由并挂上局域网鉴权门。
///
/// 单独成一个函数只为让测试能对**真实接线**（含 gate 层）发请求；生产路径只有 `run()` 调用它。
pub(crate) fn http_app(state: SharedState) -> axum::Router {
    routes::router()
        // 请求体上限：显式抬到业务上限之上（见 `MAX_REQUEST_BODY_BYTES` 的理由）。
        // 挂在**合并后的整体**上而不是各个子路由：漏挂一个子路由就等于那条路径仍是 2 MiB。
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        // gate 必须是**最后一道**（挂到合并后的整体上，且在 with_state 之前）：
        // 挂在单个子路由上会留下「另一个子路由忘了挂」的缺口。
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::gate,
        ))
        // 抽取器错误统一成 JSON（最外层，才能改到抽取器/传输层返回的那个响应）
        .layer(axum::middleware::from_fn(jsonify_extractor_errors))
        .with_state(state)
}

/// 请求体上限（字节）：**必须 ≥ 业务层最大的那一个**。
///
/// axum 的 `Json`/`Bytes` 抽取器自带 `DEFAULT_LIMIT` = 2 MiB（axum-core
/// `request.rs` 里的 `DEFAULT_LIMIT`），它**在业务校验之前**生效。本仓声明的
/// `MAX_CHAT_IMAGE_BYTES`(8 MiB) 与 `MAX_PASTE_BYTES`(5 MiB) 都大于它，
/// 于是那两个上限**永远到达不了**——实测带 2.1 MB body 的请求得到的是抽取器抛的 413
/// （`text/plain`），而不是业务层的 JSON 错误，前端 `api.js` 的 `res.json()` 解析失败，
/// 用户只看到光秃秃一个「413」。
///
/// 取 12 MiB：比最大的业务上限（8 MiB 图片）留一倍余量，同时仍是**有界**的常量
/// （超过它的请求由下面的 `jsonify_extractor_errors` 统一成 JSON）。业务层的细粒度上限继续在
/// `routes::validate_input` / `files::MAX_PASTE_BYTES` 里判，两处不重复。
pub(crate) const MAX_REQUEST_BODY_BYTES: usize = 12 * 1024 * 1024;

/// 把**抽取器直接产出**的错误响应对齐本仓约定：JSON + `error` 字段。
///
/// 抽取器在**进入 handler 之前**就返回错误，响应体一律是 `text/plain`，绕过
/// `routes::respond::error_response`；而前端 `api.js` 只认 JSON（`res.json()` 失败后
/// `msg` 退回裸状态码，用户只看到「400」「415」这类数字）。
///
/// 抽取器能产生的状态码共四个，**axum 0.7 与 0.8 逐条实测相同**：400（JSON 语法错误 /
/// Query、Path 反序列化失败）、413（超 `DefaultBodyLimit`）、415（`Content-Type` 不是
/// JSON）、422（字段缺失或类型不对）。
///
/// 判据是「状态码 ∈ 这四个 **且** 响应体不是 JSON」：不按「所有非 2xx」改会吞掉 SSE 与
/// 静态资源；不加 content-type 判据会二次包装业务层自己返回的 400/422。
/// **500 不在其中**：元组 `Path` 参数个数不符是抽取器 bug，不该伪装成客户端错误。
async fn jsonify_extractor_errors(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let resp = next.run(req).await;
    let status = resp.status();
    let is_extractor_error = matches!(
        status,
        axum::http::StatusCode::BAD_REQUEST
            | axum::http::StatusCode::PAYLOAD_TOO_LARGE
            | axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE
            | axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    if !is_extractor_error {
        return resp;
    }
    // 已经是 JSON 的（业务层自己返回的 400/422）原样放过，不重复包装。
    let already_json = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if already_json {
        return resp;
    }
    let limit = MAX_REQUEST_BODY_BYTES;
    // 四档文案互不重叠：把 400（JSON 写坏了）与 422（字段名写错了）混成一句，
    // 两种完全不同的修法看起来一样。抽取器的英文原文不进正文，只对排查有意义。
    let error = match status {
        axum::http::StatusCode::PAYLOAD_TOO_LARGE => {
            format!("请求体过大（上限 {limit} 字节）；长文本请改用大文本粘贴或 @引用文件")
        }
        axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            "请求头 Content-Type 必须是 application/json".to_string()
        }
        axum::http::StatusCode::BAD_REQUEST => {
            "请求格式不合法（JSON 语法错误，或查询参数/路径参数类型不对）".to_string()
        }
        _ => "请求体与接口约定不符（字段缺失或类型不对）".to_string(),
    };
    (status, axum::Json(serde_json::json!({ "error": error }))).into_response()
}

/// 服务监听地址：`lan_enabled` 决定绑定 `0.0.0.0`（同网段设备可访问）还是仅 `127.0.0.1`。
pub(crate) fn lan_bind_addr(port: u16, lan_enabled: bool) -> String {
    let host = if lan_enabled { "0.0.0.0" } else { "127.0.0.1" };
    format!("{host}:{port}")
}

/// 以「可被运行期替换的监听器」驱动 HTTP 服务。
///
/// `axum::serve` 只接受固定 `TcpListener`，而「局域网开关立即生效」要求运行期换掉监听
/// 地址。这里自己跑 accept 循环：每轮从共享句柄取**当前**监听器，把连接交给 hyper 的
/// auto builder，从而复用 axum 的同一套 HTTP/1+HTTP/2 服务栈（`app` 原样复用，
/// 不重写协议解析）。
///
/// 为何取到连接后立刻释放锁：`accept()` 会在等待期间挂起，若持锁等待，supervisor 就
/// 永远拿不到锁去替换监听器，开关等于没生效。因此锁内只**非阻塞地取一次**
/// （`accept().now_or_never()`），随即释放锁再处理连接。
pub(crate) async fn serve_swappable(listener: LanListener, app: axum::Router) {
    // 在锁内只做「取连接」这一件非阻塞的事：`now_or_never()` 在无连接待处理时立即返回
    // `None`，不挂起，因此锁持有时间是微秒级，supervisor 随时能拿到锁替换监听器。
    // 不能用 `accept().await`（会持锁挂起，切换永远等不到锁）。
    loop {
        let accepted = {
            let guard = listener.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(l) => l.accept().now_or_never().unwrap_or(Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "无待处理连接",
                ))),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "监听器尚未安装",
                )),
            }
        };
        match accepted {
            Ok((stream, peer)) => {
                let app = app.clone();
                tokio::spawn(async move {
                    let io = hyper_util::rt::TokioIo::new(stream);
                    let svc = hyper::service::service_fn(move |mut req| {
                        let app = app.clone();
                        async move {
                            // 对端地址必须交给路由层：局域网鉴权门靠它区分「本机」与「同网段设备」。
                            // 漏了这一行会让所有请求（含本机）都按未知来源处理而 401——
                            // 响亮的失败，不会静默放行。
                            req.extensions_mut()
                                .insert(axum::extract::ConnectInfo(peer));
                            tower::ServiceExt::oneshot(app, req).await
                        }
                    });
                    if let Err(e) = hyper_util::server::conn::auto::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .serve_connection_with_upgrades(io, svc)
                    .await
                    {
                        tracing::debug!(err = %e, "连接处理结束");
                    }
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotConnected => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            // 无待处理连接：让出执行权（避免忙轮询吃满 CPU）
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            Err(e) => {
                tracing::warn!(err = %e, "accept 失败，继续监听");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
}

/// 服务监听端口（CODER_PORT，默认 7610）。
pub(crate) fn server_port() -> u16 {
    std::env::var("CODER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7610)
}

/// 同步 Windows 防火墙入站规则：开启局域网时放行 TCP 端口，关闭时移除。
/// 规则名固定 `coder-lan-<port>`；需要管理员权限，失败仅记录日志。
/// 幂等：enable 时先删除同名旧规则（忽略结果）再添加，重复调用不报错也不堆叠。
pub(crate) fn apply_lan_firewall(port: u16, enable: bool) {
    let rule = format!("coder-lan-{port}");
    let run = |args: &[String]| std::process::Command::new("netsh").args(args).output();
    if enable {
        // 幂等：先清同名旧规则（可能不存在，忽略失败）
        let _ = run(&[
            "advfirewall".into(),
            "firewall".into(),
            "delete".into(),
            "rule".into(),
            format!("name={rule}"),
        ]);
        let out = run(&[
            "advfirewall".into(),
            "firewall".into(),
            "add".into(),
            "rule".into(),
            format!("name={rule}"),
            "dir=in".into(),
            "action=allow".into(),
            "protocol=TCP".into(),
            format!("localport={port}"),
        ]);
        match out {
            Ok(o) if o.status.success() => {
                tracing::info!(port, "防火墙入站规则已放行 {port}/TCP")
            }
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                tracing::warn!(port, msg = %msg, "添加入站规则失败（需以管理员运行 coder）");
            }
            Err(e) => tracing::warn!(port, err = %e, "无法执行 netsh，跳过防火墙规则"),
        }
    } else {
        let out = run(&[
            "advfirewall".into(),
            "firewall".into(),
            "delete".into(),
            "rule".into(),
            format!("name={rule}"),
        ]);
        match out {
            Ok(o) if o.status.success() => tracing::info!(port, "防火墙入站规则已移除"),
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                tracing::debug!(port, msg = %msg, "移除入站规则（可能不存在）");
            }
            Err(e) => tracing::warn!(port, err = %e, "无法执行 netsh，跳过防火墙规则"),
        }
    }
}
