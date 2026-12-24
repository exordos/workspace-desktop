package com.exordos.workspace.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.ServerAddressException
import uniffi.workspace_android.normalizeServer

@RunWith(AndroidJUnit4::class)
class WorkspaceBindingsTest {
    @Test
    fun normalizesAnAddressThroughThePackagedRustLibrary() {
        assertEquals("https://demo.example", normalizeServer("demo.example"))
    }

    @Test
    fun preservesTheRustErrorTypeForAnInvalidAddress() {
        assertThrows(ServerAddressException.InvalidServer::class.java) {
            normalizeServer("http://demo.example")
        }
    }
}
