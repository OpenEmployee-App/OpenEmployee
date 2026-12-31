#if targetEnvironment(simulator)
import CryptoKit
import Foundation
import XCTest
@testable import OpenEmployee

// Intercept only the two ephemeral sessions under test. No device, server,
// global URL protocol registration or trust exceptions are needed.
private final class MobileProtocol: URLProtocol {
    private static let lock = NSLock()
    private static var requests: [String:[(URLRequest,Data)]] = [:]

    static func take(_ host: String) -> [(URLRequest,Data)] {
        lock.withLock { requests.removeValue(forKey:host) ?? [] }
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, let host = url.host else {
            client?.urlProtocol(self,didFailWithError:URLError(.badURL))
            return
        }
        var body = request.httpBody ?? Data()
        if let stream = request.httpBodyStream {
            stream.open()
            defer { stream.close() }
            var bytes = [UInt8](repeating:0,count:1024)
            while body.count < 4096 {
                let count = stream.read(&bytes,maxLength:bytes.count)
                if count <= 0 { break }
                body.append(contentsOf:bytes.prefix(count))
            }
        }
        Self.lock.withLock { Self.requests[host,default:[]].append((request,body)) }
        if host == "lost.invalid" {
            client?.urlProtocol(self,didFailWithError:URLError(.networkConnectionLost))
            return
        }
        let status = host == "redirect.invalid" ? 307 : host == "expired.invalid" ? 401 : 200
        let response = HTTPURLResponse(url:url,statusCode:status,httpVersion:"HTTP/1.1",
            headerFields:status == 307 ? ["Location":"https://other.invalid/"] : nil)!
        let data = url.lastPathComponent == "exchange"
            ? Data("{\"expires_at\":\(Int64(Date.now.timeIntervalSince1970) + 300)}".utf8)
            : Data("{\"api_version\":\"v1\"}".utf8)
        client?.urlProtocol(self,didReceive:response,cacheStoragePolicy:.notAllowed)
        client?.urlProtocol(self,didLoad:data)
        client?.urlProtocolDidFinishLoading(self)
    }
}

final class DeviceAPITests: XCTestCase {
    private func bytes(_ hex: String) throws -> Data {
        let chars = Array(hex.utf8)
        guard chars.count.isMultiple(of:2) else { throw OperatorFailure.invalid }
        return try Data(stride(from:0,to:chars.count,by:2).map { i in
            try XCTUnwrap(UInt8(String(decoding:chars[i...i+1],as:UTF8.self),radix:16))
        })
    }

    @MainActor
    func testBrowserPairingThenSignedDeskRequest() async throws {
        for exchange in [true,false] {
            let config = DeviceAPI.configuration(exchange:exchange)
            XCTAssertEqual(config.waitsForConnectivity,exchange)
            XCTAssertLessThanOrEqual(config.timeoutIntervalForResource,30)
            XCTAssertNil(config.httpCookieStorage)
            XCTAssertNil(config.urlCredentialStorage)
            XCTAssertNil(config.urlCache)
            XCTAssertFalse(config.httpShouldSetCookies)
        }
        for origin in ["https://work.invalid", "https://192.0.2.12:8443", "https://[2001:db8::2]:9443"] {
            let attempt = try Pairing(address:origin + (origin.hasSuffix("8443") ? "/" : ""))
            let id = UUID().uuidString.lowercased()
            XCTAssertEqual(try attempt.loginURL().absoluteString,origin + "/#mobile=" + attempt.challenge)
            let callback = try XCTUnwrap(URL(string:"openemployee://paired?code=\(id)&state=\(attempt.challenge)"))
            let api = try DeviceAPI(pairing:attempt,callback:callback)
            api.simulatorProtocol = MobileProtocol.self
            try await api.exchange()
            let desk = try await api.call(["action":"desk"])
            XCTAssertEqual(desk.text("api_version"),"v1")
            let requests = MobileProtocol.take(try XCTUnwrap(attempt.server.host))
            XCTAssertEqual(requests.count,2)
            let (exchange, data) = try XCTUnwrap(requests.first)
            let (command, body) = try XCTUnwrap(requests.last)
            XCTAssertEqual(exchange.url?.absoluteString,origin + "/api/v1/mobile/exchange")
            XCTAssertEqual(command.url?.absoluteString,origin + "/api/v1/mobile/request")
            for request in [exchange,command] {
                XCTAssertEqual(request.httpMethod,"POST")
                XCTAssertNil(request.value(forHTTPHeaderField:"Cookie"))
                XCTAssertEqual(request.value(forHTTPHeaderField:"Content-Type"),"application/json")
            }
            for header in ["Authorization","X-OE-Nonce","X-OE-Timestamp","X-OE-Signature"] {
                XCTAssertNil(exchange.value(forHTTPHeaderField:header))
            }
            let fields = try XCTUnwrap(JSONSerialization.jsonObject(with:data) as? [String:String])
            XCTAssertEqual(Set(fields.keys),["code","verifier","public_key"])
            XCTAssertEqual(fields["code"],id)
            let verifier = try XCTUnwrap(fields["verifier"])
            XCTAssertNotNil(verifier.range(of:"^[a-zA-Z0-9_-]{43}$",options:.regularExpression))
            XCTAssertEqual(try bytes(attempt.challenge),Data(SHA256.hash(data:Data(verifier.utf8))))
            let keyBytes = try bytes(XCTUnwrap(fields["public_key"]))
            XCTAssertEqual(keyBytes.count,65)
            XCTAssertEqual(keyBytes.first,4)
            let key = try P256.Signing.PublicKey(x963Representation:keyBytes)
            XCTAssertEqual(command.value(forHTTPHeaderField:"Authorization"),"Bearer om_" + id)
            XCTAssertEqual(String(decoding:body,as:UTF8.self),"{\"action\":\"desk\"}")
            let nonce = try XCTUnwrap(command.value(forHTTPHeaderField:"X-OE-Nonce"))
            XCTAssertNotNil(UUID(uuidString:nonce))
            let timestamp = try XCTUnwrap(command.value(forHTTPHeaderField:"X-OE-Timestamp"))
            XCTAssertLessThan(abs(try XCTUnwrap(Double(timestamp)) - Date.now.timeIntervalSince1970),30)
            let signature = try P256.Signing.ECDSASignature(derRepresentation:
                bytes(XCTUnwrap(command.value(forHTTPHeaderField:"X-OE-Signature"))))
            let signed = Data("OpenEmployee mobile v1\n\(id)\n\(nonce)\n\(timestamp)\n".utf8) + body
            XCTAssertTrue(key.isValidSignature(signature,for:signed))
        }
    }

    @MainActor
    func testInvalidCallbackAndFailedExchangeNeverReplay() async throws {
        for (host,hint) in [("lost.invalid","lost"), ("redirect.invalid","redirected"), ("expired.invalid","expired")] {
            let attempt = try Pairing(address:"https://" + host)
            let raw = "openemployee://paired?code=\(UUID().uuidString)&state="
            XCTAssertThrowsError(try DeviceAPI(pairing:attempt,callback:XCTUnwrap(URL(string:raw + "wrong")))) {
                guard case SignInFailure.callback = $0 else { return XCTFail("Expected callback rejection") }
            }
            let api = try DeviceAPI(pairing:attempt,callback:XCTUnwrap(URL(string:raw + attempt.challenge)))
            api.simulatorProtocol = MobileProtocol.self
            do {
                try await api.exchange()
                XCTFail("A failed exchange must not open a session")
            } catch {
                XCTAssertTrue(SignInFailure.message(for:error,paired:false).contains(hint))
            }
            XCTAssertFalse(api.active)
            do { try await api.exchange(); XCTFail("Reused one-time code") }
            catch OperatorFailure.expired {}
            do { _ = try await api.call(["action":"desk"]); XCTFail("Used an unpaired session") }
            catch OperatorFailure.expired {}
            XCTAssertEqual(MobileProtocol.take(host).count,1)
            XCTAssertTrue(MobileProtocol.take("other.invalid").isEmpty)
        }
    }
}
#endif

#if DEBUG && targetEnvironment(simulator)
@MainActor
final class DeskInteractionTests: XCTestCase {
    private func idle(_ model: OperatorModel) async throws {
        let until = Date().addingTimeInterval(8)
        while model.busy && Date() < until { try await Task.sleep(for:.milliseconds(10)) }
        XCTAssertFalse(model.busy)
    }

    func testDeniedTaskKeepsDeskAndOtherTasksReadable() async throws {
        let session = DeskFixture()
        let model = OperatorModel()
        model.simulate(session)
        try await idle(model)
        let missing = try XCTUnwrap(model.entries.first)
        model.inspect(missing)
        try await idle(model)
        XCTAssertTrue(model.unavailable.contains(missing.id))
        XCTAssertEqual(model.entries.count,2)
        XCTAssertTrue(model.notice?.warning == true)
        model.inspect(try XCTUnwrap(model.entries.last))
        try await idle(model)
        XCTAssertEqual(model.detail?.title,"Check supplier invoice")
        XCTAssertNil(model.notice)
    }

    func testLateConfirmationCannotFollowNavigation() async throws {
        let session = DeskFixture()
        let model = OperatorModel()
        model.simulate(session)
        try await idle(model)
        model.select(.people)
        model.inspect(try XCTUnwrap(model.entries.first))
        try await idle(model)
        let pause = try XCTUnwrap(model.detail?.actions.first)
        session.delayControl = true
        await model.confirm(pause)
        let until = Date().addingTimeInterval(5)
        while session.pauseReply == nil && Date() < until { try await Task.sleep(for:.milliseconds(10)) }
        model.select(.work)
        model.select(.people)
        try XCTUnwrap(session.pauseReply).resume()
        try await idle(model)
        XCTAssertNil(model.notice)
        XCTAssertEqual(model.entries.first?.meta,"Paused")
        XCTAssertEqual(session.writes,1)
        XCTAssertTrue(model.assignees.isEmpty)
    }

    func testLegacyEmployeeIsReadableAndRefreshInvalidatesDetail() async throws {
        let session = DeskFixture()
        session.legacy = true
        let model = OperatorModel()
        model.simulate(session)
        try await idle(model)
        model.select(.people)
        model.inspect(try XCTUnwrap(model.entries.first))
        try await idle(model)
        XCTAssertEqual(model.detail?.title,"Lin Perez")
        XCTAssertTrue(model.detail?.actions.isEmpty == true)
        XCTAssertFalse(model.canAssign)
        XCTAssertEqual(session.profileOpens,0)
        model.refresh()
        try await idle(model)
        XCTAssertNil(model.detail)
    }

    func testMissingAssignmentDoesNotBlockIndependentDecisions() async throws {
        let session = DeskFixture()
        session.loseAssignmentRequest = true
        let model = OperatorModel()
        model.simulate(session)
        try await idle(model)
        let draft = try XCTUnwrap(Assignment(employee:model.assignees.first,title:"Prepare",instructions:"Check totals."))
        _ = await model.assign(draft)
        try await idle(model)
        model.refresh()
        try await idle(model)
        XCTAssertTrue(model.assignmentNotFound)
        XCTAssertTrue(model.canWrite)
        XCTAssertFalse(model.canAssign)
        model.select(.reviews)
        model.inspect(try XCTUnwrap(model.entries.first))
        try await idle(model)
        await model.confirm(try XCTUnwrap(model.detail?.actions.first))
        try await idle(model)
        XCTAssertTrue(session.reviewed)
        XCTAssertFalse(model.canAssign)
        model.select(.work)
        model.finishCheckingAssignment()
        XCTAssertTrue(model.canAssign)
        XCTAssertEqual(session.writes,2)
        XCTAssertNil(session.assigned)
    }

    func testAcceptedAssignmentSurvivesFailedDeskRead() async throws {
        let session = DeskFixture()
        let model = OperatorModel()
        model.simulate(session)
        try await idle(model)
        session.failNextRead = true
        let draft = try XCTUnwrap(Assignment(employee:model.assignees.first,title:"Prepare",instructions:"Check totals."))
        _ = await model.assign(draft)
        try await idle(model)
        XCTAssertTrue(model.offline)
        XCTAssertFalse(model.uncertain)
        XCTAssertEqual(try XCTUnwrap(model.lastAssignment),session.assigned?.text("id"))
        XCTAssertNil(model.unconfirmedAssignment)
        model.refresh()
        try await idle(model)
        XCTAssertEqual(session.writes,1)
        XCTAssertTrue(model.canAssign)
    }

    func testMalformedDecisionReceiptIsNotSuccess() async throws {
        let session = DeskFixture()
        session.invalidReceipt = true
        let model = OperatorModel()
        model.simulate(session)
        try await idle(model)
        model.select(.reviews)
        model.inspect(try XCTUnwrap(model.entries.first))
        try await idle(model)
        await model.confirm(try XCTUnwrap(model.detail?.actions.first))
        try await idle(model)
        XCTAssertNil(model.notice)
        XCTAssertTrue(model.uncertain)
        model.refresh()
        try await idle(model)
        XCTAssertFalse(session.reviewed)
        XCTAssertEqual(session.writes,1)
    }

    func testLostAssignmentResponseChecksStatusWithoutReplay() async throws {
        let session = DeskFixture()
        session.loseAssignmentReply = true
        let model = OperatorModel()
        model.simulate(session)
        try await idle(model)
        let assignment = try XCTUnwrap(Assignment(employee:model.assignees.first,
            title:"Compare returns",instructions:"Check the March figures."))
        model.testConfirmation = { false }
        let canceled = await model.assign(assignment)
        XCTAssertFalse(canceled)
        XCTAssertEqual(session.writes,0)
        model.testConfirmation = { true }
        let dispatched = await model.assign(assignment)
        XCTAssertTrue(dispatched)
        try await idle(model)
        XCTAssertTrue(model.uncertain)
        XCTAssertFalse(model.canWrite)
        XCTAssertTrue(model.entries.allSatisfy { $0.kind == "cached" })
        model.refresh()
        try await idle(model)
        XCTAssertEqual(session.writes,1)
        XCTAssertEqual(session.lastRequestID,assignment.id.uuidString.lowercased())
        XCTAssertEqual(model.entries.first?.title,"Compare returns")
        XCTAssertFalse(model.uncertain)
        XCTAssertNotNil(model.notice)
        model.select(.teams)
        XCTAssertNil(model.notice)
        model.select(.work)
        XCTAssertNil(model.notice)
    }
}
#endif
