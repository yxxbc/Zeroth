# 本地模型服务器

`/login` 的 **Sign in with a local model** 连一台跑在本机（或局域网）的推理服务器：
LM Studio、llama.cpp、vLLM，或 Ollama（它有自己的一套地址与线上格式）。纯逻辑在
`crates/zeroth-providers/src/local.rs` 与 `ollama.rs`，网络在 `src/tui/login.rs`。

## 填一个地址

输入框接受 `host`、`host:port`、`http://host:port/v1` 三种形状：

- 空着 → 用 provider 文件里的 base（LM Studio 的缺省，或用户在自己的文件里描述的
  llama.cpp/vLLM）；
- 只写主机 → **借用**模板 base 的 scheme、显式端口与 API 路径（`/v1`）；
- 自己写了 scheme（`https://…`）→ 端口是 scheme 的缺省，不再借；
- 写了路径 → 那就是 API base 本身（`/v1` 之外的部署也能用）；
- `0.0.0.0` / `::`（服务器常用的绑定地址）连不上，换成 `127.0.0.1` / `::1`；
  IPv6 字面量加方括号；
- 非数字的“端口”留在主机名里，连接测试会把它**原样**报回来，而不是悄悄改成别的。

Ollama 的地址自己一套语法（`ollama::host_url`）：缺省 `http://127.0.0.1:11434`，同样
处理绑定地址与 IPv6。

## 连接测试

按 `/model` 拉目录的**同一个**接口（`GET /v1/models`）判断：

| 结果 | 页面上的说法 |
| --- | --- |
| 有目录 | `Passed(n)`：可以聊，共 n 个模型 |
| 401/403 | **服务器在，但要 token**——页面接着问 token（`Unauthorized`） |
| 连不上 / 其它 | `Failed(为什么)`：用人话讲清楚 |

同一个目录提供 `/model` 的模型列表，所以“测试通过”与“能列出来”永远是同一件事。

## Ollama：为什么要它自己的线上格式

Ollama 的 OpenAI 兼容 `/v1` 端点带不上 `options.num_ctx`——模型加载时的上下文窗口。
多数机器上服务器缺省是 **4096 token**，超出的提示词被**静默从前面截掉**：工具与
系统提示还在，对话没了。原生 API 每次请求都能设窗口，于是页脚的上下文计恰好对应
服务器实际持有的量。

所以 `ollama.rs` 是一个双向**翻译层**（与 Responses/Anthropic 同一契约）。五处形状
不同：

- 流是 **NDJSON**（每行一个 JSON），不是 SSE；
- 工具调用在一帧里**整体**到达，`arguments` 是 JSON 文本；
- 图片是消息 `images` 数组里的**裸 base64**，没有 `data:` URL 部件；
- 推理在 `message.thinking`，请求侧 `think` 是一个开关（只有 gpt-oss 收级别字符串）；
- 结果消息用 `tool_name` 指出它回答的是哪个工具，旁边是调用 id。

翻译全在纯函数里，HTTP 归 `openai`，目录拉取归 `models`。

## 出错时说什么

两个“用户能自己修”的常见故障，直接在会话里给建议而不是把服务器原文丢给模型：

- **连接被拒**且 base 是本地地址 → “`{server}` 没在跑”（`refused_advice`），
  而不是一句 `error sending request`。
- LM Studio 的**上下文太小**（它的两种原话都认：`… is greater than the context
  length.` 与 `… loaded with context length of only 4096 tokens …`）→ 提示把
  context 调大；“服务器要 token”（401/403）→ 提示页面会问 token。

其余情况保留服务器自己的 body——那些时候服务器的原文就是最好的解释。

## 安全与边界

- 地址只允许 `http`/`https`；连接测试与 `/model` 走同一个客户端，所以测试不会变成
  一个可以打任意 URL 的通道。
- 本地服务器默认**不需要密钥**（`api_key_env` 可以省略）；要 token 的服务器走页面
  提问，token 存进项目的 provider 设置，不写进会话文件。

## 测试对应

- 地址解析：`crates/zeroth-providers/src/local.rs`
  （`nothing_typed_means_the_files_base`、`a_host_alone_borrows_scheme_port_and_path`、
  `a_typed_scheme_decides_the_default_port`、`a_path_is_the_api_base_itself`、
  `a_bind_address_becomes_something_a_client_can_dial`、
  `the_field_offers_the_server_and_the_round_trip_holds`）。
- Ollama 地址：`ollama.rs` 的 `host_url` 测试（`a_server_is_named_by_host_and_explicit_port`、
  `only_an_http_url_with_a_host_has_a_name`、`an_address_that_is_no_url_is_answered_with_examples`）。
- 建议文案：`refused_advice` / `refusal_advice` 的单元测试。
- 线上格式翻译：`ollama.rs` 的回合测试（NDJSON、整体工具调用、图片、thinking）。
- 端到端：`scripts/smoke/phases/141-localmodels.sh`；真实 Ollama 见
  `tests/live_ollama.rs`（`#[ignore]`，需要本机服务器）。
