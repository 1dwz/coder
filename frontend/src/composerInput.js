// 提交内容的拼装与「输入区是否有内容」的判据（纯函数，可单测）。
//
// ## 为什么单独成模块
//
// 这段逻辑原先内联在 `App.jsx` 的三个提交入口（发送 / 运行中插入 / 排队）里，
// 而三处**必须同口径**：同一份输入在「发送」与「排队」得到不同正文，症状是
// 「排队的那条丢了附件」或「插入的那条少了 @引用」——都不报错，只表现为模型没看到东西。
// 抽成 `.js` 才能被 node 单测直接 import（本项目前端测试无 JSX 转译，
// 内联在 `.jsx` 里的逻辑只能靠静态扫源码来守，那挡不住「判据写反」）。
//
// ## 两条容易写错的规则
//
// ① **大文本附件（pastes）以 `@路径` 引用形式附加**，不是把正文塞进消息：
//    正文只放用户输入，附件靠 `@` 引用让模型用 `read_file` 按需读取。
//    这样一条几万字的粘贴不会把上下文一次顶满。
// ② **只贴了附件、没写字时**，正文回落「请阅读以下附件」——
//    空正文会被后端当成空消息拒掉，而用户的意图显然是「看这些文件」。

/// 拼装一次提交的正文与图片。
///
/// @param {object} p
/// @param {string} p.input  输入框正文（未 trim）
/// @param {Array<{path: string}>} p.pastes  待发送的大文本附件（每项带落盘 path）
/// @param {Array<{mime: string, data: string}>} p.images  待发送图片（只取 mime/data，丢掉本地预览用字段）
/// @returns {{contentWithRefs: string, images: Array<{mime: string, data: string}>}}
export function composeSubmitContent({ input, pastes, images }) {
  const list = Array.isArray(pastes) ? pastes : []
  const imgs = Array.isArray(images) ? images : []
  const pasteRefs = list.map((p) => `@${p.path}`).join(' ')
  const baseContent = String(input ?? '').trim()
  // 只贴了附件时给一句引导，而不是发一条空正文
  const content = baseContent || (pasteRefs ? '请阅读以下附件' : '')
  return {
    // @引用另起一行：与用户正文分开，避免粘在最后一句末尾被当成句子的一部分
    contentWithRefs: pasteRefs ? `${content}\n${pasteRefs}` : content,
    // 只带后端认识的字段：本地预览用的 `url` 等不该进请求体
    images: imgs.map(({ mime, data }) => ({ mime, data })),
  }
}

/// 输入区是否有内容（含图片与文本附件）——决定「发送 / 插入 / 排队」是否可用。
///
/// 三者**任一非空**即可：只贴了图不打字是很常见的用法，
/// 判据若只看 `input` 会让发送按钮在那种情况下变灰。
export function hasSubmittableInput({ input, images, pastes }) {
  return !!String(input ?? '').trim()
    || (Array.isArray(images) && images.length > 0)
    || (Array.isArray(pastes) && pastes.length > 0)
}

/// 把补全触发段（`start`..`pos`）替换成 `insert`；`insert` 为空串表示**只删掉触发段**。
///
/// 为什么需要它（2026-10-21 实测缺陷）：`App.jsx::applyMention` 对内置命令（`/goal`）走的是
/// 「只调 `enterGoalMode()` 然后 return」，把「删掉触发词」这件事交给了
/// `enterGoalMode → stripGoalTrigger` —— 而后者只删**字符串开头**的字面 `/goal`。
/// 用户从候选里选 `/goal` 时，输入框里通常只有 `/`、`/go`、`/goa`（还没打全），
/// 根本没有 `/goal` 这个字面量，于是那截前缀留在输入框里，与随后输入的目标描述拼成
/// `/把登录修好` —— 目标正文带着一个假的斜杠，用户与模型都看到它。
/// 实测（无头 Chrome）：打 `/` 后点候选里的 `/goal` → textarea 仍是 `/`、Goal 模式已开启；
/// 打 `/go` 再按 Enter 同理。
///
/// 因此「删掉触发段」必须在**它实际所在的位置**做，而不是猜它长什么样。
/// 索引一律夹到 `[0, text.length]`：光标位置来自 DOM（`selectionStart`），
/// 与 React 的受控值之间可能差一拍（`input` 尚未更新、光标已前移），夹一下不会越界。
export function spliceMentionTrigger(input, start, pos, insert) {
  const text = String(input ?? '')
  const s = Math.max(0, Math.min(Number(start) || 0, text.length))
  const e = Math.max(s, Math.min(Number(pos) || 0, text.length))
  return text.slice(0, s) + String(insert ?? '') + text.slice(e)
}

/// 进入 Goal 模式时，从输入框里摘掉**触发用的 `/goal` 命令 token**，保留其余文本。
///
/// 为什么需要它（2026-10-18 用户报的缺陷）：「切换 goal 的时候会吞掉输入框的所有已有文本」。
/// 旧实现在 `enterGoalMode` / `exitGoalMode` 里都无条件 `setInput('')`，于是
/// ① 已经写了一半的正文（比如「把 @src/a.rs 里的 X 改成 Y」）在进入 Goal 模式那一刻被整段删掉；
/// ② 在 Goal 模式里写好的目标描述，按 Esc / 点 × 退出时同样被删。
/// 用户没有任何撤销入口，只能重打。
///
/// 判据只有一条：**只删 `/goal` 这个命令 token**（行首、可带前导空白、后面可跟一处空白）。
/// 其余任何字符——包括 `@引用`——原样留下。
///
/// @param {string} text 输入框全文
/// @returns {string} 摘掉命令 token 后的文本
export function stripGoalTrigger(text) {
  return String(text ?? '').replace(/^\s*\/goal(?:[ \t\n]+|$)/i, '')
}
