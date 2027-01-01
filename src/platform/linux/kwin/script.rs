//! KWin 脚本模板、JS 字符串转义与回调 JSON 解析。
//!
//! 这里只包含无副作用的纯函数，便于对转义、tag 过滤和错误格式做单元测试。

use serde_json::Value;

use super::KWinError;

/// KWin 脚本回调的目标对象（由桥线程在会话总线上导出）。
pub const CALLBACK_PATH: &str = "/org/snapflow/KWinBridge";
pub const CALLBACK_INTERFACE: &str = "org.snapflow.KWinCallback";
pub const CALLBACK_METHOD: &str = "Deliver";

/// 把字符串编码为可通过 `JSON.stringify` 安全嵌入 JS 的字符串字面量。
pub fn js_string_literal(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

/// 生成一次性的 JS 脚本。
///
/// `body` 必须是返回可 JSON 序列化值的表达式；脚本通过 `callDBus` 将
/// `{ ok, result | error }` 连同 `tag` 回传给 SnapFlow 的回调对象。
pub fn build_script(bus_name: &str, tag: &str, body: &str) -> String {
    let bus_literal = js_string_literal(bus_name);
    let tag_literal = js_string_literal(tag);
    let path_literal = js_string_literal(CALLBACK_PATH);
    let interface_literal = js_string_literal(CALLBACK_INTERFACE);
    let method_literal = js_string_literal(CALLBACK_METHOD);

    format!(
        "// SnapFlow KWin bridge script (tag is unique per request)\n\
         (function () {{\n\
           var __snapflowTag = {tag_literal};\n\
           function __snapflowReport(payload) {{\n\
             callDBus({bus_literal}, {path_literal}, {interface_literal}, {method_literal}, __snapflowTag, JSON.stringify(payload));\n\
           }}\n\
           try {{\n\
             var __snapflowResult = (function () {{\n\
               {body}\n\
             }})();\n\
             __snapflowReport({{ ok: true, result: __snapflowResult === undefined ? null : __snapflowResult }});\n\
           }} catch (__snapflowError) {{\n\
             __snapflowReport({{ ok: false, error: String(__snapflowError) }});\n\
           }}\n\
         }})();\n"
    )
}

/// 解析 KWin 脚本回调携带的 JSON 字符串。
pub fn parse_callback_payload(payload: &str) -> Result<Value, KWinError> {
    let parsed: Value = serde_json::from_str(payload)
        .map_err(|error| KWinError::failed(format!("invalid KWin callback JSON: {error}")))?;
    let object = parsed
        .as_object()
        .ok_or_else(|| KWinError::failed("KWin callback payload is not a JSON object"))?;
    let ok = object
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or_else(|| KWinError::failed("KWin callback payload missing boolean ok"))?;
    if ok {
        Ok(object.get("result").cloned().unwrap_or(Value::Null))
    } else {
        let message = object
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("script threw an unknown error");
        Err(KWinError::failed(format!("KWin script error: {message}")))
    }
}

/// 生成 KWin `loadScript` 使用的插件名；同一进程内唯一，卸载后可复用。
pub fn plugin_name(pid: u32, sequence: u64) -> String {
    format!("snapflow-bridge-{pid}-{sequence}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_string_literal_escapes_quotes_newlines_and_unicode() {
        let escaped = js_string_literal("a\"b\nc\\d\u{1f600}");
        assert_eq!(escaped, "\"a\\\"b\\nc\\\\d\u{1f600}\"");
        // serde_json 的输出必须是合法 JS 字符串字面量。
        assert!(escaped.starts_with('"') && escaped.ends_with('"'));
    }

    #[test]
    fn built_script_embeds_bus_tag_target_and_body() {
        let script = build_script(
            "org.snapflow.kwin.p123",
            "tag-1",
            "return { x: workspace.cursorPos.x };",
        );
        assert!(script.contains("\"org.snapflow.kwin.p123\""));
        assert!(script.contains("\"tag-1\""));
        assert!(script.contains(CALLBACK_PATH));
        assert!(script.contains(CALLBACK_INTERFACE));
        assert!(script.contains(CALLBACK_METHOD));
        assert!(script.contains("workspace.cursorPos.x"));
    }

    #[test]
    fn callback_payload_extracts_result_or_error() {
        assert_eq!(
            parse_callback_payload(r#"{"ok":true,"result":{"x":1}}"#).unwrap(),
            serde_json::json!({"x": 1})
        );
        assert_eq!(
            parse_callback_payload(r#"{"ok":true}"#).unwrap(),
            Value::Null
        );
        let error = parse_callback_payload(r#"{"ok":false,"error":"boom"}"#).unwrap_err();
        assert!(matches!(error, KWinError::Failed(_)));
        assert!(error.to_string().contains("boom"));

        assert!(matches!(
            parse_callback_payload("not json"),
            Err(KWinError::Failed(_))
        ));
        assert!(matches!(
            parse_callback_payload(r#"{"result":1}"#),
            Err(KWinError::Failed(_))
        ));
    }

    #[test]
    fn plugin_name_is_unique_per_sequence() {
        assert_ne!(plugin_name(7, 1), plugin_name(7, 2));
        assert_eq!(plugin_name(7, 1), "snapflow-bridge-7-1");
    }
}
