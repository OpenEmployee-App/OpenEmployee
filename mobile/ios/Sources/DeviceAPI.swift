import CryptoKit
import Foundation
import Security

private extension DataProtocol {
    var hex: String { map { String(format: "%02x", $0) }.joined() }
}

struct Pairing {
    let server: URL
    let verifier: String
    let challenge: String

    init(address: String) throws {
        server = try OperatorContract.origin(address)
        var bytes = [UInt8](repeating: 0, count: 32)
        guard SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess else {
            throw OperatorFailure.unavailable
        }
        verifier = Data(bytes).base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
        challenge = Data(SHA256.hash(data: Data(verifier.utf8))).hex
    }

    func loginURL() throws -> URL {
        guard let url = URL(string: "/#mobile=" + challenge, relativeTo: server)?.absoluteURL else {
            throw OperatorFailure.invalid
        }
        return url
    }
}

private final class NoRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

@MainActor
protocol OperatorSession: AnyObject {
    var active: Bool { get }
    func call(_ body: Object) async throws -> Object
}

@MainActor
final class DeviceAPI: OperatorSession {
    private var transport: URLSession?
    private var verifier: String?
    private let server: URL
    private let id: String
    private let publicKey: Data
    private let sign: (Data) throws -> Data
    private(set) var expires = Date.distantPast
    var active: Bool { expires > Date.now }

    init(pairing: Pairing, callback: URL) throws {
        server = pairing.server
        verifier = pairing.verifier
        do { id = try OperatorContract.exchangeCode(callback, challenge: pairing.challenge) }
        catch { throw SignInFailure.callback }
        if SecureEnclave.isAvailable {
            let key: SecureEnclave.P256.Signing.PrivateKey
            do { key = try SecureEnclave.P256.Signing.PrivateKey() }
            catch { throw SignInFailure.deviceKey }
            publicKey = key.publicKey.x963Representation
            sign = { try key.signature(for: $0).derRepresentation }
        } else {
            #if targetEnvironment(simulator)
            // Simulator: keep only a transient key, never in app preferences or backups.
            let key = P256.Signing.PrivateKey()
            publicKey = key.publicKey.x963Representation
            sign = { try key.signature(for: $0).derRepresentation }
            #else
            throw SignInFailure.deviceKey
            #endif
        }
    }

    #if targetEnvironment(simulator)
    var simulatorProtocol: URLProtocol.Type?
    #endif

    static func configuration(exchange: Bool) -> URLSessionConfiguration {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.httpShouldSetCookies = false
        config.timeoutIntervalForRequest = 24
        config.timeoutIntervalForResource = 30
        // Browser consent does not grant the app Local Network access. Give iOS
        // time to ask on first connection, but never queue a signed decision.
        config.waitsForConnectivity = exchange
        return config
    }

    private func session(exchange: Bool) -> URLSession {
        let config = Self.configuration(exchange: exchange)
        #if targetEnvironment(simulator)
        if let simulatorProtocol { config.protocolClasses = [simulatorProtocol] }
        #endif
        return URLSession(configuration: config, delegate: NoRedirects(), delegateQueue: nil)
    }

    deinit { transport?.invalidateAndCancel() }

    func exchange() async throws {
        guard let verifier else { throw OperatorFailure.expired }
        self.verifier = nil
        let pairing = session(exchange: true)
        defer { pairing.invalidateAndCancel() }
        let response = try await send("exchange", ["code":id,"verifier":verifier,"public_key":publicKey.hex],
                                      using: pairing)
        expires = try OperatorContract.sessionExpiry(response)
        transport = session(exchange: false)
    }

    func call(_ body: Object) async throws -> Object {
        guard active, let transport else { throw OperatorFailure.expired }
        let result = try await send("request",body,using:transport)
        guard active else { throw OperatorFailure.expired }
        return result
    }

    private func send(_ path: String, _ payload: Object, using transport: URLSession) async throws -> Object {
        let url = server.appending(path:"api/v1/mobile/" + path)
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalAndRemoteCacheData)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let body = try JSONSerialization.data(withJSONObject: payload, options: [.sortedKeys])
        request.httpBody = body
        if path == "request" {
            let nonce = UUID().uuidString.lowercased()
            let seconds = Int64(Date.now.timeIntervalSince1970)
            let evidence = OperatorContract.signingBytes(device:id, nonce:nonce, seconds:seconds, body:body)
            request.setValue("Bearer om_" + id, forHTTPHeaderField: "Authorization")
            request.setValue(nonce, forHTTPHeaderField: "X-OE-Nonce")
            request.setValue(String(seconds), forHTTPHeaderField: "X-OE-Timestamp")
            do { request.setValue(try sign(evidence).hex, forHTTPHeaderField: "X-OE-Signature") }
            catch { throw SignInFailure.deviceKey }
        }
        let (bytes, response) = try await transport.bytes(for: request)
        guard let http = response as? HTTPURLResponse, http.url == url else { throw OperatorFailure.invalid }
        switch http.statusCode {
        case 200: break
        case 300..<400: throw SignInFailure.redirected
        case 401: throw OperatorFailure.expired
        case 403: throw OperatorFailure.denied
        case 404: throw OperatorFailure.missing
        case 409: throw OperatorFailure.changed
        case 400, 422: throw OperatorFailure.rejected
        default: throw OperatorFailure.unavailable
        }
        var data = Data()
        for try await byte in bytes {
            guard data.count < 4_194_304 else { throw OperatorFailure.invalid }
            data.append(byte)
        }
        guard let result = try? JSONSerialization.jsonObject(with:data) as? Object else {
            throw OperatorFailure.invalid
        }
        return result
    }
}
