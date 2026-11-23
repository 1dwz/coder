//! 工具 schema DSL：参数与输出共用的同一套词汇（对齐 deepseek-harness `ValueSchemaSpec` 的
//! 可用子集）。
//!
//! 为什么要有它：现有内置工具的 `parameters` 是各文件手写的 `serde_json::json!({...})`，
//! 同一「对象 + 显式 additionalProperties」的形状抄了十几遍——字段名/必填/开放性的口径
//! 各写各的，改一处就要全文检索。DSL 把「对象根的开放性与必填」收敛为一处判据。
//!
//! 约定（与 dsh 一致，**不得**改成隐式）：
//! - 对象节点**始终显式**声明 `additionalProperties`。当前一律 `true`（等价于 JSON Schema
//!   的缺省语义，因此迁移既有手写 schema 时**不改线上行为**；上游对工具的严格 `.strict()`
//!   校验属于工具自己的事，不由协议层强加）；
//! - 参数根用 [`params_object`]：根节点不写 `additionalProperties`，因为 OpenAI 协议里参数根
//!   是开放对象，写死会让带额外键的调用在部分网关上被直接拒收。
//!
//! 新工具必须用本 DSL 声明参数；既有手写 schema 逐批迁移（迁移时保持 `Value` 语义等价）。

use serde_json::{json, Value};

/// 一个 JSON Schema 节点。
#[derive(Debug, Clone)]
pub enum Schema {
    /// 字符串；`enum_values` 非空时附 `enum`。
    Str {
        description: Option<String>,
        enum_values: Option<Vec<String>>,
    },
    Arr {
        items: Box<Schema>,
        description: Option<String>,
    },
    /// 对象：`props` 为 `(名字, schema, 是否必填)`。
    Obj {
        props: Vec<(String, Schema, bool)>,
        description: Option<String>,
    },
    /// 布尔。
    ///
    /// 为什么必须补这一档：结论卡的 `ok` 与 `open` 是布尔，而本 DSL 原先只有
    /// Str/Arr/Obj——它们在 schema 里根本不存在，前端只能靠运行期猜，模型也只能
    /// 从 description 的散文里推。
    Bool { description: Option<String> },
    /// 整数。`add` / `del` 这类行数计数用它；不提供浮点，工具参数里没有场景。
    Int { description: Option<String> },
}

impl Schema {
    /// 附加说明文案。
    pub fn desc(mut self, d: &str) -> Self {
        let slot = match &mut self {
            Schema::Str { description, .. } => description,
            Schema::Arr { description, .. } => description,
            Schema::Obj { description, .. } => description,
            Schema::Bool { description } => description,
            Schema::Int { description } => description,
        };
        *slot = Some(d.to_string());
        self
    }

    /// 编译为 JSON Schema。
    pub fn to_json(&self) -> Value {
        match self {
            Schema::Str {
                description,
                enum_values,
            } => {
                let mut v = json!({ "type": "string" });
                if let Some(e) = enum_values {
                    v["enum"] = json!(e);
                }
                put_desc(&mut v, description);
                v
            }
            Schema::Arr { items, description } => {
                let mut v = json!({ "type": "array", "items": items.to_json() });
                put_desc(&mut v, description);
                v
            }
            Schema::Bool { description } => {
                let mut v = json!({ "type": "boolean" });
                put_desc(&mut v, description);
                v
            }
            Schema::Int { description } => {
                let mut v = json!({ "type": "integer" });
                put_desc(&mut v, description);
                v
            }
            Schema::Obj { props, description } => {
                let mut properties = serde_json::Map::new();
                let mut required: Vec<Value> = Vec::new();
                for (name, schema, need) in props {
                    properties.insert(name.clone(), schema.to_json());
                    if *need {
                        required.push(json!(name));
                    }
                }
                let mut v = json!({
                    "type": "object",
                    "properties": Value::Object(properties),
                    "additionalProperties": true,
                });
                if !required.is_empty() {
                    v["required"] = Value::Array(required);
                }
                put_desc(&mut v, description);
                v
            }
        }
    }
}

fn put_desc(v: &mut Value, description: &Option<String>) {
    if let Some(d) = description {
        v["description"] = json!(d);
    }
}

/// 字符串节点。
pub fn string() -> Schema {
    Schema::Str {
        description: None,
        enum_values: None,
    }
}

/// 布尔节点。
pub fn bool_() -> Schema {
    Schema::Bool { description: None }
}

/// 整数节点。
pub fn int() -> Schema {
    Schema::Int { description: None }
}

/// 取值为固定集合的字符串节点。
pub fn enum_str(values: &[&str]) -> Schema {
    Schema::Str {
        description: None,
        enum_values: Some(values.iter().map(|s| s.to_string()).collect()),
    }
}

/// 数组节点。
pub fn array(items: Schema) -> Schema {
    Schema::Arr {
        items: Box::new(items),
        description: None,
    }
}

/// 对象节点。`props` 每项 `(名字, schema, 是否必填)`。
pub fn object(props: &[(&str, Schema, bool)]) -> Schema {
    Schema::Obj {
        props: props
            .iter()
            .map(|(n, s, r)| (n.to_string(), s.clone(), *r))
            .collect(),
        description: None,
    }
}

/// 把 `(名字, schema, 是否必填)` 列表拼成**参数根**（隐式开放对象）。
///
/// 与 [`object`] 的差别只有一处：根节点不写 `additionalProperties`。
pub fn params_object(props: &[(&str, Schema, bool)]) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required: Vec<Value> = Vec::new();
    for (name, schema, need) in props {
        properties.insert(name.to_string(), schema.to_json());
        if *need {
            required.push(json!(name));
        }
    }
    let mut v = json!({
        "type": "object",
        "properties": Value::Object(properties),
    });
    if !required.is_empty() {
        v["required"] = Value::Array(required);
    }
    v
}

#[cfg(test)]
mod tests;
