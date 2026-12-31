package app.openemployee.mobile

import java.net.URI
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

internal fun JSONObject.rows(key: String): List<JSONObject> {
    val array = optJSONArray(key) ?: return emptyList()
    return (0 until array.length()).map { array.getJSONObject(it) }
}
internal fun JSONObject.text(key: String) = if (isNull(key)) "" else optString(key)
internal fun String.label() = replace('_', ' ').replaceFirstChar { it.uppercase() }
internal fun String.localTime() = runCatching {
    DateTimeFormatter.ofPattern("MMM d, HH:mm").withZone(ZoneId.systemDefault()).format(Instant.parse(this))
}.getOrDefault("")
internal fun request(action:String, vararg fields:Pair<String, Any>) =
    JSONObject().put("action",action).apply { fields.forEach { put(it.first,it.second) } }

internal enum class Tab(val label: String) {
    Work("Work"), Reviews("Reviews"), Teams("Teams"), Search("Search"), People("People")
}

internal data class Target(val kind: String, val id: String) {
    companion object {
        fun parse(value: String): Target? = runCatching {
            val link = URI(value)
            require(link.scheme == "openemployee" && link.rawAuthority in listOf("task","review") &&
                link.rawQuery == null && link.fragment == null && link.rawPath.length == 37)
            Target("task", UUID.fromString(link.rawPath.removePrefix("/")).toString())
        }.getOrNull()
    }
}

internal data class Entry(val target: Target, val title:String, val subtitle:String, val meta:String = "")
internal data class Detail(
    val heading: String,
    val fields: List<Pair<String, String>>,
    val commands: List<Decision> = emptyList(),
    val employee: Employee? = null,
    val tasks: List<Entry> = emptyList(),
    val approval: Approval? = null
)
internal class Decision(val title:String, body:JSONObject, val destructive:Boolean=false, val summary:String?=null) {
    // A delayed device unlock must submit exactly the command that was reviewed.
    private val payload = body.toString()
    val body: JSONObject get() = JSONObject(payload)
}

internal data class Approval(
    val employee: String, val seatId: String, val action: String, val capability: String,
    val target: String, val connection: String, val connectionId: String,
    val changes: List<Pair<String, String>>, val arguments: String,
    val taskId: String, val revision: Long, val proposalId: String, val digest: String,
    val receipts: List<String>
) {
    fun decision(approve: Boolean): Decision {
        val verb = if (approve) "approve" else "reject"
        return Decision(verb.label(), request(verb, "task" to taskId, "proposal" to proposalId,
            "revision" to revision, "digest" to digest), destructive = !approve)
    }
}

// Keep every value visible, including ordered lists, nulls and string/number differences.
private fun changeValue(value: Any): String = when (value) {
    is JSONObject -> if (value.length() == 0) "Empty object" else
        value.keys().asSequence().sorted().joinToString("\n", prefix = "Fields\n") { key ->
            JSONObject.quote(key) + ": " + changeValue(value.get(key)).replace("\n", "\n  ")
        }
    is JSONArray -> if (value.length() == 0) "Empty list" else
        (0 until value.length()).joinToString("\n", prefix = "List\n") { index ->
            "${index + 1}. " + changeValue(value.get(index)).replace("\n", "\n  ")
        }
    is String -> if (value.isBlank() || value.startsWith('"') || value != value.trim() || value.any { it.isISOControl() } ||
        value in setOf("true", "false", "null", "Empty list", "Empty object") || value.toDoubleOrNull() != null)
        JSONObject.quote(value) else value
    else -> value.toString()
}

private fun approval(task: JSONObject, review: JSONObject, employees: List<JSONObject>, body: JSONObject): Approval {
    val effect = review.getJSONObject("effect")
    val target = effect.getJSONObject("target")
    val capability = effect.getString("capability")
    val args = effect.getJSONObject("arguments")
    val keys = args.keys().asSequence().sorted().toList()
    val labels = keys.groupBy { it.label() }
    val seatId = task.getString("seat_id")
    val person = employees.singleOrNull { it.opt("id") == seatId }
    val name = person?.text("name").orEmpty()
    val who = when {
        name.isBlank() -> "Employee ID: $seatId"
        employees.count { it.text("name") == name } > 1 -> "$name · $seatId"
        else -> name
    }
    val action = when (capability) {
        "billing.reconcile" -> "Reconcile billing"
        "fixture.record.put" -> "Update a record"
        else -> capability.split('.').joinToString(" · ") { it.label() }
    }
    val connectionId = target.getString("connection")
    return Approval(who, seatId, action, capability, target.getString("resource"),
        review.text("connection_label").ifBlank { "Connection ending in " + connectionId.takeLast(8) }, connectionId,
        keys.map { key ->
            val label = key.label().takeIf { labels[it]?.size == 1 } ?: key
            label to changeValue(args.get(key))
        }, args.toString(2), task.getString("id"), task.getLong("revision"),
        review.getString("proposal_id"), review.getString("digest"), body.rows("receipts").map { it.getString("id") })
}

internal fun Decision.confirmedBy(receipt: JSONObject): Boolean = when (val action = body.getString("action")) {
    "approve" -> receipt.opt("approved") == true
    "reject" -> receipt.opt("rejected") == true
    "verify" -> receipt.opt("verified") == true
    "resume_handoff" -> receipt.opt("resumed") == true
    "emergency_stop" -> receipt.opt("stopped") == true
    "pause_employee", "resume_employee" -> receipt.optJSONObject("employee")?.let {
        it.opt("id") == body.getString("id") && it.opt("paused") == (action == "pause_employee")
    } == true
    else -> false
}

internal data class PendingAssignment(val requestId: String, val seatId: String) {
    fun target(task: JSONObject): Target {
        require(task.opt("seat_id") == seatId)
        val id = task.getString("id")
        require(UUID.fromString(id).toString() == id)
        return Target("task", id)
    }
}

internal data class Employee(
    val id: String, val name: String, val role: String, val mode: String, val status: String,
    val assignmentRevision: Long?, val control: Decision?
)

// Older servers provide display data only. Never infer a grant from a role or mode.
internal fun employee(row: JSONObject): Employee {
    val id = row.getString("id")
    val name = row.getString("name")
    val disabled = row.optBoolean("disabled")
    val paused = row.optBoolean("paused")
    val release = row.optBoolean("release_pending")
    val active = !disabled && !release
    fun revision(key: String): Long? = when (val value = row.opt(key)) {
        is Int -> value.toLong()
        is Long -> value
        else -> null
    }?.takeIf { it >= 0 }
    val state = when {
        disabled -> "Disabled"
        release -> "Release pending"
        paused -> "Paused"
        else -> "Active"
    }
    val assignment = revision("assignment_revision")?.takeIf {
        active && !paused && row.opt("can_assign") == true
    }
    val control = revision("control_revision")?.let { rev ->
        when {
            !active -> null
            paused && row.opt("can_resume") == true -> Decision("Resume employee",
                request("resume_employee", "id" to id, "revision" to rev),
                summary = "Allow $name to pick up work again under the current role and permissions.")
            !paused && row.opt("can_pause") == true -> Decision("Pause employee",
                request("pause_employee", "id" to id, "revision" to rev), true,
                "Pause $name. Check the status of work already in progress separately.")
            else -> null
        }
    }
    return Employee(id, name, row.text("role"), row.text("mode").label(), state, assignment, control)
}

internal data class Assignment(val assignee: Employee?, val title: String = "", val instructions: String = "",
                               val requestId: String = UUID.randomUUID().toString()) {
    private fun body(person: Employee) = request("assign_task", "seat_id" to person.id,
        "revision" to requireNotNull(person.assignmentRevision), "request_id" to requestId,
        "title" to title.trim(), "instructions" to instructions.trim())

    val problem: String? get() = when {
        assignee?.assignmentRevision == null -> "Choose an employee who can receive work."
        title.isBlank() -> "Add a title."
        title.trim().any { it.isISOControl() } -> "Remove control characters from the title."
        title.trim().toByteArray().size > 220 -> "Shorten the title to 220 UTF-8 bytes."
        instructions.isBlank() -> "Describe what needs to be done."
        '\u0000' in instructions -> "Remove null characters from the instructions."
        instructions.trim().toByteArray().size > 8192 -> "Shorten the instructions to 8,192 UTF-8 bytes."
        body(assignee).toString().toByteArray().size > 16 * 1024 -> "Shorten the instructions to fit this request."
        else -> null
    }

    fun review(): Decision {
        require(problem == null)
        val person = requireNotNull(assignee)
        return Decision("Assign task", body(person), summary =
            "To: " + person.name + " · " + person.role + "\n\n" + title.trim() + "\n\n" + instructions.trim())
    }
}
internal fun redacted(body: JSONObject, at: String): Map<Tab,List<Entry>> =
    Tab.entries.associateWith { section ->
        if (section == Tab.Search) emptyList()
        else dashboard(body,section).groupingBy { it.target.kind }.eachCount().map { (kind,count) ->
            Entry(Target("cached",kind),kind.label(),if(count == 1) "1 item at $at" else "$count items at $at")
        }
    }

internal fun dashboard(data:JSONObject, tab:Tab): List<Entry> = when(tab) {
    Tab.Work -> data.rows("tasks").map {
        Entry(Target("task", it.getString("id")), it.getString("title"), it.getString("state").label(), it.text("updated_at").localTime())
    }
    Tab.Reviews -> data.rows("reviews").map {
        Entry(Target("task", it.getString("task_id")), it.getString("title"), it.getString("kind").label(), it.text("due_at").localTime())
    } + data.rows("handoffs").map {
        Entry(Target("handoff",it.getString("id")),it.getString("title"), "Handoff · "+it.getString("status").label())
    } + data.rows("takeovers").map {
        Entry(Target("task",it.getString("task_id")),it.getString("title"),"Browser · "+it.getString("state").label(),it.text("expires_at").localTime())
    }
    Tab.Teams -> data.rows("swarms").map {
        Entry(Target("swarm",it.getString("id")),it.getString("title"),it.getString("owner")+" · "+it.getString("topology").label(),it.getString("status").label())
    }
    Tab.Search -> data.rows("hits").map {
        Entry(Target("citation",it.getString("citation_id")),it.getString("title"),it.getString("locator"))
    }
    Tab.People -> data.rows("employees").map(::employee).map {
        Entry(Target("employee",it.id),it.name,it.role, it.status + " · " + it.mode)
    } + data.rows("commitments").map {
        Entry(Target("commitment",it.getString("id")),it.getString("outcome"),"Commitment · "+it.getString("state").label(),it.text("due_at").localTime())
    }
}

internal fun inspect(target:Target, body:JSONObject, employees: List<JSONObject> = emptyList()):Detail {
    val lines = mutableListOf<Pair<String,String>>()
    var pending: Approval? = null
    fun line(label:String, value:String) { if(value.isNotBlank()) lines.add(label to value) }
    val actions=mutableListOf<Decision>()
    val title=when(target.kind){
        "task" -> {
            val task=body.getJSONObject("task")
            require(task.getString("id")==target.id)
            val revision=task.getLong("revision")
            line("State",task.getString("state").label())
            line("Instructions",body.text("instructions"))
            line("Waiting for",body.optJSONObject("wait")?.text("kind")?.label().orEmpty())
            body.optJSONObject("review")?.let { review ->
                require(review.getString("task_id")==target.id)
                if(review.getString("status")=="pending" && body.opt("can_review") == true){
                    val proposal = approval(task, review, employees, body)
                    pending = proposal
                    actions += proposal.decision(true)
                    actions += proposal.decision(false)
                } else line("Review","Open Work Desk to verify your device.")
            }
            body.rows("receipts").forEach { receipt ->
                val date = receipt.text("recorded_at").localTime()
                line(if(receipt.getBoolean("verified")) "Verified receipt" else "Unverified receipt",
                    if (pending == null) receipt.getString("id")+"\n"+date else date.ifEmpty { "Recorded" })
            }
            body.optJSONObject("outcome")?.let { outcome ->
                line(if(outcome.isNull("reviewed_by")) "Proposed outcome" else "Reviewed outcome",outcome.text("report"))
                if(body.optBoolean("can_review") && outcome.isNull("reviewed_by") &&
                    outcome.optJSONObject("check")?.text("status")=="ready")
                    actions+=Decision("Verify outcome",request("verify","task" to target.id,"revision" to revision))
            }
            line("Result",body.text("shared_result"))
            task.getString("title")
        }
        "swarm" -> {
            require(body.getString("id")==target.id)
            line("Accountable employee",body.text("owner"))
            line("Coordination",body.text("topology").label()+" · "+body.text("status").label())
            line("Usage",body.getInt("active_children").toString()+" active · USD "+
                body.getLong("spent_micros").toBigDecimal().movePointLeft(6).stripTrailingZeros().toPlainString())
            for (node in body.rows("nodes")){
                val dependencies=node.optJSONArray("depends_on")
                val waits=if(dependencies!=null && dependencies.length()>0) " · after "+(0 until dependencies.length()).joinToString { dependencies.getString(it) } else ""
                line(node.getString("title"),node.getString("state").label()+waits)
            }
            if(body.text("status") in listOf("queued","running","paused","canceling"))
                actions+=Decision("Emergency stop",request("emergency_stop","id" to target.id,"revision" to body.getLong("revision")),true)
            body.getString("title")
        }
        "citation" -> {
            val hit=body.getJSONObject("citation")
            require(hit.getString("citation_id")==target.id)
            line("Location",hit.text("locator"))
            line("Version",hit.text("source_revision"))
            line("Evidence",hit.getString("excerpt"))
            hit.getString("title")
        }
        "handoff" -> {
            require(body.getString("id")==target.id)
            line("Handoff",body.text("status").label())
            line("Instructions",body.text("instruction"))
            line("Expires",body.text("expires_at").localTime())
            if(body.optBoolean("can_resume"))actions+=Decision("Resume handoff",request("resume_handoff","id" to target.id))
            body.getString("title")
        }
        "employee" -> {
            val person = employee(body.getJSONObject("employee"))
            require(person.id == target.id)
            val tasks = body.rows("tasks").map {
                require(it.getString("seat_id") == person.id)
                Entry(Target("task", it.getString("id")), it.getString("title"),
                    it.getString("state").label(), it.text("updated_at").localTime())
            }
            return Detail(person.name, lines, listOfNotNull(person.control), person, tasks)
        }
        "commitment" -> {line("State",body.text("state").label());line("Due",body.text("due_at").localTime());line("Owner ID",body.text("seat_id"));body.getString("outcome")}
        else -> error("Not available")
    }
    return Detail(title,lines,actions,approval=pending)
}
