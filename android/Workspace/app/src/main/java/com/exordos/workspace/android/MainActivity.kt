package com.exordos.workspace.android

import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import com.exordos.workspace.android.auth.WorkspaceProfileViewModel
import com.exordos.workspace.android.auth.WorkspaceRoot
import com.exordos.workspace.android.notifications.isWorkspaceNotificationTap
import com.exordos.workspace.android.shell.WorkspaceDocumentExportHost
import com.exordos.workspace.android.shell.WorkspaceDocumentExports
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.workspace_android.OrganizationCheckException
import uniffi.workspace_android.checkOrganization

class MainActivity : ComponentActivity() {
    private val profileModel by viewModels<WorkspaceProfileViewModel>()
    private val documentExports by viewModels<WorkspaceDocumentExportHost>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        if (savedInstanceState == null || intent.isWorkspaceNotificationTap()) profileModel.acceptIntent(intent)
        setContent {
            WorkspaceDocumentExports(documentExports) {
                WorkspaceRoot(profileModel, ::checkOrganizationSettings)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        profileModel.acceptIntent(intent)
    }

    override fun onStart() {
        super.onStart()
        profileModel.onForeground()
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
