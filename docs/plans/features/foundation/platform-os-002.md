# OS-002: пункты разделов в меню трея

## Срез macOS

Основание: `workspace_ui@fa6eb9f6ca71cf667c0032d6a8197182401bfed5`.
В меню macOS добавлены Messenger, Calendar и Mail с русскими и английскими
подписями. Выбор команды поднимает то же окно, затем вызывает существующий
переход клиента по `TopBarSection`; выбранный аккаунт и работающие команды
Show и Quit сохраняют прежнее поведение. Команды доставки принадлежат адаптеру
трея, а выбор раздела остаётся в GPUI-клиенте.

Реализация: `crates/workspace-desktop/src/platform/tray.rs`,
`crates/workspace-desktop/src/gpui_client/platform_window.rs`,
`crates/workspace-desktop/src/gpui_client/mod.rs`,
`crates/workspace-desktop/src/gpui_client/platform_window/tests.rs`,
`crates/workspace-desktop/examples/gpui_macos_window_probe.rs`,
`crates/workspace-desktop/locales/platform/{en,ru}.json`.

## Проверки и остаток

- GPUI тест `general_preferences_apply_language_and_remapped_search` прошёл:
  переход в мессенджер, повторный выбор и сохранение выбранного аккаунта.
  `menu_labels_follow_preferences_and_account_switch` прошёл в общем прогоне и
  проверил все подписи для русского и английского языков.
- `cargo check-architecture` прошёл. Изменённые Rust-файлы прошли
  `rustfmt --edition 2024 --config skip_children=true --check`;
  `git diff --check` прошёл. Общий `cargo fmt --all -- --check` сообщает о
  форматировании четырёх других файлов, не относящихся к срезу.
- `cargo test -p workspace-desktop --features gpui-test --all-targets --no-run`
  собрал библиотеку, бинарники и все примеры. Полный запуск выполнил 556 тестов
  успешно; 11 других проверок UI/истории упали, 8 пропущены по условиям
  окружения. До разрешения локального loopback в песочнице loopback сценарии
  завершались `PermissionDenied`; с разрешением большая часть прошла. Остаточные
  падения относятся к другим сценариям и не затрагивают изменённый код.
- Нужна ручная приёмка на macOS по процедуре «Жизненный цикл окна из строки
  меню macOS» в `docs/plans/modules/shell-platform.md`: скрыть окно красной
  кнопкой, выбрать каждый пункт, проверить фокус и тот же аккаунт, затем Show и
  Quit.
- Нативная приёмка не выполнялась: интерактивно проверить клик по трею,
  восстановление фокуса и профиль в живом macOS окне в этой итерации не удалось.
- OS-002 в целом остаётся незакрытой до нативной приёмки полного сценария.
  Поддержка трея на Windows/Linux — отдельная карточка после анализа адаптеров.
