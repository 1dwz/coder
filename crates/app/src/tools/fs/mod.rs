//! 文件操作工具：read_file / write_file / edit_file / list_dir。
//! 路径解析（[`resolve_path`]）不做限制：相对路径基于 cwd 解析，绝对路径直接使用。

use std::path::{Path, PathBuf};

use crate::contracts::{ExecuteResponse, ToolDef};
use serde_json::json;

use super::ToolContext;
use crate::platform::encoding;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "read_file".into(),
            description: "读取文本文件内容。自动检测并转换编码（UTF-8/UTF-16/UTF-32/GBK/Big5/Shift_JIS 等统一转为 UTF-8），并统一换行符为 LF。\n\
             参数：path 必填；start_line / end_line 可选（**1 起、双端包含**）只要文件某几行。\n\
             输出：内容为解码后的文本；encoding 为检测到的原始编码；bom 为 BOM 标记（如有）。\n\
             • 看大文件的**某一段**（函数 / 报错上下文 / 某个 test）请直接用 start_line + end_line——这是内置能力，\
               不要用 run_command 跑 `Get-Content` + 索引循环去切片（切片不中时还要反复重试，且 PowerShell 的引号/`$` 插值会报错）。\n\
             • 不传行范围时只返回前 256KB（上下文保护），尾部会给出「已读到第几行」与续读该用的 start_line 值，\
               而不是让你去 shell 里切。\n\
             • 不知道内容在哪先用 search_code（返回文件:行号），再拿行号过来读这一段。"
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "文件路径：相对工作目录的路径或任意绝对路径"},
                    "start_line": {"type": "integer", "description": "起始行号（1 起，包含）。省略则从第 1 行开始"},
                    "end_line": {"type": "integer", "description": "结束行号（包含）。省略则到文件末尾，且受 256KB 上限约束"}
                },
                "required": ["path"]
            }),
        },
        ToolDef {
            name: "write_file".into(),
            description: format!(
                "写入文本文件（自动创建父目录，覆盖已有内容）。内容上限 {}MB——超限会被拒绝，\
                 需要更大输出时请分段落盘（先 write_file 再 edit_file 追加）或交给 run_command 生成。",
                MAX_WRITE_BYTES / (1024 * 1024)
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "文件路径：相对工作目录的路径或任意绝对路径"},
                    "content": {"type": "string", "description": "要写入的内容"}
                },
                "required": ["path", "content"]
            }),
        },
        ToolDef {
            name: "list_dir".into(),
            description: format!(
                "列出目录内容。输出：每行一个 JSON 对象，为 {{\"name\":文件名,\"type\":\"dir\"|\"file\"|\"link\"|\"?\",\"size\":字节数}}——目录 size 为 0，空文件 size 也为 0 但 type=file 可区分；符号链接/目录联接 type=link 并附 target（目标类型，悬空为 \"?\"）与目标 size；\n\
                 空目录返回 (空目录)；路径省略时默认列出当前工作目录。\n\
                 上限：一次最多列 {MAX_ENTRIES} 项、输出 {OUT_KB}KB、最多扫描 {MAX_SCAN_ENTRIES} 项；触到时尾部会写出「共见 N 项 / 已列出 M 项」，\
                 继续看请用 path 指定子目录。传的是**文件**时会报错并提示改用 read_file（不会当成权限问题）。",
                OUT_KB = MAX_OUTPUT_BYTES / 1024
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "目录路径：相对工作目录的路径（默认 .）或任意绝对路径"}
                }
            }),
        },
    ]
}

/// `read_file` 单次返回的**正文上限**（字节）。
///
/// 原本无上限：一次 `read_file` 可把数百 MB 的文件整段塞进工具结果 → 落库（DB 暴涨）
/// 并进入后续每轮 LLM 请求（上下文被一条结果挤爆）。项目对其它注入路径都有同类上限
/// （`@引用` 单文件 100KB / 规则单条 64KB / 技能正文 30KB），只读工具本身不该是例外。
///
/// 超限时**不是**把模型推向 shell：旧描述写「需要片段请用 run_command（grep/sed）定向读取」，
/// 后果就是用户看到的「AI 总是用 `Get-Content` + 索引循环去切片」。现在由 `start_line` /
/// `end_line` 自己接住（见 [`encoding::read_text_file_lines`]），截断提示也只指向这两个参数。
///
/// 它同时是**内存上界**：读取走 [`encoding::read_text_file_bounded`]，只读这么多字节，
/// 不再全量读盘（旧实现为看 12 字节魔数先全量读一次，实测 512MB 文件 ~1GB 瞬时分配）。
///
/// # 它是统一预算的**有意例外**（别当 bug 修）
///
/// 单条工具结果的统一预算是 **2000 行 / 50 KiB**（`tools::spill`），本上限是它的 5 倍。
/// 理由：`read_file` 是主读文件入口，用户要的常常是「这一个中等文件读完」；而它**自带续读**
/// （截断文案给出 `start_line` / `end_line`），裁到 50 KiB 只会让每次读都得续读两三轮。
/// 代价是这条结果能占 256 KiB 上下文——这是被接受的价格，不是遗漏。
///
/// 「例外幅度」由 `fs::tests::读文件上限与统一预算的比例被钉住` 守：改这里的数字会让它红，
/// 逼人显式确认「这次是有意放宽，而不是手滑多打一个 0」。
pub const MAX_READ_BYTES: usize = 256 * 1024;

/// 截断已由 [`encoding::read_text_file_bounded`] 在**字节层面**完成（只读了前 `MAX_READ_BYTES`），
/// 本函数只负责把「原文多大、只给了多少」说清楚。
///
/// `total_bytes` 取自 `metadata`，因此即便只读前缀也能报出真实大小；
/// `truncated` 由调用方给出（而不是拿 `text.len()` 与上限比）——多字节编码下
/// 解码后的字符数本就不等于字节数，用长度对比会把「正好读完的 UTF-16 文件」误判成截断。
///
/// 结尾建议必须是**内置参数**（`start_line` / `search_code`）而不是 `run_command`：
/// 工具描述就是模型的行动手册，写「用 shell 切片段」就会真的长出满屏
/// `Get-Content` + 索引循环（用户报的原始现象）。
///
/// # 末行不完整时续读必须从**那一行**开始（2026-11-17 实测缺陷）
///
/// 截断是按**字节**切的，所以最后一行常常是半截。旧实现把它算作「已交付的一整行」，
/// 建议 `start_line = 行数 + 1` —— 那半行的后半截因此**永久读不到**：按建议续读得到的是
/// 下一行，而没有任何一处提示「这里少了一段」。无换行的大文件是极端形态：全文算 1 行，
/// 建议 `start_line=2`，再读只会得到「已超出文件末尾」，256 KiB 之后的内容一条路都没有。
///
/// 现在分两档：末行完整（`text` 以 `\n` 结尾）→ 从下一行续读，与旧文案一致；
/// 末行被切 → 续读**从那一行重新开始**，并明说该行不完整、以重读的那份为准。
fn truncate_read_text(text: String, total_bytes: usize, truncated: bool) -> String {
    if !truncated {
        return text;
    }
    // 完整行数：末尾换行不额外算一行空行（与行范围读取同一口径）。
    let newlines = text.matches('\n').count();
    let (delivered, resume, tail_note) = if text.ends_with('\n') {
        (format!("前 {newlines} 行"), newlines + 1, String::new())
    } else {
        // 最后一个换行之后还有内容 = 末行被字节上限切断。
        let partial = newlines + 1;
        (
            format!("前 {newlines} 个完整行，以及第 {partial} 行的开头（**该行不完整**）"),
            partial,
            format!(
                "；注意第 {partial} 行是重新给出的整行，请以这次的结果为准（上文的末行只是残段）"
            ),
        )
    };
    format!(
        "{text}\n\n……（已截断：仅返回前 {MAX_READ_BYTES} 字节，即{delivered}；\
         全文共 {total_bytes} 字节。接着读请再调一次本工具并给 start_line={resume}{tail_note}，\
         可配 end_line 限定结束行；找具体位置用 search_code。）"
    )
}

/// 路径解析：相对路径基于 cwd，绝对路径原样使用（不做限制）。
/// Windows 根相对路径（如 \etc\hosts）挂到 cwd 所在盘符。
pub fn resolve_path(cwd: &Path, p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else if path.has_root() {
        match cwd.components().next() {
            Some(std::path::Component::Prefix(prefix)) => {
                let mut out = PathBuf::from(prefix.as_os_str());
                out.push(path);
                out
            }
            _ => path.to_path_buf(),
        }
    } else {
        cwd.join(path)
    }
}

/// 图片扩展名 → MIME（read_file 识别图片文件的扩展名兜底）。
fn image_mime_by_ext(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

/// 按魔数（文件头）判定图片 MIME——比扩展名更可靠（扩展名可缺失/错误）。
/// 返回 None 表示不是已识别的图片格式。
fn image_mime_by_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 2 && bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    None
}

/// `read_file` 读图片的体积上限：8 MiB。
///
/// 数值与用户上传侧的 `routes::chat::MAX_CHAT_IMAGE_BYTES` 同口径（那边是 8 MiB）；
/// 两处若分叉就是一类悄悄放行的口子，改一处必须对一眼另一处。
///
/// 为何必须有（2026-12 审查 P2）：工具层别的生产者都有上限（文本 256 KiB、写入 2 MiB、
/// 命令 8 MiB），只有图片这一路裸奔——`std::fs::read` 全量读盘再 base64 编码 ≈ 2.3× 文件
/// 大小进内存，同一份 base64 还会落进 `messages.images`（`prune_tool_images` 只按**条数**
/// 收敛，不看体积），并作为多模态输入进下一次请求。一张 40 MB 的 BMP 就是 ≈93 MB 瞬时占用。
pub const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

/// read_file 的图片读取路径：魔数优先、扩展名兜底判定为图片后：
/// - 模型支持图片（vision=true）→ 返回说明文本 + 图片数据（base64，供上层作为图片投喂模型）；
/// - 模型不支持图片（vision=false）→ 返回明确错误，提示当前模型不支持图片输入。
pub fn read_image_file(full: &Path, vision: bool) -> ExecuteResponse {
    // **体积与能力判定都必须在读盘之前**（2026-12 审查 P2）：旧实现先 `std::fs::read` 全量
    // 读入并 base64 编码，再判 `!vision`——不支持图片的模型读一张 40 MB 的图，会先把 ≈93 MB
    // 搬进内存再告诉用户「我看不了图」。
    let size = match std::fs::metadata(full) {
        Ok(m) => m.len(),
        Err(e) => {
            return ExecuteResponse::err(format!(
                "读取图片失败: {}（{e}）。若是「拒绝访问」请确认它不是目录、且当前账户可读。",
                full.display()
            ))
        }
    };
    if !vision {
        // 这里只能用扩展名推 mime（魔数还没读，也不应该为了报一句错去读）：
        // 文案的重点是「当前模型不支持」，路径与字节数已经足够定位。
        let mime = image_mime_by_ext(full).unwrap_or("application/octet-stream");
        return ExecuteResponse::err(format!(
            "当前模型不支持图片输入，无法读取图片文件: {}（{}，{} 字节）。\
             请改用支持图片输入的模型，或提供文本形式的描述。",
            full.display(),
            mime,
            size
        ));
    }
    if size > MAX_IMAGE_BYTES {
        return ExecuteResponse::err(format!(
            "图片过大（{size} 字节，上限 {MAX_IMAGE_BYTES} 字节）：{}。\
             请先缩小或裁剪后再读；如果只需要其中的文字，改用 OCR/识别命令并把**文本结果**读回来。",
            full.display()
        ));
    }
    let bytes = match std::fs::read(full) {
        Ok(b) => b,
        // 必须带路径：裸 IO 错误在 Windows 上常只有 `拒绝访问 (os error 5)` /
        // `系统找不到指定的文件 (os error 2)`，模型不知道是哪个文件——而同一个
        // 错误码既可能是权限、也可能是目录或路径拼错。带上路径它才诊断得了。
        Err(e) => {
            return ExecuteResponse::err(format!(
                "读取图片失败: {}（{e}）。若是「拒绝访问」请确认它不是目录、且当前账户可读。",
                full.display()
            ))
        }
    };
    let mime = image_mime_by_magic(&bytes)
        .or_else(|| image_mime_by_ext(full))
        .unwrap_or("application/octet-stream");
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mut resp = ExecuteResponse::ok(format!(
        "已读取图片文件: {}（{}，{} 字节）。图片已作为多模态输入附在随后的消息中。",
        full.display(),
        mime,
        bytes.len()
    ));
    resp.images = vec![crate::contracts::ImagePart {
        mime: mime.to_string(),
        data,
    }];
    resp
}

/// 判定「这是图片」所需的文件头字节数。
///
/// 取 12：最长的一个魔数判据是 WebP 的 `RIFF????WEBP`（需要 `bytes[8..12]`），
/// 再多读没有意义。旧实现为做这件事调用 `std::fs::read(&full)` **整份读盘**——
/// 读一张 4 GB 的镜像/视频就瞬时分配 4 GB（实测 512 MB 文件两次全量读合计 ~1 GB），
/// 而它只是想看前 12 个字节。
const MAGIC_PEEK_BYTES: usize = 12;

/// 只读文件头 `MAGIC_PEEK_BYTES` 字节用于魔数判定；文件比这短就返回实际读到的。
/// 打不开（不存在/无权限）时返回 `None`，由调用方走常规文本路径给出可读错误。
fn peek_head(path: &Path) -> Option<Vec<u8>> {
    // 与 `error::read_text_file_bounded` 共用同一条「有界前缀读」循环。
    crate::platform::encoding::read_head(path, MAGIC_PEEK_BYTES)
        .ok()
        .map(|(head, _total)| head)
}

/// 解析行号参数：缺省 → `None`；整数或纯数字字符串 → `Some(n)`；其它 → `Err`。
///
/// 为什么吃字符串：模型实际会写出 `"start_line": "820"`（JSON 里把数字当成字串），
/// 而「静默当成未传」会给出【全文前缀】而不是报错——模型以为它按行读了，
/// 错误会一直传到下游的 `edit_file`。报错比降级便宜。
fn parse_line_no(name: &str, v: Option<&serde_json::Value>) -> Result<Option<i64>, String> {
    let Some(v) = v else {
        return Ok(None);
    };
    if let Some(n) = v.as_i64() {
        return Ok(Some(n));
    }
    if let Some(s) = v.as_str().map(str::trim) {
        if let Ok(n) = s.parse::<i64>() {
            return Ok(Some(n));
        }
    }
    Err(format!(
        "{name} 必须是整数（行号从 1 起、包含边界），实际收到: {v}"
    ))
}

pub async fn read_file(ctx: &ToolContext, args: &serde_json::Value) -> ExecuteResponse {
    let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 path 参数");
    };
    // 行范围：1 起、双端包含。非法值（0 / 负数 / end < start / 非整数）一律**报错**，
    // 不静默当成未传：静默降级会让模型以为「按行读了」而实际拿到全文前缀。
    let start_raw = match parse_line_no("start_line", args.get("start_line")) {
        Ok(v) => v,
        Err(e) => return ExecuteResponse::err(e),
    };
    let end_raw = match parse_line_no("end_line", args.get("end_line")) {
        Ok(v) => v,
        Err(e) => return ExecuteResponse::err(e),
    };
    let start_line = start_raw.unwrap_or(1);
    if start_line < 1 {
        return ExecuteResponse::err(format!(
            "start_line 必须 ≥ 1（行号从 1 起），实际: {start_line}"
        ));
    }
    if let Some(e) = end_raw {
        if e < start_line {
            return ExecuteResponse::err(format!(
                "end_line({e}) 不得小于 start_line({start_line})：要读到末尾就删掉 end_line，\
                 否则把 start_line 改小。"
            ));
        }
    }
    let full = resolve_path(ctx.cwd(), path);
    // **整条读路径的同步 IO 都进阻塞线程池**（判目录 / peek 魔数 / 读图 / 行范围 / 全文）：
    // 网络盘、休眠盘上一次 stat/read 可达数秒，跑在 Tokio worker 上会让同进程的 SSE 推送与
    // 其它 run 的流式落库一起排队。行范围那条早已在池里，但最常用的整份读取与判类型漏了。
    let full2 = full.clone();
    let path2 = path.to_string();
    let start = start_line as usize;
    let end = end_raw.map(|e| e as usize);
    let vision = ctx.vision;
    match tokio::task::spawn_blocking(move || {
        // 类型错配必须说清「这是目录」，不能落到 open() 的 `拒绝访问 (os error 5)`：
        // 那条 IO 错误读起来是「权限问题」（Windows 上打开目录就是这样失败的），
        // 于是调用方会去查权限、改路径，而不是换成 list_dir。实测两次（2026-10-28）：
        // `read_file crates/app/src/tools` 与 `edit_file .tmp/.../empty` 都只回 os error 5。
        if full2.is_dir() {
            return ExecuteResponse::err(format!(
                "{path2} 是目录，不是文件：用 list_dir 看它下面有什么，再用 read_file 读具体文件"
            ));
        }
        // 图片文件：走多模态读取路径（魔数优先、扩展名兜底）；vision 由 ToolContext 带外传入
        // （不再从 args 读 `_vision`——那是旧实现把进程级能力伪装成调用参数的遗留，见 ToolContext 文档）。
        //
        // 只看文件头，**不做全量读**：见 `MAGIC_PEEK_BYTES`。扩展名命中时仍需读全量（那是真要把
        // 图片交给模型），但那种情况本来就只有图片，不会把 GB 级文本拖进来。
        if peek_head(&full2).is_some_and(|head| image_mime_by_magic(&head).is_some())
            || image_mime_by_ext(&full2).is_some()
        {
            if start != 1 || end.is_some() {
                return ExecuteResponse::err(format!(
                    "图片文件不是文本，不支持按行读取: {}",
                    full2.display()
                ));
            }
            return read_image_file(&full2, vision);
        }
        // 请求了行范围 → 走行范围读取（内存/扫描都有界，不附 256KB 全文截断说明）。
        if start != 1 || end.is_some() {
            return read_line_range(&full2, &path2, start, end);
        }
        match encoding::read_text_file_bounded(&full2, MAX_READ_BYTES) {
            Ok(r) => {
                // 二进制文件（含 NUL）拒绝按文本读取——与 edit.rs / rules.rs / identity.rs 同一口径，
                // 否则模型拿到的是一堆乱码文本，误以为解码成功（文件实际是二进制）。
                if r.text.contains('\0') {
                    return ExecuteResponse::err(format!(
                        "看起来是二进制文件（内容含 NUL 字节），无法按文本读取: {}",
                        full2.display()
                    ));
                }
                let mut resp = ExecuteResponse::ok(truncate_read_text(
                    r.text,
                    r.total_bytes as usize,
                    r.truncated,
                ));
                resp.encoding = Some(r.encoding);
                if !r.bom.is_empty() {
                    resp.bom = Some(r.bom);
                }
                resp
            }
            // 带路径：裸 IO 错误只报错误码，模型分不清是哪个文件出了什么事。
            Err(e) => ExecuteResponse::err(format!("读取失败: {}（{e}）", full2.display())),
        }
    })
    .await
    {
        Ok(resp) => resp,
        // `JoinError` 必须单独报（同 `search.rs` 的口径）：压成「读取失败」会让模型
        // 去重试一个永远失败的文件，而真正的原因是后台线程 panic 或被取消。
        Err(e) => ExecuteResponse::err(format!(
            "读取文件时后台任务失败: {e}（文件: {}）",
            full.display()
        )),
    }
}

/// 行范围读取结果的渲染宽度：行号右对齐到此位数（与 `cat -n` / `grep -n` 同形，
/// 模型一看就知道「这是带行号的源码窗口」而不是正文）。
const LINE_NO_WIDTH: usize = 5;

/// 把 `(行号, 正文)` 渲染成 `行号\t正文`，并在开头说明本次范围与全文规模。
///
/// 开头那句必须说清**行号语义**与「全文共多少行」：否则模型会把行号当正文的一部分，
/// 并在下次 `edit_file` 时把 `123\t` 前缀一起塞进 `old_string`。
fn render_lines(
    lines: &[(usize, String)],
    start_line: usize,
    end_line: Option<usize>,
    total_lines: Option<usize>,
    total_bytes: u64,
) -> String {
    let range = match end_line {
        Some(e) => format!("{start_line}-{e}"),
        None => format!("{start_line}-"),
    };
    // 行数口径只有一个来源：已逐行读到末尾才报「全文共 N 行」；否则必须报**字节数**，
    // 并明说「未读到末尾、不知道还有多少行」。把「未读完」写成「全文共 N 行」
    // 会让模型误判文件就到这里，从而漏掉后面的同名函数。
    let mut out = match total_lines {
        Some(t) => format!(
            "[行 {range}，全文共 {t} 行；行号仅供定位，edit_file 的 old_string 不要带上行号与制表符]\n"
        ),
        None => format!(
            "[行 {range}，全文共 {total_bytes} 字节但未读到末尾（因此总行数未知）；\
             行号仅供定位，old_string 不要带上行号与制表符]\n"
        ),
    };
    // **输出预算也要算上行号前缀**（2026-12 对抗审查第十七轮 P3）：`MAX_READ_BYTES`
    // 约束的是**交出去的字节**，而旧实现只在读侧按它截正文——13 万行、每行一个字符的文件，
    // 正文 128KiB 达标，加上「5 位行号 + 制表符」就变成约 1MB，两层截断都放行。
    // 声明 256KiB 却交 1MB，等于把「有界」这句话作废。
    for (shown, (no, text)) in lines.iter().enumerate() {
        let line = format!("{no:>LINE_NO_WIDTH$}\t{text}\n");
        if out.len() + line.len() > MAX_READ_BYTES && shown > 0 {
            // 至少要交出一行：否则「预算比一行还小」时会返回空正文，
            // 那比超出预算更让人无从下手。
            let rest = lines.len() - shown;
            out.push_str(&format!(
                "…（已到单次读取的字节上限 {MAX_READ_BYTES} 字节，剩余 {rest} 行未显示；\
                 用 start_line 从这里续读）\n"
            ));
            break;
        }
        out.push_str(&line);
    }
    out
}

/// 按行范围读取并包装成工具响应。
fn read_line_range(
    full: &Path,
    path: &str,
    start_line: usize,
    end_line: Option<usize>,
) -> ExecuteResponse {
    match encoding::read_text_file_lines(full, start_line, end_line, MAX_READ_BYTES) {
        Ok(r) => {
            if r.binary {
                return ExecuteResponse::err(format!(
                    "看起来是二进制文件（内容含 NUL 字节），无法按文本读取: {}",
                    full.display()
                ));
            }
            if r.lines.is_empty() && r.scan_limited {
                // 一行也没拿到，而且是因为**没扫到那里**。必须说清「不是那里没内容」，
                // 否则模型会把空结果当成「该函数不存在」而转去改写法。
                return ExecuteResponse::err(format!(
                    "start_line={start_line} 超出单次扫描上限（{} MiB 顺序扫描）: {}。\
                     先用 search_code 定位行号（它逐文件扫描，不受这个上限约束），再按行读。",
                    encoding::LINE_SCAN_LIMIT_BYTES / (1024 * 1024),
                    full.display()
                ));
            }
            if r.lines.is_empty() {
                // 范围内一行也没有。**三种成因必须分开说**，否则模型不知道该往前、往后，
                // 还是「这一行太长、得换一种读法」。
                //
                // 第三种（`capped`）是 2026-11-17 实测补上的：单行本身超过
                // `MAX_READ_BYTES` 时（压缩包注释行、min.js、单行 CSV），行范围内的
                // 读取会**一行也放不进**字节预算，于是 `lines` 为空 + `capped=true`。
                // 旧代码不看 `capped`，落到下面的 `Some(t) =>`「区间内没有任何内容」——
                // 而内容明明在，只是这一次装不下。那是「读不到 ≠ 没有」的直接违反：
                // 模型会据此认定该行是空的，转而去改别的写法。
                if r.capped {
                    return ExecuteResponse::err(format!(
                        "第 {start_line} 行本身超过单次读取上限（{} KiB），本次一行也没能装下: {}。\
                         这不是「该行是空的」。改用 search_code 定位片段，\
                         或先用 run_command 做无换行的切片（例如 Get-Content -TotalCount / Select-Object）\
                         ——注意本工具的 start_line/end_line 按**行**计，切不动超长单行。",
                        MAX_READ_BYTES / 1024,
                        full.display()
                    ));
                }
                return ExecuteResponse::ok(match r.total_lines {
                    Some(t) if start_line > t => format!(
                        "{} 全文共 {t} 行；start_line={start_line} 已超出文件末尾（不是「内容为空」）。",
                        path
                    ),
                    Some(t) => format!(
                        "{} 第 {start_line}-{} 行区间内没有任何内容（全文共 {t} 行）。",
                        path,
                        end_line.unwrap_or(t)
                    ),
                    None => format!("{}：未读到该范围的任何内容。", path),
                });
            }
            let mut body =
                render_lines(&r.lines, start_line, end_line, r.total_lines, r.total_bytes);
            if r.capped {
                // 字节上限先到（而**不是**扫描上限）：范围里还有行，只是本次不给了。
                // 不说清这一点，模型会把「最后一行就是结尾」当成事实。
                //
                // 续读起点分两档（与整份读取的 `truncate_read_text` 同一口径，
                // 2026-11-17 实测补上）：最后一条是**残行**（被字节上限切断）时必须
                // 从**那一行**重读——`+1` 会永久跳过它的后半截。判据由产出方给出
                // （`LinesRead::last_line_partial`），不在这里猜：第一版用「长度接近
                // 上限」的启发式，`used` 已占掉预算时实测漏判。
                let resume = match (r.last_line_partial, r.lines.last()) {
                    (true, Some((n, _))) => *n,
                    (false, Some((n, _))) => n + 1,
                    _ => start_line,
                };
                body.push_str(&format!(
                    "\n[已达本次字节上限 {}KB，范围内还有未读出的行；继续读请下次传 start_line={resume}{}]",
                    MAX_READ_BYTES / 1024,
                    if r.last_line_partial {
                        "（该行是被截断的残行，重读会给出它的完整内容）"
                    } else {
                        ""
                    }
                ));
            }
            if r.scan_limited && !r.reached_end {
                // 已给出部分行但撞上了扫描上限：说清「后面还可能有的原因」，
                // 不能只留「字节上限」那句（那是另一种成因）。
                body.push_str(&format!(
                    "\n[已达单次扫描上限 {} MiB，后续行本次未读到]",
                    encoding::LINE_SCAN_LIMIT_BYTES / (1024 * 1024)
                ));
            }
            let mut resp = ExecuteResponse::ok(body);
            resp.encoding = Some(r.encoding);
            if !r.bom.is_empty() {
                resp.bom = Some(r.bom);
            }
            resp
        }
        // 带路径：裸 IO 错误只报错误码，模型分不清是哪个文件出了什么事。
        Err(e) => ExecuteResponse::err(format!("读取失败: {}（{e}）", full.display())),
    }
}

/// `write_file` 单次写入的**内容上限**（字节）。
///
/// 为何必须有：写入内容会经工具结果回填并落库（`messages`），再进入后续每轮 LLM 请求。
/// 这是唯一无上限的写入入口——一次写入几十 MB 会同时把 DB 与上下文顶穿（与只读侧的
/// `MAX_READ_BYTES` / 命令输出的 50KB 同属一类防护）。真正需要写入大文件时，
/// 用小段 `write_file` + `edit_file` 续写，或交给 `run_command` 脚本生成。
/// 取 2MB：足够容纳绝大多数源码文件与中等配置，却远低于会危害 DB/上下文的量级。
const MAX_WRITE_BYTES: usize = 2 * 1024 * 1024;

pub async fn write_file(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
    let (Some(path), Some(content)) = (
        args.get("path").and_then(|v| v.as_str()),
        args.get("content").and_then(|v| v.as_str()),
    ) else {
        return ExecuteResponse::err("缺少 path 或 content 参数");
    };
    // 上限校验在写盘前：拒绝时磁盘零改动，模型能直接看到原因并改用分段写入。
    if content.len() > MAX_WRITE_BYTES {
        return ExecuteResponse::err(format!(
            "内容过长（{} 字节，上限 {} 字节即 {}MB），已拒绝写入: {}\n\
             请改用分段写入：先 write_file 写入首段，再用 edit_file 追加后续内容；\
             或交给 run_command 用脚本生成大文件。",
            content.len(),
            MAX_WRITE_BYTES,
            MAX_WRITE_BYTES / (1024 * 1024),
            path
        ));
    }
    let full = resolve_path(cwd, path);
    if let Some(parent) = full.parent() {
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            return ExecuteResponse::err(format!(
                "创建父目录失败: {}（{e}）。检查路径里是否有已存在的同名文件、或当前账户能否在上级目录建目录。",
                parent.display()
            ));
        }
    }
    match crate::platform::text::write_atomic_async(&full, content.as_bytes()).await {
        Ok(_) => ExecuteResponse::ok(format!(
            "已写入 {}（{} 字节）",
            full.display(),
            content.len()
        )),
        Err(e) => ExecuteResponse::err(format!("写入失败: {e}")),
    }
}

/// 把一个目录项渲染成 `{name,type,size}` 的 JSON 对象（每行一个）。
///
/// 用 `symlink_metadata`（不跟随链接）先识别符号链接/目录联接（junction）：Windows 上两者
/// 的 `file_type().is_symlink()` 均为 true。若不识别，链接会被 `metadata`（跟随）解析成目标类型，
/// 目录联接被报成 `file`、悬空链接被报成 `file` 0 字节——与实际不符。链接统一标 `type:"link"`，
/// 并在能解析目标时额外给出 `target`（目标类型）与 `size`；悬空链接 `target:"?"`。
async fn entry_line(entry: &tokio::fs::DirEntry) -> serde_json::Value {
    let name = entry.file_name().to_string_lossy().to_string();
    // `symlink_metadata` 不跟随链接；`follow_metadata` 跟随（用于解析链接目标）。
    //
    // **用 `tokio::fs` 而不是 `std::fs`**（2026-12 审查 P2）：一次 `list_dir` 最多扫 4000 项，
    // 每项两次 stat——在网络盘上是 8000 次阻塞调用，而它们原本跑在 Tokio worker 线程上，
    // 同期同进程的 SSE 推送与其余 run 的落库一起排队。同目录只读的 `entry.metadata()`
    // 已经是异步版本，只有这两个链接分支漏了。
    let path = entry.path();
    let is_link = match tokio::fs::symlink_metadata(&path).await {
        Ok(m) => m.file_type().is_symlink(),
        Err(_) => false,
    };
    if is_link {
        let (target, size) = match tokio::fs::metadata(&path).await {
            Ok(m) if m.is_dir() => ("dir", 0),
            Ok(m) => ("file", m.len()),
            Err(_) => ("?", 0), // 悬空链接：目标不存在
        };
        return json!({ "name": name, "type": "link", "target": target, "size": size });
    }
    let (kind, size) = match entry.metadata().await {
        Ok(m) if m.is_dir() => ("dir".to_string(), 0),
        Ok(m) => ("file".to_string(), m.len()),
        Err(_) => ("?".to_string(), 0),
    };
    json!({ "name": name, "type": kind, "size": size })
}

/// 单次列出的**条数**上限。
///
/// 为什么必须有：`list_dir` 曾是唯一没有自身上限的目录读取工具（`search_code` 有
/// 条数与字节两条、`read_file` 有 256KB）。实测（2026-10-28）：300 项的目录全量返回且
/// 无任何提示；`target/debug/deps` 有 **7138** 项，按同一行格式算得 **620772 字节**，
/// 超过 agent 级 `MAX_TOOL_RESULT_BYTES`（512 KiB）后被那句通用文案截断——而那条文案
/// 建议「让该工具把结果写入文件后分段读取」，`list_dir` 根本没有这个能力。
///
/// 取 500：远超正常人要一眼扫完的目录规模，又远小于上下文预算。
const MAX_ENTRIES: usize = 500;

/// 单次**扫描**的目录项上限（内存上界）。
///
/// 与 [`MAX_ENTRIES`] 分工：条数上限决定「给模型多少」，本上限决定「一次最多读多少盘上的项」。
/// 没有它，一个千万级目录会先把 `Vec` 撑爆再谈排序与截断。取值与 `search_code` 的
/// `MAX_FILES_SCANNED` 一致（4000）。
const MAX_SCAN_ENTRIES: usize = 4000;

/// 输出**字节**上限（与 `search_code` 的 48KB 同量级）。
///
/// 为什么条数上限不够：单条长度无上界（长文件名 + 链接 target），500 条仍可能远超预算。
const MAX_OUTPUT_BYTES: usize = 48 * 1024;

pub async fn list_dir(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let full = resolve_path(cwd, rel);
    // 类型错配必须点名「这是文件」，不能落到 Windows 的 `目录名称无效 (os error 267)`：
    // 那句话读起来像「路径拼错了」，而调用方刚确认过路径存在（实测 2026-10-28：
    // `list_dir Cargo.toml` 只回 os error 267）。
    if full.is_file() {
        return ExecuteResponse::err(format!(
            "{rel} 是文件，不是目录：用 read_file 读它（可配 start_line / end_line 取某一段）"
        ));
    }
    let mut rd = match tokio::fs::read_dir(&full).await {
        Ok(rd) => rd,
        Err(e) => {
            return ExecuteResponse::err(format!(
                "列目录失败: {}（{e}）。若提示「拒绝访问」请确认它是目录、且当前账户可读。",
                full.display()
            ))
        }
    };
    let mut lines = Vec::new();
    let mut scan_capped = false;
    // **遍历中途的错误不能当成「读完了」**。
    //
    // 旧写法是 `while let Ok(Some(entry)) = rd.next_entry().await`：`Err` 直接结束循环，
    // 于是「读到一半出错」与「目录就读到这里」完全同形——`lines.is_empty()` 时还会返回
    // `(空目录)`，把一次读失败说成「这里什么都没有」。这与 `7x24服务器标准` 的
    // 「读不到 ≠ 0」是同一条纪律。
    //
    // 触发场景真实存在：网络盘/映射盘中途断开、遍历期间目录被并发删除或权限变更。
    // 此时正确行为是**把已读到的项照常给出，并明确报出「没读完」**——模型可以据此
    // 重试或换 path，而不是断定「目录是空的」。
    let mut read_err: Option<String> = None;
    loop {
        match rd.next_entry().await {
            Ok(Some(entry)) => {
                if lines.len() >= MAX_SCAN_ENTRIES {
                    scan_capped = true;
                    break;
                }
                lines.push(entry_line(&entry).await);
            }
            Ok(None) => break,
            Err(e) => {
                read_err = Some(e.to_string());
                break;
            }
        }
    }
    lines.sort_by(|a, b| {
        let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        an.cmp(bn)
    });
    let scanned = lines.len();
    if lines.is_empty() {
        // 一项都没读到：若这是遍历出错导致的，必须报错，**不能**说「空目录」。
        return match read_err {
            Some(e) => ExecuteResponse::err(format!(
                "列目录失败（读到 0 项时中断）：{e}\n\
                 这不代表目录是空的——可能是权限、网络盘断开或遍历期间目录被改动。\
                 可以重试一次，或换一个 path。"
            )),
            None => ExecuteResponse::ok("(空目录)"),
        };
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len().min(MAX_ENTRIES));
    let mut bytes = 0usize;
    let mut bytes_capped = false;
    for line in &lines {
        if out.len() >= MAX_ENTRIES {
            break;
        }
        let s = serde_json::to_string(line).unwrap_or_default();
        if bytes + s.len() + 1 > MAX_OUTPUT_BYTES {
            bytes_capped = true;
            break;
        }
        bytes += s.len() + 1;
        out.push(s);
    }
    let shown = out.len();
    // **恰好等于条数上限也算触到上限**（2026-11-20）：
    //
    // 旧实现只在 `shown < scanned` 时才提示条数。目录恰好有 `MAX_ENTRIES` 项时两个数相等，
    // 于是「就这么多」与「后面还有」逐字同形——而扫描上限（`MAX_SCAN_ENTRIES`）也是 4000/500 量级，
    // 真实目录很容易正好撞到整数边界。模型据此断定「目录只有这些」并漏掉后面的文件。
    // pi 的 `ls` 同为 500 条上限，但用的是 `results.length >= effectiveLimit` 判据并在
    // 命中时给出 `Use limit=1000 for more`（可执行的下一步）。
    let entry_capped = shown >= MAX_ENTRIES;
    let mut text = out.join("\n");
    // 截断必须**带数字报出来**（否则「目录就这么多」与「只给了这么多」不可区分）：
    // 三种上限分开说，因为调用方的下一步动作不同（前者换子目录，后者降低单次请求量）。
    let mut notes: Vec<String> = Vec::new();
    if entry_capped || bytes_capped || scan_capped {
        if entry_capped && !bytes_capped {
            // 续读必须是可执行的：给出具名字目录之外的具体动作（pi 同一口径）。
            notes.push(format!(
                "目录项达到单次上限 {MAX_ENTRIES}（已按名称排序列出前 {shown} 项）——\
                 后面可能还有；用 path 指定子目录可继续"
            ));
        }
        if bytes_capped {
            notes.push(format!(
                "输出已达字节上限 {}KB，后续项本次未列出",
                MAX_OUTPUT_BYTES / 1024
            ));
        }
        if scan_capped {
            notes.push(format!(
                "扫描到上限 {MAX_SCAN_ENTRIES} 项即停止（目录可能还有更多）"
            ));
        }
        notes.push(format!(
            "共见 {scanned} 项、已列出 {shown} 项；继续看请用 path 指定子目录"
        ));
    }
    // 遍历中途出错（读到了部分项）：**必须说出来**，否则「这一项的后面没有了」
    // 看起来和「目录到此为止」一样，模型会漏掉后面的条目。
    if let Some(e) = &read_err {
        notes.push(format!(
            "**遍历中断**：读到第 {scanned} 项时出错（{e}）——后面的条目没有读到，\
             不代表不存在；可以重试一次或换一个 path"
        ));
    }
    if !notes.is_empty() {
        text.push_str(&format!("\n—— {}。", notes.join("；")));
    }
    ExecuteResponse::ok(text)
}

#[cfg(test)]
mod tests;
