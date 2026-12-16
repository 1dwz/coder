//! HTTP 应用装配与监听器（含局域网防火墙）
//!
//! 本模块是 `boot` 的子模块：`use super::*` 取上级导入的子系统条目与兄弟模块函数。

use super::*;

use futures_util::FutureExt as _;

use crate::platform::state::SharedState;
/// 对外 HTTP 应用：合并全部路由并挂上局域网鉴权门。
///
/// 单独成一个函数只为让测试能对**真实接线**（含 gate 层）发请求；生产路径只有 `run()` 调用它。
pub(crate) fn http_app(state: SharedState) -> axum::Router {
    routes::router()
        // 请求体读取的时间上界（最内层：要包住抽取器读 body 的那段，见 `body_read_deadline`）。
        .layer(axum::middleware::from_fn(body_read_deadline))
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

/// 读完请求头的时间上界（由 hyper 在连接层执行）。
///
/// 不设它的后果是**实测**过的：一条零字节 TCP 连接（连请求行都不发）能被无限期
/// 持有——hyper 1.x 的 `header_read_timeout` 默认是 `None`。这条路径连鉴权门都还没进
/// （hyper 先读请求行，路由与 `gate` 都在其后），所以**不需要知道任何路径**就能占住连接。
const HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// 读完请求体的时间上界（从请求进入本应用算起）。
///
/// 与 [`HEADER_READ_TIMEOUT`] 是两个不同的东西：那个管「头没读完」，这个管「头交了、
/// body 在磨蹭」。`DefaultBodyLimit` 只限**字节数**，一个声明 `Content-Length: 12MiB`
/// 却只发 1 MiB 就停的对端能让连接连它的缓冲一起无限期占住——实测 20 条这样的连接
/// 让 RSS 从 35.9 MB 涨到 55.8 MB，**90 秒既不断开也不回响应**。界必须由服务端定。
///
/// 30 s 是给「局域网手机上传 8 MiB 图片」留的余量（真机实测 2～4 s）。
const BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 同时处理的连接上限。
///
/// 单个连接的最坏占用约为 [`MAX_REQUEST_BODY_BYTES`]，所以这个数字就是内存上界的分母：
/// `64 × 12 MiB ≈ 768 MiB`（瞬时，正常路径远小于它）。超限的连接**直接关闭**而不回 503：
/// 此时它可能连请求行都还没发（回不了有意义的 HTTP 响应），而「关掉」至少能立即释放资源。
const MAX_CONNECTIONS: usize = 64;

/// 给请求体读取加上时间上界。
///
/// **为什么不是整体的 `timeout(next.run(req))`**：那会把「handler 正在执行」也算进去，
/// 而 `POST /api/pick-workspace` 会打开系统目录选择框等用户——人类可能要想几分钟。
/// 只抢 body 读取这一段，两件事就同时成立：磨蹭的对端被及时切断，人类操作不被误杀。
///
/// 掛在**最内层**：鉴权门先跑，未鉴权的请求不必读 body 就被拒。
async fn body_read_deadline(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    let body = axum::body::Body::new(TimeoutBody {
        inner: body,
        timer: Box::pin(tokio::time::sleep(BODY_READ_TIMEOUT)),
    });
    next.run(axum::extract::Request::from_parts(parts, body))
        .await
}

/// 带截止时间的请求体：过了时限就交出一个错误，而不是继续等对端。
struct TimeoutBody {
    inner: axum::body::Body,
    timer: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl http_body::Body for TimeoutBody {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        use std::future::Future as _;
        let this = self.get_mut();
        // 数据优先：已就绪的帧先交出去，不能因为定时器没到就阻住已完成的上传。
        if let std::task::Poll::Ready(v) = std::pin::Pin::new(&mut this.inner).poll_frame(cx) {
            return std::task::Poll::Ready(v.map(|r| r.map_err(axum::Error::new)));
        }
        // 没有帧可交：让定时器注册唤醒（这是唯一可能让本 future 再被 poll 的来源）。
        if this.timer.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(Some(Err(axum::Error::new(
                "请求体读取超时（30 秒内没有读完）",
            ))));
        }
        std::task::Poll::Pending
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
}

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
    // 抽取器原文（英文，形如 `Failed to deserialize query string: missing field
    // \`session_id\``）：附进 `detail` 而不是丢掉。理由（2026-12 实测）：400 这一档同时
    // 承载「JSON 语法错 / Query 反序列化失败 / Path 反序列化失败」三件不同的事，而
    // 缺字段时的文案「类型不对」会把排查带偏——实测 `/api/file?path=…`（漏了必填的
    // `session_id`）回的就是「类型不对」，真正的原因是「少了哪个字段」。
    // `error` 仍是人读文案（前端只读它，不变），`detail` 给模型与排查。
    let (parts, body) = resp.into_parts();
    let detail = axum::body::to_bytes(body, 4096)
        .await
        .ok()
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| crate::platform::text::truncate_chars(&s, 300));
    // 四档文案互不重叠：把 400（JSON 写坏了）与 422（字段名写错了）混成一句，
    // 两种完全不同的修法看起来一样。抽取器的英文原文进 `detail`，不进 `error`。
    let error = match parts.status {
        axum::http::StatusCode::PAYLOAD_TOO_LARGE => {
            format!("请求体过大（上限 {limit} 字节）；长文本请改用大文本粘贴或 @引用文件")
        }
        axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            "请求头 Content-Type 必须是 application/json".to_string()
        }
        axum::http::StatusCode::BAD_REQUEST => {
            "请求格式不合法（JSON 语法错误，或查询参数/路径参数缺失/类型不对）".to_string()
        }
        _ => "请求体与接口约定不符（字段缺失或类型不对）".to_string(),
    };
    let mut payload = serde_json::json!({ "error": error });
    if let Some(detail) = detail {
        payload["detail"] = serde_json::Value::String(detail);
    }
    (parts.status, axum::Json(payload)).into_response()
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
    // 并发连接上限：单个连接的最坏占用约为 `MAX_REQUEST_BODY_BYTES`，没有上限时
    // 「同时开 N 条半截 body」就等价于「内存上界由对端定」。
    let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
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
                // 先抢名额再 spawn：抢不到的连接**立即关闭**（此时它可能还没发请求行，
                // 回不了有意义的 HTTP 响应；关掉至少能即刻释放 fd 与缓冲）。
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    tracing::warn!(
                        peer = %peer,
                        "并发连接已达上限 {MAX_CONNECTIONS}，拒绝新连接"
                    );
                    drop(stream);
                    continue;
                };
                let app = app.clone();
                tokio::spawn(async move {
                    // 名额活到连接结束：持有它才是「限制并发」的全部意义。
                    let _permit = permit;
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
                    let mut builder = hyper_util::server::conn::auto::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    );
                    // 零字节连接 / 慢头部：hyper 1.x 的默认值是 `None`（无限等）。
                    //
                    // **`header_read_timeout` 必须配一个 `Timer`**（`TokioExecutor` 只实现
                    // `Executor`，不实现 `hyper::rt::Timer`）。少了这个 `.timer(...)`，
                    // hyper 在需要计时的时候直接拿不到 timer，于是**每一条连接都当场
                    // 出错关闭**——实测症状是客户端连上之后一个字节都收不到就被 RST，
                    // 而进程、任务、日志全都正常（`连接处理结束` 只走 `debug!`，默认不落盘）。
                    // 这一条在任何单元用例里都测不出来，只能靠真实往返（见本模块末尾的
                    // `serve_swappable` 用例）与部署后探针。
                    let timer = || hyper_util::rt::TokioTimer::new();
                    builder
                        .http1()
                        .header_read_timeout(HEADER_READ_TIMEOUT)
                        .timer(timer());
                    // HTTP/2 分支同样需要 timer（auto builder 会按协商结果走其中之一）。
                    builder.http2().timer(timer());
                    if let Err(e) = builder.serve_connection_with_upgrades(io, svc).await {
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

#[cfg(test)]
mod tests {
    use super::*;
    use http_body::Body as _;

    /// 对端磨蹭时，请求体读取必须**自己**交出错误，而不是一直 pending。
    ///
    /// 守的失败模式（2026-12 实测）：声明 `Content-Length: 12MiB` 却只发 1MiB 就停的
    /// 连接能让 handler 无限期等 body——20 条这样连接让 RSS 涨 19.8MB，90 秒既不回响应
    /// 也不断开。界的决定权必须在服务端。
    ///
    /// 反向对照：删掉 `poll_frame` 里 `if this.timer.as_mut().poll(cx).is_ready()`
    /// 那一段 → 本用例在 `timeout(2s)` 处 panic（永远读不到结果）。
    #[tokio::test]
    async fn 请求体读取超时交出错误而不是一直等() {
        let inner = axum::body::Body::from_stream(tokio_stream::pending::<
            Result<bytes::Bytes, std::io::Error>,
        >());
        let mut tb = TimeoutBody {
            inner,
            timer: Box::pin(tokio::time::sleep(std::time::Duration::from_millis(30))),
        };
        let got = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            std::future::poll_fn(|cx| std::pin::Pin::new(&mut tb).poll_frame(cx)).await
        })
        .await
        .expect("必须在定时器到期后交出结果，而不是一直 pending");
        let err = got.expect("必须有帧结果").expect_err("超时必须交错误");
        assert!(err.to_string().contains("超时"), "理由要点名超时: {err}");
    }

    /// 正常上传不能被截止时间误杀：已就绪的帧**先**交出去。
    ///
    /// 反向对照：把 `poll_frame` 改成「先 poll timer、没到就 Pending」——本用例在
    /// `timeout(2s)` 处 panic（空 body 的第一帧 `None` 会被定时器拖住）。
    #[tokio::test]
    async fn 正常请求体在截止时间内仍能读完() {
        let inner = axum::body::Body::from("hello");
        let mut tb = TimeoutBody {
            inner,
            timer: Box::pin(tokio::time::sleep(std::time::Duration::from_secs(30))),
        };
        let got = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            std::future::poll_fn(|cx| std::pin::Pin::new(&mut tb).poll_frame(cx)).await
        })
        .await
        .expect("小 body 必须立即就绪，不能被定时器拖住");
        assert!(got.is_some(), "应当交出数据帧");
    }

    /// **真实往返**：`serve_swappable` 起的连接必须能真的把一个请求答出来。
    ///
    /// 守的失败模式（2026-12-08 实测）：给 `Builder` 设了 `header_read_timeout` 却忘了配
    /// `Timer`，hyper 在需要计时时拿不到 timer，于是**每一条连接都当场出错关闭**——
    /// 客户端连上之后一个字节都收不到就被 RST，而进程、任务、日志全部正常
    /// （hyper 的报错只走 `debug!`，默认不落盘）。部署后被打挂过一次：所有 HTTP 端点
    /// 全不可用，但 `/api/health` 之外的内部路径照跑，看起来像「网络问题」。
    ///
    /// 这一条只能靠**真起监听 + 真发请求**来守：`TimeoutBody` 与三道界的单元用例都在
    /// 函数层面跑，全都测不出「装配后一条连接都活不下来」。
    ///
    /// 反向对照：删掉 `.timer(timer())` → 本用例在 `read_to_end` 处失败（连接被关）。
    #[tokio::test]
    async fn serve_swappable起的连接能真的答一个请求() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑随机端口");
        listener.set_nonblocking(true).expect("非阻塞");
        let addr = listener.local_addr().expect("本地地址");
        let l = tokio::net::TcpListener::from_std(listener).expect("转 tokio 监听器");
        let holder: crate::boot::watch::LanListener =
            std::sync::Arc::new(std::sync::Mutex::new(Some(l)));

        let app = axum::Router::new().route("/ping", axum::routing::get(|| async { "pong" }));
        let handle = tokio::spawn(serve_swappable(holder, app));
        // accept 循环每 5ms 轮询一次，给它一点时间进入循环。
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let mut stream = tokio::net::TcpStream::connect(addr).await.expect("连上");
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        stream
            .write_all(b"GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .expect("写请求");
        let mut buf = Vec::new();
        let got = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stream.read_to_end(&mut buf),
        )
        .await
        .expect("5 秒内必须读到响应（连接被当场关闭时这里返回 Ok(0)）");
        got.expect("读响应");
        let text = String::from_utf8_lossy(&buf);
        assert!(
            text.contains("200 OK"),
            "连接必须能真的答出响应，而不是被关掉: {text:?}"
        );
        assert!(text.contains("pong"), "响应体要对: {text:?}");

        handle.abort();
    }

    /// 传输层的三道界必须**真的接在装配链上**（不只定义了常量）。
    ///
    /// 守的失败模式：常量与函数都写好了，但 `http_app` / `serve_swappable` 里忘了调用
    /// ——那时界等于不存在，而所有单元用例都还是绿的（它们测的是函数本身）。
    ///
    /// 反向对照：删掉 `http_app` 里那行 `.layer(axum::middleware::from_fn(body_read_deadline))`
    /// → 第 1 条断言红；删掉 `builder.http1().header_read_timeout(...)` → 第 2 条红；
    /// 删掉 `try_acquire_owned` → 第 3 条红。
    #[test]
    fn 传输层三道界都接在装配链上() {
        let src = include_str!("app.rs");
        // **判据串必须在源码里拼不起来**：`include_str!` 读到的就是本文件，断言目标若以
        // 完整字面量出现，它会把**自己这一行**算进去——删掉实现也照样绿。这是自指的
        // 假绿，2026-12 实测踩到过一次（删 `header_read_timeout` 那一行后用例仍通过）。
        // `concat!` 在编译期拼好，源码里只剩两截。
        assert!(
            src.contains(concat!(
                ".layer(axum::middleware::from_fn(",
                "body_read_deadline))"
            )),
            "请求体截止时间的 layer 必须挂在 http_app 上（不挂等于没有）"
        );
        assert!(
            src.contains(concat!("header_read_timeout(", "HEADER_READ_TIMEOUT)")),
            "零字节连接只能靠 hyper 的 header_read_timeout 收掉"
        );
        // 设了超时却不配 Timer = 每条连接当场关闭（实测打挂过一次全部端点）。
        assert!(
            src.contains(concat!(".timer(", "timer())")),
            "header_read_timeout 必须配 hyper::rt::Timer，否则连接全部立即失败"
        );
        assert!(
            src.contains(concat!("try_", "acquire_owned()")),
            "并发连接必须有上限，否则内存上界由对端定"
        );
        // 上限必须是常量、且被真的用在 semaphore 的初值上（写死一个数字会让两处漂移）。
        assert!(
            src.contains(concat!("Semaphore::new(", "MAX_CONNECTIONS)")),
            "并发上限必须只有一个作者"
        );
    }

    /// 超时语义不得靠「缩短上限」来冒充：body 截止时间要明显短于人类操作尺度。
    ///
    /// 这条守的是一个数字关系，不是某段代码：`BODY_READ_TIMEOUT` 一旦被调到接近
    /// 人类尺度（几分钟），半截 body 就又变回「无限期占用」。
    #[test]
    fn 请求体截止时间必须是秒级而不是分钟级() {
        assert!(
            BODY_READ_TIMEOUT <= std::time::Duration::from_secs(60),
            "超过一分钟就不叫界了（真机 8MiB 图上传实测 2~4 秒）"
        );
        assert!(
            HEADER_READ_TIMEOUT <= std::time::Duration::from_secs(60),
            "头读取同理"
        );
        assert!(
            BODY_READ_TIMEOUT >= std::time::Duration::from_secs(10),
            "太短会误杀慢链路上的正常上传"
        );
    }
}
