# spec-kit 内置快照（coder 随版本发布）

本目录是 **GitHub Spec Kit**（`https://github.com/github/spec-kit`，MIT 许可）在 coder 里的内置快照，
供**默认模式**的规范驱动开发（SDD）流程使用。默认模式的系统指令
（`crates/app/resources/prompt/mode/default.md`）给出**契约与门禁**，本目录给出**细则与模板**。

## 三块内容

| 路径 | 来源 | 作用 |
| --- | --- | --- |
| `templates/*.md` | **上游逐字**（`templates/{spec,plan,tasks,constitution,checklist}-template.md`） | 产物骨架。首次在一个项目里走 SDD 时复制成 `.specify/templates/`，之后由项目自己拥有、自己演进 |
| `LICENSE` | **上游逐字**（仓库根的 MIT 许可） | 上面那份上游内容的再分发许可与版权声明（MIT 要求随附） |
| `workflow.md` | coder 自写 | 端到端流程：三类入口、阶段顺序、每阶段的输入/产出/门禁、收敛回路 |
| `commands/*.md` | coder 自写 | 逐阶段操作细则：开工前读什么、必须产出什么、怎么自检、常见失败模式 |

`UPSTREAM.json` 记录上游 pin（仓库、分支、commit、上游版本号、各模板的上游路径）。

## 与上游的有意差异（不是遗漏）

1. **不带 `scripts/`（bash / powershell / python 三种）**：上游靠 `create-new-feature.ps1` 这类脚本建
   目录、拷模板、解析 `FEATURE_SPEC` 路径。在 coder 里这些动作由 agent 自己的
   `write_file` / `list_dir` / `read_file` / `run_command` 完成——多一份脚本就多一套要跟着上游同步的
   解释器，且脚本失败时的报错对模型远不如工具返回值清楚。
2. **不带 `extensions.yml` 钩子机制与 `/speckit-*` 斜杠命令语法**：钩子是上游 CLI 的执行编排，
   coder 的模式指令直接指定阶段顺序，不需要第二套调用协议。
3. **不带 `presets/` / `bundles/` / 扩展目录**：它们是上游的发布与组合机制，与本仓的模式系统重叠。

因此「用上游最新版覆盖」只会刷新 `templates/*.md`（见下），不会引入脚本与钩子；
`LICENSE` 也不在刷新面（上游许可不随模板版本漂移）。

## 三层叠放与更新（三种更新路径）

**层叠**（同名文件按此顺序取第一个存在的，读侧不做合并）：

```text
crates/app/resources/speckit/**   内置（随 coder 版本发布，编译期内嵌）
  ↑ 被覆盖
<数据目录>/spec-kit/**            本机层：可被上游刷新，也可手工改
```

- **`POST /api/spec-kit/update`**：从上游拉取 `templates/*.md` 写入本机层，并更新
  `UPSTREAM.json`（commit + 上游版本）。只刷新模板，不动 `workflow.md` / `commands/`。
- **手工改 `<数据目录>/spec-kit/**`**：想换掉某份流程细则或模板，直接改本机层的同名文件即可；
  手工改过的文件不会被后续内置升级覆盖（宿主按内容指纹判「是否还是它自己写的」）。
- **换掉默认模式指令本身**：写 `<数据目录>/modes/default/mode.md`（全局）或
  工作区 `.coder/modes/default/mode.md`（项目级），正文即该模式的 system 提示词第一部分。
  界面与 `PUT /api/modes/:name` 不代写内置模式定义（内置名保留），这份文件要手写。

`GET /api/spec-kit` 给出当前生效层、逐文件来源与上游 pin，用来确认「现在读到的到底是哪一份」。

## 给项目的建议

- 产物目录 `.specify/` 与 `specs/` 属于**项目**（应进版本库）；本目录只是参考资料，
  **不要让项目去引用宿主数据目录的路径**——把模板复制到项目里，项目就自足了。
- 上游模板是英文的骨架。项目里可以用中英文任一语言填写正文，但**保留 ID 形式**：
  `FR-001` / `SC-001` / `T001`、`[P]`（可并行）、`[US1]`（所属用户故事）——它们被流程与检查清单按字面引用。
