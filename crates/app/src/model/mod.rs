//! 模型调用与模型驱动的能力：上游流式调用、思考等级、会话标题、指令优化。
//!
//! 不认识会话状态机、不写库；业务规则由调用方负责。

pub(crate) mod llm;
/// 指令优化（输入区「优化指令」按钮）：一次非流式调用把草稿改写成更可执行的指令。
pub(crate) mod polish;
pub(crate) mod thinking;
pub(crate) mod title;
