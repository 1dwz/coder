//! 系统段的**硬事实**：不可丢失、不可被外部覆盖的工程事实。
//!
//! # 内容来源
//!
//! 正文单一来源是 [`crate::system_instruction::FACTS`]（代码常量）。本模块只做**读取**
//! （[`body`]），不持有正文。
//!
//! # 为什么单独成模块
//!
//! 系统段的内容按**可变性**分两类，必须分开存放：
//!
//! - **软内容（可替换）**：身份与人格，来自 [`crate::system_instruction::ROLE`]，
//!   并可被 `<工作区>/.coder/system.md`（优先）、`<工作区>/.pi/system.md`（pi 兼容）或
//!   `<数据目录>/system.md` **整段覆盖**。它表达「这个智能体是谁」，属可配置项。
//! - **硬事实（不可丢）**：各级配置路径、生效方式差异、各项上限等**运行期客观事实**。
//!   模型缺了它们就会凭猜测操作（例如误以为 `plugins.json` 也会自动热重载、把端口猜成 3000）。
//!   这类内容与身份是不同章节，**不受外部身份覆盖**。
//!
//! # 维护约定
//!
//! - 改端口、路径、字段名、常量值、命令或 API 端点后，**必须同步改
//!   [`crate::system_instruction::FACTS`]**（正文住在代码里，改完必须重建才生效）。
//! - 这里只放「无论如何都要让模型知道」的事实；能由工具返回的动态信息（时间、目录列表）不放。
//! - 不含反斜杠：`system_prompt.rs::tests::系统指令无反斜杠无时间戳` 断言整个 system 段零反斜杠，
//!   Windows 路径一律写正斜杠。

/// 工程事实段标题（渲染为 `## {TITLE}`）。
pub use crate::system_instruction::FACTS_TITLE as TITLE;

/// 工程事实段正文。
pub fn body() -> &'static str {
    crate::system_instruction::FACTS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 硬事实段非空且含关键路径() {
        assert!(!TITLE.trim().is_empty());
        assert!(!body().trim().is_empty());
        for needle in [
            "CODER_PROJECT_DIR",
            "CODER_DATA_DIR",
            ".coder/rules/",
            ".coder/memory/",
            ".coder/mcp.json",
            "plugins.json",
            "AGENTS.md",
        ] {
            assert!(body().contains(needle), "硬事实缺少关键路径: {needle}");
        }
    }

    /// `plugins.json` 现已有热重载（与 mcp.json 同口径）。这条**曾经是反例**
    /// （旧实现只在启动读一次、必须重启），改错了会让模型误以为改完要重启而不敢自建插件。
    #[test]
    fn 硬事实写明插件有热重载() {
        assert!(
            body().contains("`plugins.json` 有热重载"),
            "必须明确 plugins.json 已支持热重载"
        );
        assert!(
            body().contains("/api/plugins/reload"),
            "必须给出插件手动重载端点"
        );
        assert!(
            body().contains("/api/mcp/reload"),
            "必须给出 MCP 手动重载端点（两者都要有）"
        );
        // 旧的反例表述不得残留
        assert!(
            !body().contains("没有热重载"),
            "不得再声称 plugins.json 无热重载"
        );
    }

    /// 模式定义位置与生效方式，加上**子代理能力的归属**与**工具限制的两条轴**。
    ///
    /// 四条都是模型会直接踩的事实：
    /// - 模式正文住在 `.coder/modes/*.md`（项目级）/ 数据目录 `modes/*.md`（全局级），改它
    ///   **不需重启也不需要 reload 端点**（无监测线程）；
    /// - 模式**会话级锁定**（换模式要新建会话）——不知道就会建议用户改选项然后失效；
    /// - **子代理的能力边界由它的类型决定，不由父模式决定**：不知道这条的模型会以为
    ///   「父模式是只读 ⇒ 子任务也写不了」而把需要落地的子任务降级成纯调研，或反过来
    ///   以为「父模式全能力 ⇒ 子代理什么都能干」而给一个只读类型派写文件的活。
    ///   旧事实「子代理模式由父模式声明」已随 `subagent_mode` 删除，**不得复活**
    ///   （`subagent_mode` 已被安静忽略，照它配的模型会以为自己生效了）。
    /// - **工具限制有两条轴**：运行模式的 `tools` + 子代理类型的 `tools`（求交）。
    ///   项目级工具开关已整份删除；留着旧印象会让模型去写一份已不存在的 `.coder/tools.json`。
    #[test]
    fn 硬事实写明模式定义位置与生效方式() {
        for must in [
            ".coder/modes/",
            "新建会话",
            "子代理的能力边界由它的类型决定",
            "不由父模式决定",
            "内置两类",
            "不裁剪",
            "GET /api/modes/:name",
            // 全局层（2026-10-09 新增）：模型须知道模式不是「只有项目级」，
            // 否则会以为全局模式不存在、把「项目级优先」当成单向而非覆盖两层。
            "数据目录 `modes/`",
        ] {
            assert!(body().contains(must), "硬事实缺少模式相关要点: {must}");
        }
        // 不得写成需要重启：模式 .md 在下一轮解析即生效
        assert!(
            !body().contains("模式配置需重启"),
            "模式 .md 改动在下一轮解析即生效，不得写成需要重启"
        );
        // 已删除的机制不得再作为「现行配置」出现（只能以「已删除」的口径提及）
        for stale in ["POST /api/tools/reload", "scope: global"] {
            assert!(!body().contains(stale), "已删除的旧机制不得残留: {stale}");
        }
        // 已删除的字段不得残留：它现在会被**安静忽略**，模型照它配会以为生效了。
        // 反向对照：在 FACTS 里加回一句 `subagent_mode: default`，本断言即红。
        assert!(
            !body().contains("subagent_mode"),
            "FACTS 仍在提已删除的 `subagent_mode`（会被安静忽略，模型以为生效了）"
        );
    }

    /// 规模上限必须给对：它们是模型判断「这份规则/技能还能不能加」的依据。
    #[test]
    fn 硬事实给出规模上限() {
        for must in ["64 KiB", "256 KiB", "60 条", "32 KiB"] {
            assert!(body().contains(must), "硬事实缺少上限: {must}");
        }
    }

    /// system 段断言零反斜杠，硬事实里的 Windows 路径必须用正斜杠占位。
    #[test]
    fn 硬事实无反斜杠() {
        assert!(!body().contains('\\'), "硬事实不得含反斜杠（用正斜杠）");
    }

    /// system 段禁止时间戳（会击穿 KV cache 前缀复用）。
    #[test]
    fn 硬事实无时间戳() {
        for bad in ["当前时间", "今天", "2024-", "2025-", "2026-"] {
            assert!(!body().contains(bad), "硬事实不得含时间词: {bad}");
        }
    }

    // =======================================================================
    // 同源门禁（FACTS ↔ 代码）
    //
    // 上面的用例断言的是「某个字面量出现了」。事实漂移的真实形态却是「FACTS 写 60 条，
    // 代码已改成 80 条」——字面量仍在，门禁照绿。下面每条都从**代码侧**取值
    // （常量 / 真实行为 / 路由表 / 真实路径解析），再要求 FACTS 含有它：
    // 任一侧单独改动都会变红。每条用例上方注明「防哪种漂移」与「反向对照怎么做」。
    // =======================================================================

    /// 取 FACTS 中含 `label` 的那一行，返回该行出现的全部整数（按出现顺序）。
    ///
    /// 用「整行取数 + 逐个比对」而不是「整段 `contains(数字)`」：
    /// - 整段 contains 会命中同段里的其它数字（`64 KiB` 与 `256 KiB`），改错也可能巧合命中；
    /// - 取值比对容忍措辞改写（「单条最多 64 KiB」也能过），只对**数值**敏感。
    fn 行内整数(label: &str) -> Vec<i64> {
        let line = body()
            .lines()
            .find(|l| l.contains(label))
            .unwrap_or_else(|| panic!("硬事实里找不到含 `{label}` 的行（改写措辞就要同步本门禁）"));
        line.split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<i64>().expect("行内整数应可解析"))
            .collect()
    }

    /// `server_port()` 在 `CODER_PORT` 未设时的返回值（= 代码里写死的默认端口）。
    ///
    /// 环境变量是进程级共享，用 `paths::ENV_LOCK` 与其它改环境变量的测试串行化；读完原样恢复。
    fn 默认端口() -> u16 {
        let _guard = crate::paths::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_PORT").ok();
        std::env::remove_var("CODER_PORT");
        let port = crate::server_port();
        match prev {
            Some(v) => std::env::set_var("CODER_PORT", v),
            None => std::env::remove_var("CODER_PORT"),
        }
        port
    }

    /// 断言正文里出现 `needle`，且至少有一处**不是更长标识符的前缀**。
    ///
    /// 为何不能直接用 `contains`：`contains(":761")` 会被 FACTS 里的 `:7610` 满足
    /// ——即「常量被改成旧值的严格前缀」时门禁会假绿。把边界限定为「后面不再跟
    /// 标识符字符」，这类前缀重合就被挡住。
    ///
    /// 反向对照：把 `MODES_DIR` 临时改成 `.coder/mode`（旧值 `.coder/modes` 的前缀），
    /// 未加此判据的 `contains` 会绿，加了一定红（见报告）。
    fn 断言含完整值(needle: &str, ctx: &str) {
        let bytes = body().as_bytes();
        let mut from = 0usize;
        while let Some(rel) = body()[from..].find(needle) {
            let end = from + rel + needle.len();
            let next = bytes.get(end).copied();
            let 后接标识符字符 =
                next.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !后接标识符字符 {
                return;
            }
            from = end;
        }
        panic!("硬事实缺少 `{needle}`（{ctx}）：只以更长标识符的前缀形式出现，不算写明");
    }

    /// 防的漂移：代码改了默认端口（`main.rs::server_port` 的 `unwrap_or(7610)`），
    /// FACTS 仍写旧端口 —— 模型会去连一个没人监听的端口，且它无从察觉。
    ///
    /// 用 [`断言含完整值`] 而非裸 `contains`：否则「新端口是旧端口的数字前缀」
    /// （如 `7610` → `761`）会被旧值意外满足，门禁假绿。
    ///
    /// 反向对照：把 `unwrap_or(7610)` 临时改成 `unwrap_or(7611)`，本用例必须变红。
    #[test]
    fn 事实_默认端口与服务端口函数同源() {
        let port = 默认端口();
        let needle = format!(":{port}");
        断言含完整值(
            &needle,
            &format!("server_port() 在 CODER_PORT 未设时的真实默认值为 {port}"),
        );
    }

    /// 防的漂移：`Db::open` 落盘的库文件名被改，FACTS 仍写 `data.db`；或有人把易错名
    /// `coder.db` 当成现行事实写进 FACTS（本仓有名的记错点）。
    ///
    /// 两条断言的方向不同：第一条拿**真实落盘的文件名**（不是字面量）去要求 FACTS；
    /// 第二条断言 `coder.db` **只能以被否定的形态**出现。
    /// 反向对照：把 `db/mod.rs` 里的 `data.db` 临时改成 `store.db`，本用例必须变红
    /// （要连 `with_context` 那处一起改，否则探针看到的是新名、而失败信息会指向文件名单条断言）。
    #[test]
    fn 事实_数据库文件名与真实落盘文件同源() {
        let dir = crate::test_support::fresh_temp_dir("facts-db-name");
        let db = crate::db::Db::open(&dir).expect("打开测试库失败");
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .expect("读取数据目录失败")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            // `-wal` / `-shm` 是 WAL 的附属文件，不算库名
            .filter(|n| n.ends_with(".db"))
            .collect();
        names.sort();
        drop(db); // 先关连接再删目录（Windows 上被占用的文件删不掉）
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(
            names,
            vec!["data.db".to_string()],
            "Db::open 落盘的库文件名变了"
        );
        assert!(
            body().contains(names[0].as_str()),
            "硬事实必须写明真实的库文件名 `{}`",
            names[0]
        );
        // 反向断言：**不能**直接断言 `!body().contains("coder.db")` —— FACTS 有意用
        // 「不是 `coder.db`」做反向提醒，那句话本身是有价值的内容，直接否定会误红。
        // 因此断言「出现即必须带否定」，这才是要防的漂移：把库名写成 coder.db 时不会带
        // 「不是」二字，本断言随即变红。
        for line in body().lines().filter(|l| l.contains("coder.db")) {
            assert!(
                line.contains("不是") && line.contains("data.db"),
                "`coder.db` 只能作为被否定的易错值出现: {line}"
            );
        }
    }

    /// 防的漂移：`rules::MAX_MEMORY_ITEMS` 改了，FACTS 的「记忆清单：N 条」没跟 ——
    /// 模型据此判断「还能加几条记忆」，写错的值会让它误判目录已满/还有余量。
    ///
    /// 反向对照：把 `MAX_MEMORY_ITEMS` 临时改成 61，本用例必须变红。
    #[test]
    fn 事实_记忆条数上限与常量同源() {
        assert_eq!(
            行内整数("记忆清单"),
            vec![crate::rules::MAX_MEMORY_ITEMS as i64],
            "FACTS 的记忆条数上限必须等于 rules::MAX_MEMORY_ITEMS"
        );
    }

    /// 防的漂移：规则三项上限（单条字节 / 条数 / 总体积）任一改动而 FACTS 未跟 ——
    /// 模型会按旧预算往里塞规则，直到实际被静默截断。
    ///
    /// 反向对照：把 `rules::PER_RULE_MAX_BYTES` 临时改成 32 * 1024，本用例必须变红。
    #[test]
    fn 事实_规则上限与规则常量同源() {
        assert_eq!(
            行内整数("总体积"),
            vec![
                (crate::rules::PER_RULE_MAX_BYTES / 1024) as i64,
                crate::rules::MAX_RULE_COUNT as i64,
                (crate::rules::TOTAL_MAX_BYTES / 1024) as i64,
            ],
            "FACTS 的规则上限（单条 KiB、条数、总体积 KiB）必须等于 rules 模块的三个常量"
        );
    }

    /// 防的漂移：身份文件 / 子代理指令 / 模式指令三份定义的上限在 FACTS 里是**同一句**
    /// 「单份 32 KiB」，代码里却是三个独立常量 —— 任一份单独被调大而 FACTS 未跟，模型就会
    /// 按错的预算写定义文件（写超了会被静默截断，而它以为写全了）。
    ///
    /// 反向对照：把 `identity::PER_IDENTITY_MAX_BYTES` 临时改成 64 * 1024，本用例必须变红。
    #[test]
    fn 事实_三份定义文件上限与各自常量同源() {
        let nums = 行内整数("单份");
        assert_eq!(
            nums.len(),
            1,
            "「身份文件 / 子代理指令 / 模式指令：单份 N KiB」应只含一个数值: {nums:?}"
        );
        for (who, bytes) in [
            (
                "identity::PER_IDENTITY_MAX_BYTES",
                crate::identity::PER_IDENTITY_MAX_BYTES,
            ),
            (
                "agents::PER_AGENT_MAX_BYTES",
                crate::agents::PER_AGENT_MAX_BYTES,
            ),
            (
                "modes::PER_MODE_PROMPT_MAX_BYTES",
                crate::modes::PER_MODE_PROMPT_MAX_BYTES,
            ),
        ] {
            assert_eq!(
                (bytes / 1024) as i64,
                nums[0],
                "{who} 与 FACTS 写的「单份 {} KiB」不一致",
                nums[0]
            );
        }
    }

    /// 真造一个超长技能，返回代码**实际**保留的正文字节数（= 正文上限）。
    ///
    /// 取法：`use_skill` 的返回形如 `# 技能: <名>\n<正文>\n\n（技能目录: <路径>）`，
    /// 正文超限时被截断并在末尾另起一行追加提示语，故「正文里首个换行的位置」就是截断点。
    /// 正文用 ASCII（`a`）使字节数 = 字符数，避免 UTF-8 边界把 30 KiB 变成 29 KiB。
    fn 技能正文实际截断字节() -> usize {
        let dir = crate::test_support::fresh_temp_dir("facts-skill-cap");
        let sub = dir.join("cap");
        std::fs::create_dir_all(&sub).expect("创建技能目录失败");
        let big = "a".repeat(40 * 1024);
        std::fs::write(
            sub.join("SKILL.md"),
            format!("---\nname: cap\ndescription: 上限探针\n---\n{big}"),
        )
        .expect("写入 SKILL.md 失败");

        let data = crate::test_support::fresh_temp_dir("facts-skill-cap-db");
        let db = crate::db::Db::open(&data).expect("打开测试库失败");
        // 这一步同时证明「代码读的设置项键就是 skills_dir」：键名不对则技能根本找不到
        db.set_setting("skills_dir", dir.to_string_lossy().as_ref())
            .expect("写入 skills_dir 失败");

        let skills = crate::skills::list(&dir);
        assert_eq!(skills.len(), 1, "探针技能应被列出");
        let r = crate::skills::execute_use_skill_global(&db, &serde_json::json!({ "name": "cap" }));
        assert!(r.ok, "探针技能应能加载: {:?}", r.error);
        let out = r.output.expect("use_skill 应返回正文");

        let head = format!("# 技能: {}\n", skills[0].name);
        let tail = format!("\n\n（技能目录: {}）", skills[0].path);
        let mid = out
            .strip_prefix(&head)
            .and_then(|s| s.strip_suffix(&tail))
            .unwrap_or_else(|| panic!("use_skill 输出格式变了，探针失效: {out}"));
        let cut = mid.find('\n').expect("截断正文与提示语之间应有换行");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&data);
        cut
    }

    /// 防的漂移：FACTS 的「技能：正文 30 KiB、40 条、单条描述 200 字符」与代码脱节。
    ///
    /// 其中 30 KiB 来自 `skills.rs` 的**私有**常量 `DEFAULT_BODY_LIMIT`（无 `pub` 路径可取），
    /// 故这里走**行为**取真值：真造一个超长 `SKILL.md`，量出代码实际截断在哪一字节。
    /// 设置项键名 `skills_dir` 同样由行为证明（见 [`技能正文实际截断字节`]），再要求 FACTS 写同一个键。
    ///
    /// 反向对照：把 `DEFAULT_BODY_LIMIT` 临时改成 31 * 1024（或把 `MAX_SKILL_DESC_CHARS`
    /// 改成 201），本用例必须变红。
    #[test]
    fn 事实_技能上限与代码同源() {
        let cut = 技能正文实际截断字节();
        assert_eq!(
            行内整数("单条描述"),
            vec![
                (cut / 1024) as i64,
                crate::skills::MAX_SKILLS_IN_PROMPT as i64,
                crate::skills::MAX_SKILL_DESC_CHARS as i64,
            ],
            "FACTS 的技能上限（正文 KiB、条数、描述字符）必须等于代码；正文上限由行为量出 = {cut} 字节"
        );
        assert!(
            body().contains("skills_dir"),
            "硬事实必须写明覆盖技能目录的设置项键名（行为探针已证明代码读的就是这个键）"
        );
    }

    /// 防的漂移：MCP / 插件的命名空间前缀（`mcp__` / `ex__`）或分隔符（`__`）被改，
    /// FACTS 还写着旧前缀 —— 模型拼出的工具全名永远调不通（上游直接判未知工具）。
    ///
    /// 取值走代码里真正用于下发的拼接函数 `full_tool_name`，而非再抄一遍字面量。
    /// 反向对照：把 `mcp::TOOL_PREFIX` 临时改成 `"mcp___"`，本用例必须变红。
    #[test]
    fn 事实_外部工具名前缀由命名空间常量拼出() {
        let mcp_name = crate::mcp::full_tool_name("服务名", "工具名");
        let plugin_name = crate::plugins::full_tool_name("插件名", "工具名");
        assert!(
            body().contains(mcp_name.as_str()),
            "硬事实必须写出由常量拼出的 MCP 工具全名: {mcp_name}"
        );
        assert!(
            body().contains(plugin_name.as_str()),
            "硬事实必须写出由常量拼出的插件工具全名: {plugin_name}"
        );
        let plugin_placeholder = format!(
            "{}<插件名>{}",
            crate::plugins::TOOL_PREFIX,
            crate::plugins::TOOL_SEPARATOR
        );
        assert!(
            body().contains(plugin_placeholder.as_str()),
            "硬事实必须写出插件前缀的占位形态: {plugin_placeholder}"
        );
        assert_ne!(
            crate::mcp::TOOL_PREFIX,
            crate::plugins::TOOL_PREFIX,
            "两套命名空间前缀不得相同（同名工具会被上游 400 拒收）"
        );
    }

    /// 防的漂移：热重载轮询间隔被改（`MCP_WATCH_INTERVAL_SECS` / `PLUGIN_WATCH_INTERVAL_SECS`），
    /// FACTS 仍写「每 5 秒」「5 秒生效」—— 模型会按错的时间尺度判断「为什么我改了配置还没生效」，
    /// 进而去做多余的 `POST /api/mcp/reload` 或干脆以为热重载坏了。
    ///
    /// 两个常量在 `main.rs`（crate 根）里是私有的 `const`，从本模块（crate 根的后代）可直接读到，
    /// 无需退化成源码文本解析。
    /// 反向对照：把 `MCP_WATCH_INTERVAL_SECS` 临时改成 6，本用例必须变红。
    #[test]
    fn 事实_热重载间隔与常量同源() {
        let mcp_secs = crate::MCP_WATCH_INTERVAL_SECS;
        let plugin_secs = crate::PLUGIN_WATCH_INTERVAL_SECS;
        let mcp_needle = format!("每 {mcp_secs} 秒");
        assert!(
            body().contains(mcp_needle.as_str()),
            "FACTS 未写明 MCP 热重载的真实间隔（代码常量 = {mcp_secs} 秒）"
        );
        let plugin_needle = format!("（{plugin_secs} 秒生效）");
        assert!(
            body().contains(plugin_needle.as_str()),
            "FACTS 未写明插件配置的真实生效延迟（代码常量 = {plugin_secs} 秒）"
        );
    }

    /// 防的漂移：FACTS 里那一串配置路径（`.coder/system.md`、`.pi/system_append.md`、
    /// `AGENTS.md`、`.coder/memory/`、`.coder/agents/`、`.coder/modes/`、`mcp.json`、
    /// `plugins.json`、`%APPDATA%/coder`）与代码里的路径常量/真实解析结果脱节 ——
    /// 模型会往错的路径找或写配置，而它拿不到任何纠错信号。
    ///
    /// 反向对照：把 `modes::MODES_DIR` 临时改成 `.coder/modez`，本用例必须变红。
    #[test]
    fn 事实_配置路径与路径常量同源() {
        // ① 路径常量直接给出的部分
        for (name, value) in [
            (
                "identity::PROJECT_IDENTITY_FILE",
                crate::identity::PROJECT_IDENTITY_FILE,
            ),
            (
                "identity::PI_IDENTITY_FILE",
                crate::identity::PI_IDENTITY_FILE,
            ),
            (
                "identity::PROJECT_APPEND_FILE",
                crate::identity::PROJECT_APPEND_FILE,
            ),
            ("identity::PI_APPEND_FILE", crate::identity::PI_APPEND_FILE),
            ("rules::AGENTS_FILE", crate::rules::AGENTS_FILE),
            ("rules::MEMORY_DIR", crate::rules::MEMORY_DIR),
            ("agents::AGENTS_DIR", crate::agents::AGENTS_DIR),
            ("modes::MODES_DIR", crate::modes::MODES_DIR),
        ] {
            断言含完整值(value, name);
        }
        // ② 数据目录侧：从真实路径函数取末段，不再手抄一遍字面量
        let seg = |p: std::path::PathBuf| {
            p.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let skills_seg = seg(crate::paths::skills_dir());
        assert!(
            body().contains(format!("{skills_seg}/").as_str()),
            "硬事实缺少数据目录侧技能目录 `{skills_seg}/`"
        );
        let agents_seg = seg(crate::paths::agents_dir());
        assert!(
            body().contains(format!("{agents_seg}/").as_str()),
            "硬事实缺少数据目录侧子代理目录 `{agents_seg}/`"
        );
        // 全局模式目录（数据目录侧）：与 skills/agents 同源取值，防「FACTS 写了但路径函数改名」。
        let modes_seg = seg(crate::paths::modes_dir());
        assert!(
            body().contains(format!("{modes_seg}/").as_str()),
            "硬事实缺少数据目录侧全局模式目录 `{modes_seg}/`"
        );
        // 模式**容器**的完整形态（`<模式名>/mode.md`）必须是常量而非手抄：
        // 它是「模式定义在哪」这个事实的全部内容，改了常量而 FACTS 不动会让模型照旧结构
        // 去找文件（症状是「模型说找不到那个模式」）。
        //
        // **必须在「模式：」那一行里断言，且带上前后文**：`mode.md` / `skills` 这两个词
        // 单独看都会因别处出现而恒真（实测过两轮：把模式容器内那条的 `skills/` 改成 `skillz/`，
        // 只断言 `` `skills/` `` 仍照绿——FACTS 的「技能：数据目录 `skills/`」一行替它满足了）。
        // 因此按**整行**判定：取出以「- 模式：」开头的那一行，它必须同时含容器定义文件与专属技能目录。
        let mode_line = body()
            .lines()
            .find(|l| l.starts_with("- 模式："))
            .unwrap_or_else(|| panic!("FACTS 里找不到以「- 模式：」开头的行"));
        assert!(
            mode_line.contains(&format!("<模式名>/{}", crate::modes::MODE_FILE)),
            "模式那一行必须写明容器内的定义文件 `<模式名>/{}`：{mode_line}",
            crate::modes::MODE_FILE
        );
        assert!(
            mode_line.contains(&format!("`{}/`", crate::modes::MODE_SKILLS_DIR)),
            "模式那一行必须写明专属技能目录 `{}/`：{mode_line}",
            crate::modes::MODE_SKILLS_DIR
        );
        // ③ 数据目录默认位置：改了应用名（`APP_DIR_NAME`），这一行必须跟着改
        let default_dir = format!("%APPDATA%/{}", crate::paths::APP_DIR_NAME);
        断言含完整值(&default_dir, "paths::APP_DIR_NAME（默认数据目录）");
        // ④ 两个配置文件名与项目级相对路径：取管理器真实的路径解析结果
        let dir = crate::test_support::fresh_temp_dir("facts-paths");
        let mcp = crate::mcp::McpManager::load_with_project(&dir, &dir);
        let mcp_file = seg(mcp.config_path());
        let plugins = crate::plugins::PluginManager::load(&dir, crate::llm::build_client());
        let plugin_file = seg(plugins.config_path());
        for file in [&mcp_file, &plugin_file] {
            assert!(
                body().contains(file.as_str()),
                "硬事实缺少配置文件名 `{file}`"
            );
        }
        let project_rel = format!("{}/{mcp_file}", crate::paths::PROJECT_CONFIG_DIR);
        assert!(
            body().contains(project_rel.as_str()),
            "硬事实缺少项目级 MCP 路径 `{project_rel}`"
        );
        // ⑤ 模型目录缓存文件名：取常量而非手抄（改名而 FACTS 不动时，模型会去错的路径找缓存）
        assert!(
            body().contains(crate::model_catalog::CACHE_FILE),
            "硬事实缺少模型目录缓存文件名 `{}`",
            crate::model_catalog::CACHE_FILE
        );
        assert!(
            body().contains(crate::model_catalog::SOURCE_URL),
            "硬事实缺少模型目录的来源地址 `{}`",
            crate::model_catalog::SOURCE_URL
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 按 HTTP 语义发一次请求，只取状态码（不碰 agent 内部）。
    async fn 请求(
        state: &crate::state::SharedState,
        method: &str,
        uri: &str,
    ) -> axum::http::StatusCode {
        use tower::ServiceExt as _;
        let app = crate::routes::router().with_state(state.clone());
        let req = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .body(axum::body::Body::empty())
            .expect("构造请求失败");
        app.oneshot(req).await.expect("路由不应 panic").status()
    }

    /// 查询串转义：`cwd` 里可能有空格、`\`、中文，需要按 RFC 3986 转义。
    fn 查询转义(s: &str) -> String {
        s.chars()
            .map(|c| match c {
                'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' | '/' | ':' => {
                    c.to_string()
                }
                _ => c
                    .to_string()
                    .bytes()
                    .map(|b| format!("%{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(""),
            })
            .collect()
    }

    /// 防的漂移：FACTS 里承诺的端点被改名或删除 —— 模型照着 FACTS 去调
    /// `POST /api/mcp/reload`，拿到 405 却无从判断是「配置错了」还是「端点不存在」。
    ///
    /// 这是「文档承诺 ↔ 真实路由表」的同源断言：路由用真 `router()` + oneshot 打，
    /// 而不是去源码里找字符串。
    ///
    /// **为何断言的是具体状态码而不是 `!= 404`**：路由表里有个 `/*path` 的 GET 兼容
    /// （前端刷新回 index.html），删掉某个具体路由后请求会落到它上面并返回
    /// **405 Method Not Allowed** 而非 404 —— 用 `!= 404` 会在路由被删时照绿（假绿）。
    /// 反向对照：把 `routes::router()` 里的 `.route("/api/mcp/reload", ...)` 整行临时删除，
    /// 本用例必须变红。
    #[tokio::test]
    async fn 事实_承诺的端点与真实路由同源() {
        use axum::http::StatusCode;
        let (state, dir) = crate::test_support::state("facts-routes");
        let cwd = 查询转义(&dir.to_string_lossy());
        let cases = [
            ("GET", "/api/mcp/servers", "GET /api/mcp/servers"),
            ("POST", "/api/mcp/reload", "POST /api/mcp/reload"),
            ("GET", "/api/plugins/servers", "GET /api/plugins/servers"),
            ("POST", "/api/plugins/reload", "POST /api/plugins/reload"),
            (
                "GET",
                "/api/model-catalog?q=glm",
                "GET /api/model-catalog?q=",
            ),
        ];
        for (method, path, documented) in cases {
            assert!(
                body().contains(documented),
                "硬事实里未登记端点 `{documented}`"
            );
            assert_eq!(
                请求(&state, method, path).await,
                StatusCode::OK,
                "FACTS 承诺的端点 `{documented}` 未按预期命中路由"
            );
        }
        // 健康端点：读数正常时 200，半死时 503（两者都算「路由在」，404/405 才算漂移）。
        assert!(body().contains("GET /api/health"), "硬事实里未登记健康端点");
        let health = 请求(&state, "GET", "/api/health").await;
        assert!(
            health == StatusCode::OK || health == StatusCode::SERVICE_UNAVAILABLE,
            "GET /api/health 未命中路由（实际 {health}）"
        );
        // 带 `:name` 的路径：FACTS 写的是模板，真实请求要塞一个真模式名
        assert!(
            body().contains("GET /api/modes/:name"),
            "硬事实里未登记模式读取端点的模板路径"
        );
        assert_eq!(
            请求(&state, "GET", &format!("/api/modes/default?cwd={cwd}")).await,
            StatusCode::OK,
            "FACTS 承诺的 `GET /api/modes/:name` 未按预期命中路由"
        );

        // 反向面：FACTS 声称**已删除**的端点不得真的还在。
        // 与上面同源同理——「说删了但其实没删」与「说在但其实没在」都是事实漂移；
        // 模型据此写代码时会多写一段早已不存在的调用（或者反之不敢用）。
        assert!(
            body().contains("GET/PUT /api/tools/policy"),
            "硬事实应以「已删除」口径提到旧的 tools/policy 端点"
        );
        for (method, path) in [("GET", "/api/tools/policy"), ("PUT", "/api/tools/policy")] {
            let st = 请求(&state, method, path).await;
            assert!(
                st != StatusCode::OK,
                "FACTS 声称 `{method} {path}` 已整份删除，实际却返回 200"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：FACTS 说 MCP 配置的顶层键是 `mcpServers`，而代码里的 serde 键改了
    /// （改字段名 / 去掉 `rename_all`）—— 用户按 FACTS 写的 `mcp.json` 会被整份忽略，
    /// 表现为「所有 server 凭空消失」。
    ///
    /// 断言取「代码真的认哪个键」，并附反例证明这不是同义反复。
    /// 反向对照：去掉 `McpConfigFile` 上的 `#[serde(rename_all = "camelCase")]`，
    /// 正例（`mcpServers`）会解析出 0 条 → 本用例必须变红。
    #[tokio::test]
    async fn 事实_mcp顶层键与解析器同源() {
        let dir = crate::test_support::fresh_temp_dir("facts-mcp-key");
        std::fs::write(
            dir.join("mcp.json"),
            r#"{ "mcpServers": { "probe": { "command": "node" } } }"#,
        )
        .expect("写 mcp.json 失败");
        let mgr = crate::mcp::McpManager::load_with_project(&dir, &dir);
        assert_eq!(
            mgr.status().await.len(),
            1,
            "FACTS 写的顶层键 `mcpServers` 应被解析成 1 个 server"
        );

        // 反例：Rust 字段名的 snake_case 形态不是线上的键（否则上一条断言是同义反复）
        std::fs::write(
            dir.join("mcp.json"),
            r#"{ "mcp_servers": { "probe": { "command": "node" } } }"#,
        )
        .expect("写 mcp.json 失败");
        let mgr2 = crate::mcp::McpManager::load_with_project(&dir, &dir);
        assert!(
            mgr2.status().await.is_empty(),
            "`mcp_servers` 不是线上的键，不得被接受"
        );

        assert!(
            body().contains("mcpServers"),
            "硬事实必须写明 MCP 配置真实的顶层键"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：FACTS 写「`plugins.json`（顶层键 `plugins`，每项 `name`/`url`/`vars`/`enabled`）」，
    /// 而顶层键或某个字段的 serde 名被改 —— 用户按 FACTS 写的插件静默不生效（连一条错误都没有）。
    ///
    /// 反向对照：给 `PluginConfig` 的 `vars` 字段临时加 `#[serde(rename = "vars2")]`，
    /// 本用例必须变红（`vars_keys` 会变空）。
    #[tokio::test]
    async fn 事实_插件配置键名与解析器同源() {
        let dir = crate::test_support::fresh_temp_dir("facts-plugin-key");
        std::fs::write(
            dir.join("plugins.json"),
            r#"{ "plugins": [ { "name": "probe", "url": "http://127.0.0.1:1", "vars": { "token": "t" }, "enabled": false } ] }"#,
        )
        .expect("写 plugins.json 失败");
        // `enabled: false` 保证不发起任何连接（本用例不依赖网络）
        let mgr = crate::plugins::PluginManager::load(&dir, crate::llm::build_client());
        let st = mgr.status().await;
        assert_eq!(
            st.len(),
            1,
            "FACTS 写的顶层键 `plugins` 应被解析成 1 个插件"
        );
        assert_eq!(
            st[0]["name"],
            serde_json::json!("probe"),
            "字段 `name` 的键名漂了"
        );
        assert_eq!(
            st[0]["url"],
            serde_json::json!("http://127.0.0.1:1"),
            "字段 `url` 的键名漂了"
        );
        assert_eq!(
            st[0]["enabled"],
            serde_json::json!(false),
            "字段 `enabled` 的键名漂了"
        );
        assert_eq!(
            st[0]["vars_keys"],
            serde_json::json!(["token"]),
            "字段 `vars` 的键名漂了"
        );
        for needle in [
            "plugins.json",
            "`plugins`",
            "`name`",
            "`url`",
            "`vars`",
            "`enabled`",
        ] {
            assert!(
                body().contains(needle),
                "硬事实缺少插件配置契约项 `{needle}`"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 起一个真实的 mock 插件服务器（真 HTTP，不 mock 网络栈），返回根地址与句柄。
    ///
    /// 两个端点各记录自己被打过的次数：只要计数非零，就证明 coder 真的按这个路径去调了。
    async fn 起mock插件服务器() -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let manifest_hits = Arc::new(AtomicUsize::new(0));
        let invoke_hits = Arc::new(AtomicUsize::new(0));
        let m = manifest_hits.clone();
        let i = invoke_hits.clone();

        let app = axum::Router::new()
            .route(
                "/manifest",
                axum::routing::get(move || {
                    let m = m.clone();
                    async move {
                        m.fetch_add(1, Ordering::SeqCst);
                        axum::Json(serde_json::json!({
                            "name": "probe",
                            "version": "1",
                            "tools": [ { "name": "echo", "description": "回显" } ]
                        }))
                    }
                }),
            )
            .route(
                "/tools/:tool/invoke",
                axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                    let i = i.clone();
                    async move {
                        i.fetch_add(1, Ordering::SeqCst);
                        // 把收到的 body 原样回显，供断言 `_coder` 信封确实被注入
                        axum::Json(serde_json::json!({
                            "content": serde_json::to_string(&body).unwrap_or_default()
                        }))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定 mock 插件端口失败");
        let addr = listener.local_addr().expect("取本机地址失败");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), manifest_hits, invoke_hits, handle)
    }

    /// 防的漂移：FACTS 写的插件 REST 契约（`GET /manifest`、`POST /tools/<工具名>/invoke`、
    /// `_coder` 信封里的 `session_id`/`cwd`/`vars`）与代码真实发出的请求脱节 ——
    /// 用户按 FACTS 写的插件服务器会永远收不到请求或被路径打偏。
    ///
    /// 这是**真 HTTP** 同源断言：起一个本地 mock 服务器，让 coder 真的连它、真的调它，
    /// 再拿它收到的路径与 body 去要求 FACTS 写同一件事。
    /// 反向对照：把 `plugins::endpoint(&cfg.url, "manifest")` 临时改成 `"manifest2"`，
    /// 本用例必须变红（manifest_hits 停在 0，连接失败）。
    #[tokio::test]
    async fn 事实_插件REST契约与真实请求同源() {
        use std::sync::atomic::Ordering;
        let (base, manifest_hits, invoke_hits, handle) = 起mock插件服务器().await;

        let dir = crate::test_support::fresh_temp_dir("facts-plugin-rest");
        std::fs::write(
            dir.join("plugins.json"),
            format!(
                r#"{{ "plugins": [ {{ "name": "probe", "url": "{base}", "vars": {{ "token": "secret-token" }} }} ] }}"#
            ),
        )
        .expect("写 plugins.json 失败");

        let mgr = crate::plugins::PluginManager::load(&dir, crate::llm::build_client());
        mgr.connect_eager().await;

        // ① `GET /manifest` 真的被调了，且工具名按 FACTS 写的命名空间拼出
        assert!(
            manifest_hits.load(Ordering::SeqCst) > 0,
            "coder 未按 `GET /manifest` 拉取工具清单"
        );
        let tools = mgr.tool_defs().await;
        let full = format!(
            "{}{}{}",
            crate::plugins::TOOL_PREFIX,
            "probe",
            crate::plugins::TOOL_SEPARATOR
        ) + "echo";
        assert!(
            tools.iter().any(|t| t.name == full),
            "插件工具全名应为 `{full}`，实际: {:?}",
            tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>()
        );

        // ② 调用它：`POST /tools/<工具名>/invoke` 真的被调了（路径里的工具名就是全名中段）
        let r = mgr
            .call_by_full_name(&full, &serde_json::json!({ "x": 1 }), "sid-1", "D:/w")
            .await
            .expect("全名属于已配置插件，不得回落内置");
        assert_eq!(r["ok"], serde_json::json!(true), "调用应成功: {r}");
        assert!(
            invoke_hits.load(Ordering::SeqCst) > 0,
            "coder 未按 `POST /tools/<工具名>/invoke` 调用插件"
        );

        // ③ `_coder` 信封的三个键与配置变量确实原样到达插件（由 mock 回显 body 验证）
        let echoed: serde_json::Value =
            serde_json::from_str(r["output"].as_str().expect("mock 应回显 body 字符串"))
                .expect("回显内容应是 JSON");
        assert_eq!(echoed["_coder"]["session_id"], serde_json::json!("sid-1"));
        assert_eq!(echoed["_coder"]["cwd"], serde_json::json!("D:/w"));
        assert_eq!(
            echoed["_coder"]["vars"]["token"],
            serde_json::json!("secret-token"),
            "`vars` 应随 _coder 信封原样送达"
        );

        // ④ FACTS 必须写出同一套契约
        for needle in [
            "`GET /manifest`",
            "`POST /tools/<工具名>/invoke`",
            "`_coder`",
            "`session_id`",
            "`cwd`",
            "`vars`",
            "返回纯文本或 `content` 字段 JSON",
        ] {
            assert!(
                body().contains(needle),
                "硬事实缺少插件 REST 契约项 `{needle}`"
            );
        }

        handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：`messages` 表把工具结果的列名改了（或改成把结果写进 `content`），
    /// FACTS 仍写「工具结果在 `tool_result` 列；`role='tool'` 行的 `content` 为空」——
    /// 模型/前端会按错的口径查库，永远查不到工具结果。
    ///
    /// 同源方式是**真写一条再读一条**：不从源码里找字符串，而是拿代码自己的写入 API
    /// （`NewMessage::tool_result`）落库，再断言 FACTS 描述的那个列真能读到、另一个真为空。
    /// 反向对照：把 `Db::insert_message` 的 INSERT 里 `tool_result` 与 `content` 两列临时对调，
    /// 本用例必须变红。
    #[test]
    fn 事实_工具结果列与真实写入同源() {
        let (db, dir) = crate::test_support::db("facts-tool-result-col");
        let sid = db.create_session("D:/w").expect("建会话失败").id;
        db.insert_message(
            &sid,
            crate::db::NewMessage::tool_result("call-1", "read_file", "{}", "工具结果正文"),
        )
        .expect("写入工具结果消息失败");
        let msgs = db.list_messages(&sid).expect("读消息失败");
        let tool_msg = msgs
            .iter()
            .find(|m| m.role == "tool")
            .expect("应有一条 role='tool' 的消息");

        assert_eq!(
            tool_msg.tool_result.as_deref(),
            Some("工具结果正文"),
            "工具结果应落在 `tool_result` 列"
        );
        assert!(
            tool_msg.content.is_none(),
            "`role='tool'` 行的 `content` 必须为空，实际: {:?}",
            tool_msg.content
        );

        // FACTS 必须把同一件事写给模型（列名与「content 为空」两句都要在）
        for needle in [
            "`messages` 表的 `tool_result` 列",
            "`role='tool'` 行的 `content` 为空",
        ] {
            assert!(
                body().contains(needle),
                "硬事实缺少工具结果列约定: {needle}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：模式 frontmatter 的字段名被改（`read_only` / `tools` / `external` / `skills` /
    /// `lock`），FACTS 仍列旧键名 —— 用户照 FACTS 写的模式定义会静默失效
    /// （解析器只 warn 并跳过，模块却照常启动，看不出是「键名写错了」）。
    ///
    /// 同源方式是**真写一个容器再读回来**：拿解析器自己的输出反证这些键真的被认。
    /// 反向对照：把 `modes::parse_file` 里 `frontmatter::value(fm.head, "read_only")`
    /// 临时改成 `"readonly"`，本用例必须变红（`read_only` 会回落成 false）。
    ///
    /// **`subagent_mode` 已于 2026-10-09 删除**，因此不在这里断言它被认得——
    /// 「删掉的键不该出现在 FACTS 里」由下面的反向断言守（FACTS 不得再提它）。
    #[test]
    fn 事实_模式字段名与解析器同源() {
        let dir = crate::test_support::fresh_temp_dir("facts-mode-keys");
        // 容器布局：`<工作区>/.coder/modes/<模式名>/mode.md`
        let container = dir.join(crate::modes::MODES_DIR).join("probe");
        std::fs::create_dir_all(&container).expect("建模式容器失败");
        std::fs::write(
            container.join(crate::modes::MODE_FILE),
            "---\nname: probe\ndescription: 探针\nread_only: true\ntools: [read_file]\nexternal: false\nskills: none\nlock: true\n---\n正文即专属指令\n",
        )
        .expect("写模式定义失败");

        let m = crate::modes::get(&dir.to_string_lossy(), "probe").expect("探针模式应被解析出来");
        assert!(m.read_only, "`read_only` 键名漂了（被当成 false）");
        assert_eq!(
            m.tools.as_deref(),
            Some(&["read_file".to_string()][..]),
            "`tools` 键名漂了"
        );
        assert!(!m.external, "`external` 键名漂了（回落成 true）");
        assert_eq!(
            m.skills,
            crate::modes::ModeSkills::None,
            "`skills` 键名漂了（回落成 all）"
        );
        assert!(m.lock, "`lock` 键名漂了");
        assert_eq!(m.prompt.trim(), "正文即专属指令", "正文应原样作为专属指令");

        // FACTS 必须列出同一批键名
        for key in ["read_only", "tools", "external", "skills", "lock"] {
            assert!(
                body().contains(key),
                "硬事实缺少模式 frontmatter 字段 `{key}`"
            );
        }
        assert!(
            body().contains(".coder/modes/"),
            "硬事实必须写明模式定义位置"
        );
        // 已删除的键不得留在 FACTS 里：模型照它写会被安静忽略，然后它以为「配置生效了」
        assert!(
            !body().contains("subagent_mode"),
            "FACTS 仍在提已删除的 `subagent_mode`（会被安静忽略，模型以为生效了）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：FACTS 说「整段上下文只在会话首轮注入并落库（`kind='context'`）」，
    /// 而 `CONTEXT_MESSAGE_KIND` 的值被改 —— 模型会去查一个不存在的 kind；
    /// 更阴的是这条事实的**落库标记**与 FACTS 写的字面值脱节，而它正是判「要不要再注入一次」的依据。
    ///
    /// 同源方式：拿常量真的落一条，再用判据函数读回来。
    /// 反向对照：把 `db::CONTEXT_MESSAGE_KIND` 临时改成 `"ctx"`，本用例必须变红。
    #[test]
    fn 事实_上下文段落库标记与常量同源() {
        let (db, dir) = crate::test_support::db("facts-context-kind");
        let sid = db.create_session("D:/w").expect("建会话失败").id;
        assert!(
            !db.has_context_message(&sid).expect("查询失败"),
            "新会话不应已有上下文段"
        );
        db.insert_context_message(&sid, "上下文正文")
            .expect("写入上下文段失败");
        assert!(
            db.has_context_message(&sid).expect("查询失败"),
            "按 `CONTEXT_MESSAGE_KIND` 写入后，判据函数应认得它（两者同源）"
        );
        let kind_hint = format!("`kind='{}'`", crate::db::CONTEXT_MESSAGE_KIND);
        assert!(
            body().contains(kind_hint.as_str()),
            "硬事实必须写明上下文段的真实落库标记: {kind_hint}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：FACTS 写「默认监听 `127.0.0.1:7610`；开启局域网（设置项 `lan_enabled`）
    /// 后改绑 `0.0.0.0`」—— 绑定地址的判据或设置项键名被改，FACTS 仍写旧值，
    /// 模型会按错的键名去写设置、或以为开了局域网还是只绑回环。
    ///
    /// 同源方式：调用真正的地址构造函数 `lan_bind_addr` 取两个分支的真实值。
    ///
    /// **为何局域网分支只断言主机位**：`lan_bind_addr` 两个分支的**端口相同**（都是同一个 `port`），
    /// 而 FACTS 已在回环分支写全了 `127.0.0.1:<port>` —— 局域网分支再要求带上一个重复的端口，
    /// 是把「措辞重复」当成「事实」，会误判正确文案为漂移（本用例首次运行时就是这么红的）。
    /// 故这里只要求主机位 `0.0.0.0` 写明（端口由回环分支的断言覆盖），并在下方用
    /// 两个分支的实际字符串值反证「两分支只有主机位不同」。
    ///
    /// 反向对照：把 `main.rs::lan_bind_addr` 里的 `"0.0.0.0"` 临时改成 `"0.0.0.1"`，
    /// 本用例必须变红。
    #[test]
    fn 事实_监听地址与绑定函数同源() {
        let port = 默认端口();
        let loopback = crate::lan_bind_addr(port, false);
        let lan = crate::lan_bind_addr(port, true);
        assert_eq!(loopback, format!("127.0.0.1:{port}"));
        assert_eq!(lan, format!("0.0.0.0:{port}"));
        // 两分支只有主机位不同：端口由同一个 `port` 给出（下面只要求 FACTS 写主机位就够了）
        assert_eq!(
            loopback.rsplit_once(':').map(|(_, p)| p),
            lan.rsplit_once(':').map(|(_, p)| p),
            "两分支应共用同一端口：改动端口只需改一处"
        );
        断言含完整值(
            &loopback,
            "lan_bind_addr(port, false) —— 未开局域网时的真实监听地址（含端口）",
        );
        let lan_host = lan
            .rsplit_once(':')
            .map(|(h, _)| h.to_string())
            .expect("应能拆出主机位");
        断言含完整值(
            &lan_host,
            "lan_bind_addr(port, true) 的主机位 —— 开启局域网后的真实绑定主机",
        );
        assert!(
            body().contains("lan_enabled"),
            "硬事实必须写明控制局域网绑定的设置项键名"
        );
    }

    /// 防的漂移：FACTS 写「配置文件统一经 `encoding::decode_file_bytes` 读取……
    /// 但保存配置一律用 UTF-8 无 BOM」，而某一处读取改用 `read_to_string`（UTF-16/BOM
    /// 文件被静默丢弃）—— 用户按 FACTS 的「可读」预期用记事本存的配置会凭空消失。
    ///
    /// 同源方式：对配置读取**真造一份 UTF-8 BOM 文件**，断言它仍被解析出内容（行为同源）；
    /// 并直接检查 `encoding.rs` 里的 BOM 表真的认三类 BOM（这是那段事实的技术前提）。
    /// 反向对照：把 `mcp/mod.rs` 的 `decode_file_bytes(&bytes).text` 临时换成
    /// `String::from_utf8_lossy(&bytes).into_owned()`，本用例必须变红（BOM 会让 JSON 解析失败）。
    #[tokio::test]
    async fn 事实_编码口径与BOM表同源() {
        // ① BOM 表本身：FACTS 声称「UTF-8 BOM、带 BOM 的 UTF-16 / UTF-32 都会正确解码」
        let utf8_bom = [0xEF, 0xBB, 0xBF];
        for (label, bytes) in [
            ("UTF-8 BOM", utf8_bom.to_vec()),
            ("UTF-16LE", vec![0xFF, 0xFE, b'a', 0x00]),
            ("UTF-16BE", vec![0xFE, 0xFF, 0x00, b'a']),
            ("UTF-32LE", vec![0xFF, 0xFE, 0x00, 0x00, b'a', 0, 0, 0]),
        ] {
            let d = crate::tools::encoding::decode_file_bytes(&bytes);
            assert!(
                !d.bom.is_empty(),
                "{label} 的 BOM 应被 BOM 表识别（FACTS 声称可读）"
            );
        }

        // ② 行为：带 UTF-8 BOM 的 mcp.json / plugins.json 仍被解析出条目
        let dir = crate::test_support::fresh_temp_dir("facts-bom");
        let bom_write = |name: &str, json: &str| {
            let mut bytes = utf8_bom.to_vec();
            bytes.extend_from_slice(json.as_bytes());
            std::fs::write(dir.join(name), &bytes).expect("写 BOM 配置失败");
        };
        bom_write(
            "mcp.json",
            r#"{ "mcpServers": { "probe": { "command": "node" } } }"#,
        );
        bom_write(
            "plugins.json",
            r#"{ "plugins": [ { "name": "probe", "url": "http://127.0.0.1:1", "enabled": false } ] }"#,
        );
        let mcp = crate::mcp::McpManager::load_with_project(&dir, &dir);
        assert_eq!(
            mcp.status().await.len(),
            1,
            "带 UTF-8 BOM 的 mcp.json 应仍被解析（读路径必须走 decode_file_bytes）"
        );
        let plugins = crate::plugins::PluginManager::load(&dir, crate::llm::build_client());
        assert_eq!(
            plugins.status().await.len(),
            1,
            "带 UTF-8 BOM 的 plugins.json 应仍被解析（读路径必须走 decode_file_bytes）"
        );

        // ③ FACTS 必须写出同一口径
        assert!(
            body().contains("`encoding::decode_file_bytes`"),
            "硬事实必须写明配置读取统一走的解码入口"
        );
        assert!(
            body().contains("保存配置一律用 UTF-8 无 BOM"),
            "硬事实必须提醒保存侧的编码要求"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：FACTS 写「`tools` 缺失 = 不裁剪全量；`[]` = 全拒」，而模式解析或
    /// 限制构造把两种情形合并（把「没写」也当成空名单，或反之）—— 后果是所有没声明 `tools`
    /// 的模式突然什么工具都用不了（或一个本该全拒的模式变成全放开）。
    ///
    /// 同源方式：真写两个**容器**（一个不写 `tools`、一个写 `tools: []`），
    /// 拿解析器输出 + `Mode::restriction()` 的实际判定去要求 FACTS 的同一句话。
    /// 反向对照：把 `modes::parse_file` 里 `frontmatter::value(fm.head, "tools").map(...)`
    /// 改成 `.unwrap_or_default()`（使缺失不再表达 `None`），本用例必须变红。
    #[test]
    fn 事实_模式tools语义与限制构造同源() {
        let dir = crate::test_support::fresh_temp_dir("facts-mode-tools");
        let modes_dir = dir.join(crate::modes::MODES_DIR);
        // 容器布局：每个模式一个目录 + `mode.md`
        for (name, frontmatter) in [("omitted", ""), ("empty", "tools: []\n")] {
            let container = modes_dir.join(name);
            std::fs::create_dir_all(&container).expect("建模式容器失败");
            std::fs::write(
                container.join(crate::modes::MODE_FILE),
                format!("---\nname: {name}\n{frontmatter}---\n正文\n"),
            )
            .expect("写模式定义失败");
        }
        let cwd = dir.to_string_lossy().into_owned();

        // ① 没写 `tools` → `None` → 不裁剪（任意工具都放行）
        let omitted = crate::modes::get(&cwd, "omitted").expect("omitted 应存在");
        assert!(
            omitted.tools.is_none(),
            "未写 `tools` 必须解析成 `None`（不裁剪），实际: {:?}",
            omitted.tools
        );
        let r_omitted = omitted.restriction();
        for name in ["read_file", "write_file", "run_command", "spawn_subagent"] {
            assert!(
                r_omitted.permits(name),
                "`tools` 缺失 = 不裁剪全量，`{name}` 应放行"
            );
        }

        // ② 写了 `tools: []` → `Some(空)` → 全拒（与 ① 不可混为一谈）
        let empty = crate::modes::get(&cwd, "empty").expect("empty 应存在");
        assert_eq!(
            empty.tools.as_deref(),
            Some(&[][..]),
            "空 `tools: []` 必须解析成 `Some(空)`（全拒）"
        );
        let r_empty = empty.restriction();
        for name in ["read_file", "write_file", "run_command"] {
            assert!(
                !r_empty.permits(name),
                "`tools: []` = 全拒，`{name}` 不得放行"
            );
        }

        // ③ FACTS 必须写出这两条不可混同的语义
        assert!(
            body().contains("`tools` 缺失 = 不裁剪全量"),
            "硬事实必须写明「`tools` 缺失 = 不裁剪全量」"
        );
        assert!(
            body().contains("`[]` = 全拒"),
            "硬事实必须写明「`[]` = 全拒」"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 防的漂移：FACTS 的「配置来源（项目级优先于全局）」是模型决定「该往哪个文件写」的依据，
    /// 而合并顺序一旦反过来（全局覆盖项目），模型会按 FACTS 写项目级配置却完全不生效。
    ///
    /// 同源方式：两份 `mcp.json` 写同名 server 不同 `command`，用 `status()` 的 `source`
    /// 与连接配置反证「项目覆盖全局」。
    /// 反向对照：把 `mcp::build_servers` 里两次 `merged.insert` 的顺序对调，本用例必须变红。
    #[tokio::test]
    async fn 事实_项目级优先于全局与合并实现同源() {
        let data = crate::test_support::fresh_temp_dir("facts-mcp-priority-data");
        let proj = crate::test_support::fresh_temp_dir("facts-mcp-priority-proj");
        std::fs::write(
            data.join("mcp.json"),
            r#"{ "mcpServers": { "shared": { "command": "global-cmd" }, "onlyGlobal": { "command": "g" } } }"#,
        )
        .expect("写全局 mcp.json 失败");
        std::fs::create_dir_all(proj.join(crate::paths::PROJECT_CONFIG_DIR))
            .expect("建 .coder 失败");
        std::fs::write(
            proj.join(crate::paths::PROJECT_CONFIG_DIR).join("mcp.json"),
            r#"{ "mcpServers": { "shared": { "command": "project-cmd" }, "onlyProject": { "command": "p" } } }"#,
        )
        .expect("写项目级 mcp.json 失败");

        let mgr = crate::mcp::McpManager::load_with_project(&data, &proj);
        let st = mgr.status().await;
        let by_name = |n: &str| {
            st.iter()
                .find(|s| s["name"] == serde_json::json!(n))
                .unwrap_or_else(|| panic!("应存在 server {n}: {st:?}"))
                .clone()
        };
        // ① 同名时项目级胜出，且 source 如实标为 project
        assert_eq!(
            by_name("shared")["source"],
            serde_json::json!("project"),
            "同名 server 应取项目级条目（项目级优先于全局）"
        );
        // ② 单侧独有的条目两侧都保留（不是「项目存在就整份取代全局」）
        assert_eq!(by_name("onlyGlobal")["source"], serde_json::json!("global"));
        assert_eq!(
            by_name("onlyProject")["source"],
            serde_json::json!("project")
        );

        // ③ FACTS 必须写明这条优先级
        assert!(
            body().contains("项目级优先于全局"),
            "硬事实必须写明配置来源的优先级（项目级优先于全局）"
        );
        assert!(
            body().contains("工作区 `.coder/mcp.json`，兜底是数据目录 `mcp.json`"),
            "硬事实必须写明 MCP 配置的项目级/全局路径与兜底关系"
        );
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&proj);
    }
}
