//! 旧宿主规则副本的清理：`<数据目录>/rules/coder-*.md`。
//!
//! # 为什么需要它（2026-12）
//!
//! 宿主自带规则层已整层删除：`build-in-rules/coder-*.md` 不再内嵌、不再释放。但**旧版本已经
//! 把那一批文件写在用户磁盘上了**——它们不带任何标记，规则系统会老老实实把它们当成
//! **全局规则**继续注入（实测那一批合计 36 KB：8 份 `alwaysApply` 每轮整段进上下文）。
//!
//! 所以启动时清一次：只删 `coder-` 前缀的 `.md`，用户自己的规则（同一目录、不带前缀）
//! **一个字节都不动**。删除是幂等的——目录不存在、文件已没了、删失败，都只 `warn`，
//! 绝不中止启动（与日志落盘、预设播种同一原则）。
//!
//! # 为什么不是「留着不删」
//!
//! 留着 = 用户的上下文里永远多一段没人维护的旧说明，而且只要它还在，`rules` 段里就会继续出现
//! 一份带「宿主」语义的正文——两套事实并存，改一处漏一处。

/// 旧宿主规则的文件名前缀。**这是「宿主留下的」与「用户自己写的」的唯一分界线**。
pub const LEGACY_PREFIX: &str = "coder-";

/// 删掉 `<数据目录>/rules/` 下所有 `coder-*.md`，返回实际删掉的份数。
///
/// 目录或文件不存在返回 `Ok(0)`（正常情况：新装机器上从没有过宿主规则）。
pub fn sweep() -> anyhow::Result<usize> {
    let dir = crate::paths::rules_dir();
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => {
            return Err(anyhow::Error::from(e).context(format!("读规则目录 {}", dir.display())))
        }
    };
    let mut removed = 0usize;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_legacy_rule(&name) {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            // 删失败只 warn：残留一份旧文件比「整批清理失败 + 启动报错」代价小。
            Err(e) => tracing::warn!(file = %name, "清理旧宿主规则失败: {e}"),
        }
    }
    if removed > 0 {
        tracing::info!(dir = %dir.display(), count = removed, "已清理旧版宿主规则副本");
    }
    Ok(removed)
}

/// 文件名是否属于旧宿主规则（判据唯一实现：清理循环与测试都从这里取）。
pub fn is_legacy_rule(file_name: &str) -> bool {
    file_name.starts_with(LEGACY_PREFIX) && file_name.to_ascii_lowercase().ends_with(".md")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只删 `coder-*.md`；用户规则（不带前缀、非 md）一个都不动。
    ///
    /// 反向对照：把 `is_legacy_rule` 的前缀判据去掉（无差别删）→ 本用例的「用户规则仍在」即红。
    #[test]
    fn 清理只针对旧宿主前缀() {
        let data = crate::test_support::fresh_temp_dir("legacy-host-sweep");
        let _pin = crate::test_support::pin_data_dir_at(&data);
        let dir = crate::paths::rules_dir();
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("coder-delivery.md"), "旧版宿主规则\n").unwrap();
        std::fs::write(dir.join("coder-notes.txt"), "旧版宿主的非 md 残留\n").unwrap();
        std::fs::write(dir.join("我的规则.md"), "用户规则\n").unwrap();
        std::fs::write(dir.join("my-coder-note.md"), "前缀在中间不算\n").unwrap();

        let removed = sweep().expect("清理应成功");

        assert_eq!(removed, 1, "只应删掉 coder-*.md");
        assert!(!dir.join("coder-delivery.md").exists(), "旧宿主规则应被删");
        assert!(dir.join("coder-notes.txt").exists(), "非 md 不在清理范围");
        assert!(dir.join("我的规则.md").exists(), "用户规则不得被动");
        assert!(dir.join("my-coder-note.md").exists(), "前缀在中间不算宿主");

        // 幂等：第二次跑没有可删的，仍然成功
        assert_eq!(sweep().unwrap(), 0);
    }

    /// 目录不存在不是错误（新装机器上从没有过宿主规则）。
    #[test]
    fn 目录不存在返回零() {
        let data = crate::test_support::fresh_temp_dir("legacy-host-absent");
        let _pin = crate::test_support::pin_data_dir_at(&data);
        assert_eq!(sweep().unwrap(), 0);
    }

    #[test]
    fn 前缀判据只看coder前缀() {
        assert!(is_legacy_rule("coder-delivery.md"));
        assert!(is_legacy_rule("coder-X.MD"), "扩展名大小写不敏感");
        assert!(!is_legacy_rule("my-coder-note.md"));
        assert!(!is_legacy_rule("coder-notes.txt"));
        assert!(!is_legacy_rule("AGENTS.md"));
    }
}
