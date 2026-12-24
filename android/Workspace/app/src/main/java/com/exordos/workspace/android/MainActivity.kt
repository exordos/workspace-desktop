package com.exordos.workspace.android

import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import uniffi.workspace_android.ServerAddressException
import uniffi.workspace_android.normalizeServer

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        setContent {
            WorkspaceApp(normalizeServer = ::normalizeOrganizationServer)
        }
    }
}

private fun normalizeOrganizationServer(address: String): String =
    try {
        normalizeServer(address)
    } catch (error: ServerAddressException.InvalidServer) {
        throw IllegalArgumentException(error)
    }
