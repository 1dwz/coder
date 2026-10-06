# PowerShell 退出码读取（本机实测 2026-10-06，PS 7.6.6）

## 适用条件

在 `run_command` / `pwsh -Command` 里跑外部命令（`pwsh ./check.ps1`、`cargo test`、
`git`…）并需要判断它**成功与否**时。

## 结论：读 `$LASTEXITCODE`，不要读 `$?`

| 形态 | `$LASTEXITCODE` | `$?` |
| --- | --- | --- |
| 直接跑外部命令 | 被跑命令的退出码 ✓ | 反映它 ✓ |
| **接管道**（`pwsh ./x.ps1 \| Select-Object -Last 3`） | **仍是被跑命令的退出码 ✓** | ✗ 只反映管道**末端**那条命令（`Out-Null` 恒 True） |
| 接管道 + `Out-Null` | 保持不变 ✓ | ✗ |
| 把管道结果**赋值给变量** | 保持不变 ✓ | ✗ |

- 反直觉之处：**接管道不会改写 `$LASTEXITCODE`**（实测三种形态均保持 3 / 7）。
  此前规则里「不要接管道，否则读到的是 tail 的退出码」的说法**不准**——被改写的是
  `$?`，不是 `$LASTEXITCODE`。所以接管道只为缩小输出是**安全**的做法。
- 危险的是**误用 `$?`**：`pwsh ./check.ps1 | tail` 之后 `$?` 为 True（tail 成功），
  据此判定「门禁通过」就会把失败当成功放行。
- 复现脚本形态（`.tmp/` 下临时写，别常驻）：
  ```powershell
  Set-Content .tmp/x.ps1 'Write-Output "a"; exit 3'
  pwsh -File .tmp/x.ps1 | Out-Null ; "$LASTEXITCODE / $?"   # → 3 / True
  ```

## 在 `run_command` 里的用法

工具返回的 `exit_code` 字段已是整条 pwsh 进程的最终退出码，**优先直接读它**。
需要命令内判定时用 `$LASTEXITCODE`：

```powershell
pwsh ./check.ps1 2>&1 | Select-String '门禁结果|共 6 项'; exit $LASTEXITCODE
```

注意 `;$LASTEXITCODE` 会被**下一条成功命令**覆盖（如中间的 `Out-Null`、赋值之外的
原生命令），要读就紧跟着读，或先存进变量。

## 相关记录

- `.coder/rules/build-test.md` 的 check.ps1 段（已按本结论改写）
- `AGENTS.md`「验证纪律」段
