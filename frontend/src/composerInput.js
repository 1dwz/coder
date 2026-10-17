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
