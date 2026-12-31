package app.openemployee.mobile

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.io.IOException
import java.time.Instant
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

internal class OperatorModel(private val transport: MobileApi = MobileApi()) : ViewModel() {
    var tab by mutableStateOf(Tab.Work)
        private set
    var entries by mutableStateOf<List<Entry>>(emptyList())
        private set
    var detail by mutableStateOf<Detail?>(null)
        private set
    var company by mutableStateOf("")
        private set
    var pairing by mutableStateOf<Pairing?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var offline by mutableStateOf(false)
        private set
    val offlineStatus: String get() = if (uncertain || pendingAssignment != null)
        "Offline. Reconnect to check the result. Nothing will be sent again."
        else "Offline. Last updated $lastUpdate."
    var message by mutableStateOf("")
        private set
    var messageError by mutableStateOf(false)
        private set
    var messageTarget by mutableStateOf<Target?>(null)
        private set
    var assignment by mutableStateOf<Assignment?>(null)
        private set
    var assignable by mutableStateOf<List<Employee>>(emptyList())
        private set
    var pendingAssignment by mutableStateOf<PendingAssignment?>(null)
        private set
    var assignmentNotFound by mutableStateOf(false)
        private set
    var assignedTask by mutableStateOf<Target?>(null)
        private set
    val canAct get() = connected && !offline && !busy && !uncertain
    val canAssign get() = canAct && pendingAssignment == null && assignable.isNotEmpty()
    var connected by mutableStateOf(false)
        private set
    var hasMore by mutableStateOf(false)
        private set
    private var taskCursor: String? = null
    private var session: Session? = null
    private var page = JSONObject()
    private var results = JSONObject()
    private var expiry: Job? = null
    private var requestVersion = 0
    private var screenVersion = 0
    private var noticeTimer: Job? = null
    private var prepared: Decision? = null
    private var alertScreen = 0
    private var pendingLink: Target? = null
    private var lastUpdate = ""
    private var uncertain by mutableStateOf(false)
    private var subscribed = false
    private var alertPermission: Session? = null
    private var alertAttempt = 0L
    private var cache = emptyMap<Tab,List<Entry>>()

    fun dismissNotice() {
        noticeTimer?.cancel()
        message = ""
        messageError = false
        messageTarget = null
    }

    private fun notice(text: String, error: Boolean = false, target: Target? = null) {
        dismissNotice()
        message = text
        messageError = error
        messageTarget = target
        if (!error) noticeTimer = viewModelScope.launch {
            delay(5000)
            dismissNotice()
        }
    }

    private fun changeScreen() {
        screenVersion++
        dismissNotice()
        detail = null
        assignment = null
        prepared = null
    }

    init {
        viewModelScope.launch {
            PrivateAlerts.changes.collect { token -> if (subscribed) subscribe(token) }
        }
    }

    fun start(server:String) {
        if (busy || connected) return
        pairing = runCatching { Pairing(origin(server)) }.getOrNull()
        message = if (pairing == null) "Use your company HTTPS address without a path." else ""
    }

    fun cancelPairing() {
        pairing = null
        message = ""
    }

    fun open(url:String) {
        val target = Target.parse(url)
        if (target != null) {
            if (!connected || busy || offline) pendingLink = target else viewTask(target)
            return
        }
        val attempt = pairing ?: return
        val code = attempt.code(url) ?: return
        if (busy || connected) return
        pairing = null
        launch {
            val current = withContext(Dispatchers.IO) { transport.exchange(attempt,code) }
            if (!current.active()) throw Refused(401)
            session = current
            expiry = viewModelScope.launch {
                delay((current.expires * 1000 - System.currentTimeMillis()).coerceAtLeast(1))
                if (session === current) end("This sign-in expired. Connect again.")
            }
            reload(current)
        }
    }

    private fun launch(scope: String = "desk", action: suspend () -> Unit) {
        if (busy) return
        val generation = ++requestVersion
        val screen = screenVersion
        busy = true
        dismissNotice()
        viewModelScope.launch {
            try {
                action()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error:Exception) {
                if (requestVersion != generation) return@launch
                if (error is Refused && error.status == 401) {
                    end("Access ended. Connect again.")
                } else if (!connected) {
                    end("Could not connect. Start a new sign-in.")
                } else if (error is IOException) {
                    goOffline()
                } else {
                    val status = (error as? Refused)?.status
                    if (scope != "alerts" && status in listOf(403,404,409)) {
                        // A revoked item must not erase unrelated work or leave stale grants.
                        clearViews()
                        if (scope != "desk") {
                            try {
                                reload(session ?: return@launch)
                            } catch (cancelled: CancellationException) {
                                throw cancelled
                            } catch (refresh: Exception) {
                                if (generation != requestVersion) return@launch
                                if (refresh is Refused && refresh.status == 401) {
                                    end("Access ended. Connect again.")
                                    return@launch
                                }
                                if (refresh is IOException) {
                                    goOffline()
                                    return@launch
                                }
                            }
                        }
                    }
                    if (screen != screenVersion) return@launch
                    notice(when {
                        scope == "alerts" && status == 403 -> "Access changed. Ask your administrator about private alerts."
                        status == 403 -> "Access changed. Ask your administrator to check your permissions."
                        status == 404 -> "This item is no longer available. Choose another item."
                        status == 409 -> "This item changed. Open it again and review the latest version."
                        status in listOf(400, 413, 422) -> "Check the details in Work Desk before trying again."
                        uncertain || (scope == "write" && pendingAssignment != null) ->
                            "The request was not confirmed. Refresh and check the result."
                        else -> "Could not open this view. Refresh to try again."
                    }, error = true)
                }
            } finally {
                if (requestVersion == generation) {
                    busy = false
                    if (connected && !offline && pendingLink != null) {
                        val destination = pendingLink!!
                        pendingLink = null
                        viewTask(destination)
                    }
                }
            }
        }
    }

    private fun goOffline(confirmed: String? = null) {
        offline = true
        detail = null
        assignment = null
        prepared = null
        assignable = emptyList()
        hasMore = false
        page = JSONObject()
        results = JSONObject()
        entries = cached()
        // Connection state survives navigation. A receipt belongs to one screen.
        dismissNotice()
        if (confirmed != null) notice(confirmed)
    }

    private suspend fun call(current: Session, command: JSONObject): JSONObject {
        val result = withContext(Dispatchers.IO) { transport.call(current,command) }
        if (session !== current || !current.active()) throw Refused(401)
        return result
    }

    private suspend fun reload(current:Session) {
        val fresh = call(current,request("desk"))
        require(fresh.getString("api_version") == "v1")
        dismissNotice()
        company = fresh.getJSONObject("session").getString("company")
        page = fresh
        taskCursor = fresh.rows("tasks").takeIf { it.size == 50 }?.last()?.getString("id")
        lastUpdate = Instant.now().toString().localTime()
        cache = redacted(page,lastUpdate)
        connected = true
        offline = false
        results = JSONObject()
        detail = null
        assignment = null
        prepared = null
        assignable = fresh.rows("employees").map(::employee).filter { it.assignmentRevision != null }
        renderSection()
    }

    fun refresh() {
        val current = session ?: return
        if (busy) return
        changeScreen()
        val screen = screenVersion
        launch {
            reload(current)
            val pending = pendingAssignment
            if (pending != null) {
                assignmentNotFound = false
                val status = try {
                    call(current,request("assignment_status", "request_id" to pending.requestId))
                } catch (error: Refused) {
                    if (error.status !in listOf(403, 404, 409)) throw error
                    // Desk access was just checked. Only this assignment is unavailable.
                    if (screen == screenVersion) {
                        notice("Cannot check this assignment. Verify it in Work Desk before assigning more work.", true)
                    }
                    return@launch
                }
                val task = status.optJSONObject("task")
                if (task != null) {
                    val target = pending.target(task)
                    assignedTask = target
                    pendingAssignment = null
                    if (screen == screenVersion) notice("Task assignment confirmed.", target = target)
                } else {
                    require(status.has("task") && status.isNull("task"))
                    assignmentNotFound = true
                }
            } else if (uncertain && screen == screenVersion) {
                notice("Updated. Review the latest result before acting again.")
            }
            uncertain = false
        }
    }

    fun acknowledgeMissingAssignment() {
        if (!assignmentNotFound || !canAct || tab != Tab.Work) return
        assignmentNotFound = false
        pendingAssignment = null
        dismissNotice()
    }

    // No task names, commands, knowledge, or approvals survive an offline transition.
    private fun cached():List<Entry> = cache[tab].orEmpty()

    fun select(section:Tab) {
        changeScreen()
        tab = section
        renderSection()
    }

    private fun renderSection() {
        hasMore = !offline && ((tab == Tab.Work && taskCursor != null) ||
            (tab == Tab.Reviews && page.text("next_review").isNotBlank()))
        entries = when {
            offline -> cached()
            tab == Tab.Search -> dashboard(results,tab)
            else -> dashboard(page,tab)
        }
    }

    fun loadMore() {
        val current = session ?: return
        if (!hasMore || busy || offline) return
        val section = tab
        val screen = screenVersion
        launch("page") {
            val key = if (section == Tab.Work) "tasks" else "reviews"
            val query = if (section == Tab.Work) request(key,"before" to requireNotNull(taskCursor))
                else request(key,"after" to page.getString("next_review"))
            val next = call(current,query)
            if (screen != screenVersion) return@launch
            val rows = next.rows(key)
            rows.forEach { page.getJSONArray(key).put(it) }
            if (section == Tab.Work) taskCursor = rows.takeIf { it.size == 50 }?.last()?.getString("id")
            else page.put("next_review",next.opt("next_review"))
            cache = redacted(page,lastUpdate)
            renderSection()
        }
    }

    fun closeDetail() { changeScreen() }

    fun search(query:String) {
        val current = session ?: return
        if (offline || query.isBlank() || busy) return
        changeScreen()
        val screen = screenVersion
        entries = emptyList()
        results = JSONObject()
        launch("search") {
            val data = call(current,request("search","query" to query.trim()))
            if (screen != screenVersion) return@launch
            results = data
            renderSection()
            if (entries.isEmpty()) notice("No accessible matches.")
        }
    }

    private suspend fun employeeDetail(current: Session, target: Target): Detail {
        val rows = page.getJSONArray("employees")
        val index = page.rows("employees").indexOfFirst { it.getString("id") == target.id }
        if (index < 0) throw Refused(404)
        val row = rows.getJSONObject(index)
        val response = if (row.opt("can_pause") is Boolean && row.opt("can_resume") is Boolean) {
            call(current, request("employee", "id" to target.id))
        } else {
            // Older installations offer display-only employee rows in the desk.
            reload(current)
            val person = page.rows("employees").firstOrNull { it.getString("id") == target.id } ?: throw Refused(404)
            return inspect(target, JSONObject().put("employee", person))
        }
        val result = inspect(target, response)
        rows.put(index, response.getJSONObject("employee"))
        // Keep a single instance of the freshly authorized employee and its action.
        assignable = page.rows("employees").mapIndexed { i, item ->
            if (i == index) requireNotNull(result.employee) else employee(item)
        }.filter { it.assignmentRevision != null }
        renderSection()
        return result
    }

    fun inspect(target:Target) {
        val current = session ?: return
        if (offline || busy) return
        changeScreen()
        val screen = screenVersion
        launch("item") {
            if (target.kind == "employee") {
                val fresh = employeeDetail(current, target)
                if (screen == screenVersion) detail = fresh
                return@launch
            }
            val response = when (target.kind) {
                "swarm","commitment" -> {
                    reload(current)
                    val key = if (target.kind == "swarm") "swarms" else "commitments"
                    page.rows(key).firstOrNull { it.getString("id") == target.id } ?: throw Refused(404)
                }
                else -> call(current,request(target.kind,"id" to target.id))
            }
            if (screen == screenVersion) detail = inspect(target, response, page.rows("employees"))
        }
    }

    fun newTask(person: Employee? = null) {
        if (!canAssign || (person != null && person !in assignable)) return
        changeScreen()
        assignment = Assignment(person ?: assignable.singleOrNull())
    }

    fun editTask(value: Assignment) {
        if (value.requestId != assignment?.requestId || !canAssign ||
            (value.assignee != null && value.assignee !in assignable)) return
        prepared = null
        assignment = value
    }

    fun reviewTask(): Decision? {
        val draft = assignment ?: return null
        if (!canAssign || draft.problem != null || draft.assignee !in assignable) return null
        return draft.review().also { prepared = it }
    }

    fun viewTask(target: Target) {
        if (busy || offline || target.kind != "task") return
        select(Tab.Work)
        inspect(target)
    }

    fun perform(command:Decision) {
        val current = session ?: return
        if (offline || busy || uncertain || !current.active()) return
        val kind = command.body.getString("action")
        if (kind == "assign_task") {
            if (prepared !== command || !canAssign || assignment?.assignee !in assignable) return
        } else if (detail?.commands?.none { it === command } != false) return
        val screen = screenVersion
        prepared = null
        assignment = null
        detail = null
        launch("write") {
            val assignmentRequest = if (kind == "assign_task")
                PendingAssignment(command.body.getString("request_id"), command.body.getString("seat_id"))
            else null
            val target = try {
                val receipt = call(current, command.body)
                if (assignmentRequest != null) {
                    assignmentRequest.target(receipt.getJSONObject("task")).also { assignedTask = it }
                } else {
                    require(command.confirmedBy(receipt))
                    null
                }
            } catch (error: Exception) {
                if (session === current && error !is CancellationException &&
                    !(error is Refused && error.status in listOf(400,401,403,404,409,422))) {
                    if (assignmentRequest != null) pendingAssignment = assignmentRequest
                    else uncertain = true
                }
                throw error
            }
            val text = when (kind) {
                "assign_task" -> "Task assigned."
                "pause_employee" -> "Employee paused."
                "resume_employee" -> "Employee resumed."
                else -> "Decision recorded."
            }
            // The receipt is conclusive, even when refreshing the desk fails.
            try {
                reload(current)
                if (screen != screenVersion) return@launch
                if (kind == "pause_employee" || kind == "resume_employee") {
                    val fresh = employeeDetail(current, Target("employee", command.body.getString("id")))
                    if (screen != screenVersion) return@launch
                    detail = fresh
                }
                notice(text, target = target)
            } catch (error: Exception) {
                if (error is CancellationException || session !== current || error is Refused && error.status == 401)
                    throw error
                if (error is IOException) {
                    goOffline(if (screen == screenVersion) text else null)
                } else {
                    clearViews()
                    if (screen == screenVersion) notice("$text Refresh to see the latest work.", true)
                }
            }
        }
    }

    fun beginAlerts():Boolean {
        val current = session ?: return false
        if (!connected || busy || offline || !current.active() || alertPermission != null) return false
        subscribed = false
        alertAttempt++
        alertScreen = screenVersion
        alertPermission = current
        return true
    }

    fun alertPermissionResult(granted:Boolean, loadToken: ((String?) -> Unit) -> Unit) {
        val owner = alertPermission ?: return
        alertPermission = null
        if (owner !== session || !owner.active() || alertScreen != screenVersion) return
        if (!granted) {
            notice("Notifications are off. Allow them in Android settings to get private alerts.", true)
            return
        }
        val attempt = alertAttempt
        // Permission and Firebase can both return after disconnect or a new sign-in.
        loadToken { token ->
            if (attempt == alertAttempt && session === owner && owner.active() && alertScreen == screenVersion) {
                alertAttempt++
                if (token.isNullOrBlank() || offline || busy) {
                    notice("Could not register private alerts. Try again when connected.", true)
                } else {
                    subscribe(token)
                }
            }
        }
    }

    private fun subscribe(token:String) {
        val current = session ?: return
        // A replaced token no longer proves delivery. Never replay a failed
        // registration, or let a later refresh bypass a new permission check.
        subscribed = false
        if (offline || busy || token.isBlank()) {
            if (!uncertain && !offline) notice("Could not register private alerts. Try again when connected.", true)
            return
        }
        val screen = screenVersion
        launch("alerts") {
            call(current,request("push","channel" to "fcm","token" to token))
            subscribed = true
            if (screen == screenVersion) notice("Private alerts registered for this session.")
        }
    }

    fun disconnect() {
        val current = session ?: return
        if (busy) return
        launch {
            try { call(current,request("disconnect")) }
            finally { end("") }
        }
    }

    private fun clearViews() {
        assignable = emptyList()
        assignment = null
        prepared = null
        cache = emptyMap()
        taskCursor = null
        hasMore = false
        page = JSONObject()
        results = JSONObject()
        entries = emptyList()
        detail = null
    }

    private fun end(notice:String) {
        screenVersion++
        dismissNotice()
        requestVersion++
        clearViews()
        expiry?.cancel()
        session = null
        pendingLink = null
        tab = Tab.Work
        connected = false
        busy = false
        offline = false
        uncertain = false
        pendingAssignment = null
        assignmentNotFound = false
        assignedTask = null
        subscribed = false
        alertPermission = null
        alertAttempt++
        company = ""
        message = notice
        runCatching { transport.forget() }
    }
}
