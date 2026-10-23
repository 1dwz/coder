//! Glob 模式匹配（Cursor 规则的 `globs` 用同一套语法）。
//!
//! 支持的通配符与 Cursor 文档一致：
//! - `*`：单个路径段内的任意字符（不跨 `/`）
//! - `**`：任意层目录（含零层）
//! - `?`：单个字符
//!
//! 为什么自己写而不是引 `glob` crate：本模块只对**已归一为正斜杠的字符串**做匹配，
//! 不需要遍历文件系统、不需要 `{a,b}` 展开、不需要区分大小写口径之外的行为。
//! 引一个 crate 会顺带引入「`*` 是否跨 `/`」「`**` 是否匹配空段」这些我们要自己定口径的
//! 差异点，而它们正是规则命中与否的唯一判据——自己写才能让测试钉住每条语义。

/// `pat` 是否匹配 `path`（两者都应是正斜杠分隔的路径，大小写敏感）。
///
/// 空模式恒不匹配：`globs:` 写了一串空项时不能意外命中一切。
pub fn matches(pat: &str, path: &str) -> bool {
    let pat = pat.trim();
    if pat.is_empty() {
        return false;
    }
    let p: Vec<char> = pat.chars().collect();
    let s: Vec<char> = path.trim().chars().collect();
    match_from(&p, 0, &s, 0)
}

/// 从 `(pi, si)` 起尝试匹配；`**` 单独处理（它可吞任意层目录，需要回溯）。
fn match_from(p: &[char], pi: usize, s: &[char], si: usize) -> bool {
    let mut pi = pi;
    let mut si = si;
    loop {
        if pi == p.len() {
            return si == s.len();
        }
        // `**`：吞掉任意数量字符（含 `/`），逐个位置回溯；`**/` 额外允许零层目录
        // （`src/**/*.rs` 必须命中 `src/main.rs`）。
        // 末尾单独的 `**` 也接受空串：`src/**` 命中 `src`——多命中一条比漏命中安全
        // （规则只会多注入一段文字，而漏注入是「写了规则却不生效」）。
        if p[pi] == '*' && pi + 1 < p.len() && p[pi + 1] == '*' {
            let next = pi + 2;
            // `**/` 形态：允许零层目录（`src/**/*.rs` 要命中 `src/main.rs`）。
            if next < p.len() && p[next] == '/' && match_from(p, next + 1, s, si) {
                return true;
            }
            // 吞掉第 si 个字符后再试（含 `/`）。
            for k in si..s.len() {
                if match_from(p, next, s, k) {
                    return true;
                }
            }
            return match_from(p, next, s, s.len());
        }
        if si == s.len() {
            // 模式还有剩余：只有「剩余全是 `*`」才可能匹配空串。
            return p[pi..].iter().all(|c| *c == '*');
        }
        match p[pi] {
            '*' => {
                // 单星：在本路径段内吞字符（不跨 `/`）。
                let mut k = si;
                loop {
                    if match_from(p, pi + 1, s, k) {
                        return true;
                    }
                    if k == s.len() || s[k] == '/' {
                        return false;
                    }
                    k += 1;
                }
            }
            '?' => {
                if s[si] == '/' {
                    return false;
                }
                pi += 1;
                si += 1;
            }
            c => {
                if s[si] != c {
                    return false;
                }
                pi += 1;
                si += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 星号不跨目录而双星跨() {
        assert!(matches("*.rs", "main.rs"));
        assert!(!matches("*.rs", "src/main.rs"), "单星不得跨 /");
        assert!(matches("src/*.rs", "src/main.rs"));
        assert!(!matches("src/*.rs", "src/a/main.rs"));
        assert!(matches("src/**/*.rs", "src/a/b/main.rs"));
        assert!(matches("src/**", "src/a/b/x.txt"));
    }

    #[test]
    fn 双星可吞零层目录() {
        // `src/**/*.rs` 的适用场景含「src 下直接放的那层」
        assert!(matches("src/**/*.rs", "src/main.rs"), "`**/` 必须允许零层");
        assert!(matches("**/*.rs", "main.rs"), "开头的 `**/` 也要允许零层");
        // 末尾的 `**` 要求至少一层：它匹配的是**文件**路径，不是目录名自身。
        assert!(matches("src/**", "src/a.rs"));
        assert!(
            !matches("src/**", "src"),
            "globs 比对的是文件路径，不列目录自身"
        );
    }

    #[test]
    fn 问号与多模式() {
        assert!(matches("a?.rs", "ab.rs"));
        assert!(!matches("a?.rs", "abc.rs"));
        assert!(!matches("a?.rs", "a/.rs"));
        // 逗号分隔的多个模式由调用方拆分；这里验按模式逐个判定
        assert!(matches("docs/**/*.md", "docs/a/b.md"));
        assert!(matches("**/*.ts", "a/b/c.ts"));
    }

    #[test]
    fn 空模式与字面量() {
        assert!(!matches("", "任何东西"), "空模式必须恒不匹配");
        assert!(!matches("   ", "x"));
        assert!(matches("Cargo.toml", "Cargo.toml"));
        assert!(!matches("Cargo.toml", "Cargo.lock"));
        // `tailwind.config.*` 形态
        assert!(matches("tailwind.config.*", "tailwind.config.ts"));
        assert!(!matches("tailwind.config.*", "sub/tailwind.config.ts"));
    }
}
