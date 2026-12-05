// 验证原型的输入、审阅、确认和拒绝流程。
import XCTest

final class ConversationTests: XCTestCase {
    func testTypedPromptStreamsThenAppliesOnlyAfterConfirmation() {
        let app = XCUIApplication()
        app.launchArguments.append("--disable-live-network")
        app.launch()
        let composer = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 4))
        composer.tap()
        composer.typeText("Fix cursor jump after paste")
        XCTAssertTrue(app.buttons["sendPrompt"].isHittable)
        attachScreenshot("Focused composer")
        app.buttons["sendPrompt"].tap()

        let review = app.buttons["reviewChanges"]
        XCTAssertTrue(review.waitForExistence(timeout: 8))
        XCTAssertFalse(app.staticTexts["Changes applied"].exists)
        app.buttons["toggleTools"].tap()
        XCTAssertTrue(app.staticTexts["crates/zeroth-text/src/textarea.rs"].exists)
        review.tap()
        XCTAssertTrue(app.buttons["applyChanges"].waitForExistence(timeout: 4))
        attachScreenshot("Review sheet")
        app.buttons["closeReview"].tap()
        XCTAssertTrue(review.waitForExistence(timeout: 4))
        review.tap()
        app.buttons["applyChanges"].tap()
        XCTAssertTrue(app.staticTexts["Changes applied"].waitForExistence(timeout: 4))
    }

    func testAttachmentMenuIsLeftOfComposer() {
        let app = XCUIApplication()
        app.launchArguments.append("--disable-live-network")
        app.launch()
        let add = app.buttons["addAttachment"]
        XCTAssertTrue(add.waitForExistence(timeout: 5))
        let composer = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertLessThan(add.frame.maxX, composer.frame.midX)
        add.tap()
        XCTAssertTrue(app.buttons["Photo Library"].waitForExistence(timeout: 3))
        XCTAssertTrue(app.buttons["Browse Files"].exists)
    }

    func testNativeMarkdownRendersFormulaAndMermaid() {
        let app = XCUIApplication()
        app.launchArguments = ["--preview-markdown"]
        app.launchArguments.append("--disable-live-network")
        app.launch()
        let heading = app.staticTexts["A small diff, explained"]
        XCTAssertTrue(heading.waitForExistence(timeout: 8))
        let transcript = app.scrollViews.firstMatch
        let formula = app.images["renderedFormula"]
        let diagram = app.images["renderedDiagram"]
        let seek = { (element: XCUIElement) in
            for _ in 0..<4 {
                if element.exists && element.isHittable { break }
                transcript.swipeUp(velocity: .slow)
            }
        }
        seek(formula)
        XCTAssertTrue(formula.waitForExistence(timeout: 10))
        seek(diagram)
        XCTAssertTrue(diagram.waitForExistence(timeout: 15))
        attachScreenshot("Rendered Markdown")
    }

    func testDrawerRestoresConversationAndOpensProviderSettings() {
        let app = XCUIApplication()
        app.launchArguments = ["--preview-navigation"]
        app.launchArguments.append("--disable-live-network")
        app.launch()

        let drawer = app.buttons["openDrawer"]
        XCTAssertTrue(drawer.waitForExistence(timeout: 4))
        drawer.tap()
        XCTAssertTrue(app.staticTexts["Conversations"].waitForExistence(timeout: 4))
        attachScreenshot("Conversation drawer")
        app.buttons["drawerNewConversation"].tap()
        XCTAssertTrue(app.staticTexts["conversationEmpty"].waitForExistence(timeout: 4))
        drawer.tap()
        let existing = app.buttons.containing(NSPredicate(format: "identifier BEGINSWITH %@", "conversation-")).firstMatch
        XCTAssertTrue(existing.waitForExistence(timeout: 4))
        existing.tap()
        XCTAssertTrue(app.buttons["reviewChanges"].waitForExistence(timeout: 4))

        drawer.tap()
        app.buttons["drawerSettings"].tap()
        XCTAssertTrue(app.staticTexts["Settings"].waitForExistence(timeout: 4))
        attachScreenshot("Settings overview")
        app.buttons["providerSettings"].tap()
        XCTAssertTrue(app.buttons["provider-openCodeGo"].waitForExistence(timeout: 4))
        attachScreenshot("Provider settings")
        app.buttons["provider-anthropic"].tap()
        XCTAssertTrue(app.buttons["provider-anthropic"].waitForExistence(timeout: 4))
        XCTAssertEqual(app.buttons["provider-anthropic"].value as? String, "Selected")
        app.buttons["provider-openCodeGo"].tap()
        XCTAssertEqual(app.buttons["provider-openCodeGo"].value as? String, "Selected")
    }

    func testGoSetupAndSkillSelectionAreAvailableWithoutNetwork() {
        let app = XCUIApplication()
        app.launchArguments = ["--preview-go-setup"]
        app.launchArguments.append("--disable-live-network")
        app.launch()

        app.buttons["headerModel"].tap()
        let provider = app.buttons["provider-openCodeGo"]
        XCTAssertTrue(provider.waitForExistence(timeout: 4))
        if provider.value as? String != "Selected" { provider.tap() }
        XCTAssertTrue(app.buttons["goConnectionSettings"].waitForExistence(timeout: 4))
        app.buttons["goConnectionSettings"].tap()
        XCTAssertTrue(app.secureTextFields["goKeyEntry"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["goSaveKey"].isEnabled)
        XCTAssertFalse(app.buttons["goRefreshModels"].isEnabled)
        XCTAssertTrue(app.switches["goEnableWeb"].exists)
        app.buttons["settingsDone"].tap()

        let skills = app.buttons["chooseSkill"]
        XCTAssertTrue(skills.waitForExistence(timeout: 4))
        skills.tap()
        app.buttons["frontend-design"].tap()
        XCTAssertTrue(app.buttons["removeSkill"].waitForExistence(timeout: 4))
    }

    private func attachScreenshot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    func testDeclinedProposalDoesNotBecomeApplied() {
        let app = XCUIApplication()
        app.launchArguments = ["--preview-review"]
        app.launchArguments.append("--disable-live-network")
        app.launch()
        app.buttons["reviewChanges"].tap()
        app.buttons["declineChanges"].tap()
        XCTAssertTrue(app.staticTexts["Changes declined"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.staticTexts["Changes applied"].exists)
    }
}
