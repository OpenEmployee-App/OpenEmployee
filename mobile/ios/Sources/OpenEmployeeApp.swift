import SwiftUI
import UserNotifications

private let forest = Color(red:0.043,green:0.27,blue:0.23)
private let mint = Color(red:0.77,green:0.95,blue:0.61)
private let paper = Color(red:0.96,green:0.97,blue:0.95)

@main
struct OpenEmployeeApp: App {
    @UIApplicationDelegateAdaptor(Alerts.self) private var alerts
    @StateObject private var model = OperatorModel()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            Group {
                if model.connected { Desk(model:model) }
                else { Connect(model:model) }
            }
            .preferredColorScheme(.light)
            .tint(forest)
            .privacySensitive()
            .overlay {
                if phase != .active {
                    paper.ignoresSafeArea().overlay {
                        Text("OpenEmployee™").font(.title.bold()).foregroundStyle(forest)
                    }.accessibilityHidden(true)
                }
            }
            .onAppear {
                alerts.attach(model)
                #if DEBUG && targetEnvironment(simulator)
                if CommandLine.arguments.contains("--fixture-desk"), !model.connected, !model.busy {
                    model.simulate(DeskFixture())
                }
                #endif
            }
            .onOpenURL { model.open($0) }
        }
    }
}

@MainActor
final class Alerts: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    private weak var model: OperatorModel?
    private var pending: URL?

    func attach(_ model: OperatorModel) {
        self.model = model
        if let pending { model.open(pending); self.pending = nil }
    }

    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions:
        [UIApplication.LaunchOptionsKey:Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        model?.register(token)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        model?.registrationFailed()
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse, withCompletionHandler completionHandler: @escaping () -> Void) {
        let raw = response.notification.request.content.userInfo["link"] as? String
        Task { @MainActor in
            defer { completionHandler() }
            guard let raw, let url = URL(string:raw), OperatorContract.destination(url) != nil else { return }
            if let model = self.model { model.open(url) } else { self.pending = url }
        }
    }
}

private struct Connect: View {
    @ObservedObject var model: OperatorModel
    @State private var address = ""
    @FocusState private var focused: Bool

    private func prepare() {
        focused = false
        model.prepare(address)
    }

    var body: some View {
        ScrollView {
            VStack(alignment:.leading,spacing:20) {
                Image("OpenEmployeeMark")
                    .resizable().scaledToFit().frame(width:48,height:48).padding(11)
                    .background(.white,in:RoundedRectangle(cornerRadius:16,style:.continuous))
                    .accessibilityHidden(true)
                Text("OpenEmployee™").font(.system(.largeTitle, design:.rounded, weight:.bold))
                    .foregroundStyle(forest).accessibilityAddTraits(.isHeader)
                if model.busy { ProgressView("Opening Work Desk…") }
                else if let attempt = model.pairing {
                    Text("Check this code in your browser before connecting.")
                    Text(attempt.challenge.prefix(8).uppercased()).font(.largeTitle.bold().monospaced())
                    Text(attempt.server.absoluteString).foregroundStyle(forest)
                    Button("Open secure sign-in",action:model.signIn)
                        .buttonStyle(.borderedProminent).controlSize(.large).keyboardShortcut(.defaultAction)
                    Button("Use another server",action:model.cancel)
                } else {
                    Text("Sign in to your company’s Work Desk.").font(.title3.weight(.medium))
                    TextField("Server address",text:$address,prompt:Text("https://work.example.com"))
                        .keyboardType(.URL).textContentType(.URL)
                        .textInputAutocapitalization(.never).autocorrectionDisabled().focused($focused)
                        .textFieldStyle(.roundedBorder).submitLabel(.go).onSubmit(prepare)
                        .accessibilityLabel("Server address")
                    Button(action:prepare) { Text("Continue").frame(maxWidth:.infinity) }
                        .controlSize(.large).buttonStyle(.borderedProminent)
                        .keyboardShortcut(.defaultAction).disabled(address.isEmpty)
                }
                if !model.message.isEmpty { Text(model.message).foregroundStyle(.red) }
            }
            .frame(maxWidth:480,alignment:.leading).padding(32)
        }
        .defaultScrollAnchor(.center)
        .frame(maxWidth:.infinity)
        .background(LinearGradient(colors:[mint.opacity(0.34),paper],startPoint:.topLeading,endPoint:.bottomTrailing)
            .ignoresSafeArea())
    }
}

private struct ComposeTarget: Identifiable {
    let id = UUID()
    var person: Employee?
}

private struct ConfirmationBar<Buttons: View>: View {
    @Environment(\.dynamicTypeSize) private var textSize
    @ViewBuilder var buttons: () -> Buttons

    var body: some View {
        let layout = textSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(spacing:8))
            : AnyLayout(HStackLayout(spacing:12))
        layout { buttons() }
            .padding(.horizontal,18).padding(.vertical,10).background(.white)
    }
}

private struct Desk: View {
    @ObservedObject var model: OperatorModel
    @Environment(\.horizontalSizeClass) private var width
    @Environment(\.dynamicTypeSize) private var textSize
    @State private var query = ""
    @State private var decision: Action?
    @State private var compose: ComposeTarget?

    // Even a full-width tablet leaves too little room for three columns at AX sizes.
    private var split: Bool { width == .regular && !textSize.isAccessibilitySize }

    var body: some View {
        Group {
            if split {
                NavigationSplitView {
                    List {
                        Text(model.company).font(.title2.bold()).foregroundStyle(forest)
                            .accessibilityAddTraits(.isHeader)
                        ForEach(SectionID.allCases) { section in
                            Button { model.select(section) } label: {
                                Label(section.rawValue,systemImage:section.symbol)
                                    .font(.headline).frame(maxWidth:.infinity,alignment:.leading)
                                    .padding(.vertical,8)
                            }
                            .accessibilityIdentifier("tab-" + section.rawValue)
                            .listRowBackground(section == model.tab ? mint : Color.clear)
                            .accessibilityAddTraits(section == model.tab ? .isSelected : [])
                        }
                    }.navigationTitle("Work Desk")
                } content: { feed } detail: {
                    if let detail = model.detail { panel(detail) }
                    else { ContentUnavailableView("Select an item",systemImage:model.tab.symbol) }
                }.navigationSplitViewStyle(.balanced)
            } else {
                // Reserve the tab bar's own space. A second safeAreaInset can
                // overlap the action bar inside a pushed navigation destination.
                VStack(spacing:0) {
                    NavigationStack {
                        feed.navigationDestination(isPresented:Binding(get:{ model.detail != nil },
                            set:{ if !$0 { model.closeDetail() } })) {
                            if let detail = model.detail { panel(detail) }
                        }
                    }
                    phoneSections.fixedSize(horizontal:false,vertical:true)
                }
            }
        }
        .onChange(of:model.tab) { _,_ in decision = nil; compose = nil }
        .onChange(of:model.offline) { _,offline in
            if offline { query = ""; decision = nil; compose = nil }
        }
        .sheet(item:$compose) { target in
            AssignmentForm(model:model, preselected:target.person)
        }
        .sheet(item:$decision) { action in
            if let detail = model.detail, detail.actions.contains(where:{ $0.id == action.id }) {
                decisionSheet(action,detail)
            }
        }
        .onChange(of:model.detail?.actions.map(\.id)) { _,ids in
            if let active = decision, ids?.contains(active.id) != true { decision = nil }
        }
    }

    @ViewBuilder private var phoneSections: some View {
        if textSize.isAccessibilitySize {
            Menu {
                ForEach(SectionID.allCases) { section in
                    Button { model.select(section) } label: {
                        Label(section.rawValue,systemImage:section == model.tab ? "checkmark" : section.symbol)
                    }
                    .accessibilityIdentifier("tab-" + section.rawValue)
                }
            } label: {
                HStack {
                    Label(model.tab.rawValue,systemImage:model.tab.symbol)
                    Spacer()
                    Image(systemName:"chevron.up.chevron.down")
                }.font(.headline).padding().background(mint)
            }.accessibilityLabel("Select section, " + model.tab.rawValue)
        } else {
            phoneTabBar
        }
    }

    private var phoneTabBar: some View {
        HStack(spacing:0) {
            ForEach(SectionID.allCases) { section in
                let selected = model.tab == section
                Button { model.select(section) } label: {
                    VStack(spacing:4) {
                        Image(systemName:section.symbol)
                            .font(.system(size:19,weight:selected ? .semibold : .regular))
                            .frame(width:48,height:29)
                            .background(selected ? mint.opacity(0.8) : .clear,in:Capsule())
                        Text(section.rawValue).font(.caption2.weight(.semibold))
                            .lineLimit(1).minimumScaleFactor(0.8)
                    }
                    .frame(maxWidth:.infinity,minHeight:52)
                    .foregroundStyle(selected ? forest : Color.secondary)
                    .contentShape(Rectangle())
                }
                .accessibilityLabel(section.rawValue)
                .accessibilityIdentifier("tab-" + section.rawValue)
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
        }
        .padding(.horizontal,4).padding(.vertical,6)
        .background(.white).overlay(alignment:.top) { Divider() }
    }

    @ViewBuilder private var connectivity: some View {
        if model.offline || model.uncertain {
            HStack(alignment:.firstTextBaseline) {
                Label(model.uncertain ? "Check the latest result before acting again. Nothing will be resent."
                      : model.offlineText,systemImage:model.offline ? "wifi.slash" : "exclamationmark.circle")
                    .font(.callout)
                Spacer()
                Button("Refresh",action:model.refresh).disabled(model.busy)
            }.padding().background(Color.orange.opacity(0.15))
        }
    }

    @ViewBuilder private var confirmation: some View {
        if let notice = model.notice {
            HStack(spacing:12) {
                Image(systemName:notice.warning ? "exclamationmark.circle" : "checkmark.circle.fill")
                    .accessibilityHidden(true)
                Text(notice.text).font(.callout.weight(.medium))
                    .frame(maxWidth:.infinity,alignment:.leading)
                Button(action:model.dismissNotice) { Image(systemName:"xmark").frame(width:44,height:44) }
                    .accessibilityLabel("Dismiss message")
            }
            .padding(.horizontal).padding(.vertical,4)
            .foregroundStyle(forest)
            .background(notice.warning ? Color.orange.opacity(0.15) : mint.opacity(0.75),
                        in:RoundedRectangle(cornerRadius:14,style:.continuous))
            .padding(.horizontal,12).padding(.vertical,6)
            .id(notice.id)
            .transition(.opacity)
        }
    }

    private var feed: some View {
        VStack(spacing:0) {
            connectivity
            if model.tab == .search {
                HStack {
                    TextField("Search company knowledge",text:$query).submitLabel(.search)
                        .onSubmit { model.search(query) }.autocorrectionDisabled()
                    Button { model.search(query) } label: { Label("Search",systemImage:"magnifyingglass") }
                        .labelStyle(.iconOnly).disabled(query.isEmpty)
                }.padding().disabled(model.busy || model.offline)
            }
            List {
                if model.tab == .work && !model.offline && !model.busy {
                    if model.unconfirmedAssignment != nil {
                        Section("Check your last assignment") {
                            Text(model.assignmentNotFound
                                 ? "No matching task yet. Check Work before creating another. The original request may still arrive."
                                 : "The connection closed before we could confirm this task. Nothing will be resent.")
                            Button("Check again",action:model.refresh)
                            if model.assignmentNotFound {
                                Button("I checked Work",action:model.finishCheckingAssignment)
                                    .disabled(!model.canWrite)
                            }
                        }
                    } else if let id = model.lastAssignment,
                              !model.entries.contains(where:{ $0.reference == id }) {
                        Button {
                            model.inspect(Item(kind:"task",reference:id,title:"Last assignment",subtitle:""))
                        } label: {
                            Label("Open last assignment",systemImage:"arrow.up.right.square")
                        }
                    }
                }
                if model.tab == .work && !model.offline && !model.assignees.isEmpty {
                    Section {
                        Button { compose = ComposeTarget() } label: {
                            HStack(spacing:12) {
                                Image(systemName:"plus.circle.fill").font(.title2).foregroundStyle(mint)
                                Text("New task").font(.headline)
                                Spacer()
                            }.foregroundStyle(.white).padding(.vertical,7).contentShape(Rectangle())
                        }
                        .accessibilityLabel("New task").accessibilityIdentifier("new-task")
                        .listRowBackground(forest).disabled(!model.canAssign)
                    }
                }
                if model.tab == .people && !model.offline {
                    let groups = Dictionary(grouping:model.entries,by: \.kind)
                    if let people = groups["employee"] {
                        Section("Employees") { ForEach(people) { row($0) } }
                    }
                    if let commitments = groups["commitment"] {
                        Section("Commitments") { ForEach(commitments) { row($0) } }
                    }
                } else if model.tab == .work && !model.offline && !model.entries.isEmpty {
                    Section("Assignments") {
                        ForEach(model.entries) { item in row(item) }
                    }
                } else {
                    ForEach(Array(model.entries.enumerated()),id:\.offset) { _,item in row(item) }
                }
                if !model.busy && model.entries.isEmpty {
                    ContentUnavailableView(emptyTitle,systemImage:model.tab.symbol)
                        .listRowBackground(Color.clear)
                }
                if model.hasMore { Button("Load more",action:model.more).disabled(model.busy) }
            }
            .scrollContentBackground(.hidden)
            .background(LinearGradient(colors:[mint.opacity(0.12),paper],startPoint:.top,endPoint:.center))
            .refreshable { model.refresh() }
            // A disappearing notice must not move the next task under a tap.
            confirmation
        }
        .overlay(alignment:.top) {
            if model.busy {
                ProgressView().progressViewStyle(.linear).accessibilityLabel("Updating")
                    .allowsHitTesting(false)
            }
        }
        .navigationTitle(model.tab.rawValue)
        .toolbar {
            ToolbarItem(placement:.topBarTrailing) {
                Button(action:model.refresh) { Label("Refresh",systemImage:"arrow.clockwise") }
                    .keyboardShortcut("r").disabled(model.busy)
            }
            ToolbarItem(placement:.topBarTrailing) {
                Menu {
                    Text(model.company)
                    #if MOBILE_PUSH
                    if !model.alertStatus.isEmpty { Text(model.alertStatus) }
                    Button("Enable private alerts") { Task { await model.requestAlerts() } }.disabled(model.offline)
                    #endif
                    Button("Disconnect",role:.destructive,action:model.disconnect)
                } label: { Label("Account",systemImage:"person.crop.circle") }.disabled(model.busy)
            }
        }
    }

    private var emptyTitle: String {
        if model.offline { return "Reconnect to check" }
        switch model.tab {
        case .work: return "No tasks yet"
        case .reviews: return "Nothing waiting for review"
        case .teams: return "No team runs"
        case .people: return "No employees or commitments"
        case .search: return query.isEmpty ? "Search company knowledge" : "No matching records"
        }
    }

    private func row(_ item: Item) -> some View {
        let unavailable = model.unavailable.contains(item.id)
        let employee = model.employees.first(where: { $0.id == item.employeeID })
        return Button { model.inspect(item) } label: {
            HStack(spacing:12) {
                // At accessibility sizes, give the actual task and employee names
                // the width normally reserved for the decorative icons.
                if !textSize.isAccessibilitySize && item.kind == "employee" {
                    Text(String(item.title.prefix(1)).uppercased())
                        .font(.system(.title3,design:.rounded,weight:.semibold)).foregroundStyle(forest)
                        .frame(width:42,height:42).background(mint.opacity(0.47),in:Circle())
                        .accessibilityHidden(true)
                } else if !textSize.isAccessibilitySize && item.kind == "task" {
                    let pending = item.subtitle == "Waiting Approval" || item.subtitle == "Approve"
                    Image(systemName:unavailable ? "lock" : pending ? "clock" : "doc.text")
                        .font(.title3).foregroundStyle(pending ? Color.brown : forest)
                        .frame(width:38,height:38)
                        .background(pending ? Color.orange.opacity(0.16) : forest.opacity(0.07),in:Circle())
                        .accessibilityHidden(true)
                }
                VStack(alignment:.leading,spacing:5) {
                    Text(item.title).font(.headline).foregroundStyle(.primary)
                        .fixedSize(horizontal:false,vertical:true)
                    if unavailable {
                        if textSize.isAccessibilitySize {
                            Text("Unavailable. Refresh to check again.")
                                .font(.subheadline).foregroundStyle(.secondary)
                        } else {
                            Label("Unavailable. Refresh to check again.",systemImage:"lock")
                                .font(.subheadline).foregroundStyle(.secondary)
                        }
                    } else {
                        let parts = [employee?.name,item.subtitle].compactMap { $0 }.filter { !$0.isEmpty }
                        Text(parts.joined(separator:textSize.isAccessibilitySize ? "\n" : " · "))
                            .font(.subheadline).foregroundStyle(forest).fixedSize(horizontal:false,vertical:true)
                        if !item.meta.isEmpty { Text(item.meta).font(.caption).foregroundStyle(.secondary) }
                    }
                }.frame(maxWidth:.infinity,alignment:.leading)
                if !textSize.isAccessibilitySize && !model.offline && !unavailable {
                    Image(systemName:"chevron.right").font(.caption.bold()).foregroundStyle(.tertiary)
                        .accessibilityHidden(true)
                }
            }
            .padding(.vertical,7).contentShape(Rectangle()).accessibilityElement(children:.combine)
        }.buttonStyle(.plain).disabled(model.offline || model.busy || unavailable)
    }

    private func facts(_ fields: [(String,String)]) -> some View {
        VStack(alignment:.leading,spacing:16) {
            ForEach(Array(fields.enumerated()),id:\.offset) { _,fact in
                VStack(alignment:.leading,spacing:4) {
                    Text(verbatim:fact.0).font(.subheadline.weight(.semibold)).foregroundStyle(forest)
                    Text(verbatim:fact.1).font(.body).textSelection(.enabled)
                }
            }
        }.frame(maxWidth:.infinity,alignment:.leading)
    }

    @ViewBuilder private func review(_ detail: Detail) -> some View {
        if let change = detail.change {
            VStack(alignment:.leading,spacing:14) {
                Label("Proposed change",systemImage:"arrow.triangle.branch")
                    .font(.subheadline.weight(.semibold)).foregroundStyle(forest)
                Text(verbatim:change.operation).font(.title3.bold())
                facts([("Destination",change.destination),("Connection",change.connection)])
                if !change.values.isEmpty {
                    Divider()
                    facts(change.values)
                }
                DisclosureGroup("Technical details") {
                    Text(verbatim:change.exact).font(.system(.footnote,design:.monospaced))
                        .frame(maxWidth:.infinity,alignment:.leading).textSelection(.enabled)
                }.font(.subheadline.weight(.medium))
            }
            .padding(18).frame(maxWidth:.infinity,alignment:.leading)
            .background(forest.opacity(0.055),in:RoundedRectangle(cornerRadius:18,style:.continuous))
        }
    }

    @ViewBuilder private func identity(_ detail: Detail) -> some View {
        if let owner = model.employees.first(where:{ $0.id == detail.assigneeID }) {
            Label(owner.name + " · " + owner.role,systemImage:"person.crop.circle")
                .font(.subheadline.weight(.medium)).foregroundStyle(forest)
        } else if !detail.assigneeID.isEmpty {
            facts([("Assigned employee",detail.assigneeID)])
        }
    }

    private func decisionSheet(_ action: Action, _ detail: Detail) -> some View {
        ScrollView {
            VStack(alignment:.leading,spacing:16) {
                Text(action.title + "?").font(.title.bold()).foregroundStyle(forest)
                    .accessibilityAddTraits(.isHeader)
                Text(verbatim:detail.title).font(.headline)
                identity(detail)
                switch action.request.text("action") {
                case "approve", "reject":
                    review(detail)
                    Text(action.destructive ? "This proposal will be rejected." :
                        "Approval allows this change. Check the receipt afterward to verify the result.")
                case "pause_employee":
                    Text("Pause new work and interrupt active work. Completed actions won’t be undone.")
                case "resume_employee":
                    Text("Allow this employee to take work again under the current permissions and budget.")
                case "emergency_stop":
                    Text("Stop this team run and its active workers. Completed actions won’t be undone.")
                default:
                    facts(detail.facts)
                }
            }
            .padding(22).frame(maxWidth:.infinity,alignment:.leading)
        }
        .safeAreaInset(edge:.bottom,spacing:0) {
            ConfirmationBar {
                Button(role:.cancel) { decision = nil } label: {
                    Text("Cancel").frame(maxWidth:.infinity,minHeight:46).contentShape(Rectangle())
                }.keyboardShortcut(.cancelAction)
                Button {
                    decision = nil
                    Task { await model.confirm(action) }
                } label: { Text("Confirm").frame(maxWidth:.infinity) }
                .buttonStyle(.borderedProminent).controlSize(.large)
                .tint(action.destructive ? Color.red : forest)
                .disabled(!model.canWrite)
            }
        }
        .presentationBackground(.white)
        .presentationDragIndicator(.visible)
    }

    @ViewBuilder private func actions(_ detail: Detail) -> some View {
        if !detail.actions.isEmpty {
            ViewThatFits(in:.horizontal) {
                HStack(spacing:12) { actionButtons(detail) }
                VStack(spacing:10) { actionButtons(detail) }
            }
            .frame(maxWidth:680).padding(.horizontal,18).padding(.vertical,10)
            .frame(maxWidth:.infinity).background(.white).overlay(alignment:.top) { Divider() }
        }
    }

    private func actionButtons(_ detail: Detail) -> some View {
        ForEach(detail.actions) { action in
            Button { decision = action } label: {
                Text(action.title).font(.headline).fixedSize(horizontal:false,vertical:true)
                    .padding(.horizontal,8).frame(maxWidth:.infinity,minHeight:48)
                    .foregroundStyle(action.destructive ? Color(red:0.65,green:0.13,blue:0.1) : .white)
                    .background(action.destructive ? Color.red.opacity(0.08) : forest,in:Capsule())
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain).disabled(!model.canWrite)
        }
    }

    private func panel(_ detail: Detail) -> some View {
        ScrollView {
            VStack(alignment:.leading,spacing:18) {
                Text(detail.title).font(.title.bold()).foregroundStyle(forest).accessibilityAddTraits(.isHeader)
                identity(detail)
                if let person = detail.employee, model.assignees.contains(person) {
                    Button { compose = ComposeTarget(person:person) } label: {
                        Label("Assign task",systemImage:"plus").frame(maxWidth:.infinity)
                    }.buttonStyle(.borderedProminent).controlSize(.large).disabled(!model.canAssign)
                }
                review(detail)
                facts(detail.facts)
                if !detail.tasks.isEmpty {
                    Divider()
                    Text("Assigned work").font(.headline).accessibilityAddTraits(.isHeader)
                    ForEach(detail.tasks) { row($0) }
                }
            }.frame(maxWidth:680,alignment:.leading).padding(22)
        }.navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(!split)
        .toolbar {
            if !split {
                ToolbarItem(placement:.topBarLeading) {
                    Button(action:model.closeDetail) {
                        Label("Back to " + model.tab.rawValue,systemImage:"chevron.left")
                            .labelStyle(.titleAndIcon)
                    }.keyboardShortcut(.cancelAction)
                }
            }
        }
        .safeAreaInset(edge:.bottom,spacing:0) { actions(detail) }
    }
}

private struct AssignmentForm: View {
    @ObservedObject var model: OperatorModel
    let preselected: Employee?
    @Environment(\.dismiss) private var dismiss
    @State private var employeeID = ""
    @State private var title = ""
    @State private var instructions = ""
    @State private var draft: Assignment?
    @State private var canceled = false

    private var employee: Employee? { model.assignees.first { $0.id == employeeID } }
    private var assignment: Assignment? {
        Assignment(employee:employee,title:title,instructions:instructions)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Assign to") {
                    Picker("Employee",selection:$employeeID) {
                        Text("Choose employee").tag("")
                        ForEach(model.assignees) { person in
                            Text(person.name + " · " + person.role).tag(person.id)
                        }
                    }.pickerStyle(.menu)
                }
                Section("Task") {
                    TextField("Task title",text:$title,axis:.vertical).lineLimit(1...3)
                        .accessibilityIdentifier("task-title")
                    TextField("Instructions",text:$instructions,axis:.vertical).lineLimit(4...12)
                        .accessibilityIdentifier("task-instructions")
                }
                if title.utf8.count > 220 || instructions.utf8.count > 8192 {
                    Text("Shorten the title or instructions.").foregroundStyle(.red)
                }
                if canceled {
                    Text("Not assigned. Confirm with device unlock to send.").foregroundStyle(.secondary)
                }
                Section {
                    Button { draft = assignment } label: {
                        Label("Review assignment",systemImage:"arrow.right.circle").frame(maxWidth:.infinity)
                    }.disabled(!model.canAssign || assignment == nil)
                } footer: {
                    Text("The employee’s current permissions, budget and approval rules apply.")
                }
            }
            .navigationTitle("New task")
            .navigationBarTitleDisplayMode(.inline)
            .scrollDismissesKeyboard(.interactively)
            .toolbar {
                ToolbarItem(placement:.cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(model.confirming)
                }
            }
            .onAppear { employeeID = preselected?.id ?? (model.assignees.count == 1 ? model.assignees[0].id : "") }
            .sheet(item:$draft) { confirmed in
                ScrollView {
                    VStack(alignment:.leading,spacing:16) {
                        Text("Assign task?").font(.title.bold()).foregroundStyle(forest)
                        Label(confirmed.employee.name + " · " + confirmed.employee.role,systemImage:"person.crop.circle")
                        Divider()
                        Text(verbatim:confirmed.title).font(.headline)
                        Text(verbatim:confirmed.instructions)
                    }.frame(maxWidth:.infinity,alignment:.leading).padding(24)
                }
                .safeAreaInset(edge:.bottom,spacing:0) {
                    ConfirmationBar {
                        Button { draft = nil } label: {
                            Text("Keep editing").frame(maxWidth:.infinity,minHeight:48).contentShape(Rectangle())
                        }.disabled(model.confirming)
                        Button {
                            Task {
                                if await model.assign(confirmed) {
                                    draft = nil
                                    dismiss()
                                } else {
                                    draft = nil
                                    canceled = true
                                }
                            }
                        } label: { Text("Assign").frame(maxWidth:.infinity) }
                        .buttonStyle(.borderedProminent).controlSize(.large)
                        .disabled(!model.canAssign)
                    }
                }
                .presentationBackground(.white).presentationDragIndicator(.visible)
                .interactiveDismissDisabled(model.confirming)
            }
        }.interactiveDismissDisabled(model.confirming)
    }
}
