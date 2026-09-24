//! 电脑控制工具集（屏幕 / 鼠标 / 键盘 / 窗口）。
//!
//! # 定位
//!
//! 让 agent 能「自己看屏幕、自己操作电脑」：截图 → 看图 → 点坐标 → 再截图核对。
//! 与 `run_command` 的区别：这里走**图形界面**（GUI 自动化），不依赖目标程序有 CLI。
//!
//! # 只有支持图像的模型才可见（关键设计）
//!
//! 这一整套工具的闭环是「截图喂给模型看」——模型看不到图，`screenshot` 就只是一坨无用的
//! base64，而后续的「点哪里」全靠瞎猜。因此本工具集受**能力门控**：
//! 仅当当前模型 `vision=true` 时才进入下发给模型的 `tools` 字段（见
//! `tool_catalog::append_conditional_defs`）。非图像模型下这些工具**不存在**，
//! 而不是「存在但一调用就报错」——后者会引诱模型反复试错、浪费轮次。
//!
//! # 无头会话（无桌面环境）
//!
//! 工具执行前统一走 [`ensure_desktop`]：无交互式桌面时（服务以服务账户运行、Session 0）
//! 直接返回明确错误，不做无效的系统调用——`BitBlt` 在无桌面时会静默抓到纯黑图，
//! 模型据此「看图」会得出完全错误的结论。
//!
//! # 坐标约定（跨模块唯一口径）
//!
//! - 截图、`bounds`、`rect`、`click` 的 `x`/`y` **全部是绝对屏幕物理像素**（DPI 感知已置）。
//! - `screenshot` 返回的 `region` 是该图覆盖的屏幕矩形；模型把「看图中的坐标 (px, py)」
//!   换算成屏幕坐标的公式是 `(region[0] + px, region[1] + py)`。
//!   **换算必须依赖 region**：抓的是副屏或裁剪区域时，看图坐标不等于屏幕坐标。
//! - 缩放过的截图会额外返回 `scale`（看图尺寸 / 原始尺寸），换算需再除以它。

use std::sync::OnceLock;

use common::ExecuteResponse;
use serde_json::json;

use super::ToolContext;
use crate::computer::{self, ComputerError, MouseButton};

/// 工具名清单（保持一处定义：工具定义、分发、门控、归一化都引用它）。
pub const SCREENSHOT: &str = "computer_screenshot";
pub const CLICK: &str = "computer_click";
pub const MOVE: &str = "computer_move";
pub const DRAG: &str = "computer_drag";
pub const SCROLL: &str = "computer_scroll";
pub const KEYS: &str = "computer_keys";
pub const TYPE_TEXT: &str = "computer_type";
pub const WINDOWS: &str = "computer_windows";
pub const FOCUS: &str = "computer_focus";
pub const SCREENS: &str = "computer_screens";
pub const CLIPBOARD: &str = "computer_clipboard";

/// 全部工具名（顺序即 `defs()` 输出顺序，供应方做「是否属于电脑控制」判定）。
pub const TOOL_NAMES: &[&str] = &[
    SCREENSHOT, SCREENS, WINDOWS, FOCUS, CLICK, MOVE, DRAG, SCROLL, KEYS, TYPE_TEXT, CLIPBOARD,
];

/// 截图输出的**最大宽度**（像素，超出即等比缩小）。
///
/// 为何必须有上界：4K 全屏 PNG 编码后约 1–3 MB，base64 再乘 1.34 —— 单张截图就能
/// 顶穿上下文与 DB（与 `read_file` 的 `MAX_READ_BYTES`、命令输出的 50KB 同属一类防护）。
/// 取 1600：足以让小字号界面文字仍可辨认，同时把图片压到数百 KB 量级。
/// 需要看细节时模型可以带 `region` 只抓局部（那才是正确做法，而不是要求整屏高清）。
const MAX_SCREENSHOT_WIDTH: u32 = 1600;

/// 单张截图 PNG 的**字节上限**（8 MiB）。缩放后仍超限说明区域异常（如超大虚拟桌面），
/// 此时拒绝回传而不是把巨型 base64 灌进上下文。
const MAX_SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;

/// 一次 `windows` 列出的窗口数上限（防巨型桌面枚举撑爆工具结果）。
const MAX_WINDOW_ROWS: usize = 200;

/// 进程级「是否有交互式桌面」探测结果缓存。
///
/// 缓存理由：探测本身要枚举窗口（几毫秒），而每次工具调用都做一次是纯浪费；
/// 且桌面的有无在一个进程生命周期内不会变化（Session 0 隔离是启动期决定的）。
/// 用 `OnceLock` 而非 `Lazy`：需要在探测失败时把**原因**也记住，避免重复枚举。
static DESKTOP: OnceLock<Result<(), String>> = OnceLock::new();

/// 探测当前进程是否拥有可用的交互式桌面（结果缓存）。
///
/// 判据：能枚举到至少一个**非本进程**的可见顶层窗口。服务账户 / Session 0 下枚举为空——
/// 此时所有 GUI 操作都是镜花水月（截图是黑图、点击无处可去），必须fail-fast。
///
/// 注意：**新建的干净桌面（刚开机、无任何窗口）也会判定为无桌面**。这是有意的取舍：
/// 与其让模型拿到黑图后继续瞎猜，不如明确告知「看不到任何窗口，无法截图」。
fn ensure_desktop() -> Result<(), String> {
    DESKTOP
        .get_or_init(|| match computer::list_windows() {
            Ok(ws) if !ws.is_empty() => Ok(()),
            Ok(_) => Err(
                "当前会话没有可操作的桌面窗口（可能运行在无交互式桌面的环境，如服务账户 / Session 0），\
                 屏幕截图会得到黑图，鼠标键盘操作不会生效"
                    .to_string(),
            ),
            Err(e) => Err(e.message()),
        })
        .clone()
}

/// 把 `ComputerError` 转成统一失败结果。
fn fail(e: ComputerError) -> ExecuteResponse {
    ExecuteResponse::err(e.message())
}

/// 取必填整数参数。
#[allow(clippy::result_large_err)] // ExecuteResponse 是大结构（同 tasks.rs/routes.rs 的既有做法）
fn req_i64(args: &serde_json::Value, key: &str) -> Result<i64, ExecuteResponse> {
    args.get(key)
        .and_then(|v| v.as_i64())
        .ok_or_else(|| ExecuteResponse::err(format!("缺少 `{key}` 参数（必须是整数）")))
}

/// 取一对坐标参数（`key_x` / `key_y`），并窄化到 `i32`。
///
/// 三个坐标类工具（click / move / drag）逐字重复了同一段「取两参数 → 窄化 → 报错」——
/// 两处报错文案（缺参数 / 超出范围）必须完全一致，否则模型面对的纠错提示会随工具而异。
#[allow(clippy::result_large_err)]
fn req_point(
    args: &serde_json::Value,
    key_x: &str,
    key_y: &str,
) -> Result<(i32, i32), ExecuteResponse> {
    let (x, y) = match (req_i64(args, key_x), req_i64(args, key_y)) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(e), _) | (_, Err(e)) => return Err(e),
    };
    match (i32::try_from(x), i32::try_from(y)) {
        (Ok(x), Ok(y)) => Ok((x, y)),
        _ => Err(ExecuteResponse::err("坐标超出 32 位整数范围")),
    }
}

/// 解析 `region` 参数：`[left, top, right, bottom]`（相对所选显示器左上角，物理像素）。
#[allow(clippy::result_large_err)]
fn parse_region(args: &serde_json::Value) -> Result<Option<[i32; 4]>, ExecuteResponse> {
    let Some(v) = args.get("region") else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let arr = v.as_array().ok_or_else(|| {
        ExecuteResponse::err("`region` 必须是 4 个整数的数组：[left, top, right, bottom]")
    })?;
    if arr.len() != 4 {
        return Err(ExecuteResponse::err(format!(
            "`region` 需要 4 个整数（left/top/right/bottom），实际 {} 个",
            arr.len()
        )));
    }
    let mut out = [0i32; 4];
    for (i, item) in arr.iter().enumerate() {
        let n = item
            .as_i64()
            .ok_or_else(|| ExecuteResponse::err(format!("`region[{i}]` 不是整数：{item}")))?;
        out[i] = i32::try_from(n)
            .map_err(|_| ExecuteResponse::err(format!("`region[{i}]` 超出 32 位整数范围：{n}")))?;
    }
    Ok(Some(out))
}

/// 动作之间的稳定间隔（毫秒）。
///
/// 为什么需要：连续注入的鼠标/键盘事件之间若无间隔，部分应用（尤其 Electron / Qt 界面）
/// 会**合并或丢弃**事件——表现为「拖拽变成点击」「输入漏字符」。20ms 低于人类可感知，
/// 却能稳定让目标程序的消息循环完成一次处理。
const ACTION_SETTLE_MS: u64 = 20;

/// 动作间隔休眠（包一层，便于单测/替换）。
async fn settle() {
    tokio::time::sleep(std::time::Duration::from_millis(ACTION_SETTLE_MS)).await;
}

// ---------------------------------------------------------------------------
// 各工具实现
// ---------------------------------------------------------------------------

/// `computer_screenshot`：抓屏并作为多模态输入回传。
async fn screenshot(ctx: &ToolContext, args: &serde_json::Value) -> ExecuteResponse {
    if !ctx.vision {
        // 双重保险：门控已在装配期挡住（非图像模型看不到本工具），但模型可能幻觉调用。
        // 这里给出**可操作**的说明，而不是让它拿到无法解释的图片数据。
        return ExecuteResponse::err(
            "当前模型不支持图片输入，无法使用电脑控制工具（截图对模型不可见）。\
             请在设置中为当前会话改用「支持图片输入」的模型。",
        );
    }
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let monitor = match args.get("monitor") {
        Some(v) if !v.is_null() => {
            let Ok(n) = v.as_i64().ok_or_else(|| {
                ExecuteResponse::err("`monitor` 必须是整数（0 起，可用 computer_screens 查询）")
            }) else {
                return ExecuteResponse::err(
                    "`monitor` 必须是整数（0 起，可用 computer_screens 查询）",
                );
            };
            match usize::try_from(n) {
                Ok(m) => Some(m),
                Err(_) => return ExecuteResponse::err(format!("`monitor` 不能为负数：{n}")),
            }
        }
        _ => None,
    };
    let region = match parse_region(args) {
        Ok(r) => r,
        Err(e) => return e,
    };

    let cap = match computer::capture(monitor, region, MAX_SCREENSHOT_WIDTH) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    if cap.png.len() > MAX_SCREENSHOT_BYTES {
        return ExecuteResponse::err(format!(
            "截图过大（{} 字节，上限 {} 字节），已拒绝回传。\
             请用 `region` 只抓屏幕的一部分（例如 {{\"region\":[0,0,800,600]}}），或缩小抓取范围后重试。",
            cap.png.len(),
            MAX_SCREENSHOT_BYTES
        ));
    }
    // 显示器的原始逻辑尺寸（判断是否被缩放过）
    let monitors = computer::list_monitors().unwrap_or_default();
    let mon = monitors.get(cap.monitor);
    let raw_w = (cap.region[2] - cap.region[0]).unsigned_abs();
    let scale = if raw_w > 0 {
        cap.width as f64 / raw_w as f64
    } else {
        1.0
    };

    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(&cap.png);
    let text = format!(
        "已截取屏幕：像素 {}x{}（PNG {} 字节），对应屏幕区域 region=[{},{},{},{}]（显示器 {}：{}），\
         缩放比 {:.3}。\n\
         图片已作为多模态输入附在随后的消息中。把看图坐标 (px, py) 换算成点击坐标：\
         x = {:.0} + region[0] + px/缩放比，y = {:.0} + region[1] + py/缩放比。",
        cap.width,
        cap.height,
        cap.png.len(),
        cap.region[0],
        cap.region[1],
        cap.region[2],
        cap.region[3],
        cap.monitor,
        mon.map(|m| m.name.as_str()).unwrap_or("?"),
        scale,
        cap.region[0].max(0) as f64,
        cap.region[1].max(0) as f64,
    );
    let mut resp = ExecuteResponse::ok(text);
    resp.images = vec![common::ImagePart {
        mime: "image/png".into(),
        data,
    }];
    resp
}

/// `computer_screens`：枚举显示器。
async fn screens() -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    match computer::list_monitors() {
        Ok(list) => {
            let rows: Vec<serde_json::Value> = list
                .iter()
                .map(|m| {
                    json!({
                        "index": m.index,
                        "name": m.name,
                        "primary": m.is_primary,
                        "bounds": m.bounds,
                        "work_area": m.work_area,
                        "width": m.bounds[2] - m.bounds[0],
                        "height": m.bounds[3] - m.bounds[1],
                    })
                })
                .collect();
            // 主屏尺寸：给模型一个「不截屏也能判断屏幕大小」的快捷读数
            // （用于直接算坐标，例如把窗口居中）。取不到时为 null，不编造。
            let primary_size = computer::screen_size()
                .map(|(w, h)| json!({"width": w, "height": h}))
                .unwrap_or(serde_json::Value::Null);
            ExecuteResponse::ok(
                serde_json::to_string_pretty(&json!({
                    "count": rows.len(),
                    "primary_size": primary_size,
                    "screens": rows,
                    "note": "bounds/work_area 为绝对屏幕物理像素 [left, top, right, bottom]；\
                             region 参数是相对所选显示器左上角的偏移。"
                }))
                .unwrap_or_default(),
            )
        }
        Err(e) => fail(e),
    }
}

/// `computer_windows`：枚举顶层窗口。
async fn windows() -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    match computer::list_windows() {
        Ok(mut list) => {
            let total = list.len();
            list.truncate(MAX_WINDOW_ROWS);
            let rows: Vec<serde_json::Value> = list
                .iter()
                .map(|w| {
                    json!({
                        "handle": w.handle,
                        "title": w.title,
                        "class": w.class,
                        "pid": w.pid,
                        "minimized": w.minimized,
                        "rect": w.rect,
                    })
                })
                .collect();
            let mut payload = json!({
                "total": total,
                "shown": rows.len(),
                "windows": rows,
                "note": "已排除本进程自身窗口与工具窗口；最小化窗口需先 focus_window 还原再操作。",
            });
            if total > MAX_WINDOW_ROWS {
                payload["truncated"] = json!(true);
            }
            ExecuteResponse::ok(serde_json::to_string_pretty(&payload).unwrap_or_default())
        }
        Err(e) => fail(e),
    }
}

/// 解析点击/拖拽共用的按键参数（缺省左键）。
#[allow(clippy::result_large_err)]
fn parse_button(args: &serde_json::Value) -> Result<MouseButton, ExecuteResponse> {
    let s = args
        .get("button")
        .and_then(|v| v.as_str())
        .unwrap_or("left");
    MouseButton::parse(s).map_err(|e| ExecuteResponse::err(e.message()))
}

/// `computer_click`：移动并点击。
async fn click(args: &serde_json::Value) -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let (x, y) = match req_point(args, "x", "y") {
        Ok(p) => p,
        Err(e) => return e,
    };
    let button = match parse_button(args) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let clicks = args.get("clicks").and_then(|v| v.as_i64()).unwrap_or(1);
    if !(1..=3).contains(&clicks) {
        return ExecuteResponse::err(format!(
            "`clicks` 只支持 1（单击）/ 2（双击）/ 3（三击），实际 {clicks}"
        ));
    }
    // 移动与点击之间必须有间隔：目标程序要靠 WM_MOUSEMOVE 更新自身的悬停/命中区域，
    // 「移动到坐标 + 立刻按下」在部分应用里会被判成「在旧位置点击」。
    if let Err(e) = computer::mouse_move(x, y) {
        return fail(e);
    }
    settle().await;
    for i in 0..clicks {
        if let Err(e) = computer::mouse_button(button, true) {
            return fail(e);
        }
        settle().await;
        if let Err(e) = computer::mouse_button(button, false) {
            return fail(e);
        }
        // 多次点击之间也要留间隔，否则会被系统合并成一次（双击判定的时间窗是上下界）
        if i + 1 < clicks {
            settle().await;
        }
    }
    ExecuteResponse::ok(format!(
        "已在 ({x}, {y}) 用{}键点击 {clicks} 次",
        button_label(button)
    ))
}

fn button_label(b: MouseButton) -> &'static str {
    match b {
        MouseButton::Left => "左",
        MouseButton::Right => "右",
        MouseButton::Middle => "中",
    }
}

/// `computer_move`：仅移动鼠标（用于触发悬停菜单）。
async fn move_mouse(args: &serde_json::Value) -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let (x, y) = match req_point(args, "x", "y") {
        Ok(p) => p,
        Err(e) => return e,
    };
    match computer::mouse_move(x, y) {
        Ok(()) => ExecuteResponse::ok(format!("鼠标已移动到 ({x}, {y})")),
        Err(e) => fail(e),
    }
}

/// `computer_drag`：按住并拖动。
async fn drag(args: &serde_json::Value) -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let (x1, y1) = match req_point(args, "x1", "y1") {
        Ok(p) => p,
        Err(e) => return e,
    };
    let (x2, y2) = match req_point(args, "x2", "y2") {
        Ok(p) => p,
        Err(e) => return e,
    };
    let steps = args.get("steps").and_then(|v| v.as_i64()).unwrap_or(12);
    // 步数下界 2：只发一次「起点 → 终点」的瞬移，绝大多数程序的拖拽识别逻辑
    // （依赖多次 MOVE 的轨迹）不会触发，表现为「拖不动」。上界 60：再多只是变慢。
    if !(2..=60).contains(&steps) {
        return ExecuteResponse::err(format!("`steps` 需在 2..=60 之间，实际 {steps}"));
    }
    let button = match parse_button(args) {
        Ok(b) => b,
        Err(e) => return e,
    };

    // 顺序要点：先移动到起点 → 再按下 → 再逐步移动 → 最后在终点抬起。
    // 先按再移会把「按下」事件发在旧位置，目标程序会认为拖拽从那里开始。
    if let Err(e) = computer::mouse_move(x1, y1) {
        return fail(e);
    }
    settle().await;
    if let Err(e) = computer::mouse_button(button, true) {
        return fail(e);
    }
    let mut err: Option<ComputerError> = None;
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let cx = x1 as f64 + (x2 - x1) as f64 * t;
        let cy = y1 as f64 + (y2 - y1) as f64 * t;
        if let Err(e) = computer::mouse_move(cx.round() as i32, cy.round() as i32) {
            err = Some(e);
            break;
        }
        settle().await;
    }
    // 抬起必须无论如何都执行：拖拽中途失败却留下「按键按下」的状态，
    // 会让用户后续所有鼠标操作都变成拖拽（比本次失败严重得多）。
    let up = computer::mouse_button(button, false);
    if let Some(e) = err {
        return fail(e);
    }
    if let Err(e) = up {
        return fail(e);
    }
    ExecuteResponse::ok(format!(
        "已用{}键从 ({x1}, {y1}) 拖到 ({x2}, {y2})，共 {steps} 步",
        button_label(button)
    ))
}

/// `computer_scroll`：滚轮。
async fn scroll(args: &serde_json::Value) -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let delta = args.get("delta").and_then(|v| v.as_i64()).unwrap_or(0);
    if delta == 0 {
        return ExecuteResponse::err("`delta` 不能为 0（正数向上滚、负数向下滚，1 = 一格）");
    }
    if delta.abs() > 100 {
        return ExecuteResponse::err(format!(
            "`delta` 单次上限 ±100 格（实际 {delta}）；需要滚动更多请多次调用"
        ));
    }
    // 可选先定位：滚动作用于**光标下的窗口**，不先移过去就会滚到别的窗口上。
    if let (Some(x), Some(y)) = (
        args.get("x").and_then(|v| v.as_i64()),
        args.get("y").and_then(|v| v.as_i64()),
    ) {
        match (i32::try_from(x), i32::try_from(y)) {
            (Ok(x), Ok(y)) => {
                if let Err(e) = computer::mouse_move(x, y) {
                    return fail(e);
                }
                settle().await;
            }
            _ => return ExecuteResponse::err("坐标超出 32 位整数范围"),
        }
    }
    match computer::mouse_wheel(delta as i32) {
        Ok(()) => ExecuteResponse::ok(format!(
            "已滚动 {delta} 格（{}）",
            if delta > 0 { "向上" } else { "向下" }
        )),
        Err(e) => fail(e),
    }
}

/// `computer_keys`：按键/组合键。
async fn keys(args: &serde_json::Value) -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let Some(chord) = args.get("keys").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 `keys` 参数（如 \"ctrl+c\" / \"enter\" / \"alt+tab\"）");
    };
    match computer::key_chord(chord) {
        Ok(()) => ExecuteResponse::ok(format!("已发送按键：{chord}")),
        Err(e) => fail(e),
    }
}

/// `computer_type`：输入文本。
async fn type_text(args: &serde_json::Value) -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 `text` 参数");
    };
    if text.is_empty() {
        return ExecuteResponse::err("`text` 不能为空");
    }
    // 上限：逐字符 SendInput，超长文本会长时间阻塞 agent 循环（每字符两次系统调用）。
    // 2000 字符足够覆盖正常输入场景；更长内容应改用剪贴板粘贴或写文件。
    const MAX_TYPE_CHARS: usize = 2000;
    let n = text.chars().count();
    if n > MAX_TYPE_CHARS {
        return ExecuteResponse::err(format!(
            "`text` 过长（{n} 字符，上限 {MAX_TYPE_CHARS}）。\
             请改为分段输入，或把内容写入文件后让用户/程序自行打开。"
        ));
    }
    match computer::type_text(text) {
        Ok(()) => ExecuteResponse::ok(format!("已输入 {n} 个字符")),
        Err(e) => fail(e),
    }
}

/// `computer_clipboard`：读剪贴板文本。
async fn clipboard() -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    match computer::clipboard_text() {
        Ok(text) => {
            if text.is_empty() {
                return ExecuteResponse::ok("（剪贴板为空）");
            }
            // 与 read_file 同口径：工具结果会落库并进入后续每轮请求，必须有上界。
            const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;
            let full = text.len();
            if full > MAX_CLIPBOARD_BYTES {
                let mut end = MAX_CLIPBOARD_BYTES;
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                return ExecuteResponse::ok(format!(
                    "{}\n\n…（剪贴板内容过大，已截断：仅返回前 {MAX_CLIPBOARD_BYTES} 字节，共 {full} 字节）",
                    &text[..end]
                ));
            }
            ExecuteResponse::ok(text)
        }
        Err(e) => fail(e),
    }
}

/// `computer_focus`：把指定窗口提到前台（必要时还原最小化）。
async fn focus(args: &serde_json::Value) -> ExecuteResponse {
    if let Err(why) = ensure_desktop() {
        return ExecuteResponse::err(why);
    }
    let Some(handle) = args.get("handle").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err(
            "缺少 `handle` 参数（窗口句柄字符串，可用 computer_windows 获取）",
        );
    };
    if handle.trim().is_empty() {
        return ExecuteResponse::err("`handle` 不能为空");
    }
    match computer::focus_window(handle.trim()) {
        Ok(()) => ExecuteResponse::ok(format!("已聚焦窗口 {handle}")),
        Err(e) => fail(e),
    }
}

/// 统一分发（工具名 → 实现）。
pub async fn dispatch(tool: &str, args: &serde_json::Value, ctx: &ToolContext) -> ExecuteResponse {
    match tool {
        SCREENSHOT => screenshot(ctx, args).await,
        SCREENS => screens().await,
        WINDOWS => windows().await,
        FOCUS => focus(args).await,
        CLICK => click(args).await,
        MOVE => move_mouse(args).await,
        DRAG => drag(args).await,
        SCROLL => scroll(args).await,
        KEYS => keys(args).await,
        TYPE_TEXT => type_text(args).await,
        CLIPBOARD => clipboard().await,
        other => ExecuteResponse::err(format!("未知的电脑控制工具: {other}")),
    }
}

/// 是否为电脑控制工具（工具装配期判定用，避免在别处重复列举名字）。
pub fn is_computer_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

/// 工具定义（下发给模型 `tools` 字段）。
///
/// 描述遵循两条纪律：
/// 1. **写清坐标口径**——不写「相对/绝对」会让模型必然猜错（多屏下偏移肉眼不可见）；
/// 2. **写清必须先截图**——不写的话模型会凭文本想象坐标去点击，命中率接近 0。
pub fn defs() -> Vec<common::ToolDef> {
    fn tool(name: &str, desc: &str, params: serde_json::Value) -> common::ToolDef {
        common::ToolDef {
            name: name.into(),
            description: desc.into(),
            parameters: params,
        }
    }
    vec![
        tool(
            SCREENSHOT,
            "截取屏幕并作为图片返回给你查看。这是电脑控制的第一步：**先截图看清界面，再决定点哪里**，\
             不要凭猜测点击坐标。\n\
             返回的 region 是该图覆盖的屏幕矩形（绝对物理像素），把看图坐标换算成屏幕坐标：\
             x = region[0] + px / scale，y = region[1] + py / scale。（scale 为缩放比，通常 1.0。）\n\
             全屏会被等比缩到 1600 像素宽以内以控制体积；要看细节时用 region 只抓局部（推荐做法）。\n\
             坐标是 DPI 感知后的物理像素，与多显示器设置一致。",
            json!({
                "type": "object",
                "properties": {
                    "monitor": {"type": "integer", "description": "显示器索引（0 起；省略 = 拼合全部显示器）。可用 computer_screens 查询"},
                    "region": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "只截取某区域 [left, top, right, bottom]（相对所选显示器左上角，物理像素；省略 = 该显示器全屏）"
                    }
                }
            }),
        ),
        tool(
            SCREENS,
            "列出所有显示器的索引、分辨率与包围盒（绝对物理像素），用于多屏时确定该截哪块屏。",
            json!({"type": "object", "properties": {}}),
        ),
        tool(
            WINDOWS,
            "列出当前所有可见顶层窗口（标题、句柄、进程、位置、是否最小化）。\
             用于「找到目标窗口 → computer_focus 聚焦 → 再截图/点击」。已排除本进程自身窗口。",
            json!({"type": "object", "properties": {}}),
        ),
        tool(
            FOCUS,
            "把指定窗口提到前台（最小化时先还原），使其获得键盘焦点。\
             `handle` 取自 computer_windows 的返回值。\
             若失败通常是因为 Windows 的前台窗口限制：可先用 computer_click 点一下该窗口的标题栏或\
             可见区域再重试。",
            json!({
                "type": "object",
                "properties": {
                    "handle": {"type": "string", "description": "窗口句柄（computer_windows 返回的 handle）"}
                },
                "required": ["handle"]
            }),
        ),
        tool(
            CLICK,
            "在指定屏幕坐标点击鼠标。坐标是**绝对物理像素**（与 computer_screenshot 返回的 region 同一坐标系）。\
             调用前应先截图确认目标位置；点击后建议再截一次图确认结果。",
            json!({
                "type": "object",
                "properties": {
                    "x": {"type": "integer", "description": "屏幕绝对 X（物理像素）"},
                    "y": {"type": "integer", "description": "屏幕绝对 Y（物理像素）"},
                    "button": {"type": "string", "enum": ["left", "right", "middle"], "description": "按键，默认 left"},
                    "clicks": {"type": "integer", "description": "点击次数：1 单击（默认）/ 2 双击 / 3 三击"}
                },
                "required": ["x", "y"]
            }),
        ),
        tool(
            MOVE,
            "把鼠标移动到指定屏幕坐标但不点击（用于触发悬停菜单/提示）。坐标同 computer_click。",
            json!({
                "type": "object",
                "properties": {
                    "x": {"type": "integer", "description": "屏幕绝对 X（物理像素）"},
                    "y": {"type": "integer", "description": "屏幕绝对 Y（物理像素）"}
                },
                "required": ["x", "y"]
            }),
        ),
        tool(
            DRAG,
            "按住鼠标从 (x1,y1) 拖动到 (x2,y2)（如拖动滑块、框选、移动窗口）。\
             内部会分步移动以让目标程序识别为拖拽；坐标同 computer_click。",
            json!({
                "type": "object",
                "properties": {
                    "x1": {"type": "integer", "description": "起点屏幕绝对 X"},
                    "y1": {"type": "integer", "description": "起点屏幕绝对 Y"},
                    "x2": {"type": "integer", "description": "终点屏幕绝对 X"},
                    "y2": {"type": "integer", "description": "终点屏幕绝对 Y"},
                    "button": {"type": "string", "enum": ["left", "right", "middle"], "description": "按键，默认 left"},
                    "steps": {"type": "integer", "description": "中间步数，默认 12（范围 2..60）"}
                },
                "required": ["x1", "y1", "x2", "y2"]
            }),
        ),
        tool(
            SCROLL,
            "滚动鼠标滚轮。**滚动作用于光标下的窗口**，所以要滚某个面板时先给出该面板内的 x/y。",
            json!({
                "type": "object",
                "properties": {
                    "delta": {"type": "integer", "description": "滚动格数：正数向上、负数向下（如 -5 = 向下 5 格）"},
                    "x": {"type": "integer", "description": "可选：先把鼠标移到该 X（相对该窗口内的位置）"},
                    "y": {"type": "integer", "description": "可选：先把鼠标移到该 Y"}
                },
                "required": ["delta"]
            }),
        ),
        tool(
            KEYS,
            "发送按键或组合键。格式：`ctrl+c`、`alt+tab`、`enter`、`f5`、`escape`。\
             修饰键只能是 ctrl / shift / alt / win；主键可用字母、数字、常用功能键名。\
             只发一个按键组合，多个按键请多次调用。",
            json!({
                "type": "object",
                "properties": {
                    "keys": {"type": "string", "description": "按键组合，如 \"ctrl+shift+s\"、\"enter\"、\"win+d\""}
                },
                "required": ["keys"]
            }),
        ),
        tool(
            TYPE_TEXT,
            "在当前焦点处输入文本（支持中文等非 ASCII 字符，可含换行）。\
             输入前请确保目标输入框已获得焦点（可先 computer_click 点它）。",
            json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "要输入的文本（上限 2000 字符）"}
                },
                "required": ["text"]
            }),
        ),
        tool(
            CLIPBOARD,
            "读取剪贴板中的文本内容（仅文本；图片/文件等格式会明确报不支持）。",
            json!({"type": "object", "properties": {}}),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 工具名清单、定义与分发必须三方一致：漏注册会让模型拿到「未知的电脑控制工具」。
    #[test]
    fn 定义与分发覆盖全部工具名() {
        let defs = defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names, TOOL_NAMES,
            "defs() 的名称与顺序必须与 TOOL_NAMES 完全一致"
        );
        for n in TOOL_NAMES {
            assert!(is_computer_tool(n), "{n} 应被判定为电脑控制工具");
        }
        assert!(!is_computer_tool("read_file"), "非本工具集不得误判");
        assert!(!is_computer_tool("computer_screenshot_x"));
    }

    /// 门控前提：工具描述必须写清坐标口径与「先截图再点击」，否则模型必然凭猜点击。
    #[test]
    fn 描述含坐标口径与先截图纪律() {
        let defs = defs();
        let shot = defs
            .iter()
            .find(|d| d.name == SCREENSHOT)
            .expect("应有 screenshot 定义");
        assert!(
            shot.description.contains("region"),
            "截图描述必须说明 region 的换算作用"
        );
        assert!(
            shot.description.contains("先截图"),
            "截图描述必须要求先截图再点击"
        );
        let click = defs.iter().find(|d| d.name == CLICK).unwrap();
        assert!(
            click.description.contains("绝对物理像素"),
            "点击必须写明坐标系（否则模型猜相对/绝对）"
        );
    }

    /// 未声明区域/显示器时 region 解析为 None，且非法输入被拒绝而非静默忽略。
    #[test]
    fn region参数解析() {
        assert_eq!(parse_region(&json!({})).unwrap(), None);
        assert_eq!(parse_region(&json!({"region": null})).unwrap(), None);
        assert_eq!(
            parse_region(&json!({"region": [0, 0, 100, 200]})).unwrap(),
            Some([0, 0, 100, 200])
        );
        // 数量不对
        assert!(parse_region(&json!({"region": [1, 2, 3]})).is_err());
        // 类型不对
        assert!(parse_region(&json!({"region": ["a", 1, 2, 3]})).is_err());
        // 非数组
        assert!(parse_region(&json!({"region": "0,0,10,10"})).is_err());
    }

    /// 按键参数解析：缺省左键，非法值必须报错（静默回落左键会让「右键菜单」变成左键点击）。
    #[test]
    fn button参数解析() {
        assert_eq!(parse_button(&json!({})).unwrap(), MouseButton::Left);
        assert_eq!(
            parse_button(&json!({"button": "right"})).unwrap(),
            MouseButton::Right
        );
        assert_eq!(
            parse_button(&json!({"button": "Middle"})).unwrap(),
            MouseButton::Middle
        );
        let err = parse_button(&json!({"button": "secondary"})).unwrap_err();
        assert!(
            err.error.unwrap_or_default().contains("未知按键"),
            "非法按键应报告可选值"
        );
    }

    /// 缺参数必须给出「缺哪个」的可读错误，不得泛化成执行失败。
    #[test]
    fn 缺参数报错指明字段() {
        assert!(req_i64(&json!({}), "x").is_err());
        assert!(req_i64(&json!({"x": "1"}), "x").is_err());
        assert_eq!(req_i64(&json!({"x": -5}), "x").unwrap(), -5);
    }

    /// 门控：**不支持图片输入的模型调用截图必须被拒绝**，且错误文案要指出解决方向
    /// （改用支持图片的模型）。这是「只对支持图像的模型生效」在运行期的第二道保险。
    #[tokio::test]
    async fn 非图像模型调用截图被拒绝() {
        let ctx = ToolContext::new(".", false);
        let r = dispatch(SCREENSHOT, &json!({}), &ctx).await;
        assert!(!r.ok, "vision=false 不得截图: {r:?}");
        let err = r.error.unwrap_or_default();
        assert!(err.contains("不支持图片输入"), "应说明原因: {err}");
        assert!(
            err.contains("支持图片输入") && err.contains("模型"),
            "应给出可操作方向（换模型）: {err}"
        );
        assert!(r.images.is_empty(), "拒绝时不得携带图片数据");
    }

    /// 文本类工具在无桌面环境下必须**先**给出环境说明，而不是抛出难以归因的系统错误。
    /// （本测试不依赖真实桌面：无论有无桌面，都不应 panic，且失败时文案必须含原因。）
    #[tokio::test]
    async fn 无桌面时报可读原因且不panic() {
        let ctx = ToolContext::new(".", true);
        let r = dispatch(CLICK, &json!({"x": 1, "y": 1}), &ctx).await;
        // 有桌面时可能成功；无桌面时必须失败且带说明——两种结局都不得 panic
        if !r.ok {
            let msg = format!("{:?}", r.error);
            assert!(
                msg.contains("桌面") || msg.contains("系统调用"),
                "失败必须给出可读原因: {msg}"
            );
        }
    }

    /// 滚动参数校验：0 与超大值都要被拒绝（0 是无操作，超大值会长时间占用事件队列）。
    #[tokio::test]
    async fn 滚动参数越界被拒绝() {
        let ctx = ToolContext::new(".", true);
        let r = dispatch(SCROLL, &json!({"delta": 0}), &ctx).await;
        assert!(
            !r.ok && r.error.as_deref().unwrap_or("").contains("不能为 0"),
            "{r:?}"
        );
        let r2 = dispatch(SCROLL, &json!({"delta": 1000}), &ctx).await;
        assert!(
            !r2.ok && r2.error.as_deref().unwrap_or("").contains("上限"),
            "{r2:?}"
        );
    }

    /// 拖拽步数越界必须被拒绝：步数 1 会让多数程序识别不到拖拽（静默无效最难排查）。
    #[tokio::test]
    async fn 拖拽步数越界被拒绝() {
        let ctx = ToolContext::new(".", true);
        let r = dispatch(
            DRAG,
            &json!({"x1": 0, "y1": 0, "x2": 10, "y2": 10, "steps": 1}),
            &ctx,
        )
        .await;
        assert!(
            !r.ok && r.error.as_deref().unwrap_or("").contains("steps"),
            "{r:?}"
        );
    }

    /// 输入文本长度上限：超长文本逐字符 SendInput 会长时间阻塞 agent 循环。
    #[tokio::test]
    async fn 输入文本超长被拒绝() {
        let long = "a".repeat(2001);
        let ctx = ToolContext::new(".", true);
        let r = dispatch(TYPE_TEXT, &json!({"text": long}), &ctx).await;
        assert!(
            !r.ok && r.error.as_deref().unwrap_or("").contains("过长"),
            "{r:?}"
        );
    }

    /// 空文本必须拒绝：SendInput 空输入会静默成功，模型会误以为「输入了但界面没反应」。
    #[tokio::test]
    async fn 空文本被拒绝() {
        let ctx = ToolContext::new(".", true);
        let r = dispatch(TYPE_TEXT, &json!({"text": ""}), &ctx).await;
        assert!(
            !r.ok && r.error.as_deref().unwrap_or("").contains("不能为空"),
            "{r:?}"
        );
    }

    /// 未知工具名走统一错误出口（分发漏改时的可见兜底）。
    #[tokio::test]
    async fn 未知工具名报错() {
        let ctx = ToolContext::new(".", true);
        let r = dispatch("computer_nope", &json!({}), &ctx).await;
        assert!(
            !r.ok
                && r.error
                    .as_deref()
                    .unwrap_or("")
                    .contains("未知的电脑控制工具")
        );
    }
}
