# llm-mock-server（内置测试套件）

`llm-mock-server.exe` / `llm-mock-test.exe` 是**外部开发**的 LLM 接口测试套件，
随本仓分发以便 `tools/e2e/coder-e2e.mjs` 与 `build.ps1` 的端到端步骤开箱可用。

## 来源与更新

- 源码：`D:\MyFiles\workspace\go\llm-mock-server`（Go 标准库，零第三方依赖，go 1.23+）
- 这里放的是**编译产物**，不是源码。升级做法：
  1. 在源码目录跑 `build.cmd`（或 `./build.sh`）产出 stripped 二进制到 `bin/`
  2. 把 `bin/llm-mock-server.exe` 与 `bin/llm-mock-test.exe` 复制到本目录
  3. 跑 `node tools/e2e/coder-e2e.mjs` 确认端到端仍绿，再提交

## 为什么随仓分发二进制

端到端门禁必须能**在没装 Go 的机器上**跑。要求使用者先装工具链，结果就是这条门禁
默认被跳过——而「默认跳过的门禁」等于没有。二进制总量 12 MB，换来的是
`build.ps1` 每次都能真验一遍 LLM 链路。

## 自检

这两个二进制自带的测试套件验证的是 **mock 自身**是否符合各供应商线格式：

```bat
tools\llm-mock\llm-mock-test.exe -v
```

对着一个已启动的 mock 跑（默认连 `127.0.0.1:18431`）。23 项应全绿。

## 能力（端到端门禁用到的部分）

- **确定性**：同一请求永远同一响应 → 可以写精确断言
- **场景注入**：`POST /_admin/scenarios` 按 `contains` / `model` / `path` 命中请求，
  注入状态码、错误体、延迟、流中断、思考关闭
- **单请求覆盖**：`X-Mock-Status` / `X-Mock-Content` 等请求头，不必预注册场景
- **四种协议**：OpenAI / DeepSeek / Anthropic / Ollama，可让不同 SDK 共用一个进程

完整契约见该服务运行时的 `GET /llm.txt`（面向 AI 的可执行契约）。
