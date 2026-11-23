import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { QueueBar, isLongContent } from "@/features/composer/QueueBar";
import type { QueueItem } from "@/api/client";

/**
 * 队列条（新树此前**完全没有**这个 UI：`useQueue` 不存在、也没有队列组件）。
 *
 * 这一组用例守三条：① 空队列不占位；② 撤销/编辑打到正确的端点与请求体；
 * ③ 失败如实报错（不静默吞掉——静默失效是本仓最常见的缺陷形态）。
 */

const item = (id: number, content: string): QueueItem => ({
  id,
  content,
  created_at: "2026-10-27T00:00:00Z",
});

function renderBar(
  items: QueueItem[],
  calls: string[] = [],
  activeRunId?: string | null,
) {
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, refetchInterval: false, staleTime: Infinity },
    },
  });
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const method = init?.method ?? "GET";
      calls.push(
        `${method} ${String(url)} ${init?.body ? String(init.body) : ""}`.trim(),
      );
      if (method === "PATCH") {
        return new Response(JSON.stringify(item(1, "改后的内容")), {
          status: 200,
        });
      }
      if (method === "DELETE") return new Response(null, { status: 204 });
      // 「插入当前轮」的端点回 202 + 插入回执（形状不参与断言，只要求是 2xx JSON）
      if (method === "POST" && String(url).includes("/input")) {
        return new Response(JSON.stringify({ pending: 1 }), { status: 202 });
      }
      return new Response(JSON.stringify({ queue: items }), { status: 200 });
    }),
  );
  return render(
    <QueryClientProvider client={client}>
      <QueueBar sessionId="s1" items={items} activeRunId={activeRunId} />
    </QueryClientProvider>,
  );
}

describe("QueueBar", () => {
  beforeEach(() => {
    vi.unstubAllGlobals();
  });

  it("空队列不渲染任何东西（不占位）", () => {
    const { container } = renderBar([]);
    expect(container.querySelector(".f-queue")).toBeNull();
  });

  it("列出每一条并给出待执行条数", () => {
    const { container } = renderBar([
      item(1, "再补一条门禁"),
      item(2, "写进 memory"),
    ]);
    expect(screen.getByText("≡ 待执行 2 条")).toBeTruthy();
    expect(container.querySelectorAll(".f-queue__item")).toHaveLength(2);
    expect(screen.getByText("再补一条门禁")).toBeTruthy();
  });

  it("撤销打到 DELETE /api/sessions/:id/queue/:qid", async () => {
    const calls: string[] = [];
    renderBar([item(7, "要撤销的")], calls);
    fireEvent.click(
      screen.getByRole("button", { name: "撤销第 1 条排队任务" }),
    );
    await waitFor(() =>
      expect(
        calls.some((c) => c.startsWith("DELETE /api/sessions/s1/queue/7")),
      ).toBe(true),
    );
  });

  it("编辑只发 content（图片与只读标记由服务端保留）", async () => {
    const calls: string[] = [];
    renderBar([item(9, "原文")], calls);
    fireEvent.click(
      screen.getByRole("button", { name: "编辑第 1 条排队内容" }),
    );
    const input = screen.getByRole("textbox", {
      name: "编辑第 1 条排队内容",
    }) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "改后的内容" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() =>
      expect(
        calls.some((c) => c.startsWith("PATCH /api/sessions/s1/queue/9")),
      ).toBe(true),
    );
    const patch = calls.find((c) => c.startsWith("PATCH"))!;
    // 请求体里**只有** content：多带 images/kind 就等于「改个错别字顺手扩权」
    expect(JSON.parse(patch.slice(patch.indexOf("{")))).toEqual({
      content: "改后的内容",
    });
  });

  it("编辑 Esc 取消，不发 PATCH", async () => {
    const calls: string[] = [];
    renderBar([item(5, "原文")], calls);
    fireEvent.click(
      screen.getByRole("button", { name: "编辑第 1 条排队内容" }),
    );
    const input = screen.getByRole("textbox", { name: "编辑第 1 条排队内容" });
    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() => expect(screen.getByText("原文")).toBeTruthy());
    expect(calls.filter((c) => c.startsWith("PATCH"))).toHaveLength(0);
  });

  it("撤销失败如实报错（不假装撤掉了）", async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(JSON.stringify({ error: "排队任务不存在" }), {
            status: 404,
            headers: { "Content-Type": "application/json" },
          }),
      ),
    );
    render(
      <QueryClientProvider client={client}>
        <QueueBar sessionId="s1" items={[item(3, "删不掉的")]} />
      </QueryClientProvider>,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "撤销第 1 条排队任务" }),
    );
    await waitFor(() =>
      expect(screen.getByText(/排队任务不存在/)).toBeTruthy(),
    );
  });

  /*
   * 长指令的折叠／展开（2026-11 操作者报「右侧面板遮挡主聊天流 + 任务文本单行溢出」）。
   *
   * 这组用例守的是**可读性契约**：长指令默认不能铺满屏幕，且必须有一条可键盘到的
   * 路径看到全文。样式（折行 / 3 行夹）由 `gates/narrowLayout.test.mjs` 静态钉住。
   * 单测不断言像素——happy-dom 不做布局，量出来的宽高恒为 0，那种断言是假绿。
   */

  it("短指令不出现展开按钮（不多给一个没用的控件）", () => {
    renderBar([item(1, "再补一条门禁")]);
    expect(
      screen.queryByRole("button", { name: /展开第 1 条排队内容/ }),
    ).toBeNull();
  });

  it("长指令默认插起并给出展开按钮，点开看全文、再点收起", () => {
    // 与生产里那条真指令同量级（实测 767 字符），确保阀值判断不是只为短文本工作
    const long = `删除系统指令的字符数上限：${"定位该上限的校验、截断与降级逻辑。".repeat(30)}`;
    expect(isLongContent(long)).toBe(true);
    const { container } = renderBar([item(1, long)]);

    const text = container.querySelector(".f-queue__text")!;
    // 默认折叠：行夹靠样式，组件只负责**不开** `--open`（开了才是全文完整展开）
    expect(text.classList.contains("f-queue__text--open")).toBe(false);
    // 长指令不塞巨幅 tooltip（几百字的 native tooltip 没法读）
    expect(text.getAttribute("title")).toBeNull();

    const more = screen.getByRole("button", { name: "展开第 1 条排队内容" });
    expect(more.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(more);

    expect(
      container
        .querySelector(".f-queue__text")!
        .classList.contains("f-queue__text--open"),
    ).toBe(true);
    const back = screen.getByRole("button", { name: "收起第 1 条排队内容" });
    expect(back.getAttribute("aria-expanded")).toBe("true");
    fireEvent.click(back);
    expect(
      container
        .querySelector(".f-queue__text")!
        .classList.contains("f-queue__text--open"),
    ).toBe(false);
  });

  it("短指令给全文 tooltip（长指令靠展开，短指令不必多一步）", () => {
    const { container } = renderBar([item(1, "再补一条门禁")]);
    expect(
      container.querySelector(".f-queue__text")!.getAttribute("title"),
    ).toBe("再补一条门禁");
  });

  it("多段落（>3 行）也算长文本：行夹夹不住段落数", () => {
    expect(isLongContent("一\n二\n三")).toBe(false);
    expect(isLongContent("一\n二\n三\n四")).toBe(true);
  });

  /*
   * 「↑ 立刻插入」（在编辑左边）：把人排队的内容直接投进**当前正在执行的那一轮**，
   * 不必等当前任务跑完。
   *
   * 三条不变量：
   * 1. 只有在有 run 在跑时才能点（没在跑时后端 `POST /runs/:id/input` 回 409，
   *    「点了再报错」等于把失败当交互）；
   * 2. **先插后撤**：反过来的话插入失败就把用户写的内容弄丢了；
   * 3. 插完必须撤：不撤就是同一条指令跑两遍。
   */
  it("没在跑时「↑ 插入」禁用（不让用户点一个必然 409 的按钮）", () => {
    renderBar([item(1, "要插入的")], [], null);
    const btn = screen.getByRole("button", {
      name: "立刻插入第 1 条到当前任务",
    }) as HTMLButtonElement;
    expect(btn.disabled).toBe(true);
    expect(btn.getAttribute("title")).toContain("没有执行中的任务");
  });

  it("「↑ 插入」把正文投给当前 run，随后把这条从队列撤掉", async () => {
    const calls: string[] = [];
    renderBar([item(4, "要立刻做的")], calls, "run-77");
    const btn = screen.getByRole("button", {
      name: "立刻插入第 1 条到当前任务",
    }) as HTMLButtonElement;
    expect(btn.disabled).toBe(false);
    fireEvent.click(btn);

    // 插入到**当前这一轮**（不是新建一轮）：路径带 run id
    await waitFor(() =>
      expect(
        calls.some((c) => c.startsWith("POST /api/runs/run-77/input")),
      ).toBe(true),
    );
    // 正文原样带过去（不只是「通知一下模型有新输入」）
    const post = calls.find((c) =>
      c.startsWith("POST /api/runs/run-77/input"),
    )!;
    expect(JSON.parse(post.slice(post.indexOf("{")))).toMatchObject({
      content: "要立刻做的",
    });
    // 紧接着删除这条排队（不撤 = 同一条指令跑两遍）；且顺序是插入在前
    const order = calls.filter(
      (c) =>
        c.startsWith("POST /api/runs/run-77/input") || c.startsWith("DELETE"),
    );
    expect(order[0]).toContain("/input");
    expect(order[1]).toContain("DELETE /api/sessions/s1/queue/4");
  });

  it("「↑ 插入」失败时如实报错，且**不**撤销排队（不丢正文）", async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string, init?: RequestInit) => {
        const method = init?.method ?? "GET";
        calls.push(`${method} ${String(url)}`.trim());
        if (method === "POST" && String(url).includes("/input")) {
          return new Response(
            JSON.stringify({
              error: "任务当前不在运行，无法插入消息；请改用普通消息提交",
            }),
            { status: 409, headers: { "Content-Type": "application/json" } },
          );
        }
        if (method === "DELETE") return new Response(null, { status: 204 });
        return new Response(
          JSON.stringify({ queue: [item(6, "插不进去的")] }),
          {
            status: 200,
            headers: { "Content-Type": "application/json" },
          },
        );
      }),
    );
    render(
      <QueryClientProvider client={client}>
        <QueueBar
          sessionId="s1"
          items={[item(6, "插不进去的")]}
          activeRunId="run-1"
        />
      </QueryClientProvider>,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "立刻插入第 1 条到当前任务" }),
    );
    // 最少不变量：插入失败后**绝不能**发 DELETE（那就是把用户写的内容弄丢了）
    await waitFor(() =>
      expect(calls.some((c) => c.startsWith("POST"))).toBe(true),
    );
    await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
    expect(calls.filter((c) => c.startsWith("DELETE"))).toHaveLength(0);
    // 队列条目仍在（服务端事实没变）
    expect(screen.getByText("插不进去的")).toBeTruthy();
  });
});
