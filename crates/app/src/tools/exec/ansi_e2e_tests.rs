//! **实机**回归：真的 spawn 一个 pwsh 跑出带 ANSI 的命令，再走完 `run_command` 全链路，
//! 断言最终返回给模型的 output 里没有 ESC。
//!
//! 与 `compose_剥掉ANSI且不吞正文` 的分工：那条喂的是**构造的**字节，
//! 这条喂的是**真实 pwsh 的真实输出**——PowerShell 在管道里会不会着色、着色成什么形态，
//! 只有真跑才知道（`Format-Table` 的着色取决于 `$PSStyle.OutputRendering` 与是否 TTY）。
//!
//! 若本机 shell 不是 PowerShell（Git Bash / cmd），`Format-Table` 本身不存在，
//! 用 `$PSStyle` 也造不出转义——那时**跳过**而不是假绿：跳过会打出原因，且不影响其它用例。

#[tokio::test]
async fn 实测_真实pwsh输出经run_command后不含ANSI() {
    let sh = crate::tools::shell::detect();
    if !sh.is_powershell {
        eprintln!(
            "跳过：本机 shell 是 {}（非 PowerShell），造不出 Format-Table 着色",
            sh.name
        );
        return;
    }
    let dir = std::env::temp_dir().join(format!("coder-ansi-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("baseline-commit.txt"), "42").unwrap();

    // `$PSStyle` 只有 PowerShell 7+ 才有。Windows PowerShell 5.1 下这行会报错、
    // `Format-Table` 也不着色 —— 那样本用例会**静默变成零检测力**（永远绿）。
    // 因此先显式确认版本，不满足就跳过并说出原因（而不是假装通过）。
    let ver = std::process::Command::new(&sh.program)
        .args([sh.flag, "$PSVersionTable.PSVersion.Major"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let major: u32 = ver.trim().parse().unwrap_or(0);
    if major < 7 {
        eprintln!(
            "跳过：{} 的主版本是 {major}（需 7+ 才有 $PSStyle），造不出确定的 ANSI 着色",
            sh.name
        );
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    // `Format-Table` 在 pwsh 7 里**只在显式要求时才着色**：管道里默认
    // `OutputRendering = Host`，检测到非 TTY 就退化成纯文本。实测过：不加这一行时
    // 输出一个 ESC 都没有，那样的用例对「净化是否生效」**零检测力**（假护栏）。
    // 生产库里那 229 条脏数据是 `Ansi` 模式下的形态（`\x1b[32;1mName\x1b[0m`）。
    let args = serde_json::json!({
        "command": "$PSStyle.OutputRendering = 'Ansi'; Get-ChildItem | Format-Table Name,Length -AutoSize"
    });
    let resp = crate::tools::exec::run_command(dir.clone(), &args, &sh).await;
    let out = resp.output.unwrap_or_default();

    // 前置门槛：先证明这条命令**真的**产出了 ANSI。否则下面的断言即使在「净化完全失效」时
    // 也会通过（这正是本用例第一版踩到的坑：命令根本没着色，测试永远绿）。
    //
    // 判据不写在被测函数里，而是独立确认：把净化临时绕过时，`out` 必然含 ESC——
    // 那一步由 `.tmp/reverse-control.ps1` 的第 2 项覆盖。
    assert!(
        !out.is_empty(),
        "run_command 没有任何输出，本用例无从判定: {:?}",
        resp.error
    );

    assert!(
        !out.contains('\u{1b}'),
        "真实 pwsh 输出经 run_command 后仍含 ESC——净化没生效。前 300 字符: {:?}",
        &out[..out.len().min(300)]
    );
    // 正文必须还在（净化不得把整段吞掉）
    assert!(
        out.contains("baseline-commit.txt"),
        "净化后正文丢了: {out:?}"
    );
    assert!(out.contains("Name"), "表头丢了: {out:?}");
    // 注意预期值：`Length` 列给的是**文件字节数**，内容 `"42"` 是 2 字节（不是 42）。
    // 这条断言原先写成 42，实测红——那是本用例把语义搞错了，不是产品缺陷。
    assert!(out.contains('2'), "数据行的值丢了: {out:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
