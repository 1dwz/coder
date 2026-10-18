---
description: PowerShell 退出码读取
---
# PowerShell 退出码读取（本机实测 2026-10-06，PS 7.6.6）

## 适用条件

在 `run_command` / `pwsh -Command` 里跑外部命令（`pwsh ./check.ps1`、`cargo test`、
`git`…）并需要判断它**成功与否**时。

## 结论：读 `$LASTEXITCODE`，且要**紧跟命令读或立刻存进变量**

两个变量的「保质期」不同，这是全部要点：

| 变量 | 会被什么覆盖 | 保质期 |
| --- | --- | --- |
| `$?` | **紧随其后的任何命令**——包括一句 `$x = 1+1`、一次 `Out-Null`、一次 `Write-Output` | 几乎为零，只对**紧接的下一句**有效 |
| `$LASTEXITCODE` | 只被下一条**原生命令**（`pwsh` / `cmd` / `git` / `cargo`…）覆盖；**cmdlet 不影响** | 到下一条原生命令为止 |

因此两种写法都**不安全**，本项目历史上两处说法都不准确（已按本表改正）：

- ✗ 旧规则「不要接管道，否则读到的是 tail 的退出码」——**管道不破坏 `$LASTEXITCODE`**。
- ✗ 新写法「接管道时 `$?` 只反映管道末端」——**也不是**：`$?` 反映的仍是那条原生命令
  （实测 `pwsh -File fail.ps1 | Select-String x` 后 `$?=False`），它只是**极易**被下一句冲掉。

实测矩阵（`exit 3` 的脚本）：

| 形态 | `$?` | `$LASTEXITCODE` |
| --- | --- | --- |
| 不接管道 | False | 3 |
| `\| Out-Null` | False | 3 |
| `\| Select-Object -Last 1` | False | 3 |
| 管道后**再读一次** `$?` | **True**（被读取动作本身冲掉） | 3 |
| 中间插一句赋值后再读 `$?` | **True**（被赋值冲掉） | 3 |
| 中间插一句 cmdlet 后再读 `$LASTEXITCODE` | — | **3**（不受影响） |

## 推荐写法

**首选**：直接用 `run_command` 返回的 `exit_code` 字段——它是整条 pwsh 进程的最终退出码，
不需要在命令里读任何变量。

**命令内需要判定时**：紧跟命令或立刻存变量。

```powershell
# 好：管道只为缩小输出，紧接着读
pwsh ./check.ps1 2>&1 | Select-String '门禁结果|共 6 项' ; exit $LASTEXITCODE

# 好：立刻存进变量，之后再随便用
$code = (pwsh ./check.ps1 *> $null ; $LASTEXITCODE)

# 坏：中间夹了别的命令再读 $? —— 几乎必然是 True
pwsh ./check.ps1 | Out-Null
do_something_else            # ← 这一句已经把 $? 冲成 True
if ($?) { '误判为通过' }
```

## 复现脚本（临时写在 `.tmp/`，别常驻）

```powershell
Set-Content .tmp/x.ps1 'Write-Output "a"; exit 3' -Encoding UTF8
pwsh -File .tmp/x.ps1 | Out-Null ; "$LASTEXITCODE / $?"     # → 3 / False
$x = 1+1                        ; "$LASTEXITCODE / $?"     # → 3 / True  ← $? 已被冲掉
```

## 相关记录

- `.coder/rules/build-test.md` 的 check.ps1 段（已按本结论改写）
- `AGENTS.md`「验证纪律」段
