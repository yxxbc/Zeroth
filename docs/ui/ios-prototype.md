# Zeroth iOS 界面原型

桌面版保持不变。iPhone 原型只验证阅读、输入和审阅手感；模拟流和变更不访问模型、网络或真实文件。

## 视觉与布局

参考 Claude iOS 的阅读优先与交互完成度，不复刻其品牌。单列左对齐，正文用系统衬线字，控件用系统字体，等宽仅用于路径和代码。浅色使用纸面 `#F7F6F2`、抬升面 `#FCFBF8`、墨色 `#202829`、次级文字 `#546364`、细线 `#E1E3DD` 和交互青 `#005C62`。深色独立调色。Zeroth 的工具轨迹缩成一行，可原位展开。

    Zeroth                    New thread
    ────────────────────────────────────
                   Fix cursor jump…
    Read 2 files
    I found why the cursor jumps…
    Pending review  ·  textarea.rs
    Review changes
    ────────────────────────────────────
    Message Zeroth                  Send

## 交互验收

- 空会话可以键入问题，也可以用示例起草；后续回合追加到历史。
- 流式输出时，底部读者随输出前进；上翻后不抢位置，可显式返回底部。
- 工具详情原位展开。审阅从底部打开；关闭审阅不等于拒绝；只有显式确认才将模拟提案标为已应用。
- 在 iPhone 模拟器检查键盘、安全区、明暗主题、流式回复和变更审阅。使用动态字号并尊重减少动态效果。
- 当前无真机签名，也不将原型界面当成可用的本地 Agent。

## 运行

在 `ios/` 下运行 `./bootstrap.sh`，打开生成的 `Zeroth.xcodeproj`。选择 iPhone 模拟器，运行或测试 `Zeroth` scheme；原型最低 iOS 18。

## 富文本与附件

- 圆形加号在输入框左侧，从系统照片库或文件选择器导入。附件先落在 App 临时目录，不联网上传；草稿附件可移除并清理临时副本；已发送附件随运行内会话保留。单文件上限 25 MiB，每条最多 8 项。
- 会话用原生视图展示 Rust 解析的 Markdown 块；格式目标为 CommonMark、GFM、脚注、数学公式与 Mermaid。原始 HTML 不执行，未经选择的外部图片不请求。
- 只解析当前变化的消息，已解析快照有界缓存；复杂块按可见性排队，首次需要公式或图表才创建共享 WebKit 实例。渲染结果回到原生视图，优先复用结果，不用 WebView 承载会话。
- 性能验收要区分解析、可见块排版、渲染器冷启动和附件解码。模拟器验证功能及资源边界；真机用 Instruments 比较首屏、输入延迟、滚动和峰值内存，未测不报达标数字。

构建前需安装 Rust 目标 `aarch64-apple-ios`、`aarch64-apple-ios-sim` 和 `x86_64-apple-ios`，以及 npm、XcodeGen。生成物不提交。脚本默认最多两个构建任务，资源打包与构建串行。仅验证本机模拟器时可用 `SIMULATOR_ONLY=1 NATIVE_SIMULATOR_ONLY=1 ./bootstrap.sh`。

开发启动参数 `--preview-markdown` 加载富文本样本；`--preview-long` 加载 120 个纯文本回合。Instruments 可按 `Markdown parse and decode`、`Rich renderer startup`、`Rich block render` 分开统计。

## 会话抽屉与设置

- 一个左侧抽屉承载新建、搜索和切换会话，底部进入设置；不在聊天内容里另设第二个侧栏。抽屉复用纸面、细线和交互青，只有选中会话与主操作需要强调。
- 切换保留本次运行内的会话与草稿；离开流式回合时停止模拟输出。原型尚未提供重启后恢复会话。
- 默认供应商是 OpenCode Go，预留 OpenAI、Anthropic 与自定义兼容接口。选择供应商不表示已连接或已订阅；Go 密钥只在用户明确添加时存入设备 Keychain。外观与模型选择本地保存。
- 接入真实模型不要求先移植完整 Agent：优先复用 Go 适配器的请求、流式协议和会话标识；工具循环单独拆出宿主接口，iOS 不链接桌面 Shell/PTY 执行器。

默认仍使用模拟回复，也可在设置中显式接入 OpenCode Go。真实对话、附件、摘要及技能的约束和配置方法见 [iOS 真实对话内核](ios-live-chat.md)。
