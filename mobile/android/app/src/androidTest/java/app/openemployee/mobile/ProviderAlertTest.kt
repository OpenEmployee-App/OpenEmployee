package app.openemployee.mobile

import android.app.Notification
import android.app.NotificationManager
import android.os.Bundle
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.lifecycle.ViewModelProvider
import androidx.test.platform.app.InstrumentationRegistry
import com.google.firebase.FirebaseApp
import java.util.UUID
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test

/** Opt-in only. No registration token leaves the signed mobile request. */
class ProviderAlertTest {
    @get:Rule val app = createAndroidComposeRule<MainActivity>()

    @Test fun deliveryOpensOnlyTheAuthorizedDecision() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("oe_provider") == "fcm")
        val task = UUID.fromString(args.getString("oe_task")).toString()
        val driver = InstrumentationRegistry.getInstrumentation()
        fun signal(event:String) = driver.sendStatus(2,Bundle().apply { putString("oe_device",event) })
        assertEquals(args.getString("oe_project"),FirebaseApp.getInstance().options.projectId)
        val model = app.runOnIdle { ViewModelProvider(app.activity)[OperatorModel::class.java] }
        val manager = app.activity.getSystemService(NotificationManager::class.java)
        manager.cancelAll()
        app.onNode(hasSetTextAction()).performTextInput("https://127.0.0.1:19443")
        app.onNodeWithText("Continue").performClick()
        app.onNodeWithText("Open secure sign-in").assertIsDisplayed()
        signal("pair:" + app.runOnIdle { model.pairing!!.challenge })
        app.waitUntil(60_000) { !model.busy && (model.connected || model.message.isNotEmpty()) }
        assertTrue(model.connected)
        assertTrue(model.entries.any { it.target == Target("task", task) })
        app.onNodeWithContentDescription("Account").performClick()
        app.onNodeWithText("Enable private alerts").performClick()
        app.waitUntil(90_000) { !model.busy && model.message.isNotEmpty() }
        assertTrue("Private alert registration failed",model.message.startsWith("Private alerts registered"))
        assertTrue(manager.activeNotifications.isEmpty())
        signal("registered")
        app.waitUntil(100_000) { manager.activeNotifications.isNotEmpty() }
        val note = manager.activeNotifications.single().notification
        assertEquals(Notification.VISIBILITY_PRIVATE,note.visibility)
        assertEquals("OpenEmployee",note.extras.getCharSequence(Notification.EXTRA_TITLE))
        assertEquals("An item needs your attention.",note.extras.getCharSequence(Notification.EXTRA_TEXT))
        signal("received")
        app.waitUntil(60_000) { !model.busy && model.detail != null }
        val decision = model.detail!!.commands.single { it.title == "Approve" }
        assertEquals(task,decision.body.getString("task"))
        signal("opened")
        app.runOnIdle { model.disconnect() }
        app.waitUntil(30_000) { !model.busy && !model.connected }
        signal("disconnected")
    }
}
