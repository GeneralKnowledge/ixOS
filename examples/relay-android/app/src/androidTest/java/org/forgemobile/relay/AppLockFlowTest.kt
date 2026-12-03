package org.forgemobile.relay

import android.content.Intent
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import org.forgemobile.relay.host.ForgeEnvironment
import org.forgemobile.relay.kit.ForgeAppLockState
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.relay_core.AuthenticationResult

/**
 * The app lock when Chats can't open. The setting lives in Chats (Rust keeps it there, as on the
 * iPhone), so with Chats closed it can't be read: Relay must stay locked, and Devices must stay
 * out of reach until the person unlocks. Chats is broken for real (a file where its folder
 * belongs, so Rust's open fails); only the prompt is the test's, since no emulator has a
 * fingerprint or a screen lock set.
 */
@OptIn(ExperimentalTestApi::class)
@RunWith(AndroidJUnit4::class)
class AppLockFlowTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val app = context.applicationContext as RelayApplication
    private var scenario: ActivityScenario<MainActivity>? = null
    private lateinit var keptCanLock: () -> Boolean
    private lateinit var keptAuthenticate: suspend () -> AuthenticationResult
    private lateinit var keptLock: ForgeAppLockState

    /** Each ask waits for the test's answer. */
    private val asks = AtomicInteger()

    @Volatile
    private var answer = CompletableDeferred<AuthenticationResult>()

    @Before
    fun fakePrompt() {
        keptCanLock = app.lockCanLock
        keptAuthenticate = app.lockAuthenticate
        keptLock = app.appLock
        // A phone with a screen lock, and a fresh lock as at launch.
        app.lockCanLock = { true }
        app.lockAuthenticate = {
            asks.incrementAndGet()
            answer.await()
        }
        app.appLock = ForgeAppLockState()
    }

    @After
    fun restore() {
        scenario?.close()
        app.lockCanLock = keptCanLock
        app.lockAuthenticate = keptAuthenticate
        app.appLock = keptLock
    }

    @Test
    fun chatsFailingToOpenKeepsDevicesLocked() {
        val intent = Intent(context, MainActivity::class.java)
            .putExtra(ForgeEnvironment.TEMPORARY_DATA_EXTRA, true)
            .putExtra(RelayApplication.BREAK_CHATS_EXTRA, true)
        scenario = ActivityScenario.launch(intent)

        // Relay opened with Chats closed, and the lock asked at once.
        compose.waitUntilAtLeastOneExists(hasTestTag("appLock"), 30_000)
        compose.waitUntil(10_000) { asks.get() == 1 }
        // Nothing underneath can be reached: not the tabs, not Devices.
        compose.onNodeWithTag("tab.devices").assertDoesNotExist()
        compose.onNodeWithTag("tab.chats").assertDoesNotExist()
        compose.onNodeWithTag("devices.empty").assertDoesNotExist()

        // Cancelling the prompt leaves it locked.
        answer.complete(AuthenticationResult.CANCELLED)
        compose.waitForIdle()
        compose.onNodeWithTag("appLock").assertExists()
        compose.onNodeWithTag("tab.devices").assertDoesNotExist()

        // A busy sensor on a phone with a screen lock is no way in either.
        answer = CompletableDeferred(AuthenticationResult.UNAVAILABLE)
        compose.onNodeWithTag("appLock.unlock").performClick()
        compose.waitUntil(10_000) { asks.get() == 2 }
        compose.waitForIdle()
        compose.onNodeWithTag("appLock").assertExists()
        compose.onNodeWithTag("tab.devices").assertDoesNotExist()

        // Only an unlock opens it, and Devices works as usual.
        answer = CompletableDeferred(AuthenticationResult.AUTHENTICATED)
        compose.onNodeWithTag("appLock.unlock").performClick()
        compose.waitUntilAtLeastOneExists(hasTestTag("tab.devices"), 10_000)
        compose.onNodeWithTag("appLock").assertDoesNotExist()
        assertEquals(3, asks.get())
        compose.onNodeWithTag("tab.devices").performClick()
        compose.waitUntilAtLeastOneExists(hasTestTag("devices.empty"), 10_000)
    }
}
