import XCTest

/// Taps through the remote-control page on its DEBUG fixture; no host needed.
final class DesktopSessionUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    override func tearDown() async throws {
        await MainActor.run { XCUIDevice.shared.orientation = .portrait }
    }

    @MainActor
    private func launch() -> XCUIApplication {
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launchArguments = ["-SeSessionPreview", "-SeSessionState", "controlling", "-AppleLanguages", "(zh-Hans)",
                               "-se.desktop.shortcutBar", "YES", "-se.desktop.startInControl", "YES"]
        app.launch()
        XCTAssertTrue(app.buttons["desktop.toolbar.more"].waitForExistence(timeout: 15))
        return app
    }

    /// Only a phone on its side is too short for the page and its tools.
    @MainActor
    private func isTablet(_ app: XCUIApplication) -> Bool {
        let frame = app.windows.firstMatch.frame
        return min(frame.width, frame.height) >= 600
    }

    @MainActor
    private func capture(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    /// The page below fullscreen stays in the element tree, so existence alone
    /// proves nothing: only a button that can be touched counts.
    @MainActor
    private func reachable(_ app: XCUIApplication, _ id: String) -> XCUIElement? {
        app.buttons.matching(identifier: id).allElementsBoundByIndex.first { $0.exists && $0.isHittable }
    }

    @MainActor
    private func waitForReachable(_ app: XCUIApplication, _ id: String, timeout: TimeInterval = 8) -> XCUIElement? {
        let deadline = Date(timeIntervalSinceNow: timeout)
        while Date() < deadline {
            if let button = reachable(app, id) { return button }
            RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.2))
        }
        return nil
    }

    @MainActor
    private func tap(_ app: XCUIApplication, _ id: String, line: UInt = #line) {
        guard let button = waitForReachable(app, id) else {
            XCTFail("\(id) cannot be touched", line: line)
            return
        }
        button.tap()
    }

    @MainActor
    func testPortraitToolsAreOneTapAway() {
        let app = launch()
        for id in ["desktop.toolbar.keyboard", "desktop.toolbar.paste", "desktop.toolbar.upload",
                   "desktop.toolbar.screenshot", "desktop.toolbar.more", "desktop.backToMacs"] {
            let button = app.buttons[id].firstMatch
            XCTAssertTrue(button.isHittable, id)
            XCTAssertGreaterThanOrEqual(button.frame.width, 43.5, id)
            XCTAssertGreaterThanOrEqual(button.frame.height, 43.5, id)
        }
        tap(app, "desktop.toolbar.upload")
        XCTAssertTrue(app.buttons["照片"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["文件"].exists)
        capture("portrait-upload")
        app.buttons["文件"].tap()
        XCTAssertTrue(app.buttons["desktop.toolbar.more"].waitForNonHittable(timeout: 10), "the file picker did not open")
        capture("portrait-files")
    }

    @MainActor
    func testPinchEnlargesTheDesktopAndResetRestoresIt() {
        let app = launch()
        let canvas = app.descendants(matching: .any).matching(NSPredicate(format: "label IN %@", ["Remote desktop canvas", "远程桌面画面"])).firstMatch
        XCTAssertTrue(canvas.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["desktop.canvas.resetZoom"].exists)
        canvas.pinch(withScale: 2.5, velocity: 2)
        XCTAssertTrue(app.buttons["desktop.canvas.resetZoom"].waitForExistence(timeout: 5), "the pinch did not zoom")
        capture("portrait-zoomed")
        tap(app, "desktop.canvas.resetZoom")
        XCTAssertTrue(app.buttons["desktop.canvas.resetZoom"].waitForNonExistence(timeout: 5))
    }

    @MainActor
    func testFingerModesAreOneTapAway() {
        let app = launch()
        for mode in ["twoFinger", "threeFinger", "multiFinger", "single"] {
            let id = "desktop.trackpad.mode.\(mode)"
            tap(app, id)
            guard let button = waitForReachable(app, id) else { return XCTFail(id) }
            XCTAssertTrue(button.isSelected, id)
            XCTAssertGreaterThanOrEqual(button.frame.width, 43.5, id)
            XCTAssertGreaterThanOrEqual(button.frame.height, 43.5, id)
            if mode == "twoFinger" { capture("portrait-finger-modes") }
        }
    }

    @MainActor
    func testMoreOpensFullscreenAndTheStripCollapses() {
        let app = launch()
        tap(app, "desktop.toolbar.more")
        XCTAssertTrue(app.buttons["desktop.more.fullscreen"].waitForExistence(timeout: 5))
        capture("portrait-more")
        tap(app, "desktop.more.fullscreen")

        tap(app, "desktop.fullscreen.ball")
        XCTAssertTrue(app.buttons["desktop.fullscreen.collapse"].waitForExistence(timeout: 5))
        capture("fullscreen-portrait-strip")
        tap(app, "desktop.fullscreen.collapse")
        XCTAssertTrue(app.buttons["desktop.fullscreen.ball"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["desktop.fullscreen.collapse"].exists)

        tap(app, "desktop.fullscreen.exitTop")
        XCTAssertTrue(app.buttons["desktop.toolbar.more"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["desktop.fullscreen.ball"].exists)
    }

    @MainActor
    func testRotationEntersAndLeavesFullscreenWithTheSameTools() throws {
        let app = launch()
        try XCTSkipIf(isTablet(app), "a tablet keeps the page when it rotates")
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(app.buttons["desktop.fullscreen.ball"].waitForExistence(timeout: 10))
        XCTAssertNotNil(waitForReachable(app, "desktop.fullscreen.exitTop"))
        XCTAssertNil(reachable(app, "desktop.control.control"), "nothing may cover the Mac's menu bar")
        tap(app, "desktop.fullscreen.ball")
        for id in ["desktop.control.view", "desktop.displayMenu", "desktop.toolbar.keyboard", "desktop.toolbar.paste", "desktop.toolbar.upload",
                   "desktop.toolbar.screenshot", "desktop.toolbar.more"] {
            XCTAssertNotNil(waitForReachable(app, id), id)
        }
        capture("landscape-strip")

        tap(app, "desktop.deck.trackpadToggle")
        XCTAssertNotNil(waitForReachable(app, "desktop.trackpad.right"))
        XCTAssertNotNil(waitForReachable(app, "desktop.trackpad.mode.multiFinger"))
        XCTAssertTrue(app.buttons["desktop.fullscreen.ball"].waitForExistence(timeout: 5), "a choice closes the strip")
        capture("landscape-trackpad")

        tap(app, "desktop.fullscreen.ball")
        tap(app, "desktop.toolbar.keyboard")
        XCTAssertTrue(app.buttons["desktop.virtualKeyboard.hide"].waitForExistence(timeout: 5))
        capture("landscape-keyboard")
        tap(app, "desktop.virtualKeyboard.hide")

        tap(app, "desktop.fullscreen.ball")
        tap(app, "desktop.toolbar.more")
        XCTAssertTrue(app.buttons["desktop.more.done"].waitForExistence(timeout: 5), "dialogs open above fullscreen")
        capture("landscape-more")
        tap(app, "desktop.more.done")

        XCTAssertTrue(app.buttons["desktop.fullscreen.ball"].waitForExistence(timeout: 5))
        XCUIDevice.shared.orientation = .portrait
        XCTAssertTrue(app.buttons["desktop.backToMacs"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["desktop.fullscreen.ball"].exists)
    }

    @MainActor
    func testTabletKeepsThePageAndItsToolsWhenItRotates() throws {
        let app = launch()
        try XCTSkipUnless(isTablet(app), "a phone enters fullscreen instead")
        capture("tablet-portrait")
        XCUIDevice.shared.orientation = .landscapeLeft
        let window = app.windows.firstMatch
        let rotated = XCTNSPredicateExpectation(
            predicate: NSPredicate { _, _ in window.frame.width > window.frame.height }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [rotated], timeout: 10), .completed)
        for id in ["desktop.control.control", "desktop.displayMenu", "desktop.toolbar.keyboard", "desktop.toolbar.paste",
                   "desktop.toolbar.upload", "desktop.toolbar.screenshot", "desktop.toolbar.more", "desktop.trackpad.right"] {
            XCTAssertNotNil(waitForReachable(app, id), id)
        }
        XCTAssertNil(reachable(app, "desktop.fullscreen.ball"))
        capture("tablet-landscape")
    }

    @MainActor
    func testBackFromFullscreenReturnsToTheListOfMacs() {
        let app = launch()
        if isTablet(app) {
            tap(app, "desktop.toolbar.more")
            tap(app, "desktop.more.fullscreen")
        } else {
            XCUIDevice.shared.orientation = .landscapeLeft
        }
        tap(app, "desktop.fullscreen.back")
        XCTAssertTrue(app.buttons["remote.pair-new-mac"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["desktop.fullscreen.ball"].exists)
    }
}

private extension XCUIElement {
    @MainActor
    func waitForNonHittable(timeout: TimeInterval) -> Bool {
        let gone = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false OR isHittable == false"), object: self)
        return XCTWaiter.wait(for: [gone], timeout: timeout) == .completed
    }
}
