---
description: 新建工作区目录规则
---
# 新建工作区目录规则

- `POST /api/new-workspace`（`routes/files.rs::new_workspace`）创建
  `%APPDATA%/coder/workspace/YYYYMMDD-<六位随机字符>`（`a-z0-9`，36 进制），
  **单级目录、每次点击都得到独立新目录，不复用**。
- 根目录取自 `crate::paths::data_dir()`（`CODER_DATA_DIR` 可覆盖），**不是** `~/.coder`：
  与库 `data.db` 同一根，备份/迁移只有一处。
- 随机后缀由 `files.rs::workspace_suffix` 用系统 CSPRNG（`getrandom`，与局域网口令同源）生成。
  **不得**改用时间戳/进程号派生：可预测且同秒内不唯一。取随机数失败退化为全 `0` 后缀
  （目录名只需唯一，`next_available_dir` 仍消歧，不该因此 500）。
- 旧实现（已废弃）是 `~/.coder/workspace/<YYYY-MM-DD>/<HH-MM-SS>` 两级目录，
  更早是单级 `%Y-%m-%d` 且同日复用——同日多会话挤进一个工作区，勿回退。
- 撞名由 `next_available_dir` 追加序号（`-2`…`-100`）消歧。
- 前端「新建工作区」按钮副标题（`frontend/src/dialogs.jsx` 的 `NewSessionModal`）用同字符集
  的 `randomSuffix()` 显示**样例**，真实目录名以接口返回为准（服务端 CSPRNG，客户端无法预知）；
  两侧字符集改一处必须同步另一处。
- 门禁：`routes/tests.rs::新建工作区目录名为日期加六位随机字符`（反向对照：把后缀换成固定串即红）
  与 `新建工作区同秒撞名时追加序号`。
