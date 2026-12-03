//! Описывает рабочие сочетания и проверяет ввод, общие для диалога и клавиатуры окна.

use gpui::{Keystroke, Modifiers, actions};

use super::{Language, PreferenceValues};

actions!(workspace_hotkeys, [CancelRecording]);

/// Действие, которое можно назначить на собственное сочетание клавиш.
#[derive(Clone, Copy)]
pub(in crate::gpui_client) struct Shortcut {
    pub id: &'static str,              // Ключ этой команды в профиле.
    pub title: &'static str,           // Ключ подписи команды.
    pub binding: Option<&'static str>, // Стандартное сочетание в синтаксисе GPUI.
}

/// Пункты в порядке Electron, разделённые на три группы.
pub(in crate::gpui_client) const SHORTCUT_GROUPS: [&[Shortcut]; 3] = [
    &[
        Shortcut {
            id: "navigation.back",
            title: "hotkeys.actions.navigation.back",
            binding: Some("alt-left"),
        },
        Shortcut {
            id: "navigation.forward",
            title: "hotkeys.actions.navigation.forward",
            binding: Some("alt-right"),
        },
        Shortcut {
            id: "navigation.messenger",
            title: "hotkeys.actions.navigation.messenger",
            binding: None,
        },
        Shortcut {
            id: "navigation.calendar",
            title: "hotkeys.actions.navigation.calendar",
            binding: None,
        },
        Shortcut {
            id: "navigation.mail",
            title: "hotkeys.actions.navigation.mail",
            binding: None,
        },
        Shortcut {
            id: "navigation.calls",
            title: "hotkeys.actions.navigation.calls",
            binding: None,
        },
        Shortcut {
            id: "navigation.activity",
            title: "hotkeys.actions.navigation.activity",
            binding: None,
        },
        Shortcut {
            id: "navigation.chatSearch",
            title: "hotkeys.actions.navigation.chatSearch",
            binding: Some("secondary-k"),
        },
        Shortcut {
            id: "navigation.folderList",
            title: "hotkeys.actions.navigation.folderList",
            binding: None,
        },
    ],
    &[
        Shortcut {
            id: "interface.theme",
            title: "hotkeys.actions.interface.theme",
            binding: None,
        },
        Shortcut {
            id: "interface.help",
            title: "hotkeys.actions.interface.help",
            binding: Some("secondary-/"),
        },
        Shortcut {
            id: "interface.sidebar",
            title: "hotkeys.actions.interface.sidebar",
            binding: Some("secondary-\\"),
        },
        Shortcut {
            id: "interface.infoPanel",
            title: "hotkeys.actions.interface.infoPanel",
            binding: Some("secondary-."),
        },
        Shortcut {
            id: "interface.quoteMessage",
            title: "hotkeys.actions.interface.quoteMessage",
            binding: Some("ctrl-l"),
        },
    ],
    &[
        Shortcut {
            id: "composer.editLastMessage",
            title: "hotkeys.actions.composer.editLastMessage",
            binding: Some("up"),
        },
        Shortcut {
            id: "composer.bold",
            title: "hotkeys.actions.composer.bold",
            binding: Some("secondary-b"),
        },
        Shortcut {
            id: "composer.italic",
            title: "hotkeys.actions.composer.italic",
            binding: Some("secondary-i"),
        },
        Shortcut {
            id: "composer.strike",
            title: "hotkeys.actions.composer.strike",
            binding: Some("shift-secondary-x"),
        },
        Shortcut {
            id: "composer.code",
            title: "hotkeys.actions.composer.code",
            binding: Some("secondary-e"),
        },
        DICTATION_SHORTCUT,
        DICTATION_HOLD_SHORTCUT,
    ],
];

/// Переключает диктовку жестом модификаторов после их отпускания.
pub(in crate::gpui_client) const DICTATION_SHORTCUT: Shortcut = Shortcut {
    id: "composer.dictationToggle",
    title: "hotkeys.actions.composer.dictationToggle",
    binding: Some("modifiers:alt-shift"),
};

/// Удерживает клавиши, пока пользователь диктует.
pub(in crate::gpui_client) const DICTATION_HOLD_SHORTCUT: Shortcut = Shortcut {
    id: "composer.dictationHold",
    title: "hotkeys.actions.composer.dictationHold",
    binding: Some(if cfg!(target_os = "macos") {
        "modifier:left-command"
    } else {
        "ctrl-shift-space"
    }),
};

/// Физическая сторона клавиши Command для режима удержания.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_client) enum ModifierSide {
    LeftCommand,
    RightCommand,
}

/// Кодирует сторону Command для хранения в настройках.
#[cfg(target_os = "macos")]
pub(in crate::gpui_client) fn side_binding(side: ModifierSide) -> &'static str {
    match side {
        ModifierSide::LeftCommand => "modifier:left-command",
        ModifierSide::RightCommand => "modifier:right-command",
    }
}

/// Разбирает назначение физической стороны Command.
pub(in crate::gpui_client) fn parse_modifier_side(binding: &str) -> Option<ModifierSide> {
    match binding {
        "modifier:left-command" => Some(ModifierSide::LeftCommand),
        "modifier:right-command" => Some(ModifierSide::RightCommand),
        _ => None,
    }
}

/// Системные сочетания для справки. Пользователь не может изменить их здесь.
pub(in crate::gpui_client) const FIXED: [Shortcut; 5] = [
    Shortcut {
        id: "fixed.cancel",
        title: "hotkeys.fixed.cancel",
        binding: Some("escape"),
    },
    Shortcut {
        id: "fixed.focus",
        title: "hotkeys.fixed.focus",
        binding: Some("tab"),
    },
    Shortcut {
        id: "fixed.send",
        title: "hotkeys.fixed.send",
        binding: Some("enter"),
    },
    Shortcut {
        id: "fixed.editing",
        title: "hotkeys.fixed.editing",
        binding: Some("secondary-c"),
    },
    Shortcut {
        id: "fixed.focusZones",
        title: "hotkeys.fixed.focusZones",
        binding: Some("f6"),
    },
];

impl Shortcut {
    /// Показывает, относится ли назначение к запуску или остановке диктовки.
    pub fn is_dictation(self) -> bool {
        matches!(
            self.id,
            "composer.dictationToggle" | "composer.dictationHold"
        )
    }

    /// Возвращает название действия в выбранной локали.
    pub fn title(self, language: Language) -> &'static str {
        language.tr(self.title)
    }

    /// Показывает пояснение двух команд, которые зависят от фокуса и контекста.
    pub fn hint(self, language: Language) -> Option<&'static str> {
        match self.id {
            "interface.quoteMessage" => Some(language.tr("hotkeys.quoteHint")),
            "composer.editLastMessage" => Some(language.tr("hotkeys.editLastMessageHint")),
            _ => None,
        }
    }

    /// Читает замену пользователя или стандартную клавишу действия.
    pub fn binding(self, settings: &PreferenceValues) -> Option<&str> {
        settings
            .hotkeys
            .get(self.id)
            .map_or(self.binding, Option::as_deref)
    }
}

/// Причина, по которой сочетание нельзя назначить.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_client) enum BindingError {
    Invalid,  // GPUI не понял запись клавиши.
    Reserved, // Сочетание нужно системе, редактору или обходу фокуса.
    Conflict, // Клавиша уже назначена другому действию.
}

/// Проверяет, что маска содержит один или два модификатора.
fn valid_modifier_gesture(modifiers: Modifiers) -> bool {
    let count = [
        modifiers.control,
        modifiers.alt,
        modifiers.shift,
        modifiers.platform,
        modifiers.function,
    ]
    .into_iter()
    .filter(|pressed| *pressed)
    .count();
    (1..=2).contains(&count)
}

/// Не разрешает сочетание Control+Option, зарезервированное VoiceOver на macOS.
#[cfg(target_os = "macos")]
fn safe_modifier_gesture(modifiers: Modifiers) -> bool {
    valid_modifier_gesture(modifiers) && !(modifiers.control && modifiers.alt)
}

/// На остальных системах разрешает любую маску в пределах двух модификаторов.
#[cfg(not(target_os = "macos"))]
fn safe_modifier_gesture(modifiers: Modifiers) -> bool {
    valid_modifier_gesture(modifiers)
}

/// Кодирует одиночный или парный жест в формате настроек горячих клавиш.
pub(in crate::gpui_client) fn modifier_binding(modifiers: Modifiers) -> String {
    let names = [
        (modifiers.control, "control"),
        (modifiers.alt, "alt"),
        (modifiers.shift, "shift"),
        (modifiers.platform, "platform"),
        (modifiers.function, "function"),
    ];
    let suffix = names
        .into_iter()
        .filter_map(|(pressed, name)| pressed.then_some(name))
        .collect::<Vec<_>>()
        .join("-");
    format!("modifiers:{suffix}")
}

/// Разбирает сохранённый жест модификаторов в его точную маску.
pub(in crate::gpui_client) fn parse_modifier_binding(binding: &str) -> Option<Modifiers> {
    let suffix = binding.strip_prefix("modifiers:")?;
    let mut modifiers = Modifiers::default();
    for name in suffix.split('-') {
        let pressed = match name {
            "control" if !modifiers.control => &mut modifiers.control,
            "alt" if !modifiers.alt => &mut modifiers.alt,
            "shift" if !modifiers.shift => &mut modifiers.shift,
            "platform" if !modifiers.platform => &mut modifiers.platform,
            "function" if !modifiers.function => &mut modifiers.function,
            _ => return None,
        };
        *pressed = true;
    }
    valid_modifier_gesture(modifiers).then_some(modifiers)
}

/// Собирает чистый жест модификаторов и срабатывает только после отпускания всей группы.
#[derive(Default)]
pub(in crate::gpui_client) struct ModifierGesture {
    active: bool,         // Пользователь уже нажал часть жеста.
    candidate: Modifiers, // Все клавиши, входившие в жест до отпускания.
    cancelled: bool,      // Обычная клавиша или лишний модификатор отменили жест.
}

impl ModifierGesture {
    /// Обновляет нажатые клавиши; возвращает жест только при полном отпускании.
    pub(in crate::gpui_client) fn update(&mut self, modifiers: Modifiers) -> Option<Modifiers> {
        if !modifiers.modified() {
            let completed =
                (self.active && !self.cancelled && valid_modifier_gesture(self.candidate))
                    .then_some(self.candidate);
            self.reset();
            return completed;
        }

        if self.cancelled {
            return None;
        }

        if !self.active {
            self.active = true;
            self.candidate = modifiers;
        } else {
            self.candidate.control |= modifiers.control;
            self.candidate.alt |= modifiers.alt;
            self.candidate.shift |= modifiers.shift;
            self.candidate.platform |= modifiers.platform;
            self.candidate.function |= modifiers.function;
        }

        if !safe_modifier_gesture(self.candidate) {
            self.cancelled = true;
        }
        None
    }

    /// Подтверждает, что пользователь всё ещё держит весь исходный жест.
    pub(in crate::gpui_client) fn matches_active(&self, modifiers: Modifiers) -> bool {
        self.active && !self.cancelled && self.candidate == modifiers
    }

    /// Отменяет текущий жест и игнорирует его остаток до полного отпускания.
    pub(in crate::gpui_client) fn cancel(&mut self) {
        if self.active {
            self.cancelled = true;
        }
    }

    /// Сбрасывает состояние после смены фокуса или завершения диктовки.
    pub(in crate::gpui_client) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl BindingError {
    /// Показывает причину рядом с полем записи.
    pub fn message(self, language: Language) -> &'static str {
        match self {
            Self::Invalid => language.tr("hotkeys.invalid"),
            Self::Reserved => language.tr("hotkeys.reserved"),
            Self::Conflict => language.tr("hotkeys.conflict"),
        }
    }
}

/// Проверяет, что клавиша свободна и не перехватывает стандартную команду.
pub(in crate::gpui_client) fn validate(
    shortcut: Shortcut,
    binding: &str,
    settings: &PreferenceValues,
    dictation_enabled: bool,
) -> Result<(), BindingError> {
    if let Some(side) = parse_modifier_side(binding) {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = side;
            return Err(BindingError::Invalid);
        }
        #[cfg(target_os = "macos")]
        {
            if shortcut.id != DICTATION_HOLD_SHORTCUT.id {
                return Err(BindingError::Invalid);
            }
            if SHORTCUT_GROUPS.into_iter().flatten().any(|other| {
                other.id != shortcut.id
                    && other.binding(settings).and_then(parse_modifier_side) == Some(side)
            }) {
                return Err(BindingError::Conflict);
            }
            return Ok(());
        }
    }
    if binding.starts_with("modifiers:") {
        let gesture = parse_modifier_binding(binding).ok_or(BindingError::Invalid)?;
        if !shortcut.is_dictation() {
            return Err(BindingError::Invalid);
        }
        if !safe_modifier_gesture(gesture) {
            return Err(BindingError::Reserved);
        }
        if SHORTCUT_GROUPS.into_iter().flatten().any(|other| {
            other.id != shortcut.id
                && other
                    .binding(settings)
                    .and_then(parse_modifier_binding)
                    .is_some_and(|assigned| assigned == gesture)
        }) {
            return Err(BindingError::Conflict);
        }
        return Ok(());
    }

    let candidate = Keystroke::parse(binding).map_err(|_| BindingError::Invalid)?;
    let modifiers = candidate.modifiers;
    let key = candidate.key.as_str();
    let command = modifiers.platform || modifiers.control;
    let command_only = command && !modifiers.alt && !modifiers.shift;
    let plain_edit_last =
        shortcut.id == "composer.editLastMessage" && key == "up" && !modifiers.modified();
    let quote = shortcut.id == "interface.quoteMessage" && binding == "ctrl-l";
    let plain_hold_key = shortcut.id == DICTATION_HOLD_SHORTCUT.id
        && modifiers == Modifiers::default()
        && (key == "space"
            || key.chars().count() == 1
                && key.chars().next().is_some_and(|character| {
                    !character.is_control() && !character.is_whitespace()
                }));
    if matches!(
        key,
        "escape" | "tab" | "enter" | "f6" | "control" | "alt" | "shift" | "platform" | "function"
    ) || (!modifiers.control
        && !modifiers.platform
        && !modifiers.alt
        && !plain_edit_last
        && !plain_hold_key)
        || (command && matches!(key, "+" | "=" | "-" | "0"))
        || (command && modifiers.shift && matches!(key, "r" | "t" | "z"))
        || (command_only && key.len() == 1 && "acfvxlnorpstwyzq123456789".contains(key) && !quote)
        || (key == "insert" && (command || modifiers.shift))
        || (key == "delete" && modifiers.shift)
        || (key == "f4" && modifiers.alt)
    {
        return Err(BindingError::Reserved);
    }
    if available_shortcuts(dictation_enabled).any(|other| {
        other.id != shortcut.id
            && other
                .binding(settings)
                .filter(|binding| !binding.starts_with("modifiers:"))
                .and_then(|binding| Keystroke::parse(binding).ok())
                .is_some_and(|assigned| {
                    assigned.modifiers == candidate.modifiers && assigned.key == candidate.key
                })
    }) {
        return Err(BindingError::Conflict);
    }
    Ok(())
}

/// Запоминает физическую клавишу GPUI без результата системной композиции.
pub(in crate::gpui_client) fn binding_from_key(key: &Keystroke) -> String {
    Keystroke {
        key_char: None,
        ..key.clone()
    }
    .unparse()
}

/// Находит действие для клавиши с учётом отключения и выбора профиля.
pub(in crate::gpui_client) fn matching(
    key: &Keystroke,
    settings: &PreferenceValues,
    dictation_enabled: bool,
) -> Option<Shortcut> {
    if !settings.hotkeys_enabled {
        return None;
    }
    let plain_hold_matches = dictation_enabled
        && DICTATION_HOLD_SHORTCUT
            .binding(settings)
            .filter(|binding| parse_modifier_side(binding).is_none())
            .and_then(|binding| Keystroke::parse(binding).ok())
            .is_some_and(|assigned| assigned.key == key.key && assigned.modifiers == key.modifiers);
    if !plain_hold_matches
        && (!key.modifiers.control
            && !key.modifiers.alt
            && !key.modifiers.platform
            && key.key != "up")
    {
        return None;
    }
    available_shortcuts(dictation_enabled).find(|shortcut| {
        shortcut.binding(settings).is_some_and(|current| {
            !current.starts_with("modifiers:")
                && Keystroke::parse(current)
                    .is_ok_and(|parsed| parsed.key == key.key && parsed.modifiers == key.modifiers)
        })
    })
}

/// Перечисляет команды, доступные на текущей платформе.
fn available_shortcuts(dictation_enabled: bool) -> impl Iterator<Item = Shortcut> {
    SHORTCUT_GROUPS
        .into_iter()
        .flatten()
        .copied()
        .filter(move |shortcut| dictation_enabled || !shortcut.is_dictation())
}

/// Показывает сочетание в короткой записи текущей платформы.
pub(in crate::gpui_client) fn format(binding: &str) -> String {
    if let Some(side) = parse_modifier_side(binding) {
        return match side {
            ModifierSide::LeftCommand => "⌘L".into(),
            ModifierSide::RightCommand => "⌘R".into(),
        };
    }
    if let Some(gesture) = parse_modifier_binding(binding) {
        #[cfg(target_os = "macos")]
        let names = ["⌃", "⌥", "⇧", "⌘", "fn"];
        #[cfg(not(target_os = "macos"))]
        let names = ["Ctrl", "Alt", "Shift", "Super", "Fn"];
        return [
            gesture.control,
            gesture.alt,
            gesture.shift,
            gesture.platform,
            gesture.function,
        ]
        .into_iter()
        .zip(names)
        .filter_map(|(active, name)| active.then_some(name))
        .collect::<Vec<_>>()
        .join(" ");
    }

    let Ok(key) = Keystroke::parse(binding) else {
        return binding.into();
    };
    let Modifiers {
        control,
        alt,
        shift,
        platform,
        function,
    } = key.modifiers;
    let key_label = match key.key.as_str() {
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "tab" => "⇥".into(),
        "enter" => "↵".into(),
        "escape" => "Esc".into(),
        "backspace" => "⌫".into(),
        "delete" => "⌦".into(),
        "space" => "Space".into(),
        key => key.to_uppercase(),
    };
    #[cfg(target_os = "macos")]
    let modifiers = ["⌃", "⌥", "⇧", "⌘", "fn"];
    #[cfg(not(target_os = "macos"))]
    let modifiers = ["Ctrl", "Alt", "Shift", "Super", "Fn"];
    [control, alt, shift, platform, function]
        .into_iter()
        .zip(modifiers)
        .filter_map(|(active, glyph)| active.then_some(glyph))
        .chain(std::iter::once(key_label.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Форматирует назначение, учитывая подписи выбранного языка.
pub(in crate::gpui_client) fn format_for(binding: &str, language: Language) -> String {
    match parse_modifier_side(binding) {
        Some(ModifierSide::LeftCommand) => {
            #[cfg(target_os = "macos")]
            let key = "hotkeys.leftCommand";
            #[cfg(target_os = "windows")]
            let key = "hotkeys.leftWindows";
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let key = "hotkeys.leftSuper";
            language.tr(key).into()
        }
        Some(ModifierSide::RightCommand) => {
            #[cfg(target_os = "macos")]
            let key = "hotkeys.rightCommand";
            #[cfg(target_os = "windows")]
            let key = "hotkeys.rightWindows";
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let key = "hotkeys.rightSuper";
            language.tr(key).into()
        }
        None => format(binding),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modifiers(control: bool, alt: bool, shift: bool, platform: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            platform,
            function: false,
        }
    }

    /// Проверяет каноничную запись и формат отображения парного жеста.
    #[test]
    fn modifier_bindings_round_trip_and_format() {
        let gesture = modifiers(false, true, true, false);
        let binding = modifier_binding(gesture);
        assert_eq!(binding, "modifiers:alt-shift");
        assert_eq!(parse_modifier_binding(&binding), Some(gesture));
        #[cfg(target_os = "macos")]
        assert_eq!(format(&binding), "⌥ ⇧");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(format(&binding), "Alt Shift");
        assert!(parse_modifier_binding("modifiers:shift-shift").is_none());
        assert!(parse_modifier_binding("modifiers:").is_none());
    }

    /// Возвращает парный жест только после отпускания всех его клавиш.
    #[test]
    fn modifier_gesture_finishes_on_full_release() {
        let mut gesture = ModifierGesture::default();
        let alt = modifiers(false, true, false, false);
        let alt_shift = modifiers(false, true, true, false);
        let shift = modifiers(false, false, true, false);
        assert_eq!(gesture.update(alt), None);
        assert_eq!(gesture.update(alt_shift), None);
        assert_eq!(gesture.update(shift), None);
        assert_eq!(gesture.update(Modifiers::default()), Some(alt_shift));
        assert_eq!(gesture.update(Modifiers::default()), None);
    }

    /// Лишняя клавиша отменяет жест, а отмена без начатого жеста ничего не блокирует.
    #[test]
    fn modifier_gesture_cancel_and_extra_key() {
        let mut gesture = ModifierGesture::default();
        let alt = modifiers(false, true, false, false);
        let alt_shift = modifiers(false, true, true, false);
        gesture.cancel();
        assert_eq!(gesture.update(Modifiers::default()), None);
        assert_eq!(gesture.update(alt_shift), None);
        assert!(gesture.matches_active(alt_shift));
        assert_eq!(gesture.update(Modifiers::default()), Some(alt_shift));
        assert!(!gesture.matches_active(alt_shift));
        assert_eq!(gesture.update(alt), None);
        gesture.cancel();
        assert!(!gesture.matches_active(alt));
        assert_eq!(gesture.update(Modifiers::default()), None);
    }

    /// Третий модификатор отменяет группу до отпускания всех клавиш.
    #[test]
    fn modifier_gesture_disarms_after_third_modifier() {
        let mut gesture = ModifierGesture::default();
        let alt_shift = modifiers(false, true, true, false);
        let alt_shift_command = modifiers(false, true, true, true);
        assert_eq!(gesture.update(alt_shift), None);
        assert_eq!(gesture.update(alt_shift_command), None);
        assert_eq!(gesture.update(Modifiers::default()), None);
    }

    /// Проверяет резервирование, конфликты и удаление стандартного сочетания.
    #[test]
    fn refuses_reserved_and_conflicting_assignments() {
        let search = SHORTCUT_GROUPS[0][7];
        let mut settings = PreferenceValues::default();
        assert_eq!(
            validate(search, "tab", &settings, true),
            Err(BindingError::Reserved)
        );
        assert_eq!(
            validate(search, "secondary-b", &settings, true),
            Err(BindingError::Conflict)
        );
        assert_eq!(validate(search, "ctrl-shift-j", &settings, true), Ok(()));
        settings.hotkeys.insert(search.id.into(), None);
        assert!(matching(&Keystroke::parse("secondary-k").unwrap(), &settings, true).is_none());
        settings
            .hotkeys
            .insert(search.id.into(), Some("alt-j".into()));
        assert_eq!(
            matching(&Keystroke::parse("alt-j").unwrap(), &settings, true)
                .unwrap()
                .id,
            search.id
        );
    }

    /// Сохранённая клавиша скрытой диктовки не мешает остальным назначениям.
    #[test]
    fn hidden_dictation_shortcuts_do_not_reserve_or_match_keys() {
        let search = SHORTCUT_GROUPS[0][7];
        let mut settings = PreferenceValues::default();
        let binding = "alt-j";
        let key = Keystroke::parse(binding).unwrap();
        settings
            .hotkeys
            .insert(DICTATION_HOLD_SHORTCUT.id.into(), Some(binding.into()));

        assert!(matching(&key, &settings, false).is_none());
        assert_eq!(validate(search, binding, &settings, false), Ok(()));
        assert_eq!(
            matching(&key, &settings, true).unwrap().id,
            DICTATION_HOLD_SHORTCUT.id
        );
        assert_eq!(
            validate(search, binding, &settings, true),
            Err(BindingError::Conflict)
        );
    }

    /// Разрешает простые клавиши только для режима удержания и сохраняет выбор профиля.
    #[test]
    fn hold_shortcut_accepts_plain_keys_and_sided_command() {
        let hold = DICTATION_HOLD_SHORTCUT;
        let mut settings = PreferenceValues::default();
        assert_eq!(validate(hold, "space", &settings, true), Ok(()));
        assert_eq!(validate(hold, "a", &settings, true), Ok(()));
        assert_eq!(validate(hold, "7", &settings, true), Ok(()));
        assert_eq!(
            validate(hold, "tab", &settings, true),
            Err(BindingError::Reserved)
        );
        assert_eq!(
            validate(hold, "secondary-b", &settings, true),
            Err(BindingError::Conflict)
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            validate(
                DICTATION_SHORTCUT,
                "modifier:right-command",
                &settings,
                true
            ),
            Err(BindingError::Invalid)
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            parse_modifier_side("modifier:left-command"),
            Some(ModifierSide::LeftCommand)
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            parse_modifier_side("modifier:right-command"),
            Some(ModifierSide::RightCommand)
        );
        #[cfg(target_os = "macos")]
        assert_eq!(hold.binding(&settings), Some("modifier:left-command"));
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(hold.binding(&settings), Some("ctrl-shift-space"));
            assert_eq!(validate(hold, "ctrl-shift-space", &settings, true), Ok(()));
        }
        settings.hotkeys.insert(hold.id.into(), None);
        assert_eq!(hold.binding(&settings), None);
        settings.hotkeys.insert(hold.id.into(), Some("й".into()));
        assert_eq!(hold.binding(&settings), Some("й"));
        assert_eq!(validate(hold, "й", &settings, true), Ok(()));
    }

    /// Разрешает вложенные жесты, но запрещает точный дубль и Control+Option VoiceOver.
    #[cfg(target_os = "macos")]
    #[test]
    fn modifier_shortcuts_allow_overlap_but_reject_duplicates_and_voiceover() {
        let settings = PreferenceValues::default();
        let alt = modifier_binding(modifiers(false, true, false, false));
        let alt_shift = modifier_binding(modifiers(false, true, true, false));
        assert_eq!(
            validate(DICTATION_HOLD_SHORTCUT, &alt, &settings, true),
            Ok(())
        );
        assert_eq!(
            validate(DICTATION_HOLD_SHORTCUT, &alt_shift, &settings, true),
            Err(BindingError::Conflict)
        );
        assert_eq!(
            validate(
                DICTATION_HOLD_SHORTCUT,
                &modifier_binding(modifiers(true, true, false, false)),
                &settings,
                true,
            ),
            Err(BindingError::Reserved)
        );
        assert!(
            DICTATION_SHORTCUT
                .binding(&settings)
                .is_some_and(|binding| parse_modifier_binding(binding)
                    == Some(modifiers(false, true, true, false)))
        );
        let mut changed = settings.clone();
        changed
            .hotkeys
            .insert(DICTATION_SHORTCUT.id.into(), Some(alt.clone()));
        assert_eq!(
            DICTATION_HOLD_SHORTCUT.binding(&settings),
            Some("modifier:left-command")
        );
        assert!(
            matching(
                &Keystroke {
                    modifiers: Modifiers::default(),
                    key: "alt".into(),
                    key_char: None,
                },
                &changed,
                true,
            )
            .is_none()
        );
    }
}
