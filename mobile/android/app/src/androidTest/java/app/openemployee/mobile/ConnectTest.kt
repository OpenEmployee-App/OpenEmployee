package app.openemployee.mobile

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import org.junit.Rule
import org.junit.Test

class ConnectTest {
    @get:Rule val app = createAndroidComposeRule<MainActivity>()
    @Test fun pairOnlyWithAnExplicitHttpsOrigin() {
        app.onNodeWithText("OpenEmployee™").assertIsDisplayed()
        app.onNodeWithText("Continue").assertIsNotEnabled()
        app.onNode(hasSetTextAction()).performTextInput("http://work.example.org")
        app.onNodeWithText("Continue").performClick()
        app.onNodeWithText("Use your company HTTPS address without a path.").performScrollTo().assertIsDisplayed()
        app.onNode(hasSetTextAction()).performTextReplacement("https://work.example.org")
        app.onNodeWithText("Continue").performClick()
        // The IME still occupies the lower part of a phone during its exit transition.
        app.waitUntil(5_000) { app.onNodeWithText("Open secure sign-in").isDisplayed() }
        app.onNodeWithText("Open secure sign-in").assertIsDisplayed()
        app.onNodeWithText("Use another server").performClick()
        app.onNodeWithText("Server address").assertIsDisplayed()
    }
}
