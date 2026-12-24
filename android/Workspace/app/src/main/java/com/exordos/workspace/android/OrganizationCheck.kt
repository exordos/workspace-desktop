package com.exordos.workspace.android

/** Ответ, который экран получает после проверки публичных настроек организации. */
sealed interface OrganizationCheck {
    data class Confirmed(val origin: String, val name: String) : OrganizationCheck
    enum class Failure : OrganizationCheck {
        InvalidAddress,
        InvalidConfiguration,
        Unavailable,
    }
}
