package app.openemployee.mobile

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import java.io.IOException
import java.security.KeyStore
import java.security.Signature
import java.time.Instant
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class WorkforceTest {
    @get:Rule val ui = createComposeRule()
    private lateinit var model: OperatorModel
    private lateinit var authorized: Decision
    private val code = UUID.randomUUID().toString()
    private val requests = mutableListOf<String>()
    private val nonces = mutableSetOf<String>()
    private val seat = fixture("desk").rows("employees").first().getString("id")
    private val another = UUID.randomUUID().toString()
    private var paused = false
    private var rev = 7L
    private var created: JSONObject? = null
    private var requestId: String? = null
    private var loseReply = false
    private var legacy = false
    private var missTask = false
    private var omitFromDesk = false
    private var failRefresh = false
    private var malformedApproval = false
    private var loseRefreshAfterApproval = false
    private var refusal = 0
    private var revoked = false
    private val started = CountDownLatch(1)
    private val release = CountDownLatch(1)

    private fun fixture(name: String) = InstrumentationRegistry.getInstrumentation().context.assets
        .open("$name.fixture.json").bufferedReader().use { JSONObject(it.readText()) }

    private fun person() = JSONObject().put("id", seat).put("name", "Lin").put("role", "Accounts")
        .put("mode", "supervised").put("paused", paused).put("disabled", false).put("release_pending", false)
        .put("can_assign", !paused && !revoked).put("assignment_revision", rev)
        .put("can_pause", !paused && !revoked).put("can_resume", paused && !revoked).put("control_revision", rev)

    private fun page(): JSONObject {
        val other = person().put("name", "Sam").put("id", another).put("role", "Purchasing")
            .put("can_pause", false).put("can_resume", false).put("can_assign", true)
        val page = fixture("desk").put("employees", JSONArray().put(person()).put(other))
        if (legacy) page.rows("employees").forEach {
            for (key in listOf("can_pause","can_resume","assignment_revision")) it.remove(key)
        }
        if (omitFromDesk) {
            val tasks = page.getJSONArray("tasks")
            repeat(49) { index ->
                tasks.put(JSONObject(tasks.getJSONObject(0).toString())
                    .put("id",UUID.randomUUID().toString()).put("title","Another task $index"))
            }
        } else created?.let { page.getJSONArray("tasks").put(it) }
        return page
    }

    private fun start(immediate: Boolean = true) {
        val keys = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val client = OkHttpClient.Builder().retryOnConnectionFailure(false).addInterceptor { chain ->
            val req = chain.request()
            check(req.url.host == "work.example.org" && req.url.isHttps)
            val buffer = Buffer()
            req.body!!.writeTo(buffer)
            val raw = buffer.readUtf8()
            val json = JSONObject(raw)
            val op = json.optString("action")
            var status = 200
            if (op.isNotEmpty()) {
                val nonce = req.header("X-OE-Nonce")!!
                check(nonces.add(nonce))
                val time = req.header("X-OE-Timestamp")!!.toLong()
                val bytes = req.header("X-OE-Signature")!!.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
                check(Signature.getInstance("SHA256withECDSA").run {
                    initVerify(keys.getCertificate("openemployee.operator").publicKey)
                    update(signingBytes(code, nonce, time, raw))
                    verify(bytes)
                })
                requests.add(op)
            }
            val reply = when (op) {
                "" -> JSONObject().put("expires_at", Instant.now().epochSecond + 600)
                "desk" -> {
                    if (loseRefreshAfterApproval && "approve" in requests) throw IOException("Desk unavailable")
                    if (failRefresh && created != null) throw IOException("Refresh interrupted")
                    page()
                }
                "employee" -> {
                    check(json.getString("id") == seat)
                    JSONObject().put("employee", person()).put("tasks", page().getJSONArray("tasks"))
                }
                "task" -> if (json.getString("id") == created?.getString("id")) {
                    JSONObject().put("task", created).put("instructions", "Check both receipts")
                } else fixture("task")
                "assign_task" -> {
                    check(requestId == null && json.getLong("revision") == 7L)
                    check(json.getString("seat_id") == seat && json.getString("title") == "April close")
                    check(json.getString("instructions") == "Check both receipts")
                    requestId = UUID.fromString(json.getString("request_id")).toString()
                    if (missTask) throw IOException("Assignment was not delivered")
                    created = JSONObject().put("id", UUID.randomUUID().toString()).put("seat_id", seat)
                        .put("title", "April close").put("revision", 1).put("state", "queued")
                    if (loseReply) throw IOException("Response lost")
                    JSONObject().put("task", created ?: JSONObject.NULL)
                }
                "assignment_status" -> {
                    check(json.getString("request_id") == requestId)
                    if (refusal != 0) status = refusal
                    JSONObject().put("task", created ?: JSONObject.NULL)
                }
                "pause_employee", "resume_employee" -> {
                    check(json.getLong("revision") == rev && json.getString("id") == seat)
                    check((op == "resume_employee") == paused)
                    if (refusal == 0) paused = !paused else {
                        status = refusal
                        revoked = status == 403
                    }
                    rev++
                    JSONObject().put("employee", person())
                }
                "approve" -> JSONObject().put("approved", !malformedApproval)
                "search" -> {
                    started.countDown()
                    check(release.await(10, TimeUnit.SECONDS))
                    JSONObject().put("hits", JSONArray())
                }
                else -> error("Unexpected request")
            }
            Response.Builder().request(req).protocol(Protocol.HTTP_1_1).code(status)
                .message("Fixture").body(reply.toString().toResponseBody()).build()
        }.build()
        model = OperatorModel(MobileApi(client))
        ui.setContent { OperatorCompanion(model, {}, { authorized = it; if (immediate) model.perform(it) }) }
        ui.runOnIdle {
            model.start("https://work.example.org")
            model.open("openemployee://paired?code=$code&state=" + model.pairing!!.challenge)
        }
        await { model.connected }
    }

    private fun await(ready: () -> Boolean) = ui.waitUntil(15_000) { !model.busy && ready() }
    private fun click(title: String) = ui.onNode(hasText(title) and hasClickAction()).performClick()
    private fun action(title: String) = ui.onNode(hasText(title) and hasClickAction()).performScrollTo().performClick()

    private fun compose() {
        click("New task")
        click("Choose employee")
        click("Lin")
        ui.onNodeWithText("Review task").assertIsNotEnabled()
        ui.onNodeWithText("Task title").performTextInput("April close")
        ui.onNodeWithText("Instructions").performTextInput("Check both receipts")
        action("Review task")
        ui.onNodeWithText("To: Lin", substring = true).assertExists()
    }

    @Test fun assignmentRequiresBothExplicitConfirmationAndCurrentLocalAuthorization() {
        start(immediate = false)
        compose()
        click("Cancel")
        assertFalse(requests.contains("assign_task"))
        action("Review task")
        click("Confirm")
        val stale = authorized
        ui.onNodeWithText("Task title").performTextReplacement("Changed")
        ui.runOnIdle { model.perform(stale) }
        assertFalse(requests.contains("assign_task"))
        ui.onNodeWithText("Task title").performTextReplacement("April close")
        action("Review task")
        click("Confirm")
        ui.runOnIdle { model.perform(authorized) }
        await { model.message == "Task assigned." }
        click("View task")
        await { model.detail?.heading == "April close" }
        ui.onNodeWithText("Check both receipts").performScrollTo().assertIsDisplayed()
        ui.runOnIdle { model.perform(authorized) }
        assertEquals(1, requests.count { it == "assign_task" })
        click("People")
        click("Lin")
        await { model.detail?.employee?.name == "Lin" }
        action("Assign task")
        assertEquals(seat, model.assignment?.assignee?.id)
        action("Discard task")
    }

    @Test fun employeeControlsBindRevisionsAndRejectChangedAccess() {
        start()
        click("People")
        click("Lin")
        await { model.detail?.employee?.status == "Active" }
        action("Pause employee")
        click("Confirm")
        await { model.detail?.employee?.status == "Paused" }
        ui.onNodeWithText("Assign task").assertDoesNotExist()
        val pause = authorized
        ui.runOnIdle { model.perform(pause) }
        assertEquals(1, requests.count { it == "pause_employee" })
        action("Resume employee")
        click("Confirm")
        await { model.detail?.employee?.status == "Active" && rev == 9L }
        refusal = 409
        action("Pause employee")
        click("Confirm")
        await { model.message.contains("changed") && model.detail == null }
        ui.onNodeWithText("Sam").assertExists()
        click("Lin")
        await { model.detail != null }
        refusal = 403
        action("Pause employee")
        click("Confirm")
        await { model.message.contains("permissions") }
        ui.onNodeWithText("Sam").assertExists()
        click("Lin")
        await { model.detail != null }
        ui.onNodeWithText("Pause employee").assertDoesNotExist()
        ui.onNodeWithText("Assign task").assertDoesNotExist()
        action("Match the March statement")
        await { model.tab == Tab.Work && model.detail != null }
        assertTrue(model.message.isEmpty())
    }

    @Test fun lostAssignmentUsesOnlyReadbackOnReconnect() {
        start()
        loseReply = true
        compose()
        click("Confirm")
        await { model.offline }
        assertNotNull(model.pendingAssignment)
        assertNull(model.assignment)
        ui.onNodeWithText("New task").assertDoesNotExist()
        ui.onNodeWithText("April close").assertDoesNotExist()
        refusal = 403
        click("Reconnect")
        await { model.message.contains("Cannot check this assignment") }
        ui.onNodeWithText("Match the March statement").assertIsDisplayed()
        ui.onNodeWithText("New task").assertDoesNotExist()
        refusal = 0
        click("Check pending assignment")
        await { model.message == "Task assignment confirmed." }
        assertEquals(1, requests.count { it == "assign_task" })
        assertEquals(2, requests.count { it == "assignment_status" })
        click("View task")
        await { model.detail?.heading == "April close" }
    }

    @Test fun noticesExpireAndNavigationCannotBeOverwrittenByLateResponses() {
        start()
        fun approve() {
            click("Match the March statement")
            await { model.detail != null }
            click("Approve")
            click("Confirm")
            await { model.message == "Decision recorded." }
        }
        approve()
        click("People")
        assertTrue(model.message.isEmpty())
        click("Work")
        approve()
        await { model.message.isEmpty() }
        click("Search")
        ui.runOnIdle { model.search("invoice") }
        assertTrue(started.await(8, TimeUnit.SECONDS))
        click("People")
        assertEquals(Tab.People, model.tab)
        release.countDown()
        await { model.tab == Tab.People }
        assertEquals(2, model.entries.count { it.target.kind == "employee" })
        assertTrue(model.message.isEmpty())
    }

    @Test fun olderDeskWithAnAssignmentFlagOnlyStaysReadOnly() {
        legacy = true
        start()
        ui.onNodeWithText("New task").assertDoesNotExist()
        click("People")
        click("Lin")
        await { model.detail?.employee?.name == "Lin" }
        assertEquals(listOf("desk","desk"),requests)
        ui.onNodeWithText("Assign task").assertDoesNotExist()
        ui.onNodeWithText("Pause employee").assertDoesNotExist()
    }

    @Test fun missingAssignmentNeedsExplicitAcknowledgementAndNeverResends() {
        missTask = true
        start()
        compose()
        click("Confirm")
        await { model.offline }
        click("Reconnect")
        await { model.assignmentNotFound }
        ui.onNodeWithText("New task").assertDoesNotExist()
        click("People")
        ui.onNodeWithText("I checked Work").assertDoesNotExist()
        click("Work")
        click("I checked Work")
        click("New task")
        assertEquals("", model.assignment?.title)
        assertEquals(1, requests.count { it == "assign_task" })
        assertEquals(1, requests.count { it == "assignment_status" })
    }

    @Test fun assignmentReceiptSurvivesFailedRefreshAndAFullPage() {
        omitFromDesk = true
        failRefresh = true
        start()
        compose()
        click("Confirm")
        await { model.offline && model.message.startsWith("Task assigned.") }
        assertNull(model.pendingAssignment)
        failRefresh = false
        click("Reconnect")
        await { model.hasMore && !model.offline }
        assertEquals(50,model.entries.size)
        click("Open assigned task")
        await { model.detail?.heading == "April close" }
        assertEquals(1, requests.count { it == "assign_task" })
        assertFalse(requests.contains("assignment_status"))
    }

    @Test fun malformedDecisionNeedsRefreshAndBothDeepLinksOpenWork() {
        malformedApproval = true
        start()
        val id = fixture("task").getJSONObject("task").getString("id")
        click("People")
        ui.runOnIdle { model.open("openemployee://review/$id") }
        await { model.detail != null && model.tab == Tab.Work }
        click("Approve")
        click("Confirm")
        await { model.message.contains("not confirmed") }
        assertFalse(model.canAct)
        click("Refresh work")
        await { model.canAct }
        click("Search")
        ui.runOnIdle { model.search("invoice") }
        assertTrue(started.await(8,TimeUnit.SECONDS))
        ui.runOnIdle { model.open("openemployee://task/$id") }
        release.countDown()
        await { model.detail != null && model.tab == Tab.Work }
        assertEquals(1, requests.count { it == "approve" })
    }

    @Test fun confirmedDecisionDoesNotFollowAnOfflineTabChange() {
        loseRefreshAfterApproval = true
        start()
        click("Match the March statement")
        await { model.detail != null }
        click("Approve")
        click("Confirm")
        await { model.offline && model.message == "Decision recorded." }
        ui.onNodeWithText("Reconnect").assertIsDisplayed()
        click("People")
        ui.onNodeWithText("Decision recorded.", substring = true).assertDoesNotExist()
        ui.onNodeWithText("Offline.", substring = true).assertIsDisplayed()
        ui.onNodeWithText("Reconnect").assertIsDisplayed()
        assertFalse(model.canAct)
        click("Work")
        assertTrue(model.message.isEmpty())
        loseRefreshAfterApproval = false
        click("Reconnect")
        await { model.canAct }
        assertEquals(1, requests.count { it == "approve" })
    }

    @Test fun approvalShowsTheSameFactsAndHidesRawDetailsUntilRequested() {
        start(immediate = false)
        click("Match the March statement")
        await { model.detail != null }
        val proposal = requireNotNull(model.detail?.approval)
        val expected = listOf("Lin", "Reconcile billing", "invoice-42", "Test ledger", "345.88", "matched")
        ui.onNodeWithText("Approve").assertIsDisplayed()
        ui.onNodeWithText("Reject").assertIsDisplayed()
        for (fact in expected) ui.onNodeWithText(fact).performScrollTo().assertIsDisplayed()
        ui.onNodeWithText(proposal.connectionId).assertDoesNotExist()
        ui.onNodeWithText(proposal.arguments).assertDoesNotExist()
        action("Exact details")
        ui.onNodeWithText(proposal.connectionId).performScrollTo().assertIsDisplayed()
        ui.onNodeWithText(proposal.arguments).performScrollTo().assertIsDisplayed()
        click("Approve")
        ui.onNodeWithText("Cancel").assertIsDisplayed()
        ui.onNodeWithText("Confirm").assertIsDisplayed()
        for (fact in expected) {
            ui.onNode(hasText(fact) and hasAnyAncestor(isDialog())).performScrollTo().assertIsDisplayed()
        }
        ui.onNode(hasText(proposal.connectionId) and hasAnyAncestor(isDialog())).assertDoesNotExist()
        ui.onNodeWithText("Cancel").assertIsDisplayed()
        ui.onNodeWithText("Confirm").assertIsDisplayed()
        click("Cancel")
        assertFalse(requests.contains("approve"))
        click("Reject")
        ui.onNodeWithText("Reject this change?").assertIsDisplayed()
        click("Cancel")
        click("Approve")
        click("Confirm")
        val old = authorized
        click("People")
        ui.runOnIdle { model.perform(old) }
        assertFalse(requests.contains("approve"))
    }
}
