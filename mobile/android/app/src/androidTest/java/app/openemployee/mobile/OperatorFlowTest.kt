package app.openemployee.mobile

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import java.io.IOException
import java.security.KeyStore
import java.security.Signature
import java.time.Instant
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class OperatorFlowTest {
    @get:Rule val ui = createComposeRule()

    private fun fixture(name:String) = InstrumentationRegistry.getInstrumentation().context.assets
        .open("$name.fixture.json").bufferedReader().use { it.readText() }

    @Test fun alertConsentAndDelayedTokensCannotFollowAChangedSession() {
        val page = fixture("desk")
        val deliveries = mutableListOf<Pair<String,String>>()
        val client = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            val buffer = Buffer()
            request.body!!.writeTo(buffer)
            val body = JSONObject(buffer.readUtf8())
            val reply = when (body.optString("action")) {
                "" -> JSONObject().put("expires_at",Instant.now().epochSecond + 600).toString()
                "desk" -> page
                "disconnect" -> "{}"
                "push" -> {
                    check(body.getString("channel") == "fcm")
                    deliveries.add(request.url.host to body.getString("token"))
                    "{}"
                }
                else -> error("Unexpected request")
            }
            val status = if (body.optString("token") == "rejected") 403 else 200
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1)
                .code(status).message("Response").body(reply.toResponseBody()).build()
        }.build()
        val model = OperatorModel(MobileApi(client))
        ui.setContent { OperatorCompanion(model,{},model::perform) }
        fun signIn(host:String) {
            ui.runOnIdle {
                model.start("https://$host")
                val challenge = model.pairing!!.challenge
                model.open("openemployee://paired?code=${UUID.randomUUID()}&state=$challenge")
            }
            ui.waitUntil(15000) { !model.busy && model.connected }
        }
        signIn("first.example.org")
        lateinit var oldResult: (String?) -> Unit
        ui.runOnIdle {
            assertTrue(model.beginAlerts())
            model.alertPermissionResult(false) { fail("Denied permission loaded a token") }
            assertTrue(model.message.contains("Notifications are off"))
            assertTrue(model.beginAlerts())
            model.alertPermissionResult(true) { oldResult = it }
            model.disconnect()
        }
        ui.waitUntil(15000) { !model.busy && !model.connected }
        signIn("second.example.org")
        ui.runOnIdle {
            oldResult("stale")
            assertFalse(model.busy)
            assertTrue(model.beginAlerts())
            model.alertPermissionResult(true) { it(null) }
            assertTrue(model.message.contains("Could not register"))
            assertTrue(model.beginAlerts())
            model.alertPermissionResult(true) { receive ->
                receive("current")
                receive("duplicate")
            }
        }
        ui.waitUntil(15000) { !model.busy && model.message.contains("registered") }
        assertEquals(listOf("second.example.org" to "current"),deliveries)
        ui.runOnIdle { assertTrue(PrivateAlerts.changes.tryEmit("rejected")) }
        ui.waitUntil(15000) { !model.busy && model.message.contains("Access changed") }
        ui.runOnIdle { assertTrue(PrivateAlerts.changes.tryEmit("not-authorized")) }
        ui.runOnIdle {
            assertFalse(model.busy)
            assertTrue(model.beginAlerts())
            model.alertPermissionResult(true) { it("approved-again") }
        }
        ui.waitUntil(15000) { !model.busy && model.message.contains("registered") }
        assertEquals(listOf("current","rejected","approved-again"),deliveries.map { it.second })
        ui.runOnIdle { model.disconnect() }
        ui.waitUntil(15000) { !model.connected }
    }

    @Test fun signedWorkDeskReconcilesAfterLostApprovalWithoutSendingTwice() {
        val page = fixture("desk")
        val task = fixture("task")
        val id = JSONObject(task).getJSONObject("task").getString("id")
        val code = UUID.randomUUID().toString()
        val writes = AtomicInteger()
        val stopped = AtomicBoolean()
        val revoked = AtomicBoolean()
        val nonces = mutableSetOf<String>()
        val keys = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        // Intercept only transport: signing uses this emulator's real Android Keystore.
        val fixtureClient = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            check(request.url.host == "work.example.org" && request.url.isHttps)
            val buffer = Buffer()
            request.body!!.writeTo(buffer)
            val bytes = buffer.readUtf8()
            val body = JSONObject(bytes)
            val key = keys.getCertificate("openemployee.operator").publicKey
            val reply = if (request.url.encodedPath == "/api/v1/mobile/exchange") {
                check(body.getString("code") == code)
                check(body.getString("public_key") == key.encoded.takeLast(65).joinToString("") { "%02x".format(it) })
                check(body.getString("verifier").length == 43)
                JSONObject().put("expires_at",Instant.now().epochSecond + 600).toString()
            } else {
                check(request.url.encodedPath == "/api/v1/mobile/request")
                val nonce = request.header("X-OE-Nonce")!!
                check(nonces.add(nonce))
                check(request.header("Authorization") == "Bearer om_$code")
                val timestamp = request.header("X-OE-Timestamp")!!.toLong()
                val signature = request.header("X-OE-Signature")!!.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
                check(Signature.getInstance("SHA256withECDSA").run {
                    initVerify(key)
                    update(signingBytes(code,nonce,timestamp,bytes))
                    verify(signature)
                })
                when (body.getString("action")) {
                    "desk" -> page
                    "task" -> { check(body.getString("id") == id); task }
                    "approve" -> {
                        check(body.getInt("revision") == 4 && body.getString("task") == id)
                        check(body.getString("digest") == JSONObject(task).getJSONObject("review").getString("digest"))
                        writes.incrementAndGet()
                        throw IOException("Lost response")
                    }
                    "emergency_stop" -> {
                        check(body.getLong("revision") == 3L)
                        check(body.getString("id") == JSONObject(page).rows("swarms").single().getString("id"))
                        check(!stopped.getAndSet(true))
                        """{"stopped":true}"""
                    }
                    else -> error("Unexpected request")
                }
            }
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(if(revoked.get())401 else 200)
                .message("Response").body(reply.toResponseBody()).build()
        }.build()
        val model = OperatorModel(MobileApi(fixtureClient))
        ui.setContent { OperatorCompanion(model,{},model::perform) }
        ui.runOnIdle {
            model.start("https://work.example.org")
            val challenge = model.pairing!!.challenge
            model.open("openemployee://paired?code=$code&state=$challenge")
        }
        fun await(predicate:()->Boolean) = ui.waitUntil(15000) { !model.busy && predicate() }
        await { model.connected }
        ui.onNodeWithText("Match the March statement").assertIsDisplayed()
        ui.runOnIdle { model.open("openemployee://review/$id") }
        await { model.detail != null }
        ui.onNodeWithText("Verified receipt").performScrollTo().assertIsDisplayed()
        ui.onNodeWithText("Approve").assertIsDisplayed().performClick()
        ui.onNodeWithText("Confirm").performClick()
        await { model.offline }
        ui.onNodeWithText("Match the March statement").assertDoesNotExist()
        ui.onNodeWithText("Approve").assertDoesNotExist()
        ui.runOnIdle { model.open("openemployee://review/$id") }
        assertNull(model.detail)
        ui.onNodeWithContentDescription("Refresh").performClick()
        await { !model.offline && model.detail != null }
        ui.onNodeWithText("Verified receipt").performScrollTo().assertIsDisplayed()
        ui.runOnIdle { model.closeDetail() }
        assertEquals(1,writes.get())
        ui.onNodeWithText("Teams").performClick()
        ui.onNodeWithText("Review the pull request").performClick()
        await { model.detail != null }
        ui.onNodeWithText("Emergency stop").performScrollTo().performClick()
        ui.onNodeWithText("Confirm").performClick()
        await { stopped.get() }
        revoked.set(true)
        ui.onNodeWithContentDescription("Refresh").performClick()
        await { !model.connected }
        ui.onNodeWithText("Access ended. Connect again.").assertExists()
        assertEquals(1,writes.get())
        assertTrue(model.entries.isEmpty())
        assertFalse(keys.containsAlias("openemployee.operator"))
    }
}
