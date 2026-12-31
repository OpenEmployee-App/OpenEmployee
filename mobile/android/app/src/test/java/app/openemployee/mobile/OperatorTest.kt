package app.openemployee.mobile

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.util.UUID

class OperatorTest {
    private fun fixture(name:String) = JSONObject(javaClass.getResourceAsStream("/$name.fixture.json")!!
        .bufferedReader().use { it.readText() })

    @Test fun managementRequiresTheMatchingGrantAndIntegralRevision() {
        val row = fixture("desk").rows("employees").single()
        for (field in listOf("can_assign","can_pause","can_resume","assignment_revision","control_revision")) {
            row.remove(field)
        }
        assertNull(employee(row).control)
        assertNull(employee(row).assignmentRevision)
        row.put("can_pause", true).put("can_assign", true)
        for (rev in listOf(-1, 3.25, true, "7", JSONObject.NULL)) {
            row.put("control_revision", rev).put("assignment_revision", rev)
            assertNull(employee(row).control)
            assertNull(employee(row).assignmentRevision)
        }
        row.put("control_revision",7).put("assignment_revision",42)
        assertEquals("pause_employee", employee(row).control!!.body.getString("action"))
        assertEquals(7L, employee(row).control!!.body.getLong("revision"))
        assertEquals(42L, employee(row).assignmentRevision)
        row.put("paused",true)
        assertNull(employee(row).control)
        assertNull(employee(row).assignmentRevision)
        row.put("can_resume",true)
        assertEquals("resume_employee",employee(row).control!!.body.getString("action"))
        row.put("disabled",true)
        assertNull(employee(row).control)
    }

    @Test fun controlReceiptsRequireTheMatchingStateAndEmployee() {
        for ((op,key) in mapOf("approve" to "approved", "reject" to "rejected", "verify" to "verified",
            "resume_handoff" to "resumed", "emergency_stop" to "stopped")) {
            val command = Decision(op, request(op))
            assertTrue(command.confirmedBy(JSONObject().put(key, true)))
            for (wrong in listOf(JSONObject(), JSONObject().put(key,false), JSONObject().put(key,"true"),
                JSONObject().put("ok",true))) assertFalse(command.confirmedBy(wrong))
        }
        val id = UUID.randomUUID().toString()
        val control = Decision("Pause", request("pause_employee", "id" to id))
        val person = JSONObject().put("paused",true).put("id",id)
        val response = JSONObject().put("employee",person)
        assertTrue(control.confirmedBy(response))
        person.put("paused",false)
        assertFalse(control.confirmedBy(response))
        person.put("paused",true).put("id",UUID.randomUUID().toString())
        assertFalse(control.confirmedBy(response))
        val task = JSONObject().put("id",UUID.randomUUID().toString()).put("seat_id",id)
        val pending = PendingAssignment(UUID.randomUUID().toString(),id)
        assertEquals(Target("task",task.getString("id")),pending.target(task))
        task.put("seat_id",UUID.randomUUID().toString())
        assertThrows(IllegalArgumentException::class.java) { pending.target(task) }
    }

    @Test fun assignmentBindsTheSelectedSeatAndCountsEncodedBytes() {
        val row = fixture("desk").rows("employees").single()
        val seat = employee(row.put("can_assign",true).put("assignment_revision",9))
        val input = Assignment(seat,"  Daily report  ","  Compare receipts.  ")
        val body = input.review().body
        assertEquals("assign_task",body.getString("action"))
        assertEquals(seat.id,body.getString("seat_id"))
        assertEquals(9L,body.getLong("revision"))
        assertEquals(UUID.fromString(input.requestId).toString(),body.getString("request_id"))
        assertEquals("Daily report",body.getString("title"))
        assertEquals("Compare receipts.",body.getString("instructions"))
        assertNull(input.copy(title="é".repeat(110),instructions="a".repeat(8192)).problem)
        for (invalid in listOf(input.copy(assignee=null),input.copy(instructions="  "),
            input.copy(title="a\tb"),input.copy(instructions="a\u0000b"),
            input.copy(title="é".repeat(111)),input.copy(instructions="a".repeat(8193)),
            input.copy(instructions="\"".repeat(8192)))) {
            assertNotNull(invalid.problem)
            assertThrows(IllegalArgumentException::class.java) { invalid.review() }
        }
    }

    @Test fun wrongEmployeeAndUnrelatedTasksCannotAppearInTheDetail() {
        val page = fixture("desk")
        val row = page.rows("employees").single()
        val detail = JSONObject().put("employee",row).put("tasks",page.getJSONArray("tasks"))
        val target = Target("employee",row.getString("id"))
        assertEquals("Match the March statement",inspect(target,detail).tasks.single().title)
        assertThrows(IllegalArgumentException::class.java) {
            inspect(Target("employee",UUID.randomUUID().toString()),detail)
        }
        page.rows("tasks").single().put("seat_id",UUID.randomUUID().toString())
        assertThrows(IllegalArgumentException::class.java) { inspect(target,detail) }
    }

    @Test fun offlineSnapshotHasCountsWithoutActionsOrPrivateContent() {
        val data = fixture("desk")
        val snapshot = redacted(data,"09:45")
        assertEquals("1 item at 09:45", snapshot.getValue(Tab.Work).single().subtitle)
        assertTrue(snapshot.getValue(Tab.Search).isEmpty())
        val all = snapshot.values.flatten()
        assertTrue(all.all { it.target.kind == "cached" })
        for (item in Tab.entries.flatMap { dashboard(data,it) }) {
            assertFalse(all.toString().contains(item.title))
            assertFalse(all.toString().contains(item.target.id))
        }
    }

    @Test fun pairingNeverAcceptsAnotherOriginOrAnotherAppsCallback() {
        for (address in listOf("http://example.com","https://user@example.com","https://example.com/session",
            "https://example.com#login","https://example.com?code=bad","https://example.com:0/")){
            assertThrows(Exception::class.java) { origin(address) }
        }
        val first=Pairing(origin("https://work.example.com:8080/"))
        val second=Pairing(origin("https://work.example.com"))
        val code = UUID.randomUUID().toString()
        val callback="openemployee://paired?code=$code&state="+first.challenge
        assertEquals(code,first.code(callback))
        assertNull(second.code(callback))
        assertNull(first.code(callback+"&code=$code"))
        assertNull(first.code(callback.replace("paired","another")))
        assertNull(Target.parse("openemployee://review/$code?approve=true"))
        assertNull(Target.parse("openemployee://task/$code#path"))
        assertEquals(Target("task",code),Target.parse("openemployee://review/$code"))
    }

    @Test fun exchangeRequiresIntegralSecondsThatFitTheExpiryTimer() {
        assertEquals(1800000000L, exchangeExpiry(JSONObject("""{"expires_at":1800000000}""")))
        assertEquals(2200000000L, exchangeExpiry(JSONObject("""{"expires_at":2200000000}""")))
        for (value in listOf(null, JSONObject.NULL, "1800000000", true, 1.99, 0, -1, Long.MAX_VALUE)) {
            assertThrows(IllegalArgumentException::class.java) {
                exchangeExpiry(JSONObject().put("expires_at",value))
            }
        }
    }

    @Test fun signedPayloadAndServerContractAreExact() {
        assertEquals("OpenEmployee mobile v1\n123\n456\n67\n{}",String(signingBytes("123","456",67,"{}")))
        val data=fixture("desk")
        assertEquals(3,dashboard(data,Tab.Reviews).size)
        val task=dashboard(data,Tab.Work).single()
        assertEquals(dashboard(data,Tab.Reviews).first().target,task.target)
        val body=fixture("task")
        val review=inspect(task.target,body)
        val approval=review.commands.first().body
        assertEquals(4,approval.getInt("revision"))
        assertEquals(body.getJSONObject("review").getString("digest"),approval.getString("digest"))
        assertEquals("approve",approval.getString("action"))
        assertTrue(review.fields.any { it.first=="Verified receipt" })
        body.getJSONObject("review").put("status","work_desk")
        assertTrue(inspect(task.target,body).commands.isEmpty())
        body.getJSONObject("task").put("id",UUID.randomUUID().toString())
        assertThrows(Exception::class.java) { inspect(task.target,body) }
        val run=dashboard(data,Tab.Teams).single()
        val row=data.rows("swarms").single()
        assertEquals("emergency_stop",inspect(run.target,row).commands.single().body.getString("action"))
        assertTrue(inspect(run.target,row.put("status","completed")).commands.isEmpty())
    }

    @Test fun reviewKeepsAllChangedValuesAndBindsBothDecisionsToTheExactProposal() {
        val page = fixture("desk")
        val task = dashboard(page,Tab.Work).single().target
        val detail = fixture("task")
        val pending = detail.getJSONObject("review")
        val effect = pending.getJSONObject("effect")
        val args = effect.getJSONObject("arguments")
        args.put("applies", false).put("note","false").put("optional",JSONObject.NULL)
            .put("literal", "\"false\"").put("looks_like_list", "1. service")
            .put("one", org.json.JSONArray("""["service"]"""))
            .put("items",org.json.JSONArray("""[{"name":"service","amount":-4.75},"7"]"""))
        val proposal = inspect(task,detail,page.rows("employees"))
        val view = requireNotNull(proposal.approval)
        assertEquals("Lin",view.employee)
        assertEquals("invoice-42",view.target)
        assertEquals(effect.getJSONObject("target").getString("connection"),view.connectionId)
        assertEquals(args.length(),view.changes.size)
        val fields = view.changes.toMap()
        assertEquals("false",fields["Applies"])
        assertEquals("\"false\"",fields["Note"])
        assertNotEquals(fields["Note"],fields["Literal"])
        assertNotEquals(fields["Looks like list"],fields["One"])
        assertEquals("null",fields["Optional"])
        assertTrue(fields.getValue("Items").contains("-4.75"))
        assertTrue(fields.getValue("Items").contains("\"7\""))
        assertEquals(args.toString(2),view.arguments)
        pending.put("digest","changed")
        args.put("status","changed")
        for (decision in proposal.commands) {
            decision.body.put("revision",99)
            val body = decision.body
            assertEquals(4, body.getInt("revision"))
            assertEquals("a".repeat(64), body.getString("digest"))
            assertEquals(task.id,body.getString("task"))
            assertEquals(view.proposalId,body.getString("proposal"))
            assertEquals(5,body.length())
        }
        assertEquals("matched",view.changes.toMap()["Status"])
        assertEquals(listOf("approve","reject"),proposal.commands.map { it.body.getString("action") })
    }

    @Test fun aHiddenOrAmbiguousSeatNeverUsesAnotherPersonsName() {
        val page = fixture("desk")
        val row = page.rows("employees").single()
        val task = dashboard(page,Tab.Work).single().target
        val record = fixture("task")
        val seat = row.getString("id")
        val other = JSONObject(row.toString()).put("id",UUID.randomUUID().toString())
        val unrelated = inspect(task,record,listOf(other))
        assertEquals("Employee ID: $seat",unrelated.approval?.employee)
        assertTrue(inspect(task,record,listOf(row,other)).approval!!.employee.contains(seat))
        record.put("can_review", "true")
        assertNull(inspect(task,record,listOf(row)).approval)
    }
}
