# 新建工作区目录规则

- `POST /api/new-workspace`（`routes/mod.rs::new_workspace`）创建 `~/.coder/workspace/<YYYY-MM-DD>/<HH-MM-SS>`，**每次点击都得到独立新目录，不复用**。
- 旧实现（已废弃）是单级 `%Y-%m-%d` 且同日复用同目录——同日多会话挤进一个工作区，勿回退。
- 时间段用 `HH-MM-SS`（短横线分隔）：**Windows 目录名不允许冒号**，`HH:MM:SS` 会创建失败。
- 同一秒内撞名由 `next_available_dir` 追加序号（`-2`…`-100`）消歧。
- 前端「新建工作区」按钮副标题（`App.jsx`）用 `fmtLocalDate` + `fmtLocalTime` 显示同一规则，改路径时两处必须同步。
