import { useState } from "react";

import type { QueueItem } from "@/api/client";
import { describeError } from "@/live/finalize";
import { useRunActions } from "@/state/actions";
import { isImeComposing } from "@/text/keyboard";
import { Button, Bar } from "@/ui";

/**
 * 超过这个长度就折叠成 3 行 + 展开按钮。
 *
 * 为什么要一个阈值而不是「量完再决定」：`scrollHeight` 在首帧尚未结算（单测环境更是
 * 根本没有布局），量出来的值是 0，于是长文本在真实浏览器里首次就漏出全部内容。
 * 120 字符 ≈ 主区常见宽度下 3 行的容量（中文约 60 字/行），宁可多给一个按钮，
 * 也不要让 767 字符的指令在首帧铺满一屏（实测那条真指令就是 767 字符）。
 */
const CLAMP_CHARS = 120;

/** 是否值得折叠：字符数超阀，或者本身就是多段落（3 行夹不住）。 */
export function isLongContent(s: string): boolean {
  if (s.trim().length > CLAMP_CHARS) return true;
  return s.split("\n").filter((l) => l.trim()).length > 3;
}

/**
 * 待执行队列条（贴在输入区上方）。
 *
 * 为什么必须是**独立面板**而不是并进对话流：
 * 队列里的东西**还没有发生**——它们是「当前任务结束后会依次开始」的计划。
 * 对话流是「发生过什么」的记录（与插入消息同一条判据，见 `Thread.tsx` 的注释）。
 * 把计划混进记录里，用户就分不清哪句是模型看过的、哪句还没开始。
 *
 * 三条硬规矩（都对应真实的失效形态）：
 * 1. **归属强制**：`items` 只由调用方按当前会话取（`useQueue(sessionId)`），
 *    组件自己不认识会话 id，也就不可能出现「旧会话的队列渲染在新会话上」。
 * 2. **撤销是逐条的**，走 `DELETE /api/sessions/:id/queue/:qid`；队列本身由服务端持有，
 *    前端不做乐观删除（删错了就是「以为撤掉了，其实任务照跑」）。
 * 3. **编辑只改正文**：后端 `PATCH` 刻意不接受 images/mode，避免「改个错别字就静默扩权」。
 *
 * ## 长指令必须折行（2026-11 操作者报「右侧面板遮挡主聊天流 + 任务文本单行溢出」）
 *
 * 这里原先是 `white-space: nowrap` + `text-overflow: ellipsis`。失效形态是静默的：
 * 那条 767 字符的指令把 `.f-queue__text` 撑到 **6567px**（`scrollWidth == clientWidth`，
 * 说明省略号根本没生效——它撑宽了父级而不是被自己截断），一路把 `.app__main` 的
 * 隐式栅格列顶到 **6672px**，整个主区横向伸到右栏底下。
 *
 * 现在的形态：正文折行 + 3 行行夹（样式在 `.f-queue__text`），超长时出现**展开/收起**。
 * 用 `<button>` 而不是 `<span onClick>`：键盘用户按不出 span（本仓已记过
 * 「不可聚焦容器收不到键事件」）。
 */
export function QueueBar({
  sessionId,
  items,
  error: loadError,
  activeRunId,
}: {
  sessionId: string;
  items: QueueItem[];
  /**
   * 队列读失败的原因（`useQueue` 的 `error`）。
   *
   * 为什么要传进来（2026-11 审计）：旧实现只接 `items`，而 `items.length === 0`
   * 时整条带子 `return null` —— `/api/queue` 一次失败就与「真的没有排队」长得一模一样。
   * 用户刚点过「排队」，看到带子消失 ⇒ 以为提交丢了 ⇒ 再发一遍。
   */
  error?: unknown;
  /**
   * 当前会话正在运行的 run id；没有在跑时为 `null`。
   *
   * 「↑ 立刻插入」只能用在这个前提下：后端 `POST /api/runs/:id/input` 会把正文投给
   * **正在执行的那一轮**（模型在下一个工具轮看到它）；没有在跑的轮时那个端点回 409。
   * 所以按钮的可用性必须跟这个值走，而不是「点了再报错」。
   */
  activeRunId?: string | null;
}) {
  const actions = useRunActions();
  const [editing, setEditing] = useState<{ id: number; text: string } | null>(
    null,
  );
  const [busy, setBusy] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** 已展开的条目（按 id）。默认全部折叠：一条排队指令实测 767 字符，全展开会吃掉整屏。 */
  const [openIds, setOpenIds] = useState<ReadonlySet<number>>(() => new Set());

  // 读失败时必须说出来，即使队列恰好是空的
  if (items.length === 0) {
    if (!loadError) return null;
    return (
      <Bar tone="warn" role="status">
        待执行队列读取失败：这里可能还有排队的任务没有显示（刚提交的内容未必丢了）。
      </Bar>
    );
  }

  const remove = async (id: number) => {
    setBusy(id);
    setError(null);
    try {
      await actions.removeQueued(sessionId, id);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(null);
    }
  };

  const saveEdit = async () => {
    if (!editing) return;
    const text = editing.text.trim();
    if (!text) {
      setError("排队内容不能为空");
      return;
    }
    setBusy(editing.id);
    setError(null);
    try {
      await actions.editQueued(sessionId, editing.id, text);
      setEditing(null);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(null);
    }
  };

  /**
   * 把这条排队内容**立即插入当前正在执行的一轮**，并把它从队列里撤掉。
   *
   * 顺序是「先插后撤」而不是反过来：反过来的话，插入失败就意味着一份用户写的内容
   * 已经不在队列里、也没进当前轮——静默丢正文。先插后撤任何一步失败都能停在
   * 「队列还在」这个安全状态上（代价只是可能重复投递一次，而那是看得见的）。
   *
   * 插入成功后必须紧接着撤销：不撤就是**同一条指令跑两遍**（插入一次、队列到时再跑一次）。
   */
  const insertNow = async (item: QueueItem) => {
    if (!activeRunId) {
      setError("当前没有正在执行的任务：这条只能等队列轮到它");
      return;
    }
    setBusy(item.id);
    setError(null);
    try {
      await actions.input(sessionId, activeRunId, item.content);
      await actions.removeQueued(sessionId, item.id);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(null);
    }
  };

  const toggleOpen = (id: number) =>
    setOpenIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  return (
    <div className="f-queue">
      <div className="f-queue__head">
        <span className="f-queue__count">≡ 待执行 {items.length} 条</span>
        <span className="f-queue__hint">当前任务结束后依次开始</span>
      </div>
      {error ? (
        <Bar tone="err" role="alert">
          {error}
        </Bar>
      ) : null}
      <ul className="f-queue__list">
        {items.map((item, i) => {
          const long = isLongContent(item.content);
          const open = openIds.has(item.id);
          return (
            <li key={item.id} className="f-queue__item">
              <span className="f-queue__idx">{i + 1}</span>
              {editing?.id === item.id ? (
                <input
                  className="u-input f-queue__input"
                  value={editing.text}
                  autoFocus
                  aria-label={`编辑第 ${i + 1} 条排队内容`}
                  onChange={(e) =>
                    setEditing({ id: item.id, text: e.target.value })
                  }
                  onKeyDown={(e) => {
                    // 输入法组字期间不接管：排队内容多半是中文，Enter 是「上屏候选词」。
                    // 不拦就会把半截话 PATCH 进库（而失焦那条路径又会再提交一次）。
                    if (isImeComposing(e)) return;
                    // Enter 保存 / Shift+Enter 换行 / Esc 取消（与旧实现同口径）
                    if (e.key === "Enter" && !e.shiftKey) {
                      e.preventDefault();
                      void saveEdit();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      setEditing(null);
                    }
                  }}
                  onBlur={() => void saveEdit()}
                />
              ) : (
                <>
                  <span
                    className={`f-queue__text${open ? " f-queue__text--open" : ""}`}
                    // 短指令给全文 tooltip；长指令靠展开，不塞一个几百字的巨幅 tooltip
                    title={long ? undefined : item.content}
                  >
                    {item.content}
                  </span>
                  {long ? (
                    <button
                      type="button"
                      className="f-queue__more"
                      aria-expanded={open}
                      aria-label={`${open ? "收起" : "展开"}第 ${i + 1} 条排队内容`}
                      onClick={() => toggleOpen(item.id)}
                    >
                      {open ? "收起" : "展开"}
                    </button>
                  ) : null}
                </>
              )}
              {editing?.id === item.id ? null : (
                <>
                  {/*
                    立刻插入：放在编辑左边（阅读顺序 = 先决定「现在就要」，再是「改一下」，
                    最后才是「不要了」——破坏性操作永远在最右）。

                    为什么它必须紧贴在编辑旁：它影响的**是这一条**，不是整个队列；
                    放到带子头部就会变成「把全部排队都插进去」这种没人要的语义。
                  */}
                  <Button
                    size="sm"
                    tone="ghost"
                    aria-label={`立刻插入第 ${i + 1} 条到当前任务`}
                    title={
                      activeRunId
                        ? "立刻插入到当前正在执行的任务（不等它跑完）"
                        : "当前没有执行中的任务；这条会等队列轮到它"
                    }
                    disabled={busy === item.id || !activeRunId}
                    onClick={() => void insertNow(item)}
                  >
                    ↑
                  </Button>
                  <Button
                    size="sm"
                    tone="ghost"
                    aria-label={`编辑第 ${i + 1} 条排队内容`}
                    title="编辑（只改正文，图片由服务端保留）"
                    disabled={busy === item.id}
                    onClick={() =>
                      setEditing({ id: item.id, text: item.content })
                    }
                  >
                    ✎
                  </Button>
                  <Button
                    size="sm"
                    tone="ghost"
                    aria-label={`撤销第 ${i + 1} 条排队任务`}
                    title="撤销这条排队任务"
                    disabled={busy === item.id}
                    onClick={() => void remove(item.id)}
                  >
                    ✕
                  </Button>
                </>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
