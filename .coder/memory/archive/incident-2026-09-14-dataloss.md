# 归档：9/14 夜间数据丢失事故的完整取证时间线

> **本文件是归档，日常不要读。** 权威结论在 `.coder/memory/数据库丢失取证.md`
> （取证方法、成因要点、WAL 风险）与 `运行与部署.md`（活服务必须是 dist release 版）。
> 本文件只保留原始时间线，供追溯「当时到底发生了什么」。

## 时间线（均有事件日志证据）

| 时刻 | 事件 | 证据 |
|---|---|---|
| 9/14 22:11:43 | `target\debug\coder.exe` 崩溃，`0xc0000409`（`__fastfail`/BEX64） | 事件 1000 + WER `Report.wer` |
| 9/14 23:38:14 | `coder.exe` 启动失败 `0xc0000142` 并弹窗（关机序列中） | Application Popup 事件 26 |
| 9/14 23:38:14 | `C:\windows\system32\shutdown.exe` 发起关机 | 事件 1074 |
| 9/14 23:38:21 | 事件日志服务停止（**干净关机**） | 事件 6006（**无** 6008/41） |
| 9/15 09:34:23 | 系统开机 | `LastBootUpTime` |
| 9/15 09:35:16 | `data.db`/`-wal`/`-shm` 三者同时新建 → 当时均不存在 | 文件 CreationTime |

## 当时的取证推理

- 判据入口：`Get-Process coder | Select Id,Path,StartTime` 确认跑的是 dist 版还是 debug 版；
  WER 报告在 `C:\ProgramData\Microsoft\Windows\WER\ReportArchive\AppCrash_coder.exe_*\Report.wer`。
- 外部看门狗（`RoboTask.exe`）反复拉起崩溃进程，导致 23:38 关机瞬间仍在尝试启动。
  判据是进程父链：`coder.exe` 的 `ParentProcessId` 指向 `RoboTask.exe`。
- 「空库」不是程序重建的：`Db::open` 无任何 `remove_file` / rename-over /
  `quick_check 失败 → 重建` 分支（详见权威文件）。
