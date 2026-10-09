//! 模式磁盘布局迁移：**旧扁平布局 → 容器布局**。
//!
//! ```text
//! 旧：<层>/modes/<模式名>.md             + <层>/modes/<模式名>-skills/<技能>/SKILL.md
//! 新：<层>/modes/<模式名>/mode.md        + <层>/modes/<模式名>/skills/<技能>/SKILL.md
//! ```
//!
//! # 为什么必须是一次性迁移而不是「两种布局都读」
//!
//! 「两种布局都读」的代价不是几行解析代码，而是**永久的两套语义**：同名在两个位置各有一份
//! 时谁赢、`DELETE` 删哪一份、界面显示哪个路径、热重载指纹覆盖哪些文件——每一条都要在
//! 两套布局上各判一次，而漏判的症状是「改了没生效」这类不报错的静默失效。
//! 迁移一次之后，磁盘上只剩一种布局，上述问题全部只有唯一答案。
//!
//! # 纪律
//!
//! - **只在目标不存在时移动**：新布局已经有一份时**不动**（用户已经按新布局手工建过），
//!   把旧的一份留在原地并在日志里点名——静默覆盖用户的新定义是最不可接受的失败方式。
//! - **逐项独立成败**：一个容器迁移失败不阻塞其余（一个坏名字不该让整层模式消失）。
//! - **幂等**：跑第二次时旧布局已不存在，全部跳过；结果与跑一次相同。
//! - **可回滚**：只在同一层内 `rename`（同卷原子操作），失败时旧文件仍在原处，磁盘不会
//!   出现「两边都没有」的中间态。迁移不删任何内容，只是搬家。
//! - **只搬 `.md` 文件本身**：旧的 `<名字>-skills/` 整个目录搬进容器成为 `skills/`，
//!   目录名统一（读侧只认 `skills/`，不再拼 `-skills` 后缀）。

use std::path::{Path, PathBuf};

/// 旧布局：模式专属技能目录的后缀（`<模式名>-skills`）。**只在本模块使用**。
///
/// 不作为对外常量导出：读侧一律只认 [`crate::modes::MODE_SKILLS_DIR`]，
/// 留着一个「读旧后缀」的公开入口就等于留了第二套布局。
const LEGACY_SKILLS_SUFFIX: &str = "-skills";

/// 一次迁移的结果（用于日志与测试断言）。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// 已迁移的模式名（旧 `.md` 已搬进容器）。
    pub migrated: Vec<String>,
    /// 跳过的模式名（新布局已存在，旧的一份保持原样）。
    pub skipped: Vec<String>,
    /// 逐项失败（`(模式名, 人读原因)`）——单项失败不影响其余。
    pub failed: Vec<(String, String)>,
}

impl Report {
    /// 本层是否什么都没做（日志降噪用）。
    pub fn is_empty(&self) -> bool {
        self.migrated.is_empty() && self.skipped.is_empty() && self.failed.is_empty()
    }
}

/// 迁移**两层**并记日志：全局层（数据目录 `modes/`）与项目层（`<工作区>/.coder/modes/`）。
///
/// 两个调用点共用（进程启动、以及每个会话开始任务时）——**必须是同一个函数**：启动时
/// 只覆盖进程当时的工作区，而会话按目录划分，另一目录的会话不会因此被迁到。
/// 幂等：已迁过的层整层跳过，重复调用零代价。
///
/// 迁移失败一律只记日志、不向上传播：模式是配置，读不到会回落内置表，
/// 而让启动或任务失败是更严重的后果。
pub fn migrate_all(project_dir: &Path) {
    for (label, dir) in [
        ("global", crate::paths::modes_dir()),
        ("project", project_dir.join(crate::modes::MODES_DIR)),
    ] {
        migrate_layer_logged(label, &dir);
    }
}

/// 迁移单层并记日志（[`migrate_all`] 的逐层实现）。
fn migrate_layer_logged(label: &str, dir: &Path) {
    if !dir.is_dir() {
        return; // 该层没有模式目录：正常状态
    }
    let report = migrate_layer(dir);
    if report.is_empty() {
        return;
    }
    tracing::info!(
        layer = label,
        dir = %dir.display(),
        migrated = report.migrated.len(),
        skipped = report.skipped.len(),
        failed = report.failed.len(),
        "模式布局迁移（旧扁平 → 容器）完成"
    );
    // 跳过的要**点名**：那是「新旧两份定义都在磁盘上、旧的没被搬走」的唯一线索。
    // 不点名的话，用户看到的现象是「我改了配置却没生效」，而日志里什么都没有。
    for name in &report.skipped {
        tracing::warn!(
            layer = label,
            name = %name,
            "新布局定义已存在，旧布局文件保持原样未迁移；请手工确认哪一份是想要的"
        );
    }
    for (name, why) in &report.failed {
        tracing::warn!(layer = label, name = %name, "模式迁移失败，已跳过: {why}");
    }
}

/// 迁移一个模式层目录（`<数据目录>/modes` 或 `<工作区>/.coder/modes`）。
///
/// 目录不存在时返回空报告（那是正常状态：本层没有自定义模式）。
pub fn migrate_layer(dir: &Path) -> Report {
    let mut report = Report::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return report;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        })
        .collect();
    // 目录项顺序不保证稳定；排序让报告与结果可复现。
    paths.sort();
    for old_file in paths {
        let Some(name) = old_file
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        // 名字必须是合法模式名：非法名（含路径分隔符等）连 `modes::valid_name` 都过不了，
        // 旧的解析器也会跳过它；迁移它就等于把一个坏文件搬进容器，此后只会更难发现。
        if !crate::modes::valid_name(&name) {
            report
                .failed
                .push((name.clone(), "名字非法（不作为模式解析）".to_string()));
            continue;
        }
        match migrate_one(dir, &name, &old_file) {
            Ok(true) => report.migrated.push(name),
            Ok(false) => report.skipped.push(name),
            Err(e) => report.failed.push((name, e)),
        }
    }
    report
}

/// 迁移单个模式。返回 `Ok(true)` = 已迁移，`Ok(false)` = 新布局已存在故跳过。
fn migrate_one(dir: &Path, name: &str, old_file: &Path) -> Result<bool, String> {
    let container = dir.join(name);
    let new_file = container.join(crate::modes::MODE_FILE);
    if new_file.exists() {
        // 新布局已有定义：**绝不覆盖**。旧文件留在原处，由调用方在日志里点名。
        return Ok(false);
    }
    // 建容器目录。若同名**文件**存在（不可能：上面已确认是目录或不存在），
    // create_dir_all 会失败并返回错误——不静默当作成功。
    std::fs::create_dir_all(&container).map_err(|e| format!("创建容器目录失败: {e}"))?;
    std::fs::rename(old_file, &new_file).map_err(|e| format!("移动定义文件失败: {e}"))?;
    // 旧专属技能目录 → 容器内 `skills/`。**整个目录搬家**（rename），不逐个技能搬：
    // 逐个搬会在中途失败时留下「一半在新、一半在旧」的分裂状态。
    let legacy_skills = dir.join(format!("{name}{LEGACY_SKILLS_SUFFIX}"));
    if legacy_skills.is_dir() {
        let new_skills = container.join(crate::modes::MODE_SKILLS_DIR);
        if new_skills.exists() {
            // 容器里已经有 `skills/`（用户手工建过）：保留它，旧目录留在原处不合并。
            // 合并两个目录的内容需要逐项决策（同名技能谁赢），而这是迁移不该做的判断。
            tracing::warn!(
                legacy = %legacy_skills.display(),
                existing = %new_skills.display(),
                "专属技能目录已存在于容器内，旧目录保持原样未合并"
            );
        } else {
            std::fs::rename(&legacy_skills, &new_skills)
                .map_err(|e| format!("移动专属技能目录失败: {e}"))?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        crate::test_support::fresh_temp_dir(&format!("modes-migrate-{tag}"))
    }

    /// 该临时工作区里的**项目级模式层目录**（`<工作区>/.coder/modes`）。
    ///
    /// 测试建的就是这一层：迁移的入参是「层目录」，而 `modes::collect` 只从
    /// `<cwd>/.coder/modes` 扫。两者必须是同一个路径，否则「迁移后能解析」这条断言
    /// 会因为解析器看的是另一个目录而永远为假（与迁移逻辑无关的假红）。
    fn layer(ws: &std::path::Path) -> PathBuf {
        let d = ws.join(crate::modes::MODES_DIR);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 旧布局 → 新布局：定义文件与专属技能目录都搬进容器，且**内容逐字节不变**。
    ///
    /// 反向对照：把 `migrate_one` 里的 `create_dir_all(&container)` 去掉，本用例即红
    /// （rename 会因目标目录不存在而失败）。
    #[test]
    fn 旧布局整体搬进容器且内容不变() {
        let ws = tmp("basic");
        let dir = layer(&ws);
        let body = "---\ndescription: 旧的\nskills: none\n---\n\n正文内容\n";
        std::fs::write(dir.join("legacy.md"), body).unwrap();
        let skill = dir.join("legacy-skills").join("demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: 专属\n---\n专属正文",
        )
        .unwrap();

        let r = migrate_layer(&dir);
        assert_eq!(r.migrated, vec!["legacy".to_string()], "{r:?}");
        assert!(r.skipped.is_empty() && r.failed.is_empty(), "{r:?}");

        // 旧路径不再存在
        assert!(!dir.join("legacy.md").exists(), "旧的 .md 必须已被搬走");
        assert!(
            !dir.join("legacy-skills").exists(),
            "旧的 -skills 目录必须已被搬走"
        );
        // 新路径就位、内容逐字节相同
        let new_file = dir.join("legacy").join(crate::modes::MODE_FILE);
        assert_eq!(std::fs::read_to_string(&new_file).unwrap(), body);
        assert!(dir
            .join("legacy")
            .join(crate::modes::MODE_SKILLS_DIR)
            .join("demo")
            .join("SKILL.md")
            .is_file());

        // 读侧必须真的能解析到它（迁移的全部意义就在这）
        let m = crate::modes::get(ws.to_str().unwrap(), "legacy").expect("迁移后应能解析");
        assert_eq!(m.description, "旧的");
        assert_eq!(m.skills, crate::modes::ModeSkills::None);
        assert_eq!(
            crate::skills::mode_skills_dir_of(m.file.as_deref().map(Path::new)),
            Some(dir.join("legacy").join(crate::modes::MODE_SKILLS_DIR))
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    /// 幂等：连跑两次，第二次什么都不做，且结果与第一次后一致。
    #[test]
    fn 迁移幂等() {
        let dir = tmp("idempotent");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("m.md"), "---\ndescription: x\n---\nbody\n").unwrap();

        let first = migrate_layer(&dir);
        assert_eq!(first.migrated, vec!["m".to_string()]);

        let second = migrate_layer(&dir);
        assert!(second.is_empty(), "第二次应无事可做: {second:?}");
        assert!(dir.join("m").join(crate::modes::MODE_FILE).is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **新布局已存在时绝不覆盖**：旧文件保持原样、被计入 `skipped`、新定义内容不被改写。
    ///
    /// 这是本模块最重要的一条纪律：静默覆盖用户已经按新布局写好的定义，
    /// 会让他「明明改过、却好像没生效」（改动被旧内容盖回去）。
    #[test]
    fn 新布局已存在时不覆盖并跳过() {
        let dir = tmp("no-overwrite");
        let container = dir.join("dup");
        std::fs::create_dir_all(&container).unwrap();
        std::fs::write(
            container.join(crate::modes::MODE_FILE),
            "---\ndescription: 新的\n---\n新正文\n",
        )
        .unwrap();
        std::fs::write(dir.join("dup.md"), "---\ndescription: 旧的\n---\n旧正文\n").unwrap();

        let r = migrate_layer(&dir);
        assert!(r.migrated.is_empty(), "不得迁移: {r:?}");
        assert_eq!(r.skipped, vec!["dup".to_string()], "{r:?}");
        // 新定义内容原封不动
        let kept = std::fs::read_to_string(container.join(crate::modes::MODE_FILE)).unwrap();
        assert!(kept.contains("新的"), "{kept}");
        // 旧文件仍在原处（不做任何破坏性动作）
        assert!(dir.join("dup.md").is_file(), "跳过的旧文件应保持原样");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 目标目录不存在 → 空报告（正常状态，不得报错、不得创建目录）。
    #[test]
    fn 目录不存在返回空报告() {
        let dir = tmp("missing");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(migrate_layer(&dir).is_empty());
        assert!(!dir.exists(), "不得凭空创建目录");
    }

    /// 非法名（含路径分隔符的旧文件）不被迁移，逐项失败但**不影响同层其余项**。
    ///
    /// 反向对照：去掉 `valid_name` 那一支，本用例的 `failed` 会变成 `migrated` 而红。
    #[test]
    fn 非法名跳过且不影响其余() {
        let dir = tmp("bad-name");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ok.md"), "---\ndescription: ok\n---\nb\n").unwrap();
        // 用一个合法名 + 一个带空格的名字（空格不在 valid_name 允许集里）
        std::fs::write(dir.join("bad name.md"), "---\ndescription: bad\n---\nb\n").unwrap();

        let r = migrate_layer(&dir);
        assert_eq!(r.migrated, vec!["ok".to_string()], "{r:?}");
        assert_eq!(r.failed.len(), 1, "{r:?}");
        assert_eq!(r.failed[0].0, "bad name");
        assert!(dir.join("bad name.md").is_file(), "非法名文件不得被搬走");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 没有旧专属技能目录时也照常迁移（`-skills` 是可选的）。
    #[test]
    fn 无专属技能目录时照常迁移() {
        let dir = tmp("no-skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("solo.md"), "---\ndescription: s\n---\nb\n").unwrap();
        let r = migrate_layer(&dir);
        assert_eq!(r.migrated, vec!["solo".to_string()], "{r:?}");
        assert!(!dir
            .join("solo")
            .join(crate::modes::MODE_SKILLS_DIR)
            .exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 容器内已有 `skills/` 时，旧 `-skills/` **不合并也不删除**（合并不是迁移该做的判断）。
    #[test]
    fn 容器内已有skills时旧目录保持原样() {
        let dir = tmp("skills-conflict");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("c.md"), "---\ndescription: c\n---\nb\n").unwrap();
        let legacy = dir.join("c-skills").join("keepme");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("SKILL.md"), "---\nname: keepme\n---\nb\n").unwrap();
        // 容器里用户已经手工建过 skills/（本次迁移不得合并两份内容）
        std::fs::create_dir_all(dir.join("c").join(crate::modes::MODE_SKILLS_DIR)).unwrap();

        let r = migrate_layer(&dir);
        assert_eq!(r.migrated, vec!["c".to_string()], "{r:?}");
        assert!(
            dir.join("c-skills").is_dir(),
            "旧目录在冲突时必须保持原样（不合并、不删除）"
        );
        assert!(dir.join("c").join(crate::modes::MODE_FILE).is_file());
        // 容器内原有的 skills/ 内容不得被旧目录覆盖
        assert!(dir.join("c").join(crate::modes::MODE_SKILLS_DIR).is_dir());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
