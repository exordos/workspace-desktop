package com.exordos.workspace.android

import android.content.Context

/** Передаёт Rust доверенные корневые сертификаты Android через системный контекст. */
internal object WorkspaceTls {
    private var initialized: Boolean? = null

    init {
        System.loadLibrary("workspace_android")
    }

    @Synchronized
    fun isAvailable(context: Context): Boolean =
        initialized ?: initialize(context.applicationContext).also { initialized = it }

    @JvmStatic
    private external fun initialize(context: Context): Boolean
}
