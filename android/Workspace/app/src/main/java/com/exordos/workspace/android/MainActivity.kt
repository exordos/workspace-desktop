package com.exordos.workspace.android

import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.workspace_android.OrganizationCheckException
import uniffi.workspace_android.checkOrganization

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        setContent {
            WorkspaceApp(checkOrganization = ::checkOrganizationSettings)
        }
    }

    private suspend fun checkOrganizationSettings(address: String): OrganizationCheck =
        withContext(Dispatchers.IO) {
            if (!WorkspaceTls.isAvailable(applicationContext)) {
                return@withContext OrganizationCheck.Failure.Unavailable
            }
            try {
                val settings = checkOrganization(address)
                OrganizationCheck.Confirmed(origin = settings.origin, name = settings.name)
            } catch (_: OrganizationCheckException.InvalidAddress) {
                OrganizationCheck.Failure.InvalidAddress
            } catch (_: OrganizationCheckException.InvalidConfiguration) {
                OrganizationCheck.Failure.InvalidConfiguration
            } catch (_: OrganizationCheckException.Unavailable) {
                OrganizationCheck.Failure.Unavailable
            }
        }
}
