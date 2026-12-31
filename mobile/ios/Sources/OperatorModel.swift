import AuthenticationServices
import Combine
import Foundation
import LocalAuthentication
import UIKit
import UserNotifications

struct DeskNotice: Identifiable {
    let id = UUID()
    let text: String
    let warning: Bool
}

@MainActor
final class OperatorModel: NSObject, ObservableObject, ASWebAuthenticationPresentationContextProviding {
    @Published private(set) var tab: SectionID = .work
    @Published private(set) var entries: [Item] = []
    @Published private(set) var detail: Detail?
    @Published private(set) var company = ""
    @Published private(set) var busy = false
    @Published private(set) var offline = false
    @Published private(set) var connected = false
    @Published private(set) var pairing: Pairing?
    @Published private(set) var message = ""
    @Published private(set) var hasMore = false

    private var browser: ASWebAuthenticationSession?
    private var api: (any OperatorSession)?
    private var snapshot: Object = [:]
    private var results: Object = [:]
    private var cache: [SectionID:[Item]] = [:]
    private var expires: Task<Void,Never>?
    private var generation = 0
    @Published private(set) var uncertain = false
    @Published private(set) var employees: [Employee] = []
    @Published private(set) var notice: DeskNotice?
    @Published private(set) var confirming = false
    @Published private(set) var unavailable: Set<String> = []
    private var noticeExpiry: Task<Void, Never>?
    private var screen = 0
    @Published private(set) var unconfirmedAssignment: String?
    @Published private(set) var assignmentNotFound = false
    @Published private(set) var lastAssignment: String?
    private var selectedItem: Item?
    private var alertScreen: Int?
    private var pendingRegistration: Data?
    @Published private(set) var alertStatus = ""
    var canWrite: Bool { connected && !offline && !busy && !uncertain && !confirming && api?.active == true }
    var assignees: [Employee] { employees.filter { $0.assignment != nil } }
    var offlineText: String { "Offline. Last updated " + lastRead + "." }
    var canAssign: Bool { canWrite && unconfirmedAssignment == nil && !assignees.isEmpty }
    #if DEBUG && targetEnvironment(simulator)
    var testConfirmation: (() async -> Bool)?
    func simulate(_ session: any OperatorSession) {
        api = session
        testConfirmation = { true }
        refresh()
    }
    #endif
    private var taskCursor: String?
    private var lastRead = ""
    private var pending: String?
    private var alerts = false

    func prepare(_ address: String) {
        guard !busy, !connected else { return }
        pairing = nil
        do {
            pairing = try Pairing(address:address)
            message = ""
        } catch OperatorFailure.invalid {
            message = "Use your company HTTPS address without a path."
        } catch {
            message = "Could not create a secure sign-in code. Try again."
        }
    }

    func cancel() {
        browser?.cancel()
        browser = nil
        pairing = nil
        message = ""
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            .first(where: { $0.activationState == .foregroundActive })?.keyWindow ?? ASPresentationAnchor()
    }

    func signIn() {
        guard let attempt = pairing, !busy, browser == nil, let url = try? attempt.loginURL() else { return }
        let auth = ASWebAuthenticationSession(url: url, callbackURLScheme: "openemployee") { [weak self] callback,error in
            Task { @MainActor in
                guard let self, self.pairing?.challenge == attempt.challenge else { return }
                self.browser = nil
                self.pairing = nil
                guard error == nil, let callback else {
                    self.message = (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin
                        ? "Sign-in canceled." : "Browser sign-in failed. Start a new sign-in."
                    return
                }
                self.execute {
                    let client = try DeviceAPI(pairing:attempt, callback:callback)
                    try await client.exchange()
                    self.api = client
                    let seconds = min(900, max(0, client.expires.timeIntervalSinceNow))
                    self.expires = Task { [weak self] in
                        do { try await Task.sleep(for:.seconds(seconds)) } catch { return }
                        if self?.api === client { self?.end("Sign-in expired. Connect again.") }
                    }
                    try await self.reload(client)
                }
            }
        }
        auth.presentationContextProvider = self
        browser = auth
        if !auth.start() {
            browser = nil
            message = "Open your browser and try again."
        }
    }

    func open(_ url: URL) {
        guard let task = OperatorContract.destination(url) else { return }
        pending = task
        openPending()
    }

    private func openPending() {
        guard let id = pending, connected, !offline, !busy else { return }
        pending = nil
        select(.work)
        inspect(Item(kind:"task",reference:id,title:"Task",subtitle:""))
    }

    func dismissNotice() {
        noticeExpiry?.cancel()
        noticeExpiry = nil
        notice = nil
    }

    private func announce(_ text: String, on page: Int, warning: Bool = false) {
        guard page == screen, connected else { return }
        dismissNotice()
        let next = DeskNotice(text:text, warning:warning)
        notice = next
        noticeExpiry = Task { [weak self] in
            do { try await Task.sleep(for:.seconds(warning ? 7 : 3)) } catch { return }
            if self?.notice?.id == next.id { self?.notice = nil }
        }
    }

    private func execute(write: Bool = false, assigning: Bool = false, _ work: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        busy = true
        message = ""
        dismissNotice()
        generation += 1
        let version = generation
        let page = screen
        Task {
            defer {
                if generation == version {
                    busy = false
                    openPending()
                    registerIfReady()
                }
            }
            do {
                try await work()
            } catch {
                guard generation == version else { return }
                if !connected {
                    end(SignInFailure.message(for:error,paired:api != nil))
                    return
                }
                if case OperatorFailure.expired = error {
                    end("Access ended. Connect again.")
                    return
                }
                let explanation: String?
                switch error {
                case OperatorFailure.denied:
                    explanation = "You don’t have access to this item."
                case OperatorFailure.missing:
                    explanation = "This item is no longer available."
                case OperatorFailure.changed:
                    explanation = "This item changed. Check its latest details."
                case OperatorFailure.rejected:
                    explanation = "The server couldn’t accept this request. Check the details."
                default:
                    explanation = nil
                }
                if let explanation {
                    if assigning { unconfirmedAssignment = nil }
                    let failed = page == screen ? selectedItem : nil
                    if page == screen {
                        detail = nil
                        selectedItem = nil
                        if let failed { unavailable.insert(failed.id) }
                        if failed?.reference == lastAssignment { lastAssignment = nil }
                    }
                    if let api {
                        do { try await reload(api) }
                        catch {
                            guard generation == version, self.api === api else { return }
                            if case OperatorFailure.expired = error { end("Access ended. Connect again."); return }
                            showOffline()
                        }
                    }
                    announce(explanation,on:page,warning:true)
                } else {
                    if write { uncertain = true }
                    if error is URLError || write {
                        showOffline()
                    } else {
                        announce("This item couldn’t be loaded. Try again.",on:page,warning:true)
                    }
                }
            }
        }
    }

    private func showOffline() {
        offline = true
        snapshot = [:]
        employees = []
        results = [:]
        detail = nil
        selectedItem = nil
        render()
    }

    private func call(_ client: any OperatorSession, _ body: Object) async throws -> Object {
        let response = try await client.call(body)
        guard api === client, client.active else { throw OperatorFailure.expired }
        return response
    }

    private func reload(_ client: any OperatorSession) async throws {
        let fresh = try await call(client, ["action":"desk"])
        guard fresh.text("api_version") == "v1", let profile = fresh["session"] as? Object else {
            throw OperatorFailure.invalid
        }
        company = try profile.value("company")
        snapshot = fresh
        employees = fresh.rows("employees").compactMap(Employee.init)
        taskCursor = fresh.rows("tasks").count == 50 ? fresh.rows("tasks").last?.text("id") : nil
        results = [:]
        lastRead = Date.now.formatted(date:.omitted,time:.shortened)
        cache = OperatorContract.redacted(fresh, asOf:lastRead)
        offline = false
        connected = true
        render()
    }

    private func render() {
        hasMore = !offline && ((tab == .work && taskCursor != nil) ||
            (tab == .reviews && !snapshot.text("next_review").isEmpty))
        entries = offline ? (cache[tab] ?? []) :
            OperatorContract.items(tab, tab == .search ? results : snapshot)
    }

    func refresh() {
        guard let api, !busy else { return }
        closeDetail()
        let page = screen
        execute {
            try await self.reload(api)
            self.unavailable.removeAll()
            self.uncertain = false
            if let id = self.unconfirmedAssignment {
                let status = try await self.call(api, ["action":"assignment_status","request_id":id])
                if status["task"] is NSNull {
                    self.assignmentNotFound = true
                    return
                }
                guard let task = status["task"] as? Object, UUID(uuidString:task.text("id")) != nil
                else { throw OperatorFailure.invalid }
                self.lastAssignment = task.text("id")
                self.unconfirmedAssignment = nil
                self.assignmentNotFound = false
                self.announce("Assignment confirmed. Nothing was resent.",on:page)
            }
        }
    }

    func finishCheckingAssignment() {
        guard assignmentNotFound, canWrite else { return }
        unconfirmedAssignment = nil
        assignmentNotFound = false
    }

    func select(_ section: SectionID) {
        screen += 1
        dismissNotice()
        detail = nil
        selectedItem = nil
        tab = section
        render()
    }

    func more() {
        guard hasMore, !busy, !offline, let api else { return }
        let section = tab
        let page = screen
        execute {
            let key = section == .work ? "tasks" : "reviews"
            let command = section == .work ? ["action":"tasks", "before":self.taskCursor ?? ""]
                : ["action":"reviews", "after":self.snapshot.text("next_review")]
            let next = try await self.call(api,command)
            guard page == self.screen else { return }
            let rows = next.rows(key)
            self.snapshot[key] = self.snapshot.rows(key) + rows
            if section == .work {
                self.taskCursor = rows.count == 50 ? rows.last?.text("id") : nil
            } else {
                self.snapshot["next_review"] = next["next_review"]
            }
            self.cache = OperatorContract.redacted(self.snapshot,asOf:self.lastRead)
            self.render()
        }
    }

    func search(_ text: String) {
        let query = text.trimmingCharacters(in:.whitespacesAndNewlines)
        guard !offline, !busy, !query.isEmpty, let api else { return }
        results = [:]
        select(.search)
        let page = screen
        execute {
            let body = try await self.call(api, ["action":"search","query":query])
            guard page == self.screen else { return }
            self.results = body
            self.render()
            if self.entries.isEmpty { self.announce("No accessible matches.",on:page) }
        }
    }

    func closeDetail() {
        guard detail != nil else { return }
        screen += 1
        detail = nil
        selectedItem = nil
        dismissNotice()
    }

    func inspect(_ item: Item) {
        guard !offline, !busy, let api, !unavailable.contains(item.id) else { return }
        screen += 1
        let page = screen
        detail = nil
        selectedItem = item
        execute {
            let body: Object
            if item.kind == "employee",
               let row = self.snapshot.rows("employees").first(where: { $0.text("id") == item.reference }),
               row["can_pause"] is Bool, row["can_resume"] is Bool {
                body = try await self.call(api,["action":"employee","id":item.reference])
            } else if let key = ["swarm":"swarms","employee":"employees","commitment":"commitments"][item.kind] {
                try await self.reload(api)
                guard let match = self.snapshot.rows(key).first(where: { $0.text("id") == item.reference }) else {
                    throw OperatorFailure.missing
                }
                body = match
            } else {
                body = try await self.call(api, ["action": item.kind == "takeover" ? "task" : item.kind,
                                                "id":item.reference])
            }
            guard page == self.screen else { return }
            let detail = try OperatorContract.detail(item,body)
            if let person = detail.employee, let record = body["employee"] as? Object {
                self.employees = self.employees.map { $0.id == person.id ? person : $0 }
                self.snapshot["employees"] = self.snapshot.rows("employees").map {
                    $0.text("id") == person.id ? record : $0
                }
                self.render()
            }
            self.detail = detail
        }
    }

    private func authenticate(_ title: String, on page: Int) async -> Bool {
        guard canWrite, page == screen else { return false }
        confirming = true
        defer { confirming = false }
        #if DEBUG && targetEnvironment(simulator)
        if let testConfirmation { return await testConfirmation() }
        #endif
        let context = LAContext()
        defer { context.invalidate() }
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication,error:nil) else {
            announce("Enable secure device unlock before acting.",on:page,warning:true)
            return false
        }
        return (try? await context.evaluatePolicy(.deviceOwnerAuthentication,
            localizedReason:title + " in Work Desk")) == true
    }

    func confirm(_ action: Action) async {
        let page = screen
        guard let api, detail?.actions.contains(where: { $0.id == action.id }) == true,
              await authenticate(action.title,on:page),
              page == screen, self.api === api, canWrite,
              detail?.actions.contains(where: { $0.id == action.id }) == true else { return }
        detail = nil
        selectedItem = nil
        execute(write:true) {
            let receipt = try await self.call(api,action.request)
            guard action.accepts(receipt) else { throw OperatorFailure.invalid }
            try await self.afterReceipt(api,action.confirmation,on:page)
        }
    }

    // An acknowledged write and a failed follow-up read are separate outcomes.
    private func afterReceipt(_ client: any OperatorSession, _ confirmation: String, on page: Int) async throws {
        do {
            try await reload(client)
            announce(confirmation,on:page)
        } catch {
            guard api === client, client.active else { throw OperatorFailure.expired }
            if case OperatorFailure.expired = error { throw error }
            showOffline()
            announce(confirmation + ". Refresh to update the list.",on:page,warning:true)
        }
    }

    func assign(_ assignment: Assignment) async -> Bool {
        let page = screen
        guard let api, canAssign, assignees.contains(assignment.employee),
              await authenticate("Assign this task to " + assignment.employee.name,on:page),
              page == screen, self.api === api, canAssign, assignees.contains(assignment.employee)
        else { return false }
        select(.work)
        let workPage = screen
        unconfirmedAssignment = assignment.id.uuidString.lowercased()
        execute(write:true,assigning:true) {
            let response = try await self.call(api,assignment.request)
            guard let task = response["task"] as? Object, UUID(uuidString:task.text("id")) != nil,
                  task.text("seat_id") == assignment.employee.id else { throw OperatorFailure.invalid }
            self.lastAssignment = task.text("id")
            self.unconfirmedAssignment = nil
            try await self.afterReceipt(api,"Assigned to " + assignment.employee.name,on:workPage)
        }
        return true
    }

    func requestAlerts() async {
        guard connected, !offline, let api else { return }
        let page = screen
        guard (try? await UNUserNotificationCenter.current().requestAuthorization(options:[.alert,.sound])) == true,
              self.api === api else { announce("Private alerts unavailable.",on:page,warning:true); return }
        alertScreen = page
        alertStatus = "Registering private alerts…"
        alerts = true
        UIApplication.shared.registerForRemoteNotifications()
    }

    func register(_ token: Data) {
        guard alerts, connected, !token.isEmpty else { return }
        pendingRegistration = token
        registerIfReady()
    }

    private func registerIfReady() {
        guard let token = pendingRegistration, alerts, let api, !offline, !busy, let page = alertScreen else { return }
        pendingRegistration = nil
        busy = true
        Task {
            defer {
                if self.api === api {
                    busy = false
                    openPending()
                    registerIfReady()
                }
            }
            #if DEBUG
            let channel = "apns_sandbox"
            #else
            let channel = "apns"
            #endif
            do {
                let result = try await call(api,["action":"push","channel":channel,
                    "token":token.map { String(format:"%02x",$0) }.joined()])
                guard result["registered"] as? Bool == true else { throw OperatorFailure.invalid }
                alertStatus = "Private alerts enabled"
                if notice == nil { announce("Private alerts registered for this session.",on:page) }
            } catch {
                guard self.api === api else { return }
                if case OperatorFailure.expired = error { end("Access ended. Connect again."); return }
                registrationFailed()
            }
        }
    }

    func registrationFailed() {
        guard alerts, let page = alertScreen else { return }
        alertStatus = "Private alerts unavailable. Try again."
        if notice == nil { announce(alertStatus,on:page,warning:true) }
    }

    func disconnect() {
        guard !busy, let api else { return }
        execute {
            defer { self.end("") }
            _ = try await self.call(api,["action":"disconnect"])
        }
    }

    private func end(_ notice: String) {
        generation += 1
        screen += 1
        dismissNotice()
        cache = [:]
        snapshot = [:]
        results = [:]
        entries = []
        employees = []
        detail = nil
        selectedItem = nil
        taskCursor = nil
        hasMore = false
        expires?.cancel()
        expires = nil
        browser = nil
        pairing = nil
        pending = nil
        api = nil
        alerts = false
        alertScreen = nil
        alertStatus = ""
        pendingRegistration = nil
        tab = .work
        company = ""
        busy = false
        offline = false
        uncertain = false
        unavailable = []
        unconfirmedAssignment = nil
        assignmentNotFound = false
        lastAssignment = nil
        connected = false
        message = notice
    }
}

#if DEBUG && targetEnvironment(simulator)
// In-memory UI exercise only. It has no server, credentials or external effects.
@MainActor
final class DeskFixture: OperatorSession {
    var active = true
    var loseAssignmentReply = false
    var loseAssignmentRequest = false
    var failNextRead = false
    var legacy = false
    var invalidReceipt = false
    var profileOpens = 0
    var pauseReply: CheckedContinuation<Void, Never>?
    var delayControl = false
    var writes = 0
    var paused = false
    var reviewed = false
    var assigned: Object?
    var lastRequestID = ""
    let seat = "9e760c79-e4be-4e9e-b46d-054dfe540021"
    let invoice = "fcbe05ed-00df-4f09-b8be-19bfe8532349"
    let denied = "0c95c2e8-f384-4aaa-9ac5-f1d9934047c5"

    private var employee: Object {
        if legacy {
            return ["name":"Lin Perez","id":seat,"role":"Accountant","mode":"supervised",
                    "can_assign":true,"control_revision":Int64(1)]
        }
        return ["name":"Lin Perez","id":seat,"role":"Accountant","mode":"supervised",
         "paused":paused,"disabled":false,"can_assign":!paused,"assignment_revision":Int64(3),
         "control_revision":Int64(paused ? 2 : 1),"can_pause":!paused,"can_resume":paused]
    }

    private var tasks: [Object] {
        var current: [Object] = [
            ["id":denied,"seat_id":seat,"title":"Retired assignment","state":"canceled","revision":Int64(3)],
            ["id":invoice,"seat_id":seat,"title":"Check supplier invoice",
             "state":reviewed ? "approved" : "waiting_approval","revision":Int64(1)]
        ]
        if let assigned { current.insert(assigned,at:0) }
        return current
    }

    func call(_ body: Object) async throws -> Object {
        switch body.text("action") {
        case "desk":
            if failNextRead {
                failNextRead = false
                throw URLError(.networkConnectionLost)
            }
            return ["api_version":"v1","session":["company":"Test workshop"],
                    "employees":[employee],"tasks":tasks,
                    "reviews":reviewed ? [] : [["task_id":invoice,"title":"Check supplier invoice","kind":"approve"]]]
        case "employee":
            profileOpens += 1
            if legacy { throw OperatorFailure.rejected }
            return ["employee":employee,"tasks":tasks]
        case "task":
            if body.text("id") == denied { throw OperatorFailure.denied }
            guard let task = tasks.first(where: { $0.text("id") == body.text("id") }) else {
                throw OperatorFailure.missing
            }
            var record: Object = ["task":task,"can_review":true,"instructions":"Check the supplier total before payment."]
            if task.text("id") == invoice && !reviewed {
                let effect: Object = ["capability":"Update invoice","target":["connection":"Demo","resource":"Workshop"],
                                      "arguments":["status":"checked"]]
                record["review"] = ["task_id":invoice,"status":"pending","effect":effect,
                                    "proposal_id":"fixture-proposal","digest":"fixture-revision"] as Object
            }
            return record
        case "approve","reject":
            writes += 1
            if invalidReceipt { return ["unexpected":true] }
            reviewed = true
            return [body.text("action") == "approve" ? "approved" : "rejected":true]
        case "pause_employee","resume_employee":
            writes += 1
            if delayControl { await withCheckedContinuation { pauseReply = $0 } }
            paused = body.text("action") == "pause_employee"
            return ["employee":employee]
        case "assign_task":
            writes += 1
            lastRequestID = body.text("request_id")
            if loseAssignmentRequest { throw URLError(.networkConnectionLost) }
            let task: Object = ["id":UUID().uuidString.lowercased(),"seat_id":seat,"title":body.text("title"),
                                "state":"queued","revision":Int64(1)]
            assigned = task
            if loseAssignmentReply { throw URLError(.networkConnectionLost) }
            return ["task":task]
        case "assignment_status":
            if loseAssignmentRequest { return ["task":NSNull()] }
            guard lastRequestID == body.text("request_id"), let assigned else { throw OperatorFailure.missing }
            return ["task":assigned]
        default: throw OperatorFailure.invalid
        }
    }
}
#endif
