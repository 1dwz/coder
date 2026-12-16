//! 模型调用与模型驱动的能力：上游流式调用、思考等级、会话标题、指令优化。
//!
//! 不认识会话状态机、不写库；业务规则由调用方负责。

pub(crate) mod llm;
pub(crate) mod polish;
pub(crate) mod thinking;
pub(crate) mod title;
