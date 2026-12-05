//! 工具调用的原始 JSON 参数：一份字节，被许多请求快照共享，而不是每个快照各拷一份。
//!
//! 一次 `write` 调用带着整个生成出来的文件。同一批字节同时被活跃请求、保留的线上前缀、
//! 每一轮的请求、以及提示词缓存的那份副本要着——所以这里存的是 `Arc<String>`，克隆这个
//! 句柄只是把引用计数加一。
//!
//! 用 `String` 而不是 `&'static str` 或 `bytes::Bytes`：参数是流式解析出来的，字节本身
//! 就是一次分配；再包一层只会多一次搬运。

use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

/// 一次工具调用的逐字节 JSON 参数，共享而不复制。
///
/// 等价性与序列化都按**文本**来：模型发来什么样就是什么样，空白与转义写法都原样留着——
/// 重排一遍 JSON 会让提示词缓存的那一份对不上，而且模型有时会看回自己的参数。
#[derive(Clone, PartialEq, Eq)]
pub struct ToolArguments(Arc<String>);

impl ToolArguments {
    /// 原始的 JSON 文本，连空白和转义写法一起。
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// 一个句柄替整个进程留住多少字节：缓冲区的**容量**（流式拼出来的 `String` 常常带着
    /// 可观的空余），加上 `String` 自己的三个字，再加上 `Arc` 那一对强弱计数。
    ///
    /// 算容量而不是长度，是因为空闲容量同样占着内存，而保留前缀的预算要如实记账：一个
    /// 增长到 4 KiB 的缓冲即使最终只装了 300 字节，这块内存也不会还给分配器。
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.0
            .capacity()
            .saturating_add(std::mem::size_of::<String>())
            .saturating_add(std::mem::size_of::<[usize; 2]>())
    }
}

impl Deref for ToolArguments {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Debug for ToolArguments {
    /// 调试输出就是那段 JSON 本身——套一层 `ToolArguments(...)` 只会让日志更难读。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for ToolArguments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<String> for ToolArguments {
    /// 接过调用方已经拥有的那段字符串，**不再搬一次**：指针不变。
    fn from(arguments: String) -> Self {
        Self(Arc::new(arguments))
    }
}

impl From<&str> for ToolArguments {
    fn from(arguments: &str) -> Self {
        arguments.to_string().into()
    }
}

impl PartialEq<str> for ToolArguments {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for ToolArguments {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl serde::Serialize for ToolArguments {
    /// 线上是**字符串**，不是内嵌的 JSON 对象：各家 provider 的协议都要求参数以文本
    /// 形式出现（OpenAI 的 `arguments`、Anthropic 的 `input_json_delta`），而模型发来的
    /// 原文正是能原样回放的那一份。
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taking_an_owned_string_keeps_its_allocation() {
        // 共享的全部意义就在这里：接过去之后指针不变，没有第二次分配，也没有第二次拷贝。
        let source = String::from(r#" { "content": "猫\n" } "#);
        let bytes = source.as_ptr();
        let arguments = ToolArguments::from(source);
        assert_eq!(arguments.as_ptr(), bytes, "同一个缓冲区");
        assert_eq!(arguments.as_str(), r#" { "content": "猫\n" } "#, "逐字节");
        assert_eq!(arguments, arguments.clone());
    }

    #[test]
    fn a_clone_shares_one_allocation() {
        let arguments = ToolArguments::from(String::from("{\"a\":1}"));
        let clone = arguments.clone();
        assert_eq!(arguments.as_ptr(), clone.as_ptr());
    }

    #[test]
    fn retained_bytes_charge_the_capacity_not_the_length() {
        // 一个增长到很大容量的缓冲可以缩回很短的内容；那块内存仍然被这个句柄留着。
        let mut source = String::with_capacity(4096);
        source.push_str("{\"a\":1}");
        let arguments = ToolArguments::from(source);
        assert_eq!(arguments.as_str().len(), 7);
        assert!(
            arguments.retained_bytes() >= 4096,
            "容量也要记账：{}",
            arguments.retained_bytes()
        );
    }

    #[test]
    fn equality_and_display_read_as_the_text() {
        let arguments = ToolArguments::from(r#"{"x":"猫"}"#);
        assert_eq!(arguments, r#"{"x":"猫"}"#);
        assert_eq!(&*arguments, r#"{"x":"猫"}"#);
        assert_eq!(arguments.to_string(), r#"{"x":"猫"}"#);
        assert_eq!(format!("{arguments:?}"), r#""{\"x\":\"猫\"}""#);
    }

    #[test]
    fn serialization_is_a_json_string_not_an_embedded_object() {
        let arguments = ToolArguments::from(r#"{"command":"ls -l"}"#);
        let wire = serde_json::to_string(&arguments).unwrap();
        assert_eq!(wire, r#""{\"command\":\"ls -l\"}""#);
    }
}
