import XCTest

final class OperatorUITests: XCTestCase {
    @MainActor
    func testExplicitHTTPSOriginRequiredBeforeSignIn() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launch()
        let field = app.textFields["Server address"]
        let next = app.buttons["Continue"]
        let signIn = app.buttons["Open secure sign-in"]
        func focusAddress() {
            XCTAssertTrue(field.wait(for: \.isHittable, toEqual: true, timeout: 15))
            field.tap()
            // On a cold iPad, the first tap can be consumed by the window
            // transition. A second tap also works with a hardware keyboard.
            if !app.keyboards.firstMatch.waitForExistence(timeout: 5) {
                field.tap()
            }
        }
        func typeAddress(_ address: String) {
            focusAddress()
            field.typeText(address)
            // The accessibility snapshot can lag the keyboard's last events.
            let complete = NSPredicate(format:"value == %@",address)
            let entered = XCTNSPredicateExpectation(predicate:complete,object:field)
            XCTAssertEqual(XCTWaiter.wait(for:[entered],timeout:15),.completed)
            XCTAssertEqual(field.value as? String,address)
        }
        XCTAssertTrue(field.wait(for: \.isHittable, toEqual: true, timeout: 15))
        XCTAssertTrue(next.exists)
        XCTAssertFalse(next.isEnabled)
        let appearance = XCTAttachment(screenshot: app.screenshot())
        appearance.name = "Empty operator sign-in"
        appearance.lifetime = .keepAlways
        add(appearance)
        typeAddress("http://work.example.org")
        XCTAssertTrue(next.isEnabled)
        next.tap()
        XCTAssertTrue(app.staticTexts["Use your company HTTPS address without a path."].waitForExistence(timeout: 15))
        XCTAssertFalse(signIn.exists)
        app.terminate()
        app.launch()
        typeAddress("https://work.example.org")
        field.typeText("\n")
        XCTAssertTrue(signIn.waitForExistence(timeout: 15))
        app.buttons["Use another server"].tap()
        XCTAssertTrue(field.waitForExistence(timeout: 15))
        XCTAssertFalse(signIn.exists)
    }
}

extension OperatorUITests {
    @MainActor
    private func captureFixture(_ name: String, in app: XCUIApplication) {
        guard app.launchArguments.contains("--fixture-desk") else { return }
        let shot = XCTAttachment(screenshot:app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    @MainActor
    private func startDesk(largeText: Bool = false) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--fixture-desk"]
        if largeText {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        }
        app.launch()
        XCTAssertTrue(app.buttons["new-task"].waitForExistence(timeout:25))
        return app
    }

    @MainActor
    private func choose(_ name: String, in app: XCUIApplication) {
        let sidebar = app.buttons["tab-" + name]
        if !sidebar.exists {
            let toggle = app.buttons.matching(NSPredicate(format:"label CONTAINS[c] 'sidebar'")).firstMatch
            if toggle.exists { toggle.tap() }
        }
        XCTAssertTrue(sidebar.waitForExistence(timeout:10))
        sidebar.tap()
    }

    @MainActor
    private func cell(_ title: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format:"label CONTAINS[c] %@",title)).firstMatch
    }

    @MainActor
    func testLargeTextKeepsTheLastRowAndReviewActionsReachable() {
        let app = startDesk(largeText:true)
        let section = app.buttons.matching(NSPredicate(format:"label BEGINSWITH 'Select section,'")).firstMatch
        XCTAssertTrue(section.waitForExistence(timeout:10))
        captureFixture("09-large-work",in:app)
        let task = cell("Check supplier invoice",in:app)
        let list = app.collectionViews.containing(.button,identifier:"new-task").firstMatch
        if list.exists { list.swipeUp() }
        XCTAssertTrue(task.wait(for:\.isHittable,toEqual:true,timeout:15))
        XCTAssertLessThanOrEqual(task.frame.maxY,section.frame.minY + 1)
        captureFixture("10-large-last-row",in:app)
        task.tap()
        let approve = app.buttons["Approve"].firstMatch
        let reject = app.buttons["Reject"].firstMatch
        XCTAssertTrue(approve.wait(for:\.isHittable,toEqual:true,timeout:15))
        XCTAssertTrue(reject.isHittable)
        XCTAssertFalse(approve.frame.intersects(reject.frame))
        XCTAssertLessThanOrEqual(max(approve.frame.maxY,reject.frame.maxY),section.frame.minY + 1)
        captureFixture("11-large-review",in:app)
        let last = app.staticTexts["Check the supplier total before payment."].firstMatch
        let detail = app.scrollViews.containing(.staticText,identifier:"Check the supplier total before payment.").firstMatch
        XCTAssertTrue(detail.waitForExistence(timeout:10))
        // The same review spans several viewports at the largest phone size.
        for _ in 0..<5 {
            if last.isHittable && last.frame.maxY <= min(approve.frame.minY,reject.frame.minY) + 1 { break }
            detail.swipeUp()
        }
        XCTAssertTrue(last.wait(for:\.isHittable,toEqual:true,timeout:10))
        XCTAssertLessThanOrEqual(last.frame.maxY,min(approve.frame.minY,reject.frame.minY) + 1)
        captureFixture("12-large-instructions",in:app)
        approve.tap()
        let cancel = app.buttons["Cancel"].firstMatch
        let confirm = app.buttons["Confirm"].firstMatch
        XCTAssertTrue(confirm.wait(for:\.isHittable,toEqual:true,timeout:15))
        XCTAssertTrue(cancel.isHittable)
        XCTAssertLessThanOrEqual(cancel.frame.maxY,confirm.frame.minY + 1)
        XCTAssertTrue(app.frame.contains(confirm.frame))
        captureFixture("13-large-confirm",in:app)
        cancel.tap()
        XCTAssertTrue(confirm.waitForNonExistence(timeout:10))
        XCTAssertTrue(approve.isHittable)
        app.buttons["Back to Work"].firstMatch.tap()
        XCTAssertTrue(task.waitForExistence(timeout:10))
        section.tap()
        app.buttons["tab-People"].firstMatch.tap()
        XCTAssertTrue(cell("Lin Perez",in:app).waitForExistence(timeout:12))
        captureFixture("14-large-people",in:app)
        XCTAssertFalse(app.staticTexts["Approval recorded"].exists)
    }

    @MainActor
    func testDeniedWorkDoesNotBlankTheListAndDecisionStaysInItsTab() {
        let app = startDesk()
        captureFixture("01-work",in:app)
        cell("Retired assignment",in:app).tap()
        let unavailable = cell("Unavailable. Refresh",in:app)
        XCTAssertTrue(unavailable.waitForExistence(timeout:10))
        XCTAssertFalse(unavailable.isEnabled)
        let invoice = cell("Check supplier invoice",in:app)
        let position = invoice.frame.midY
        captureFixture("02-unavailable",in:app)
        XCTAssertTrue(app.buttons["Dismiss message"].waitForNonExistence(timeout:12))
        XCTAssertEqual(invoice.frame.midY,position,accuracy:1)
        XCTAssertTrue(invoice.isHittable)
        invoice.tap()
        let approve = app.buttons["Approve"].firstMatch
        XCTAssertTrue(approve.wait(for:\.isHittable,toEqual:true,timeout:12))
        let reject = app.buttons["Reject"].firstMatch
        XCTAssertTrue(reject.isHittable)
        let work = app.buttons["tab-Work"]
        if work.exists {
            XCTAssertFalse(work.frame.intersects(approve.frame))
            XCTAssertFalse(work.frame.intersects(reject.frame))
        }
        captureFixture("03-review",in:app)
        approve.tap()
        let confirm = app.buttons["Confirm"]
        XCTAssertTrue(confirm.wait(for:\.isHittable,toEqual:true,timeout:15))
        let cancel = app.buttons["Cancel"].firstMatch
        XCTAssertTrue(cancel.isHittable)
        XCTAssertLessThanOrEqual(cancel.frame.maxX,confirm.frame.minX + 1)
        XCTAssertTrue(app.staticTexts["Approve?"].exists)
        XCTAssertTrue(app.staticTexts["Update invoice"].exists)
        XCTAssertTrue(app.staticTexts["Workshop"].exists)
        XCTAssertTrue(app.staticTexts["\"checked\""].exists)
        captureFixture("04-decision",in:app)
        confirm.tap()
        let notice = app.staticTexts["Approval recorded"]
        XCTAssertTrue(notice.waitForExistence(timeout:10))
        choose("People",in:app)
        XCTAssertTrue(cell("Lin Perez",in:app).waitForExistence(timeout:12))
        XCTAssertFalse(notice.exists)
        choose("Work",in:app)
        XCTAssertTrue(invoice.waitForExistence(timeout:12))
        XCTAssertFalse(notice.exists)
    }

    @MainActor
    func testAssignFromEmployeeProfileAndReopenWork() {
        let app = startDesk()
        choose("People",in:app)
        let person = cell("Lin Perez",in:app)
        XCTAssertTrue(person.waitForExistence(timeout:10))
        captureFixture("05-people",in:app)
        person.tap()
        let assign = app.buttons["Assign task"].firstMatch
        XCTAssertTrue(assign.wait(for:\.isHittable,toEqual:true,timeout:12))
        captureFixture("06-employee",in:app)
        assign.tap()
        let title = app.descendants(matching:.any)["task-title"].firstMatch
        let notes = app.descendants(matching:.any)["task-instructions"].firstMatch
        XCTAssertTrue(title.waitForExistence(timeout:10))
        captureFixture("07-assignment",in:app)
        title.tap()
        title.typeText("Review freight charges")
        notes.tap()
        notes.typeText("Compare the March invoice.")
        let review = app.buttons["Review assignment"]
        if !review.isHittable { app.swipeUp() }
        XCTAssertTrue(review.wait(for:\.isHittable,toEqual:true,timeout:10))
        review.tap()
        let send = app.buttons["Assign"]
        XCTAssertTrue(send.wait(for:\.isHittable,toEqual:true,timeout:15))
        XCTAssertTrue(app.staticTexts["Compare the March invoice."].exists)
        captureFixture("08-confirm",in:app)
        send.tap()
        let task = cell("Review freight charges",in:app)
        XCTAssertTrue(task.waitForExistence(timeout:12))
        XCTAssertTrue(app.staticTexts["Assigned to Lin Perez"].waitForNonExistence(timeout:10))
        task.tap()
        XCTAssertTrue(app.staticTexts["Instructions"].waitForExistence(timeout:12))
    }
}
