package app.openemployee.mobile

import android.app.Notification
import android.app.NotificationManager
import android.os.Bundle
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.lifecycle.ViewModelProvider
import androidx.test.platform.app.InstrumentationRegistry
import com.google.firebase.messaging.RemoteMessage
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import java.security.KeyStore
import java.util.UUID

/** Requires the local, disposable server harness. Never send a human bearer to the device. */
class ServerAcceptanceTest {
    @get:Rule val app = createAndroidComposeRule<MainActivity>()
    private val driver = InstrumentationRegistry.getInstrumentation()

    private fun signal(value: String) {
        driver.sendStatus(2, Bundle().apply { putString("oe_device", value) })
    }

    @Test fun pairConfirmRecoverStopAndRevoke() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("oe_fixture") == "enabled")
        val task = UUID.fromString(args.getString("oe_task")).toString()
        val model = app.runOnIdle { ViewModelProvider(app.activity)[OperatorModel::class.java] }
        fun await(predicate: () -> Boolean) = app.waitUntil(60_000) { !model.busy && predicate() }

        app.onNode(hasSetTextAction()).performTextInput("https://127.0.0.1:19443")
        app.onNodeWithText("Continue").performClick()
        app.onNodeWithText("Open secure sign-in").assertIsDisplayed()
        val challenge = app.runOnIdle { model.pairing!!.challenge }
        signal("pair:$challenge")
        await { model.connected || model.message.isNotEmpty() }
        assertTrue(model.message,model.connected)
        assertTrue(model.entries.any { it.target == Target("task",task) })
        app.runOnIdle {
            check(model.beginAlerts())
            model.alertPermissionResult(true) { complete -> complete("fixture-" + UUID.randomUUID()) }
        }
        await { model.message.isNotEmpty() }
        assertTrue(model.message,model.message.startsWith("Private alerts registered"))

        val manager = app.activity.getSystemService(NotificationManager::class.java)
        fun deliver(uri: String) {
            val incoming = RemoteMessage.Builder("local-test")
                .addData("link",uri).addData("body","Confidential task content").build()
            PrivateAlerts.deliver(app.activity,incoming)
        }
        manager.cancelAll()
        deliver("openemployee://review/$task?approve=true")
        assertTrue(manager.activeNotifications.isEmpty())
        deliver("openemployee://review/$task")
        app.waitUntil(10_000) { manager.activeNotifications.isNotEmpty() }
        val notification = manager.activeNotifications.single().notification
        assertEquals(Notification.VISIBILITY_PRIVATE,notification.visibility)
        assertEquals("An item needs your attention.",notification.extras.getCharSequence(Notification.EXTRA_TEXT))
        assertFalse(notification.extras.toString().contains("Confidential task content"))
        notification.contentIntent.send()
        await { model.detail != null }
        manager.cancelAll()
        val decision = model.detail!!.commands.single { it.title == "Approve" }
        assertEquals(task,decision.body.getString("task"))
        signal("private-alert-opened")

        fun confirm(title: String) {
            val button = app.onNodeWithText(title)
            if (title != "Approve") button.performScrollTo()
            button.assertIsDisplayed().performClick()
            app.onNodeWithText("Confirm").performClick()
            signal("device-confirmation")
        }
        confirm("Approve")
        await { model.offline }
        assertTrue(model.entries.all { it.target.kind == "cached" })
        assertNull(model.detail)
        app.onNodeWithText("Approve").assertDoesNotExist()
        app.runOnIdle { model.perform(decision) }
        assertTrue(model.offline)
        signal("lost-response")
        app.onNodeWithContentDescription("Refresh").performClick()
        await { !model.offline }
        app.runOnIdle { model.perform(decision) }
        app.runOnIdle { model.inspect(Target("task",task)) }
        await { model.detail != null }
        app.onNodeWithText("Verified receipt").performScrollTo().assertIsDisplayed()
        assertTrue(model.detail!!.commands.none { it.title == "Approve" })
        signal("verified-receipt")

        app.onNodeWithText("Teams").performClick()
        app.onAllNodesWithText("Emergency exercise").onFirst().performClick()
        await { model.detail != null }
        confirm("Emergency stop")
        await { model.detail == null && model.message == "Decision recorded." }
        assertTrue(model.entries.any { it.title == "Emergency exercise" && it.meta == "Canceled" })
        args.getString("oe_employee")?.let { id ->
            val seat = UUID.fromString(id).toString()
            app.onNodeWithText("People").performClick()
            app.onNode(hasText("Avery Bell") and hasClickAction()).performClick()
            await { model.detail?.employee?.id == seat }
            confirm("Pause employee")
            await { model.detail?.employee?.status == "Paused" }
            app.onNodeWithText("Assign task").assertDoesNotExist()
            confirm("Resume employee")
            await { model.detail?.employee?.status == "Active" }
            app.onNodeWithText("Assign task").performScrollTo().performClick()
            assertEquals(seat, model.assignment?.assignee?.id)
            app.onNodeWithText("Task title").performTextInput("April close")
            app.onNodeWithText("Instructions").performTextInput("Check both receipts")
            confirm("Review task")
            await { model.offline && model.pendingAssignment != null }
            assertEquals(seat, model.pendingAssignment?.seatId)
            app.onNodeWithText("Reconnect").performClick()
            await { !model.offline && model.pendingAssignment == null && model.assignedTask != null }
            app.onNodeWithText("View task").performClick()
            await { model.tab == Tab.Work && model.detail?.heading == "April close" }
            app.onNodeWithText("Check both receipts").performScrollTo().assertIsDisplayed()
            signal("assignment-recovered")
        }
        signal("revoke")
        // Host invalidates the actual parent session, then opens the old link.
        await { !model.connected }
        assertTrue(model.entries.isEmpty())
        assertNull(model.detail)
        val keys = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        assertFalse(keys.containsAlias("openemployee.operator"))
        signal("revoked")
    }
}
