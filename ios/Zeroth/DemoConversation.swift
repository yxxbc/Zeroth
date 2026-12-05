// 保存真实与模拟回合的显示状态，不执行命令或修改用户文件。
import Foundation

struct DemoTurn: Identifiable {
    enum Phase: Equatable {
        case reading, streaming, review, applied, declined, stopped, complete, failed
    }

    let id = UUID()
    let prompt: String
    var attachments: [DraftAttachment] = []
    var response = ""
    var phase = Phase.reading
    var showsTools = false
    var live = false
    var failure: String?
    var compacted = false
    var webAction: String?
    var webCalls: UInt32 = 0

    static let samplePrompt = "Fix cursor jump after paste"
    static let responseText = "The caret is being restored from the range before the paste. The patch moves it to the end of the inserted text, so typing can continue where the paste ends."
    static let files = ["crates/zeroth-text/src/textarea.rs", "crates/zeroth-text/src/paste.rs"]

    static let markdownSample = """
    ## A small diff, explained

    The new position follows $x + 1$ rather than the previous index.[^caret]

    | State | Position |
    | :---- | -------: |
    | Before paste | `start` |
    | After paste | `end` |

    - [x] Read two files
    - [ ] Apply the patch

    $$
    x_{next} = x + \\Delta x
    $$

    ```mermaid
    flowchart LR
      A[Read] --> B[Edit]
      B --> C[Review]
    ```

    [^caret]: The offset is measured in the document, not on screen.
    """

    static func markdownPreview() -> DemoTurn {
        DemoTurn(prompt: "Show how the caret moves", response: markdownSample, phase: .review)
    }

    static func longPreview() -> [DemoTurn] {
        let paragraph = "The composer tracks one insertion point and preserves the visual offset as lines wrap."
        return (1...120).map { index in
            DemoTurn(prompt: "Review example \(index)",
                     response: Array(repeating: paragraph, count: 6).joined(separator: "\n\n"),
                     phase: .applied)
        }
    }

    static func preview(_ phase: Phase) -> DemoTurn {
        DemoTurn(prompt: samplePrompt, response: responseText, phase: phase)
    }
}
