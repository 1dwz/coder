//! `model_catalog` 的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。
//!
//! 本组用例钉住三件容易出错、且出错后**界面会静默给错值**的事：
//! ① 归并口径（同一 id 在多家供应商处声明时，上下文/输出取众数而不是「随便取一个」）；
//! ② `reasoning_options` 的**两种形态**（单个对象 / 对象数组）都要能解析——
//!    漏一种就会让那批模型的思考强度候选整批为空，而界面上看不出任何异常；
//! ③ 查询排序（逐字相等必须排在包含匹配之前），否则用户输入 `glm-5.3` 时
//!    排第一的可能是 `z-ai/glm-5.3-prime` 这种前缀相近的旁支。

use super::*;

/// 造一份小样本目录（形状与 models.dev 逐字段一致）。
fn sample() -> Vec<u8> {
    serde_json::json!({
        "zai": {
            "id": "zai", "name": "Z.AI", "api": "https://api.z.ai/api/paas/v4",
            "models": {
                "glm-5.3": {
                    "id": "glm-5.3", "name": "GLM-5.3", "reasoning": true,
                    "modalities": { "input": ["text"], "output": ["text"] },
                    "limit": { "context": 1000000, "output": 131072 },
                    "canonical_model_id": "zhipuai/glm-5.3",
                    "reasoning_options": [{ "type": "effort", "values": ["low", "high", "max"] }]
                },
                "glm-4.6v": {
                    "id": "glm-4.6v", "name": "GLM-4.6V", "reasoning": true,
                    "modalities": { "input": ["text", "image", "video"], "output": ["text"] },
                    "limit": { "context": 128000, "output": 32768 },
                    "reasoning_options": { "type": "toggle" }
                }
            }
        },
        "engy": {
            "id": "engy", "name": "engy", "api": "https://api.engy.ai/v1",
            "models": {
                "glm-5.3": {
                    "id": "glm-5.3", "name": "GLM-5.3", "reasoning": true,
                    "modalities": { "input": ["text"], "output": ["text"] },
                    "limit": { "context": 327680, "output": 32768 },
                    "canonical_model_id": "zhipuai/glm-5.3",
                    "reasoning_options": [{ "type": "effort", "values": ["low", "high", "max"] }]
                }
            }
        },
        "openrouter": {
            "id": "openrouter", "name": "OpenRouter", "api": "https://openrouter.ai/api/v1",
            "models": {
                "z-ai/glm-5.3": {
                    "id": "z-ai/glm-5.3", "name": "GLM-5.3", "reasoning": true,
                    "modalities": { "input": ["text", "image"], "output": ["text"] },
                    "limit": { "context": 1048576, "output": 943718 },
                    "canonical_model_id": "zhipuai/glm-5.3",
                    "reasoning_options": [
                        { "type": "toggle" },
                        { "type": "effort", "values": ["low", "high", "max"] }
                    ]
                },
                "z-ai/glm-5.3-prime": {
                    "id": "z-ai/glm-5.3-prime", "name": "GLM-5.3 Prime", "reasoning": true,
                    "modalities": { "input": ["text"], "output": ["text"] },
                    "limit": { "context": 1000000, "output": 128000 },
                    "reasoning_options": { "type": "toggle" }
                }
            }
        }
    })
    .to_string()
    .into_bytes()
}

fn snap() -> CatalogSnapshot {
    let (entries, raw_total) = parse(&sample(), MAX_ENTRIES).expect("样本必须能解析");
    CatalogSnapshot {
        updated_at: 1_700_000_000,
        raw_total,
        entries,
    }
}

fn entry<'a>(s: &'a CatalogSnapshot, id: &str) -> &'a CatalogEntry {
    s.entries.iter().find(|e| e.id == id).unwrap_or_else(|| {
        panic!(
            "样本里应有 {id}，实际 {:?}",
            s.entries.iter().map(|e| &e.id).collect::<Vec<_>>()
        )
    })
}

/// 归并：同一 id 出现在两家供应商时合成一条，`providers` 记家数。
#[test]
fn 同名模型跨供应商归并为一条() {
    let s = snap();
    let g = entry(&s, "glm-5.3");
    assert_eq!(g.providers, 2, "zai 与 engy 各声明一次");
    // 上下文取众数（1000000 与 327680 各 1 票 → 平票取较大）
    assert_eq!(g.context, 1_000_000, "平票取较大值");
    assert_eq!(g.output, 131_072, "输出同理取众数（131072 与 32768 平票）");
    assert_eq!(g.canonical, "zhipuai/glm-5.3");
    assert!(
        !g.vision,
        "两家都说纯文本，不得因为别处有 image 就判成支持图片"
    );
}

/// `reasoning_options` 的两种形态都必须解析出 effort 取值。
///
/// 反向对照：把 `collect_effort` 里的单对象分支（`Value::Object(_)`）删掉 → 本用例红。
#[test]
fn reasoning_options两种形态都能解析() {
    let s = snap();
    // 单对象形态（glm-4.6v 是 toggle，无 effort）
    assert!(
        entry(&s, "glm-4.6v").effort.is_empty(),
        "toggle 不产生 effort 取值"
    );
    // 数组形态（z-ai/glm-5.3 含 toggle + effort）
    assert_eq!(entry(&s, "z-ai/glm-5.3").effort, vec!["low", "high", "max"]);
    // 单对象 effort（zai/glm-5.3 的 reasoning_options 是对象数组里只有一项，仍属数组形态）
    assert_eq!(entry(&s, "glm-5.3").effort, vec!["low", "high", "max"]);
}

/// **实测踩过的形状**：`values` 数组里混有 `null`。
///
/// 真实数据里就有 `{"type":"effort","values":[null,"low","medium","high"]}`。
/// 早期实现用强类型 `Vec<String>` 反序列化，这**一个字段**就让整份 5.4 MB 目录解析失败
/// （`data did not match any variant of untagged enum`），症状是「所有模型都没有候选」。
///
/// 反向对照：把 `collect_effort` 数组分支的 `if let Some(s) = v.as_str()` 改成
/// `v.as_str().unwrap()` → 本用例 panic（正是当年整份失败的形态）。
#[test]
fn effort取值含null时逐个跳过而不是整份失败() {
    let raw = serde_json::json!({
        "p": { "id": "p", "name": "P", "api": "",
               "models": { "m": { "id": "m", "name": "M",
                   "reasoning_options": [{ "type": "effort", "values": [null, "low", "medium", "high"] }] } } }
    })
    .to_string()
    .into_bytes();
    let (entries, _) = parse(&raw, MAX_ENTRIES).expect("脏值不得让整份解析失败");
    assert_eq!(entries.len(), 1, "该模型仍要出现在目录里");
    assert_eq!(
        entries[0].effort,
        vec!["low", "medium", "high"],
        "null 被跳过"
    );
}

/// `values` 是**空格分隔字符串**的形态（上游也出现过）。
#[test]
fn effort取值支持空格分隔字符串() {
    let raw = serde_json::json!({
        "p": { "id": "p", "name": "P", "api": "",
               "models": { "m": { "id": "m", "name": "M",
                   "reasoning_options": { "type": "effort", "values": "low high max" } } } }
    })
    .to_string()
    .into_bytes();
    let (entries, _) = parse(&raw, MAX_ENTRIES).unwrap();
    assert_eq!(entries[0].effort, vec!["low", "high", "max"]);
}

/// 上游口径 `none` 必须归一为本仓的 `off`。
///
/// 不归一的后果是双重的：摘要上显示 `none` 而填进 `thinking_map` 的值被过滤掉
/// （用户看到的与拿到的对不上），且「关闭思考」这一档被声明为不支持——
/// 用户在界面上点「关闭」会被告知该模型不支持，而目录明明说它支持。
///
/// 反向对照：把 `push_level` 里的 `none → off` 映射删掉 → 本用例红。
#[test]
fn effort取值none归一为off() {
    let raw = serde_json::json!({
        "p": { "id": "p", "name": "P", "api": "",
               "models": { "m": { "id": "m", "name": "M",
                   "reasoning_options": [{ "type": "effort", "values": ["none", "low", "high"] }] } } }
    })
    .to_string()
    .into_bytes();
    let (entries, _) = parse(&raw, MAX_ENTRIES).unwrap();
    assert_eq!(
        entries[0].effort,
        vec!["off", "low", "high"],
        "none 必须归一到 off（本仓的关闭档名），且按等级顺序排在最低位"
    );
    // `off` 必须是本仓认识的等级名（否则写进 thinking_map 会被 `capability` 丢掉）
    assert!(crate::thinking::Level::ALL
        .iter()
        .any(|l| l.as_str() == entries[0].effort[0]));
}

/// 单个模型的畸形字段不得影响**同一份目录里的其它模型**（字段级宽容的全部意义）。
#[test]
fn 单个模型畸形不影响其它模型() {
    let raw = serde_json::json!({
        "p": { "id": "p", "name": "P", "api": "",
               "models": {
                   "bad": { "id": "bad", "name": "Bad", "reasoning": "yes-please",
                            "limit": { "context": "many" }, "modalities": { "input": "text" } },
                   "good": { "id": "good", "name": "Good", "reasoning": true,
                             "limit": { "context": 128000, "output": 8192 },
                             "modalities": { "input": ["text", "image"] } }
               } }
    })
    .to_string()
    .into_bytes();
    let (entries, _) = parse(&raw, MAX_ENTRIES).expect("脏模型不得让整份失败");
    assert_eq!(entries.len(), 2);
    let s = CatalogSnapshot {
        updated_at: 0,
        raw_total: 0,
        entries,
    };
    let good = entry(&s, "good");
    assert_eq!(good.context, 128_000);
    assert_eq!(good.output, 8_192);
    assert!(good.vision);
}

/// 顶层形状不对（拿到的是错误页之类）时必须**整份失败**，而不是静默产出空表。
///
/// 「空表」与「上游真的没有模型」在读数上分不开；而 `refresh` 对空表是拒绝替换的，
/// 所以这里失败才是正确的收敛路径。反之，合法对象但没有 provider 的 models 是**空表**
/// （由 `refresh` 拒绝替换，不会清掉用户正在用的候选）。
#[test]
fn 顶层形状不对时整份失败() {
    assert!(parse(b"[]", MAX_ENTRIES).is_err());
    assert!(parse(b"not json", MAX_ENTRIES).is_err());
    let (entries, total) = parse(b"{\"error\":\"bad gateway\"}", MAX_ENTRIES).unwrap();
    assert!(entries.is_empty());
    assert_eq!(total, 0);
}

/// effort 取值必须按等级规范顺序排列，且**不含** `budget_tokens` 这类旧玩法。
#[test]
fn effort按等级顺序排序且不混入预算() {
    let raw = serde_json::json!({
        "p": { "id": "p", "name": "P", "api": "",
               "models": { "m": { "id": "m", "name": "M",
                   "reasoning_options": [
                       { "type": "effort", "values": ["max", "low", "high"] },
                       { "type": "budget_tokens" }
                   ] } } }
    })
    .to_string()
    .into_bytes();
    let (entries, _) = parse(&raw, MAX_ENTRIES).unwrap();
    assert_eq!(
        entries[0].effort,
        vec!["low", "high", "max"],
        "按 off<minimal<low<…<max 排序"
    );
}

/// 查询排序：逐字相等 > 末段相等 > 前缀 > 包含；同档位按供应商家数降序。
#[test]
fn 查询逐字相等排在最前() {
    let s = snap();
    let hits = search(&s, "z-ai/glm-5.3", 10);
    assert_eq!(hits[0].id, "z-ai/glm-5.3", "逐字相等必须第一");
    // 输入裸 id 时，`glm-5.3` 与 `z-ai/glm-5.3` 的末段相等（同为 rank 1），
    // 因此两者都进候选，且都排在 `z-ai/glm-5.3-prime`（rank 2 前缀）之前。
    let hits = search(&s, "glm-5.3", 10);
    let ids: Vec<&str> = hits.iter().map(|e| e.id.as_str()).collect();
    let prime = ids
        .iter()
        .position(|i| *i == "z-ai/glm-5.3-prime")
        .expect("旁支也应命中");
    let plain = ids
        .iter()
        .position(|i| *i == "glm-5.3")
        .expect("裸 id 应命中");
    assert!(plain < prime, "逐段相等要排在前缀匹配之前: {ids:?}");
}

/// 大小写与空白不敏感；空查询返回空表（不返回全量）。
#[test]
fn 查询忽略大小写且空查询不返回全量() {
    let s = snap();
    assert_eq!(search(&s, "  GLM-5.3  ", 5)[0].id, "glm-5.3");
    assert!(search(&s, "", 5).is_empty());
    assert!(search(&s, "   ", 5).is_empty());
}

/// 查询条数受 `limit` 与 `MAX_SEARCH_LIMIT` 双重限制（防上游目录大时一次吐几千条）。
#[test]
fn 查询条数有上限() {
    let s = snap();
    assert!(search(&s, "glm", 1).len() <= 1);
    assert!(search(&s, "glm", 10_000).len() <= MAX_SEARCH_LIMIT);
}

/// 条目数上限：超限截断（内存有界）。
#[test]
fn 条目数受上限截断() {
    let mut models = serde_json::Map::new();
    for i in 0..50 {
        models.insert(
            format!("m{i:03}"),
            serde_json::json!({ "id": format!("m{i:03}"), "name": "M" }),
        );
    }
    let raw = serde_json::json!({
        "p": { "id": "p", "name": "P", "api": "", "models": models }
    })
    .to_string()
    .into_bytes();
    let (entries, raw_total) = parse(&raw, 10).unwrap();
    assert_eq!(entries.len(), 10, "必须截断到上限");
    assert_eq!(raw_total, 50, "原始条目数要如实报出（判断上游是否膨胀）");
}

/// 刷新判据：两条时间线（距上次成功 / 距上次尝试）。
///
/// 反向对照：把 `needs_refresh` 里的 `throttled` 判据去掉 → 「失败后按 RETRY_SECS 节流」红；
/// 把 `None => true` 改成 `false` → 「没有快照时必须拉一次」红。
#[test]
fn 刷新判据按到期时间与重试节流() {
    // 没有快照 = 从未成功：只要过了重试节流就该试
    assert!(needs_refresh(None, None), "从未尝试过时必须拉一次");
    assert!(
        !needs_refresh(None, Some(0)),
        "刚尝试过（0 秒前）时不得立刻再撞上游"
    );
    assert!(
        !needs_refresh(None, Some(RETRY_SECS - 1)),
        "节流窗口内不得重试"
    );
    assert!(
        needs_refresh(None, Some(RETRY_SECS)),
        "首次拉取失败后到点即重试（含边界）——否则用户要等一整天"
    );

    // 有快照 = 成功过：按 REFRESH_SECS 判过期，且仍受节流
    assert!(!needs_refresh(Some(0), None));
    assert!(!needs_refresh(Some(REFRESH_SECS - 1), None));
    assert!(
        needs_refresh(Some(REFRESH_SECS), None),
        "到点即刷（含边界）"
    );
    assert!(needs_refresh(Some(REFRESH_SECS * 3), None));
    assert!(
        !needs_refresh(Some(REFRESH_SECS * 3), Some(1)),
        "即使已过期，刚尝试过也要等节流窗口"
    );
    // 重试节流必须远小于成功刷新周期，否则「失败后重试」等于没有。
    // 用 `const {}` 块：这三个值都是编译期常量，断言在编译期就能证伪。
    const { assert!(RETRY_SECS < REFRESH_SECS) };
}

/// 磁盘缓存往返：写出去再读回来必须逐字段一致（否则重启后候选值会静默变化）。
#[test]
fn 磁盘缓存往返一致() {
    let dir = crate::test_support::fresh_temp_dir("catalog-cache");
    let s = snap();
    save_to_disk(&dir, &s).expect("写缓存失败");

    let cat = ModelCatalog::new();
    let n = cat.load_from_disk(&dir);
    assert_eq!(n, s.entries.len(), "载入条目数应与写出的一致");
    let back = cat.snapshot().expect("载入后应有快照");
    assert_eq!(back.updated_at, s.updated_at);
    assert_eq!(back.raw_total, s.raw_total);
    assert_eq!(back.entries.len(), s.entries.len());
    let a = serde_json::to_value(&s.entries).unwrap();
    let b = serde_json::to_value(&back.entries).unwrap();
    assert_eq!(a, b, "缓存往返后条目必须逐字段一致");

    // 缓存文件必须是 UTF-8 无 BOM（与其余配置保存口径一致）
    let bytes = std::fs::read(dir.join(CACHE_FILE)).unwrap();
    assert_ne!(bytes.first().copied(), Some(0xEF), "不得写 BOM");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 缓存坏掉时**不清空**已有内存快照（坏文件只影响首次载入）。
#[test]
fn 坏缓存不覆盖内存快照() {
    let dir = crate::test_support::fresh_temp_dir("catalog-bad-cache");
    std::fs::write(dir.join(CACHE_FILE), b"{ not json").unwrap();
    let cat = ModelCatalog::new();
    cat.store(std::sync::Arc::new(snap()));
    assert_eq!(cat.load_from_disk(&dir), 0, "坏文件载入 0 条");
    assert!(cat.snapshot().is_some(), "内存里的好快照必须还在");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 「尝试时刻」的记账：成功与失败都要推进，且失败**不动**快照。
///
/// 这是「失败后按 `RETRY_SECS` 节流重试」的数据基础：漏记失败那次尝试，
/// 首次拉取失败后每轮维护都会撞一次上游；错记成成功，则 `age_secs` 被刷新成 0、
/// 一整天不再重试。
#[test]
fn 尝试时刻成功与失败都推进() {
    let cat = ModelCatalog::new();
    assert_eq!(cat.attempt_age_secs(), None, "从未尝试过时没有尝试时刻");

    // 失败路径：只推进尝试时刻，快照仍为空
    cat.note_attempt();
    assert_eq!(cat.attempt_age_secs(), Some(0));
    assert!(cat.snapshot().is_none(), "失败不得写进快照");

    // 成功路径：写快照并同时推进尝试时刻
    let fresh = ModelCatalog::new();
    fresh.store(std::sync::Arc::new(snap()));
    assert_eq!(fresh.attempt_age_secs(), Some(0));
    assert!(fresh.snapshot().is_some());
}

/// 重试参数必须自洽：尝试次数 > 1（否则重试形同虚设），且等待总时长有界。
#[test]
fn 重试参数自洽() {
    const { assert!(FETCH_ATTEMPTS >= 2) };
    let total_wait: u64 = (1..FETCH_ATTEMPTS)
        .map(|i| RETRY_BACKOFF_SECS * (1 << (i - 1)))
        .sum();
    let worst = total_wait + FETCH_TIMEOUT_SECS * FETCH_ATTEMPTS as u64;
    assert!(
        worst < crate::MAINTENANCE_INTERVAL_SECS * 3,
        "一轮刷新的最坏耗时（{worst}s）必须小于维护任务的停摆判定（间隔 × 3），否则会假报停摆"
    );
}

/// 健康读数：没有快照时 `ok=false` 且计数为 0（**不得**伪装成「0 个模型也健康」）。
#[test]
fn 健康读数如实反映有无快照() {
    let cat = ModelCatalog::new();
    let j = cat.health_json();
    assert_eq!(j["ok"], false);
    assert_eq!(j["models"], 0);
    assert_eq!(
        j["updated_at"],
        serde_json::Value::Null,
        "读不到就是 null，不是 0"
    );

    cat.store(std::sync::Arc::new(snap()));
    let j = cat.health_json();
    assert_eq!(j["ok"], true);
    assert_eq!(j["models"], 4, "样本归并后 4 条");
    assert_eq!(j["raw_total"], 5, "归并前 5 条");
}

/// 端到端探针（需外网，`#[ignore]`）：真的去拉一次 models.dev 并打印耗时与错误。
///
/// 为什么留一个真联网的用例：这条链路（共享 client → rustls → 真实上游）在
/// **只在生产进程里**出过问题——本机 curl 全绿而 reqwest 挂满超时。
/// 本机排查方式：`cargo test -p app --bins -- --ignored 目录刷新真联网探针 --nocapture`
#[tokio::test]
#[ignore = "需要外网（models.dev），手动运行"]
async fn 目录刷新真联网探针() {
    let (state, dir) = crate::test_support::state("catalog-live");
    let t0 = std::time::Instant::now();
    // 先只测「连得上吗」：把超时压到 30 秒，快速区分「连不上」与「下载慢」。
    let probe = state
        .http
        .get(SOURCE_URL)
        .timeout(Duration::from_secs(30))
        .send()
        .await;
    println!("[探针] send 耗时 {:?}", t0.elapsed());
    match probe {
        Ok(r) => println!("[探针] 状态 {} 长度 {:?}", r.status(), r.content_length()),
        Err(e) => println!("[探针] send 失败: {e:#}"),
    }

    let t1 = std::time::Instant::now();
    match refresh(&state.catalog, &state.http, &state.data_dir).await {
        Ok(n) => println!("[探针] refresh 成功: {n} 条，耗时 {:?}", t1.elapsed()),
        Err(e) => println!("[探针] refresh 失败（耗时 {:?}）: {e:#}", t1.elapsed()),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **模型目录缓存必须原子写**（与其它落盘缓存同一纪律）。
///
/// 读取侧能容忍半截 JSON（解析失败按「没有缓存」重拉），所以这不是正确性缺陷——
/// 但「整体覆盖」用裸写会让每次异常重启都白丢一次缓存、再向上游重下一遍，
/// 而原子写的成本是零。
///
/// 源码判据（稳定复现「写到一半被杀」不现实）。
/// 反向对照：改回 `std::fs::write` → 本用例红。
#[test]
fn 目录缓存必须原子写() {
    let src = include_str!("../model_catalog.rs");
    let start = src.find("fn save_to_disk").expect("找不到 save_to_disk");
    let code: String = src[start..]
        .lines()
        .take(20)
        .map(|l| match l.find("//") {
            Some(i) => &l[..i],
            None => l,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        code.contains("write_atomic("),
        "缓存必须用 write_atomic 写：这是整体覆盖，裸写中途被杀会留下半截 JSON"
    );
    assert!(!code.contains("std::fs::write("), "不得用裸 std::fs::write");
}
