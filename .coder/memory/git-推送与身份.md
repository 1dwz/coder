---
description: git 远端推送与提交身份
---
# git 远端推送与提交身份

适用条件：需要把本地提交推送到 GitHub、或排查「提交作者名不对」「fetch/push 卡死」时。

## 远端与通道实测（2026-10-04）

- `remote.origin.url = https://github.com/1dwz/coder.git`，仓库为 **private**（`gh` 查得 `private: true`，
  默认分支 `main`）。
- **HTTPS 到 `github.com` 当前不可用**：TCP 443 可连（`Test-NetConnection` 为 True），但 HTTP 层被阻断
  —— `curl https://github.com/` 20 秒超时、`git fetch` 报
  `fatal: unable to access 'https://github.com/1dwz/coder.git/': Empty reply from server`。
  「端口通」不等于「通道可用」，判据必须是 `git ls-remote` 或 `curl` 的实际返回。
- **`api.github.com` 正常**（`curl https://api.github.com/` 返回 200），`gh` CLI 已登录账号 `1dwz`
  （token 存 keyring），MCP `github` 工具可用。含义：单文件读写可走 API；**整段 git 历史无法经 API 推送**。
- **SSH 到 `github.com:22` 可连**：TCP 与协议握手都通，服务器返回 `Permission denied (publickey)`
  （是"无授权密钥"，不是网络超时）。

## 凭据状态（决定了推送走哪条路）

- 本机唯一私钥是 `~/.ssh/id_ed25519_sysgrid`（公钥注释 `sysgrid-dns-mgmt`，
  指纹 `SHA256:lss/1E6d/f6qL7ehMbBajGapPfu46Aj2iIj5/o7gb8k`），**未注册**到账号 `1dwz`。
- 账号 `1dwz` 上已注册的 SSH key 只有一把：`Administrator-PC`（ed25519，2026-07-04 创建）。
  查法：`gh api /user/keys`。
- 因此：走 SSH 推送的前提是**先把本机公钥加到账号**（`gh ssh-key add`，走 api.github.com，本机可用）；
  走 HTTPS 推送的前提是**先恢复 `github.com` 的网络可达性**（代理或换网络）。

## 提交身份

- 全局 `C:/Users/Administrator/.gitconfig` 里 `user.name` 被误设为**字面字符串** `user.email`
  （把变量名当人名），`user.email = 1dwz@users.noreply.github.com`。
- 本仓库已用**仓库级**覆盖修正：`git config --local user.name 9115`（与历史中 158/253 条提交一致，
  也是 GitHub 账号显示名）。本仓库新提交作者因此为 `9115 <1dwz@users.noreply.github.com>`。
- 若在**其它**仓库看到作者名是 `user.email`，根因同样在这个全局配置，用
  `git config --global user.name 9115` 修正即可。

## 禁止的替代做法

- 不得为了"把代码弄上去"而用 MCP `github` 的文件写接口把整个工作树压成单个提交：那会丢掉本地领先的
  整段提交历史，并让本地与远端分叉。API 写接口只用于确需的单文件写入。

## 2026-10-07 复测：两条通道结论未变

- HTTPS：`git ls-remote origin` 仍失败，`fatal: unable to access 'https://github.com/1dwz/coder.git/':
  Recv failure: Connection was reset`（约 20 秒后才报错；2026-10-04 记的是 `Empty reply from server`，
  文案随网络状态变化，**「HTTPS 到 github.com 不可用」这个结论不变**）。
- SSH：`git ls-remote git@github.com:1dwz/coder.git` 仍 `Permission denied (publickey)`，
  **约 2 秒即返回**——快返回说明 TCP 与协议握手正常，卡点是「本机密钥未被账号授权」，不是网络不通。
- 因此 `git commit` 只落本地库即可；领先量用 `git rev-list --count origin/main..HEAD` 现查
  （**不要记具体数字**，它每提交一次就变）。推送需先恢复上述任一通道。

## 2026-10-09 复测：HTTPS 是**间歇可用**，不是彻底不通

- `git ls-remote --heads origin` **第一次成功**（返回 `refs/heads/main` 的 sha，耗时约 2 秒），
  紧接的 `git fetch origin` 与随后三次 `ls-remote` 全部失败：
  `Failed to connect to github.com:443 after ~21000 ms: Could not connect to server`。
- 结论口径改为「**同一命令重试可能一次成功**」：判据要跑 2-3 次再定论，单次失败不足以断定通道死了；
  也别把某次成功当成「通道恢复了」。21 秒是连接阶段就超时（不是传输中断）。
- 想推成功就用带重试的循环（`while` + 退出码判定 + 间隔），失败原因写「连接github.com:443 超时」即可，
  不必逐次贴全 stderr。
