import Foundation
import XCTest
@testable import OpenEmployee

final class OperatorModelTests: XCTestCase {
    func testSignInFailuresIdentifyTheStageWithoutLeakingPrivateData() {
        let privateText = "https://private.example.org/?code=secret"
        let info = [NSLocalizedDescriptionKey:privateText, NSURLErrorFailingURLStringErrorKey:privateText]
        for (code, hint): (URLError.Code, String) in [
            (.notConnectedToInternet,"Local Network"), (.timedOut,"Local Network"),
            (.cannotFindHost,"server address"), (.cannotConnectToHost,"server address"),
            (.secureConnectionFailed,"certificate"), (.serverCertificateUntrusted,"certificate"),
            (.networkConnectionLost,"connection was lost"), (.unknown,"server availability")
        ] {
            let error = URLError(code, userInfo:info)
            let before = SignInFailure.message(for:error, paired:false)
            let after = SignInFailure.message(for:error, paired:true)
            XCTAssertTrue(before.contains("pairing"))
            XCTAssertTrue(after.contains("Work Desk"))
            for message in [before, after] {
                XCTAssertTrue(message.contains(hint))
                XCTAssertFalse(message.contains("secret"))
                XCTAssertFalse(message.contains("private.example.org"))
            }
        }
        XCTAssertTrue(SignInFailure.message(for:SignInFailure.callback, paired:false).contains("browser response"))
        XCTAssertTrue(SignInFailure.message(for:SignInFailure.deviceKey, paired:false).contains("device key"))
        XCTAssertTrue(SignInFailure.message(for:OperatorFailure.expired, paired:false).contains("expired"))
        XCTAssertTrue(SignInFailure.message(for:OperatorFailure.invalid, paired:true).contains("supports"))
    }

    func testPairingRequiresAFutureExpiryAndCapsLocalAccess() throws {
        let now = Date(timeIntervalSince1970: 2_000_000_000)
        for seconds in [-1, 0] {
            let expired = ["expires_at": Int64(now.timeIntervalSince1970) + Int64(seconds)]
            XCTAssertThrowsError(try OperatorContract.sessionExpiry(expired, now:now)) {
                guard case OperatorFailure.expired = $0 else { return XCTFail("Expected expiry") }
            }
        }
        XCTAssertThrowsError(try OperatorContract.sessionExpiry(["expires_at":"tomorrow"], now:now))
        for seconds: Int64 in [1, 899, 900, 3600] {
            let response = ["expires_at": Int64(now.timeIntervalSince1970) + seconds]
            XCTAssertEqual(try OperatorContract.sessionExpiry(response, now:now),
                           now.addingTimeInterval(TimeInterval(min(seconds, 900))))
        }
    }

    private func fixture(_ name: String) throws -> Object {
        #if SWIFT_PACKAGE
        let url = URL(fileURLWithPath:#filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("contracts/v1/\(name).fixture.json")
        #else
        let url = try XCTUnwrap(Bundle(for:Self.self).url(forResource:name + ".fixture",withExtension:"json"))
        #endif
        return try XCTUnwrap(JSONSerialization.jsonObject(with:Data(contentsOf:url)) as? Object)
    }

    func testHTTPSOriginAndCallbackBinding() throws {
        for name in ["http://example.org","https://user@example.org","https://example.org/path",
                     "https://example.org?param=x","https://example.org#login","https://example.org:0/"] {
            XCTAssertThrowsError(try OperatorContract.origin(name),name)
        }
        XCTAssertEqual(try OperatorContract.origin("https://office.example.org:8000/").port,8000)
        let id = UUID().uuidString.lowercased()
        let callback = try XCTUnwrap(URL(string:"openemployee://paired?code=\(id)&state=123"))
        XCTAssertEqual(try OperatorContract.exchangeCode(callback,challenge:"123"),id)
        XCTAssertThrowsError(try OperatorContract.exchangeCode(callback,challenge:"321"))
        let extra = try XCTUnwrap(URL(string:callback.absoluteString + "&code=" + id))
        XCTAssertThrowsError(try OperatorContract.exchangeCode(extra,challenge:"123"))
        for suffix in ["?approve=true","#path","/reject"] {
            XCTAssertNil(OperatorContract.destination(try XCTUnwrap(URL(string:"openemployee://task/" + id + suffix))))
        }
        XCTAssertEqual(OperatorContract.destination(try XCTUnwrap(URL(string:"openemployee://review/" + id))),id)
    }

    func testDecisionsMatchTheExactVisibleProposal() throws {
        let payload = OperatorContract.signingBytes(device:"123",nonce:"456",seconds:67,body:Data("{}".utf8))
        XCTAssertEqual(String(decoding:payload,as:UTF8.self),"OpenEmployee mobile v1\n123\n456\n67\n{}")
        let page = try fixture("desk")
        XCTAssertEqual(OperatorContract.items(.reviews,page).count,3)
        let task = try XCTUnwrap(OperatorContract.items(.work,page).first)
        var response = try fixture("task")
        let review = try OperatorContract.detail(task,response)
        let action = try XCTUnwrap(review.actions.first?.request)
        XCTAssertEqual(action["revision"] as? Int64,4)
        XCTAssertEqual(action.text("action"),"approve")
        XCTAssertEqual(action.text("digest"),(response["review"] as? Object)?.text("digest"))
        XCTAssertTrue(review.facts.contains { $0.0 == "Verified receipt" })
        response["review"] = ["status":"work_desk","task_id":task.reference]
        XCTAssertTrue(try OperatorContract.detail(task,response).actions.isEmpty)
        response["task"] = ["id":UUID().uuidString]
        XCTAssertThrowsError(try OperatorContract.detail(task,response))
    }

    func testOfflineSnapshotContainsNoTaskIDsNamesOrDecisions() throws {
        let page = try fixture("desk")
        let cache = OperatorContract.redacted(page,asOf:"09:45")
        XCTAssertTrue(cache[.search]?.isEmpty == true)
        XCTAssertEqual(cache[.work]?.first?.subtitle,"1 item at 09:45")
        XCTAssertTrue(cache.values.flatMap { $0 }.allSatisfy { $0.kind == "cached" })
        let serialized = String(describing:cache)
        for item in SectionID.allCases.flatMap({ OperatorContract.items($0,page) }) {
            XCTAssertFalse(serialized.contains(item.title))
            XCTAssertFalse(serialized.contains(item.reference))
        }
    }

    func testReviewPreservesDestinationAndEveryTypedChange() throws {
        let task = try XCTUnwrap(OperatorContract.items(.work,fixture("desk")).first)
        var body = try fixture("task")
        var review = try XCTUnwrap(body["review"] as? Object)
        var effect = try XCTUnwrap(review["effect"] as? Object)
        let inputs: Object = ["paid":false, "paid_amount":"003.50", "paid amount":3.50,
                              "message":"swift **draft**\nnext", "parties":["Alex","Sam"],
                              "location":["office":"A"], "reason":NSNull()]
        effect["arguments"] = inputs
        review["effect"] = effect
        body["review"] = review
        let detail = try OperatorContract.detail(task,body)
        let change = try XCTUnwrap(detail.change)
        XCTAssertEqual(detail.assigneeID,(body["task"] as? Object)?.text("seat_id"))
        XCTAssertEqual(change.destination,"invoice-42")
        XCTAssertEqual(change.connection,"Test ledger")
        XCTAssertEqual(change.operation,"Billing · Reconcile")
        let fields = Dictionary(uniqueKeysWithValues:change.values)
        XCTAssertEqual(fields.count,inputs.count)
        XCTAssertEqual(fields["Paid"],"false")
        XCTAssertEqual(fields["paid_amount"],"\"003.50\"")
        XCTAssertEqual(fields["paid amount"],"3.5")
        XCTAssertEqual(fields["Message"],"\"swift **draft**\\nnext\"")
        XCTAssertEqual(fields["Reason"],"null")
        let exact = try XCTUnwrap(JSONSerialization.jsonObject(with:Data(change.exact.utf8)) as? NSDictionary)
        XCTAssertEqual(exact,effect as NSDictionary)
        XCTAssertEqual(detail.actions.count,2)
        XCTAssertTrue(detail.actions.allSatisfy { $0.request.text("digest") == review.text("digest") })
        body["can_review"] = false
        let denied = try OperatorContract.detail(task,body)
        XCTAssertNil(denied.change)
        XCTAssertTrue(denied.actions.isEmpty)
    }

    func testEmergencyStopBoundToActiveRunAndRevision() throws {
        let page = try fixture("desk")
        let run = try XCTUnwrap(OperatorContract.items(.teams,page).first)
        var row = try XCTUnwrap(page.rows("swarms").first)
        let action = try XCTUnwrap(OperatorContract.detail(run,row).actions.first)
        XCTAssertEqual(action.request.text("action"),"emergency_stop")
        XCTAssertEqual(action.request.text("id"),run.reference)
        XCTAssertEqual(action.request["revision"] as? Int64,3)
        row["status"] = "completed"
        XCTAssertTrue(try OperatorContract.detail(run,row).actions.isEmpty)
    }
}

extension OperatorModelTests {
    func testAssignmentRequiresCurrentCapabilityAndBoundedInput() throws {
        let id = UUID().uuidString.lowercased()
        var row: Object = ["id":id,"name":"Mina","role":"Accounts","mode":"supervised"]
        let readOnly = try XCTUnwrap(Employee(row))
        XCTAssertNil(readOnly.assignment)
        XCTAssertNil(readOnly.controlAction)
        row["can_assign"] = true
        row["assignment_revision"] = Int64(47)
        row["control_revision"] = Int64(23)
        row["can_pause"] = true
        let person = try XCTUnwrap(Employee(row))
        let make = { (title: String, input: String) in Assignment(employee: person, title:title, instructions:input) }
        XCTAssertNil(make("   ","Check balances"))
        XCTAssertNil(make("Check balances"," "))
        XCTAssertNil(make(String(repeating:"é",count:111),"Review"))
        XCTAssertNil(make("Review",String(repeating:"x",count:8193)))
        let draft = try XCTUnwrap(make("  Prepare report ","Compare\nDecember"))
        XCTAssertEqual(draft.request.text("seat_id"),id)
        XCTAssertEqual(draft.request.text("title"),"Prepare report")
        XCTAssertEqual(draft.request["revision"] as? Int64,47)
        XCTAssertEqual(draft.request.text("request_id"),draft.id.uuidString.lowercased())
        XCTAssertEqual(person.controlAction?.request["revision"] as? Int64,23)
        XCTAssertTrue(person.controlAction?.destructive == true)
        row["paused"] = true
        row["can_resume"] = true
        let paused = try XCTUnwrap(Employee(row))
        XCTAssertNil(paused.assignment)
        XCTAssertEqual(paused.controlAction?.request.text("action"),"resume_employee")
        row["disabled"] = true
        XCTAssertNil(Employee(row)?.controlAction)
    }
}
