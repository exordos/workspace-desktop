package com.exordos.workspace.android

import android.graphics.Bitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File

internal fun ComposeTestRule.captureNextFixture(tag: String, name: String) {
    if (InstrumentationRegistry.getArguments().getString("captureWorkspaceNext") != "true") return
    waitForIdle()
    val context = InstrumentationRegistry.getInstrumentation().targetContext
    val directory = requireNotNull(context.getExternalFilesDir(null))
    val image = onNodeWithTag(tag).captureToImage().asAndroidBitmap()
    try {
        File(directory, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
    } finally {
        image.recycle()
    }
}
