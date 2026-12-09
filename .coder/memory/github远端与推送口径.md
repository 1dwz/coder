---
name: GitHub 远端与推送口径
description: 要往 GitHub 推本仓、排查 git push/fetch 报 TLS 握手失败或「could not read Username」、或要判断远端 main 与本地历史为何对不上时读这份；含双历史并存的真实状态、备份分支与回滚命令
summary: origin = 1dwz/coder（私有）；本仓历史是重新 init 的另一条线，与远端旧 701 提交无共同祖先，2026-12-09 首次推送时旧 main 存成 legacy-2026-10-24 再 force 覆盖；git 在本机必须显式走 127.0.0.1:7897 代理。
---

# GitHub 远端与推送口径

## 现状（2026-12-09 实测）

| 事实 | 值 |
|---|---|
| 远端 | `origin` = `https://github.com/1dwz/coder.git`（private，默认分支 `main`） |
| 本地历史 | 2026-11-23 重新 `git init` 的另一条线，根提交 `be0aa7b chore: 初始基线`，共 447 提交 |
| 远端旧历史 | 701 提交，尖端 `60b2946`（2026-10-24），与本地**无共同祖先**（`git merge-base` 为空） |
| 备份分支 | `legacy-2026-10-24` = 旧 `60b2946`，**保留在远端** |
| 推送方式 | `git push --force-with-lease=main:<旧sha> origin <本地sha>:refs/heads/main` |

两条历史不是「谁领先」，是两条独立线：本地内容更新（新代码 + 新记忆文件命名），远端是 2026-10 快照。
**不要试图合并**（`--allow-unrelated-histories` 会产出 967 文件冲突的垃圾合并）。

## 回滚（旧 main 换回来）

```powershell
git push --force origin 60b2946883dd36ce365437d47fc58bf1ef1fa603:refs/heads/main
```

## 本机三个必踩的点

1. **git 走 schannel，直连必炸**：不设代理时 `git fetch/push` 报
   `schannel: failed to receive handshake, SSL/TLS connection failed`。每个新进程先设
   `$env:HTTP_PROXY='http://127.0.0.1:7897'` 与 `$env:HTTPS_PROXY=...`（根因见全局记忆
   `clash-tun-tls-handshake-eof.md`）。gh CLI 自己走 Go 的 TLS，**不需要**代理也能用。
2. **`gh auth status` 说未登录，但 token 其实在**：`gh auth token` 能取到（存 Windows 凭据管理器
   `gh:github.com`），`hosts.yml` 不存在。git 要拿它只能靠 `credential.helper` 调
   `gh auth git-credential`；`gh api` 必须显式 `$env:GH_TOKEN=(& gh auth token).Trim()`。
3. **全局 gitconfig 的 helper 路径曾经是坏的**：原指 `C:\Program Files\GitHub CLI\gh.exe`（不存在，
   每次 git 操作喷两行 `No such file or directory` 再回落到 credential manager）。已改为
   `C:/Users/Administrator/scoop/apps/gh/current/bin/gh.exe`；`gh` 是 scoop 装的在
   `scoop\apps\gh\current\bin\`，`scoop\shims\gh.exe` 是 shim。

## 推送前必做（本仓私有但不是无脑）

`git grep` 扫 7 类凭据特征（`ghp_` / `github_pat_` / `sk-` / `AKIA` / `BEGIN … PRIVATE KEY` /
`xoxb-` / `AIza`）。本次 717 个跟踪文件 0 命中。新增来源可疑的文件后再推，仍要重扫。

## 版本闸门/数据文件不入库

`target/` `dist/` `node_modules` `.tmp/` 均已 gitignore；`dist/` 是前端内嵌产物，**不进仓库**
（`npm run build` 现产）。
