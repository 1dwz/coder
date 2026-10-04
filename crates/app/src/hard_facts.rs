//! 系统段的**硬事实**：不可丢失、不可被外部覆盖的工程事实。
//!
//! # 为什么单独成模块
//!
//! 系统段的内容按**可变性**分两类，必须分开存放：
//!
//! - **软内容（可替换）**：身份与人格，来自 `resources/system-instruction.xml` 的 `<role>`，
//!   并可被 `<工作区>/.coder/system.md` 或 `<数据目录>/system.md` **整段覆盖**。
//!   它表达「这个智能体是谁」，属可配置项。
//! - **硬事实（不可丢）**：各级配置路径、生效方式差异、各项上限等**运行期客观事实**。
//!   模型缺了它们就会凭猜测操作（例如误以为 `plugins.json` 也会自动热重载、把端口猜成 3000）。
//!   这类内容一律以 Rust 常量固化在代码里，**不写进 XML**——因为 XML 可被外部文件整体替换，
//!   写进去就等于「一次替换即永久丢失」。
//!
//! 因此本模块的常量**只增不改语义**，且不读任何文件、不依赖任何运行时状态：
//! 它们是编译进 exe 的常量，任何情况下都会出现在 system 段里。
//!
//! # 维护约定
//!
//! - 改端口、路径、字段名、常量值、命令或 API 端点后，**必须同步改本文件**。
//! - 这里只放「无论如何都要让模型知道」的事实；能由工具返回的动态信息（时间、目录列表）不放。
//! - 不含反斜杠：`system_prompt.rs::tests::系统指令无反斜杠无时间戳` 断言整个 system 段零反斜杠，
//!   Windows 路径一律写正斜杠。

/// 硬事实段标题（渲染为 `## {TITLE}`）。
pub const TITLE: &str = "工程事实";

/// 硬事实段正文（逐行，每行一条事实或一个小标题）。
///
/// 这些事实与 `<role>` 完全解耦：无论 `<role>` 被如何替换，它们都必须送达模型。
pub const BODY: &str = "\
以下事实由代码固化，任何情况下都成立；涉及这些方面一律以此为准，不得凭猜测行事。

### 配置来源（项目级优先于全局）
- 工作区根：进程工作目录，可由 `CODER_PROJECT_DIR` 覆盖
- 数据目录：默认 `%APPDATA%/coder/`，可由 `CODER_DATA_DIR` 覆盖
- 身份与追加指令：工作区 `.coder/system.md` 与 `.coder/system_append.md`，兜底是数据目录下同名文件
- 规则：工作区 `.coder/rules/` 全部文件 + 工作区根 `AGENTS.md`（仅项目级）
- 记忆：工作区 `.coder/memory/` 下的 `.md` 与 `.txt`（仅项目级）
- 技能：数据目录 `skills/` 的子目录，每个含 `SKILL.md`（仅全局级）
- 子代理：工作区 `.coder/agents/` 下的 `.md`，兜底是数据目录 `agents/`
- MCP：工作区 `.coder/mcp.json`，兜底是数据目录 `mcp.json`（顶层键 `mcpServers`）
- 插件：数据目录 `plugins.json`（仅全局级）
- 工具开关：工作区 `.coder/tools.json`（仅项目级）

### 配置生效方式（易错）
- `mcp.json` 有热重载：每 5 秒比对文件指纹，改动无需重启；要立即生效调 `POST /api/mcp/reload`
- `plugins.json` 有热重载：同上；要立即生效调 `POST /api/plugins/reload`
- 规则、记忆、技能、子代理每轮组装上下文时重读，改动下一轮即生效
- `.coder/tools.json` 无监测线程但**改动立即生效**：**每个工具轮**开头比对指纹（mtime+大小）重建下发集合。**默认不裁剪**（无该文件或未写 `tools` 字段即全开）；写了 `tools` 数组即**白名单**，未列入的内置工具不下发也不可执行；`update_plan` 与 `finish_task` **恒开**，插件工具不受约束；MCP 轴由 `mcp.static` 控制（默认 false）。两条轴**各自独立解析**，写错只影响自己，问题见 `GET /api/tools/policy` 的 `problems`

### 规模上限
- 规则：单条 64 KiB、50 条、总体积 256 KiB
- 记忆清单：60 条
- 技能：正文 30 KiB、40 条、单条描述 200 字符
- 身份文件：32 KiB

### 运行与排查
- HTTP 服务默认监听 7610 端口，实际以进程监听为准
- 数据库是数据目录下的 `data.db`，不是 `coder.db`
- 工具结果在 `messages` 表的 `tool_result` 列；`role='tool'` 行的 `content` 为空
- `GET /api/health` 返回真实读数，不得硬编码
- 配置文件必须 UTF-8 无 BOM；带 BOM 或 UTF-16 会解析失败并被静默丢弃

### 扩展工具
- MCP 工具全名 `mcp__服务名__工具名`；插件工具全名 `ex__插件名__工具名`；前缀不同，同名会被上游以 400 拒收
- 查 MCP 状态先读 `GET /api/mcp/servers`；查插件先读 `GET /api/plugins/servers`
- 插件是纯 REST 三端点（任何语言能写 HTTP 即可）：`GET /manifest` 返回 `name`/`version`/`instructions`（注入 system 的片段）/`vars`/`tools`；`POST /tools/<工具名>/invoke` 收工具参数加 coder 注入的 `_coder` 信封（`session_id`/`cwd`/`vars`），返回纯文本或 `content` 字段 JSON；配置在数据目录 `plugins.json`（顶层键 `plugins`，每项 `name`/`url`/`vars`/`enabled`）
- 改完 `plugins.json` 无需重启（5 秒生效），要立刻生效调 `POST /api/plugins/reload`；插件工具名加前缀 `ex__<插件名>__`，不与内置或 MCP 撞名";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 硬事实段非空且含关键路径() {
        assert!(!TITLE.trim().is_empty());
        assert!(!BODY.trim().is_empty());
        for needle in [
            "CODER_PROJECT_DIR",
            "CODER_DATA_DIR",
            ".coder/rules/",
            ".coder/memory/",
            ".coder/mcp.json",
            "plugins.json",
            "AGENTS.md",
        ] {
            assert!(BODY.contains(needle), "硬事实缺少关键路径: {needle}");
        }
    }

    /// 项目级工具开关（`.coder/tools.json`）是**可选收窄**，且只有项目级一层。
    ///
    /// 模型必须知道默认是**不裁剪**（缺文件即全开、写了 `tools` 才是白名单）——否则它会
    /// 拿着「默认只有三个工具」的旧印象拒绝用户的合理要求，或反复去猜边界。
    ///
    /// 反向也钉：已删除的 `POST /api/tools/reload` 与 `scope: global` 不得再出现，
    /// 那是旧子系统的接口，写了模型就会去调一个不存在的路径。
    #[test]
    fn 硬事实描述项目级工具开关() {
        assert!(
            BODY.contains(".coder/tools.json"),
            "工具开关是项目级配置，硬事实必须描述它"
        );
        // 要点逐条钉住：「不裁剪」是默认语义、「白名单」是写了之后的语义、
        // 「立即生效」是时机、「恒开」是协议工具的例外。
        for must in ["不裁剪", "白名单", "立即生效", "恒开"] {
            assert!(BODY.contains(must), "硬事实缺少工具开关要点: {must}");
        }
        // 旧的默认描述必须消失（它描述的行为已被改变，留着会直接误导模型）
        for stale in ["只启用 `read_file`", "静态白名单且为空"] {
            assert!(!BODY.contains(stale), "旧默认描述必须消失: {stale}");
        }
        assert!(
            !BODY.contains("scope: global"),
            "全局层不存工具策略，不得再描述已删除的 scope 字段"
        );
        assert!(
            !BODY.contains("POST /api/tools/reload"),
            "该端点已随旧子系统删除，不得再向模型描述"
        );
    }

    /// `plugins.json` 现已有热重载（与 mcp.json 同口径）。这条**曾经是反例**
    /// （旧实现只在启动读一次、必须重启），改错了会让模型误以为改完要重启而不敢自建插件。
    #[test]
    fn 硬事实写明插件有热重载() {
        assert!(
            BODY.contains("`plugins.json` 有热重载"),
            "必须明确 plugins.json 已支持热重载"
        );
        assert!(
            BODY.contains("/api/plugins/reload"),
            "必须给出插件手动重载端点"
        );
        assert!(
            BODY.contains("/api/mcp/reload"),
            "必须给出 MCP 手动重载端点（两者都要有）"
        );
        // 旧的反例表述不得残留
        assert!(
            !BODY.contains("没有热重载"),
            "不得再声称 plugins.json 无热重载"
        );
    }

    /// 工具开关的生效时机与「写错不会整份失效」必须写进硬事实。
    ///
    /// 两条都是模型**无法从代码里看出来、且会直接影响行为**的事实：
    /// - 生效时机：用户问「我刚关掉了它在跑的命令工具，为什么它还在跑」时，模型要能回答。
    ///   旧文案写的是「下一轮任务生效」（即本任务内不生效），那是被用户投诉的错事实。
    /// - 写错不至于整份失效：旧行为是一处写错就回落三个工具，模型据此会去「重写整份文件」。
    #[test]
    fn 硬事实写清工具开关立即生效且按轴解析() {
        assert!(
            BODY.contains("改动立即生效"),
            "必须写明工具开关改动立即生效"
        );
        assert!(
            BODY.contains("每个工具轮"),
            "要说清生效粒度（每个工具轮），否则模型无法解释「正在跑的任务」的行为"
        );
        assert!(
            !BODY.contains("下一轮任务生效"),
            "旧事实「下一轮任务生效」必须消失：它意味着本任务内关闭无效"
        );
        assert!(
            BODY.contains("各自独立解析"),
            "要说清两条轴独立解析（一处写错只影响它自己），否则模型会重写整份文件"
        );
    }

    /// system 段断言零反斜杠，硬事实里的 Windows 路径必须用正斜杠占位。
    #[test]
    fn 硬事实无反斜杠() {
        assert!(!BODY.contains('\\'), "硬事实不得含反斜杠（用正斜杠）");
    }

    /// system 段禁止时间戳（会击穿 KV cache 前缀复用）。
    #[test]
    fn 硬事实无时间戳() {
        for bad in ["当前时间", "今天", "2024-", "2025-", "2026-"] {
            assert!(!BODY.contains(bad), "硬事实不得含时间词: {bad}");
        }
    }
}
