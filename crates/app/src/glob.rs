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
        //
        // **末尾单独的 `**` 不匹配空串**（`src/**` 对 `src` 为 false）。这条由上面的
        // `if si == s.len()` 分支决定——它在 `**` 分支之后到达时已先 return 了。
        // 语义上是对的：globs 比对的是**文件路径**，不列目录自身。
        // （旧注释写反了：「末尾单独的 `**` 也接受空串：`src/**` 命中 `src`」——
        // 与实现和用例都相反，读注释改代码会直接翻转一条规则语义。）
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
mod tests;
