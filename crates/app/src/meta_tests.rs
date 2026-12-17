//! 仓库结构判据：**每个测试文件都必须真的被编译进来**。
//!
//! 起因（2026-12-17 实测）：`workspace/pins/tests.rs` 在模块重组里落了单 —— 文件在、
//! 四条断言在（其中一条是「读库失败不得抹掉已有置顶」的静默数据丢失护栏），但
//! `pins.rs` 从未写过 `mod tests;`，于是 `cargo test` 永远看不见它，整整一个重构周期
//! 里它既没红也没绿。这类缺陷的危险在于：**它不会以任何形式报错**，只是让护栏静默失效，
//! 而「测试通过」看起来与「护栏存在」完全一样。
//!
//! 判据取正信号，覆盖仓内全部四种测试文件形态（见 `.coder/memory/验证方法与工作区卫生.md`）：
//!
//! | 形态 | 例子 | 谁必须声明它 |
//! | --- | --- | --- |
//! | 同名分片 | `X/tests.rs` | `X.rs` 或 `X/mod.rs` 的 `mod tests;` |
//! | 目录分片 | `X/tests/mod.rs` | 同上 |
//! | 目录内子分片 | `X/tests/block_id.rs` | `X/tests.rs` 或 `X/tests/mod.rs` 的 `mod block_id;` |
//! | 后缀分片 | `X/atomic_tests.rs`、`X/tests_flow.rs` | `X.rs` 或 `X/mod.rs` 的 `mod <stem>;` |
//!
//! 第四条兜底：**任何含 `#[test]` 的文件，文件名必须属于上面某一种形态**。出现第五种命名
//! 就报红 —— 否则新形态会让本判据静默失明，正是它要防的那类失败。
//!
//! 反向对照：删掉 `pins.rs` 的 `mod tests;` → 判据红并点名；删掉 `engine/agent/tests.rs`
//! 的 `mod block_id;` → 同样红（子分片形）。

use std::path::{Path, PathBuf};

/// 一个测试文件的「形态」：决定谁必须声明它。
#[derive(Debug)]
enum Form {
    /// 同名分片：`X/tests.rs`。owner = `X.rs` 或 `X/mod.rs`，声明 `mod tests;`。
    Sibling,
    /// 目录分片：`X/tests/mod.rs`。owner 同上。
    Directory,
    /// 目录内子分片：`X/tests/<stem>.rs`。声明者是同层的 `tests.rs` 或 `tests/mod.rs`。
    Inside { stem: String },
    /// 后缀分片：`X/<stem>_tests.rs`、`X/tests_flow.rs`。owner 声明 `mod <stem>;`。
    Suffixed { stem: String },
}

fn form_of(path: &Path) -> Option<Form> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".rs")?;
    if stem == "tests" {
        return Some(Form::Sibling);
    }
    if stem == "mod"
        && path
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|n| n.to_str())
            == Some("tests")
    {
        return Some(Form::Directory);
    }
    if path
        .parent()
        .and_then(|d| d.file_name())
        .and_then(|n| n.to_str())
        == Some("tests")
    {
        return Some(Form::Inside {
            stem: stem.to_string(),
        });
    }
    if stem.ends_with("_tests") || stem == "tests_flow" {
        return Some(Form::Suffixed {
            stem: stem.to_string(),
        });
    }
    None
}

/// 声明者候选文件：`X.rs` 优先，其次 `X/mod.rs`。
fn owner_candidates(owner_name: &str, owner_dir: &Path) -> Vec<PathBuf> {
    vec![
        owner_dir.join(format!("{owner_name}.rs")),
        owner_dir.join(owner_name).join("mod.rs"),
    ]
}

/// 该文件必须由谁声明：返回一组「声明者候选」路径（任一命中即算被接入）。
fn declarers(path: &Path, form: &Form) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    match form {
        Form::Sibling => {
            // `X/tests.rs` 的 owner 是 X。
            let Some(owner_dir) = dir.parent() else {
                return Vec::new();
            };
            let Some(owner_name) = dir.file_name().and_then(|n| n.to_str()) else {
                return Vec::new();
            };
            owner_candidates(owner_name, owner_dir)
        }
        Form::Directory => {
            // `X/tests/mod.rs` 的 owner 也是 X（dir 是 `X/tests`，再上一层才是 X）。
            let Some(x_dir) = dir.parent() else {
                return Vec::new();
            };
            let Some(owner_dir) = x_dir.parent() else {
                return Vec::new();
            };
            let Some(owner_name) = x_dir.file_name().and_then(|n| n.to_str()) else {
                return Vec::new();
            };
            owner_candidates(owner_name, owner_dir)
        }
        Form::Inside { .. } => {
            // 声明者在同层：`X/tests.rs`，否则 `X/tests/mod.rs`。
            let Some(parent) = dir.parent() else {
                return Vec::new();
            };
            let mut out = Vec::new();
            let sibling = parent.join("tests.rs");
            if sibling.is_file() {
                out.push(sibling);
            }
            let dir_mod = dir.join("mod.rs");
            if dir_mod.is_file() {
                out.push(dir_mod);
            }
            out
        }
        Form::Suffixed { .. } => {
            // 声明者在上一层：`X.rs`，否则 `X/mod.rs`；`src/` 直属文件由 `lib.rs` 声明。
            let Some(owner_dir) = dir.parent() else {
                return Vec::new();
            };
            let Some(owner_name) = dir.file_name().and_then(|n| n.to_str()) else {
                return Vec::new();
            };
            if owner_name == "src" {
                return vec![dir.join("lib.rs"), dir.join("main.rs")];
            }
            owner_candidates(owner_name, owner_dir)
        }
    }
}

/// 兜底：不属于已知形态的**普通模块文件**（如 `api/routes/files.rs` 把测试内联在自身里）。
/// 返回 `(名字, 声明者候选)` —— 只要该文件本身被 mod 链引入，它内部的 `#[test]` 就会执行。
fn generic_declarers(path: &Path, src_root: &Path) -> Option<(String, Vec<PathBuf>)> {
    let dir = path.parent()?;
    let stem = path.file_stem()?.to_str()?;
    if dir == src_root {
        // `src/` 直属文件由 `lib.rs` / `main.rs` 声明。
        return Some((
            stem.to_string(),
            vec![dir.join("lib.rs"), dir.join("main.rs")],
        ));
    }
    if stem == "mod" {
        // 目录模块 `X/mod.rs` 由上层以 `mod <X>;` 声明。
        let name = dir.file_name()?.to_str()?.to_string();
        let owner_dir = dir.parent()?;
        let cands = owner_candidates(&name, owner_dir.parent()?)
            .into_iter()
            .chain(std::iter::once(owner_dir.join("mod.rs")))
            .collect();
        return Some((name, cands));
    }
    // 同名目录里有 `mod.rs` 时由它声明，否则由上层的 `X.rs` / `X/mod.rs` 声明。
    let dir_mod = dir.join("mod.rs");
    if dir_mod.is_file() && dir_mod != path {
        return Some((stem.to_string(), vec![dir_mod]));
    }
    let owner_name = dir.file_name()?.to_str()?;
    Some((
        stem.to_string(),
        owner_candidates(owner_name, dir.parent()?),
    ))
}

/// 模块声明了 `mod <name>;`
///
/// 只认「行尾就是声明」的写法：注释与文档里的提到不算，否则一条解释性注释就能让判据变绿。
fn declares(src: &str, name: &str) -> bool {
    let tail_semi = format!("mod {name};");
    let tail_brace = format!("mod {name} {{");
    src.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
        .any(|line| line.ends_with(&tail_semi) || line.ends_with(&tail_brace))
}

/// `src/` 下的所有 `.rs` 文件。
fn rs_files(src: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn 每个测试文件都必须被编译进来() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = rs_files(&src);
    assert!(
        files.len() > 300,
        "扫到的 .rs 只有 {} 个，扫描逻辑可能失效（期望 300+）",
        files.len()
    );

    let rel = |p: &Path| {
        p.strip_prefix(&src)
            .unwrap_or(p)
            .display()
            .to_string()
            .replace('\\', "/")
    };

    let mut problems = Vec::new();
    let mut wired = 0usize;

    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let has_test = text.contains("#[test]") || text.contains("#[tokio::test]");

        let Some(form) = form_of(file) else {
            // 普通模块文件：若它自身被 mod 链引入，内联的 `#[test]` 就会执行；
            // 若没人声明它，那些测试就静默不编译（正是本判据要拦的）。
            let Some((name, candidates)) = generic_declarers(file, &src) else {
                continue;
            };
            let declared = candidates.iter().any(|c| {
                std::fs::read_to_string(c)
                    .map(|s| declares(&s, &name))
                    .unwrap_or(false)
            });
            if !declared && has_test {
                problems.push(format!(
                    "{}  ← 含 #[test] 但模块自身无人声明 `mod {name};`（候选：{}）",
                    rel(file),
                    candidates
                        .iter()
                        .map(|c| rel(c))
                        .collect::<Vec<_>>()
                        .join(" | ")
                ));
            }
            continue;
        };

        let name = match &form {
            Form::Sibling | Form::Directory => "tests".to_string(),
            Form::Inside { stem } | Form::Suffixed { stem } => stem.clone(),
        };
        let candidates = declarers(file, &form);
        if candidates.is_empty() {
            problems.push(format!("{}  ← 找不到声明者（文件放错层？）", rel(file)));
            continue;
        }
        let declared = candidates.iter().any(|c| {
            std::fs::read_to_string(c)
                .map(|s| declares(&s, &name))
                .unwrap_or(false)
        });
        if declared {
            wired += 1;
        } else {
            problems.push(format!(
                "{}  ← 无人声明 `mod {name};`（候选：{}）",
                rel(file),
                candidates
                    .iter()
                    .map(|c| rel(c))
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
        }
    }

    assert!(
        problems.is_empty(),
        "有 {} 个测试文件不会被编译（断言从不执行）：\n{}",
        problems.len(),
        problems.join("\n")
    );
    assert!(
        wired > 60,
        "只确认了 {wired} 个测试文件已接入，低于仓内实际数量（期望 60+）"
    );
}
