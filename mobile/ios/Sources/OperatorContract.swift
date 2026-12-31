import Foundation

enum OperatorFailure: Error {
    case invalid, expired, changed, unavailable, denied, missing, rejected
}

enum SignInFailure: Error {
    case callback, deviceKey, redirected

    // Browser and transport errors can contain the callback, server URL or tokens.
    // Only fixed messages may be shown during sign-in.
    static func message(for error: Error, paired: Bool) -> String {
        switch error {
        case SignInFailure.callback:
            return "The browser response did not match this sign-in. Start a new sign-in."
        case SignInFailure.deviceKey:
            return "Could not use the secure device key. Unlock your device and sign in again."
        case SignInFailure.redirected:
            return "The server redirected the app. Enter the final HTTPS address and sign in again."
        default: break
        }

        let stage = paired ? "Work Desk could not open. " : "Device pairing failed. "
        if let network = error as? URLError {
            switch network.code {
            case .notConnectedToInternet, .timedOut, .dataNotAllowed:
                return stage + "Check your connection. For a local server, allow OpenEmployee in Settings → Privacy & Security → Local Network."
            case .cannotFindHost, .cannotConnectToHost, .dnsLookupFailed:
                return stage + "Check the server address and your company network or VPN."
            case .secureConnectionFailed, .serverCertificateHasBadDate, .serverCertificateUntrusted,
                 .serverCertificateHasUnknownRoot, .serverCertificateNotYetValid, .appTransportSecurityRequiresSecureConnection:
                return stage + "The secure connection failed. Ask your administrator to check the server’s HTTPS certificate."
            case .networkConnectionLost:
                return stage + "The connection was lost. Reconnect and start a new sign-in."
            default: break
            }
        }
        switch error {
        case OperatorFailure.expired, OperatorFailure.changed, OperatorFailure.denied:
            return stage + "Access expired or was denied. Start a new sign-in."
        case OperatorFailure.invalid:
            return stage + "Check that this server supports the OpenEmployee app."
        default:
            return stage + "Check server availability and sign in again."
        }
    }
}

enum SectionID: String, CaseIterable, Identifiable {
    case work = "Work", reviews = "Reviews", teams = "Teams", search = "Search", people = "People"
    var id: String { rawValue }
    var symbol: String {
        switch self {
        case .work: "checklist"
        case .reviews: "checkmark.shield"
        case .teams: "point.3.connected.trianglepath.dotted"
        case .search: "magnifyingglass"
        case .people: "person.2"
        }
    }
}

typealias Object = [String: Any]

extension Dictionary where Key == String, Value == Any {
    func text(_ key: String) -> String { self[key] as? String ?? "" }
    func rows(_ key: String) -> [Object] { self[key] as? [Object] ?? [] }
    func value(_ key: String) throws -> String {
        let result = text(key)
        guard !result.isEmpty else { throw OperatorFailure.invalid }
        return result
    }
}

extension String {
    var label: String { replacingOccurrences(of: "_", with: " ").capitalized }
    var localTime: String {
        let time = ISO8601DateFormatter()
        time.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return (time.date(from: self) ?? ISO8601DateFormatter().date(from: self))?
            .formatted(date: .abbreviated, time: .shortened) ?? ""
    }
}

struct Item: Identifiable, Hashable {
    let kind: String
    let reference: String
    let title: String
    let subtitle: String
    var meta = ""
    var employeeID = ""
    var id: String { kind + "/" + reference }
}

struct Employee: Identifiable, Equatable {
    let id: String
    let name: String
    let role: String
    let status: String
    let assignment: Int64?
    let control: Int64?
    let paused: Bool

    init?(_ body: Object) {
        id = body.text("id")
        name = body.text("name")
        role = body.text("role")
        guard UUID(uuidString:id) != nil, !name.isEmpty else { return nil }
        paused = body["paused"] as? Bool == true
        let disabled = body["disabled"] as? Bool == true
        let retiring = body["release_pending"] as? Bool == true
        let available = !disabled && !retiring
        status = disabled ? "Disabled" : retiring ? "Release pending" : paused ? "Paused" : "Active"
        assignment = available && !paused && body["can_assign"] as? Bool == true
            ? body["assignment_revision"] as? Int64 : nil
        control = available && body[paused ? "can_resume" : "can_pause"] as? Bool == true
            ? body["control_revision"] as? Int64 : nil
    }

    var controlAction: Action? {
        guard let control else { return nil }
        return Action(title: paused ? "Resume employee" : "Pause employee",
                      request: ["action": paused ? "resume_employee" : "pause_employee",
                                "id":id, "revision":control], destructive: !paused)
    }
}

struct Assignment: Identifiable {
    let id = UUID()
    let employee: Employee
    let revision: Int64
    let title: String
    let instructions: String

    init?(employee: Employee?, title: String, instructions: String) {
        guard let employee, let revision = employee.assignment else { return nil }
        self.employee = employee
        self.revision = revision
        self.title = title.trimmingCharacters(in:.whitespacesAndNewlines)
        self.instructions = instructions.trimmingCharacters(in:.whitespacesAndNewlines)
        guard (1...220).contains(self.title.utf8.count), (1...8192).contains(self.instructions.utf8.count),
              self.title.rangeOfCharacter(from:.controlCharacters) == nil,
              let bytes = try? JSONSerialization.data(withJSONObject: request), bytes.count <= 16384
        else { return nil }
    }

    var request: Object {
        ["action":"assign_task", "request_id":id.uuidString.lowercased(),
         "seat_id":employee.id, "revision":revision,
         "title":title, "instructions":instructions]
    }
}

struct Action: Identifiable {
    let id = UUID()
    let title: String
    let request: Object
    var destructive = false
    func accepts(_ receipt: Object) -> Bool {
        let verb = request.text("action")
        if verb == "pause_employee" || verb == "resume_employee" {
            guard let record = receipt["employee"] as? Object,
                  record.text("id") == request.text("id"),
                  let paused = record["paused"] as? Bool,
                  let before = request["revision"] as? Int64,
                  let after = record["control_revision"] as? Int64 else { return false }
            return paused == (verb == "pause_employee") && after > before
        }
        let flags = ["approve":"approved","reject":"rejected","verify":"verified",
                     "resume_handoff":"resumed","emergency_stop":"stopped"]
        guard let flag = flags[verb] else { return false }
        return receipt[flag] as? Bool == true
    }

    var confirmation: String {
        switch request.text("action") {
        case "approve": "Approval recorded"
        case "reject": "Proposal rejected"
        case "verify": "Outcome verified"
        case "resume_handoff": "Handoff resumed"
        case "pause_employee": "Employee paused"
        case "resume_employee": "Employee resumed"
        case "emergency_stop": "Emergency stop requested"
        default: "Decision recorded"
        }
    }
}

struct ProposedChange {
    let operation: String
    let destination: String
    let connection: String
    let values: [(String, String)]
    let exact: String

    init(effect: Object, connectionName: String) throws {
        guard let target = effect["target"] as? Object,
              let arguments = effect["arguments"] as? Object else { throw OperatorFailure.invalid }
        let capability = try effect.value("capability")
        operation = capability.contains(".")
            ? capability.split(separator:".").map { String($0).label }.joined(separator:" · ")
            : capability
        destination = try target.value("resource")
        let id = try target.value("connection")
        connection = connectionName.isEmpty ? id : connectionName
        // Keep every argument and its JSON type. A formatted label never
        // replaces the exact operation, connection or arguments under review.
        let titles = Dictionary(grouping:arguments.keys, by:{ $0.label })
        values = try arguments.sorted(by:{ $0.key < $1.key }).map { key,value in
            let label = titles[key.label]?.count == 1 ? key.label : key
            let data = try JSONSerialization.data(withJSONObject:value,
                options:[.fragmentsAllowed,.sortedKeys,.withoutEscapingSlashes])
            return (label,String(decoding:data,as:UTF8.self))
        }
        exact = String(decoding:try JSONSerialization.data(withJSONObject:effect,
            options:[.prettyPrinted,.sortedKeys,.withoutEscapingSlashes]),as:UTF8.self)
    }
}

struct Detail {
    let title: String
    var facts: [(String, String)] = []
    var actions: [Action] = []
    var employee: Employee?
    var tasks: [Item] = []
    var assigneeID = ""
    var change: ProposedChange?
    mutating func line(_ key: String, _ value: String) {
        if !value.isEmpty { facts.append((key, value)) }
    }
}

enum OperatorContract {
    static func origin(_ value: String) throws -> URL {
        let raw = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let parts = URLComponents(string: raw), parts.scheme == "https",
              let host = parts.host, !host.isEmpty,
              parts.user == nil, parts.password == nil, parts.fragment == nil, parts.query == nil,
              parts.percentEncodedPath == "" || parts.percentEncodedPath == "/",
              (1...65535).contains(parts.port ?? 443), !raw.contains("\\"), !raw.contains("%"),
              !raw.hasSuffix(":"), !raw.hasSuffix(":/"), let url = parts.url else {
            throw OperatorFailure.invalid
        }
        return url
    }

    static func destination(_ url: URL) -> String? {
        guard url.scheme == "openemployee", let host = url.host, ["task","review"].contains(host),
              url.user == nil, url.password == nil, url.port == nil, url.query == nil,
              url.fragment == nil, url.path.count == 37, url.path.hasPrefix("/"),
              let id = UUID(uuidString: String(url.path.dropFirst())) else { return nil }
        return id.uuidString.lowercased()
    }

    static func exchangeCode(_ url: URL, challenge: String) throws -> String {
        guard let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              parts.scheme == "openemployee", parts.host == "paired",
              parts.user == nil, parts.password == nil, parts.port == nil,
              parts.path.isEmpty, parts.fragment == nil, let values = parts.queryItems, values.count == 2,
              values.first(where: { $0.name == "state" })?.value == challenge,
              let raw = values.first(where: { $0.name == "code" })?.value,
              let code = UUID(uuidString: raw) else { throw OperatorFailure.invalid }
        return code.uuidString.lowercased()
    }

    static func sessionExpiry(_ response: Object, now: Date = .now) throws -> Date {
        guard let epoch = response["expires_at"] as? Int64 else { throw OperatorFailure.invalid }
        let expiry = Date(timeIntervalSince1970: TimeInterval(epoch))
        guard expiry > now else { throw OperatorFailure.expired }
        return min(expiry, now.addingTimeInterval(900))
    }

    static func signingBytes(device: String, nonce: String, seconds: Int64, body: Data) -> Data {
        Data("OpenEmployee mobile v1\n\(device)\n\(nonce)\n\(seconds)\n".utf8) + body
    }

    static func redacted(_ body: Object, asOf: String) -> [SectionID:[Item]] {
        Dictionary(uniqueKeysWithValues: SectionID.allCases.map { section in
            let entries = section == .search ? [] : items(section, body)
            let groups = Dictionary(grouping: entries, by: \.kind)
            return (section,groups.keys.sorted().map { key in
                let count = groups[key]?.count ?? 0
                return Item(kind:"cached",reference:key,title:key.label,
                            subtitle:count == 1 ? "1 item at \(asOf)" : "\(count) items at \(asOf)")
            })
        })
    }

    static func items(_ tab: SectionID, _ body: Object) -> [Item] {
        switch tab {
        case .work:
            return body.rows("tasks").map { Item(kind: "task", reference: $0.text("id"),
                title: $0.text("title"), subtitle: $0.text("state").label,
                meta: $0.text("updated_at").localTime, employeeID: $0.text("seat_id")) }
        case .reviews:
            return body.rows("reviews").map { Item(kind: "task", reference: $0.text("task_id"),
                title: $0.text("title"), subtitle: $0.text("kind").label, meta: $0.text("due_at").localTime) }
                + body.rows("handoffs").map { Item(kind: "handoff", reference: $0.text("id"),
                    title: $0.text("title"), subtitle: "Handoff: " + $0.text("status").label) }
                + body.rows("takeovers").map { Item(kind: "takeover", reference: $0.text("task_id"),
                    title: $0.text("title"), subtitle: "Browser: " + $0.text("state").label,
                    meta: $0.text("expires_at").localTime) }
        case .teams:
            return body.rows("swarms").map { Item(kind: "swarm", reference: $0.text("id"),
                title: $0.text("title"), subtitle: $0.text("owner") + " · " + $0.text("topology").label,
                meta: $0.text("status").label) }
        case .search:
            return body.rows("hits").map { Item(kind: "citation", reference: $0.text("citation_id"),
                title: $0.text("title"), subtitle: $0.text("locator")) }
        case .people:
            return body.rows("employees").map { Item(kind: "employee", reference: $0.text("id"),
                title: $0.text("name"), subtitle: $0.text("role"),
                meta: Employee($0)?.status ?? $0.text("mode").label) }
                + body.rows("commitments").map { Item(kind: "commitment", reference: $0.text("id"),
                    title: $0.text("outcome"), subtitle: "Commitment: " + $0.text("state").label,
                    meta: $0.text("due_at").localTime) }
        }
    }

    static func detail(_ item: Item, _ body: Object) throws -> Detail {
        let id = item.reference
        switch item.kind {
        case "task", "takeover":
            guard let task = body["task"] as? Object, task.text("id") == id,
                  let revision = task["revision"] as? Int64 else { throw OperatorFailure.changed }
            var result = Detail(title: try task.value("title"))
            result.assigneeID = task.text("seat_id")
            result.line("Status", task.text("state").label)
            result.line("Instructions", body.text("instructions"))
            result.line("Waiting for", (body["wait"] as? Object)?.text("kind").label ?? "")
            if let review = body["review"] as? Object {
                guard review.text("task_id") == id else { throw OperatorFailure.changed }
                if review.text("status") == "pending", body["can_review"] as? Bool == true,
                   let effect = review["effect"] as? Object {
                    result.change = try ProposedChange(effect:effect,connectionName:review.text("connection_label"))
                    for verb in ["approve", "reject"] {
                        result.actions.append(Action(title: verb.label,
                            request: ["action":verb,"task":id,"proposal":try review.value("proposal_id"),
                                      "revision":revision,"digest":try review.value("digest")],
                            destructive: verb == "reject"))
                    }
                } else { result.line("Review", "Open Work Desk to verify your device.") }
            }
            for receipt in body.rows("receipts") {
                result.line(receipt["verified"] as? Bool == true ? "Verified receipt" : "Unverified receipt",
                             receipt.text("id") + "\n" + receipt.text("recorded_at").localTime)
            }
            if let outcome = body["outcome"] as? Object {
                let pending = outcome["reviewed_by"] is NSNull
                result.line(pending ? "Proposed outcome" : "Reviewed outcome", outcome.text("report"))
                if pending, body["can_review"] as? Bool == true, (outcome["check"] as? Object)?.text("status") == "ready" {
                    result.actions.append(Action(title:"Verify outcome",request:["action":"verify","task":id,"revision":revision]))
                }
            }
            result.line("Result",body.text("shared_result"))
            return result
        case "employee":
            let record = (body["employee"] as? Object) ?? body
            guard let person = Employee(record), person.id == id else { throw OperatorFailure.changed }
            var result = Detail(title:person.name, employee:person)
            result.line("Role",person.role)
            result.line("Status",person.status)
            result.line("Mode",record.text("mode").label)
            result.tasks = items(.work, body).filter { $0.employeeID == person.id }
            if let action = person.controlAction { result.actions.append(action) }
            return result
        case "citation":
            guard let hit = body["citation"] as? Object, hit.text("citation_id") == id else { throw OperatorFailure.changed }
            var result = Detail(title: try hit.value("title"))
            result.line("Location",hit.text("locator"))
            result.line("Version",hit.text("source_revision"))
            result.line("Evidence",try hit.value("excerpt"))
            return result
        default:
            guard body.text("id") == id else { throw OperatorFailure.changed }
            var result = Detail(title: item.title)
            switch item.kind {
            case "swarm":
                result.line("Accountable employee",body.text("owner"))
                result.line("Coordination",body.text("topology").label + " · " + body.text("status").label)
                let cost = Decimal((body["spent_micros"] as? Int64) ?? 0) / 1_000_000
                result.line("Usage","\(body["active_children"] as? Int ?? 0) active · USD \(cost)")
                for node in body.rows("nodes") {
                    let after = (node["depends_on"] as? [String] ?? []).joined(separator:", ")
                    result.line(node.text("title"),node.text("state").label + (after.isEmpty ? "" : " · after " + after))
                }
                if ["queued","running","paused","canceling"].contains(body.text("status")),
                   let revision = body["revision"] as? Int64 {
                    result.actions.append(Action(title:"Emergency stop",
                        request:["action":"emergency_stop","id":id,"revision":revision],destructive:true))
                }
            case "handoff":
                result.line("Handoff",body.text("status").label)
                result.line("Instructions",body.text("instruction"))
                result.line("Expires",body.text("expires_at").localTime)
                if body["can_resume"] as? Bool == true {
                    result.actions.append(Action(title:"Resume handoff",request:["action":"resume_handoff","id":id]))
                }
            case "commitment":
                result.line("State",body.text("state").label)
                result.line("Due",body.text("due_at").localTime)
                result.line("Owner ID",body.text("seat_id"))
            default: throw OperatorFailure.invalid
            }
            return result
        }
    }
}
