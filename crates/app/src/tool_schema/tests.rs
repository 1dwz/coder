use super::*;

#[test]
fn 对象节点显式声明开放性() {
    let closed = object(&[("path", string(), true)]).to_json();
    assert_eq!(closed["additionalProperties"], json!(true));
}

#[test]
fn 参数根不写开放性且必填按声明() {
    let p = params_object(&[("cmd", string(), true), ("opt", string(), false)]);
    assert_eq!(p["type"], json!("object"));
    assert!(p.get("additionalProperties").is_none());
    assert_eq!(p["required"], json!(["cmd"]));
}

#[test]
fn 数组与枚举嵌套() {
    let s = array(enum_str(&["a", "b"])).desc("多选").to_json();
    assert_eq!(s["type"], json!("array"));
    assert_eq!(s["items"]["enum"], json!(["a", "b"]));
    assert_eq!(s["description"], json!("多选"));
}

#[test]
fn 与手写schema语义等价_plan形状() {
    let dsl = params_object(&[
        ("goal", string(), false),
        (
            "items",
            array(object(&[
                ("step", string(), true),
                (
                    "status",
                    enum_str(&["pending", "in_progress", "completed"]),
                    true,
                ),
            ])),
            true,
        ),
    ]);
    let manual = json!({"type":"object","properties":{"goal":{"type":"string"},"items":{"type":"array","items":{"type":"object","properties":{"step":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","completed"]}},"required":["step","status"]}}},"required":["items"]});
    // 唯一差异是 DSL 显式写出的 `additionalProperties: true`（语义等价于缺省）。
    let mut normalized = dsl.clone();
    normalized["properties"]["items"]["items"]
        .as_object_mut()
        .unwrap()
        .remove("additionalProperties");
    assert_eq!(normalized, manual);
}

#[test]
fn 任意节点编译成空对象且可带描述() {
    let node = any().desc("元素形态由兄弟字段决定").to_json();
    assert_eq!(node["description"], json!("元素形态由兄弟字段决定"));
    assert!(node.get("type").is_none(), "Any 不得声明类型：{node}");

    let list = array(any()).to_json();
    assert_eq!(list["type"], json!("array"));
    assert_eq!(list["items"], json!({}), "数组元素必须是空 schema（{{}}）");
}
