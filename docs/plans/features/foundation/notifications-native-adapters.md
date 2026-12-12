# Срез уведомлений Windows и Linux

Связанный сценарий: [NTF-001/002](notifications.md). База реализации: `8c06a0c2c4c3a945aed59288891196b9598db2bf`; референс `workspace_ui@fa6eb9f6ca71cf667c0032d6a8197182401bfed5`.

## Цель и границы

Показ баннера входящего личного сообщения и возврат исходной `NotificationClick` в уже работающем приложении через имеющийся фасад. Shell, правила мессенджера, macOS, tray и deep links не меняются. Клик при завершённом процессе, настройка разрешений, группировка и история не входят в срез.

## Выполнение

- Linux: D-Bus session notification adapter отправляет `Notify` с действием `default`, сохраняет цель по ID службы и передаёт `ActionInvoked` через существующий поток кликов. Нет session bus/службы — фасад сообщает `Unavailable`; sync не зависит от доставки.
- Windows: не завершено. Для текущей границы «клик только при работающем процессе» подтверждён более простой кандидат: inbox WinRT `ToastNotificationManager` из crate `windows`, событие `ToastNotification.Activated` и существующий ярлык MSI с `System.AppUserModel.ID`. В MSI уже есть ярлык «Пуск» и `InstallerVersion=500`; interop потребует добавить `ShortcutProperty`. Если процесс завершён, этот путь не даёт нашему приложению обработать клик без COM activator, что остаётся за пределами среза. `AppNotificationManager` — актуальный рекомендуемый API, но для unpackaged приложения требует Windows App SDK runtime и `NotificationInvoked` до `Register()`; он сейчас увеличил бы поставку и interop без пользы для принятой границы. В checkout есть только `windows-sys`, не WinRT проекция; Windows target/toolchain отсутствует в текущей среде, поэтому реализацию нельзя собрать и проверить здесь. Следующий шаг — прототип `windows` crate с `ToastNotificationManager`, добавить AUMID через MSI `ShortcutProperty`, затем собрать на Windows и проверить баннер плюс клик в живом процессе. Фасад пока возвращает контролируемый `Unavailable`.
- Проверка цели и возврат в `shell` остаются прежними. Linux и Windows проверки видимого баннера и клика требуют нативных интерактивных окружений.

## Итог итерации

Фактически проверено: `cargo check-architecture`; `rustfmt --check` и `git diff --check`. Текущий Cargo.lock фиксирует `dbus 0.9.12`; проверка его API подтвердила, что callback-и идут через `Connection::process`, поэтому один worker сначала завершает `Notify`, сохраняет ID, затем обрабатывает сигналы. Реальные compile fixes: клон click sender до closure, tuple `(u32,)` для ответа и `actions.as_slice()`. Удалён буфер неизвестных ID. В harness `/private/tmp/notifications-linux-check` скопирован точный `linux.rs`; `cargo test --offline -- --nocapture` прошёл: 3 теста, включая регистрацию/клик, неизвестный и закрытый ID, статус после остановки worker-а. Это compile/logic-проверка на macOS с реальным dbus crate, без системного notification service. Полная Linux runtime-проверка через Docker недоступна из-за отсутствующих образа/доступа; установлен только `aarch64-apple-darwin`. Прошлый workspace test также упирался в нехватку диска. Не проверено: Linux target/package/runtime и D-Bus actions, Windows target/MSI/banner/click. NTF-001/002 остаются без отметок до полного двухплатформенного и ручного критерия.

## Остаток

1. Реализовать прототип Windows `ToastNotificationManager` через crate `windows`, добавить `System.AppUserModel.ID` в Start Menu shortcut MSI и проверить compile плюс живой клик на Windows.
2. Принять Linux на Ubuntu GNOME и Windows на установленном MSI в интерактивных сессиях, включая клик при свёрнутом окне.
3. Прогнать target/package проверки Windows MSI и Linux архив; только после всех критериев обновить NTF-001/002.
