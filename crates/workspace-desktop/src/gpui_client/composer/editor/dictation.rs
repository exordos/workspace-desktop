//! Обновляет только текст текущей голосовой сессии и оставляет остальной черновик на месте.
//! Сначала описаны состояние и событие ручной правки, затем операции начала, обновления и остановки.

use std::ops::Range;

use gpui::{Context, EventEmitter};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::Editor;

/// Сообщает композеру, что пользователь изменил текст во время активной диктовки.
pub(crate) struct DictationEdited;

impl EventEmitter<DictationEdited> for Editor {}

/// Хранит участок редактора, который обновляют снимки одной сессии распознавания.
pub(super) struct SessionState {
    session_id: Uuid,      // Отделяет снимки текущей записи от поздних ответов старой.
    revision: Option<u64>, // Последняя применённая версия полного распознанного текста.
    range: Range<usize>,   // Байты временного текста диктовки и нужных пробелов.
    original_text: Zeroizing<String>, // Выделение до первого результата, чтобы отмена его восстановила.
    original_anchor: usize,           // Положение неподвижного конца выделения до записи.
    original_caret: usize,            // Положение курсора до записи.
    has_transcript: bool,             // Показывает, успела ли модель заменить исходное выделение.
    add_space_before: bool,           // Сохраняет слово слева отделённым от диктовки.
    add_space_after: bool,            // Сохраняет слово справа отделённым от диктовки.
    expected_anchor: usize, // Курсор при последнем обновлении, если пользователь его не двигал.
    expected_caret: usize,  // Подвижный конец выделения при последнем обновлении.
    changed: Option<Range<usize>>, // Часть текста, которую нужно кратко подсветить.
}

/// Видимый диапазон последнего изменения и ключ для отдельного короткого эффекта.
#[derive(Clone)]
pub(super) struct TextEffect {
    pub(super) session_id: Uuid, // Не перезапускает анимацию при обычном перерисовывании.
    pub(super) revision: u64,    // Новый снимок запускает новый эффект.
    pub(super) range: Range<usize>, // Только текст, который изменился в новом снимке.
}

impl Editor {
    /// Начинает голосовой ввод в текущем курсоре, заменяя выделенный текст, если он есть.
    pub(crate) fn begin_dictation(&mut self, session_id: Uuid, cx: &mut Context<Self>) -> bool {
        self.with_current_input(|editor| editor.begin_current_dictation(session_id, cx))
            .unwrap_or(false)
    }

    /// Сохраняет выбранный диапазон под действующим допуском редактора.
    fn begin_current_dictation(&mut self, session_id: Uuid, cx: &mut Context<Self>) -> bool {
        if self.dictation.is_some() || self.composing() || self.text_menu.is_open() {
            return false;
        }

        let selection = self.selection();
        let start = selection.start;
        // Сохраняем естественные пробелы, если диктовка вставляется между соседними словами.
        let left = self.text[..start].chars().next_back();
        let right = self.text[selection.end..].chars().next();
        let add_space_before = needs_space_before(left);
        let add_space_after = needs_space_after(right);
        let original_text = Zeroizing::new(self.text[selection.clone()].to_owned());
        let range = selection;
        self.dictation = Some(SessionState {
            session_id,
            revision: None,
            range,
            original_text,
            original_anchor: self.anchor,
            original_caret: self.caret,
            has_transcript: false,
            add_space_before,
            add_space_after,
            expected_anchor: self.anchor,
            expected_caret: self.caret,
            changed: None,
        });
        cx.notify();
        true
    }

    /// Подставляет полный новый снимок, не меняя текст снаружи диапазона диктовки.
    pub(crate) fn apply_dictation_snapshot(
        &mut self,
        session_id: Uuid,
        revision: u64,
        text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.with_current_input(|editor| {
            editor.apply_current_dictation_snapshot(session_id, revision, text, cx)
        })
        .unwrap_or(false)
    }

    /// Обновляет действующий диапазон с учётом позиции курсора и версии снимка.
    fn apply_current_dictation_snapshot(
        &mut self,
        session_id: Uuid,
        revision: u64,
        text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.dictation.as_ref() else {
            return false;
        };
        if state.session_id != session_id
            || state.revision.is_some_and(|previous| revision <= previous)
        {
            return false;
        }

        let previous_range = state.range.clone();
        let previous_text = self.text[previous_range.clone()].to_owned();
        let add_space_before = state.add_space_before;
        let add_space_after = state.add_space_after;
        let has_transcript = state.has_transcript;
        let follows_text =
            self.anchor == state.expected_anchor && self.caret == state.expected_caret;
        let normalized = super::normalize_lines(text).trim().to_owned();
        if normalized.is_empty() && !has_transcript {
            let state = self.dictation.as_mut().expect("сессия проверена выше");
            state.revision = Some(revision);
            state.changed = None;
            return true;
        }
        let body_start = usize::from(add_space_before && !normalized.is_empty());
        let body_end = body_start + normalized.len();
        let mut replacement = String::with_capacity(
            body_start + normalized.len() + usize::from(add_space_after && !normalized.is_empty()),
        );
        if body_start != 0 {
            replacement.push(' ');
        }
        replacement.push_str(&normalized);
        if add_space_after && !normalized.is_empty() {
            replacement.push(' ');
        }

        let start = previous_range.start;
        let end = start + replacement.len();
        let changed = changed_range(&previous_text, &replacement);
        let body = start + body_start..start + body_end;
        if previous_text != replacement {
            self.text
                .replace_range(previous_range.clone(), &replacement);
            self.references.replaced(
                previous_range.clone(),
                replacement.len(),
                &self.text,
                Vec::new(),
            );
            self.version = self.version.wrapping_add(1);
            self.layout_current = false;

            if follows_text {
                self.anchor = end;
                self.caret = end;
            } else {
                self.anchor =
                    translate_cursor(self.anchor, &previous_range, &previous_text, &replacement);
                self.caret =
                    translate_cursor(self.caret, &previous_range, &previous_text, &replacement);
            }
            self.marked = None;
        }

        let state = self.dictation.as_mut().expect("сессия проверена выше");
        state.revision = Some(revision);
        state.has_transcript = true;
        state.range = start..end;
        let changed_start = (start + changed.start).max(body.start);
        let changed_end = (start + changed.end).min(body.end);
        state.changed = (changed_start < changed_end).then_some(changed_start..changed_end);
        state.expected_anchor = self.anchor;
        state.expected_caret = self.caret;
        if previous_text != replacement {
            cx.notify();
        }
        true
    }

    /// Завершает сессию, оставляя последний показанный текст обычным черновиком.
    pub(crate) fn finish_dictation(&mut self, session_id: Uuid, cx: &mut Context<Self>) -> bool {
        if self
            .dictation
            .as_ref()
            .is_some_and(|state| state.session_id == session_id)
        {
            self.dictation = None;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Убирает только текст этой сессии, если её отменили до завершения записи.
    pub(crate) fn cancel_dictation(
        &mut self,
        session_id: Uuid,
        discard_text: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.dictation.as_ref() else {
            return false;
        };
        if state.session_id != session_id {
            return false;
        }
        let state = self.dictation.take().expect("сессия проверена выше");
        if discard_text && state.has_transcript {
            let _ = self.with_current_input(|editor| {
                editor.replace_with_spans(state.range, &state.original_text, Vec::new(), cx);
                editor.anchor = state.original_anchor;
                editor.caret = state.original_caret;
            });
        }
        cx.notify();
        true
    }

    /// Возвращает диапазон нового текста для краткой подсветки.
    pub(super) fn dictation_text_effect(&self) -> Option<TextEffect> {
        let state = self.dictation.as_ref()?;
        Some(TextEffect {
            session_id: state.session_id,
            revision: state.revision?,
            range: state.changed.clone()?,
        })
    }
}

/// Определяет, нужен ли пробел между прежним текстом и новой диктовкой.
fn needs_space_before(left: Option<char>) -> bool {
    left.is_some_and(|character| {
        !character.is_whitespace() && !matches!(character, '(' | '[' | '{' | '«' | '“' | '„')
    })
}

/// Определяет, нужен ли пробел между диктовкой и прежним текстом справа.
fn needs_space_after(right: Option<char>) -> bool {
    right.is_some_and(|character| character.is_alphanumeric() || matches!(character, '@' | '#'))
}

/// Переносит курсор после замены текста, сохраняя позицию по числу символов.
fn translate_cursor(
    cursor: usize,
    replaced: &Range<usize>,
    previous: &str,
    inserted: &str,
) -> usize {
    if cursor <= replaced.start {
        cursor
    } else if cursor >= replaced.end {
        cursor - (replaced.end - replaced.start) + inserted.len()
    } else {
        // Байтовые смещения старого и нового текста не совпадают, поэтому
        // внутри заменённого участка переносим позицию по числу Unicode-символов.
        let character_offset = previous[..cursor - replaced.start].chars().count();
        replaced.start
            + inserted
                .char_indices()
                .nth(character_offset)
                .map_or(inserted.len(), |(byte_offset, _)| byte_offset)
    }
}

/// Возвращает минимальный новый участок, отличающийся от предыдущего снимка.
fn changed_range(previous: &str, next: &str) -> Range<usize> {
    let prefix_len = previous
        .chars()
        .zip(next.chars())
        .take_while(|(left, right)| left == right)
        .map(|(character, _)| character.len_utf8())
        .sum::<usize>();
    let previous_tail = &previous[prefix_len..];
    let next_tail = &next[prefix_len..];
    let suffix_len = previous_tail
        .chars()
        .rev()
        .zip(next_tail.chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(character, _)| character.len_utf8())
        .sum::<usize>();
    prefix_len..next.len() - suffix_len
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Считает только новую часть снимка и не разрезает многобайтовые символы.
    #[test]
    fn diff_keeps_common_words_and_unicode_boundaries() {
        assert_eq!(changed_range("Привет мир", "Привет, мир"), 12..13);
        assert_eq!(changed_range("Речь", "Речи"), 6..8);
        assert_eq!(changed_range("один два", "один три"), 9..15);
    }

    /// Сдвигает позиции курсора только при изменении участка перед ними.
    #[test]
    fn cursor_translation_preserves_positions_outside_replacement() {
        assert_eq!(translate_cursor(2, &(4..7), "abc", "12345"), 2);
        assert_eq!(translate_cursor(9, &(4..7), "abc", "12345"), 11);
        assert_eq!(translate_cursor(5, &(4..7), "abc", "1"), 5);
    }

    /// Обновляет только диапазон речи и сохраняет текст до и после него.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn revised_snapshot_replaces_live_text_without_touching_neighbors(
        cx: &mut gpui::TestAppContext,
    ) {
        let (editor, _) = cx.add_window_view(|_, cx| Editor::for_composer(cx));
        let session = Uuid::new_v4();
        cx.update(|app| {
            editor.update(app, |editor, cx| {
                editor.text = "Раньше позже".into();
                editor.caret = "Раньше ".len();
                editor.anchor = editor.caret;
                assert!(editor.begin_dictation(session, cx));
                assert!(editor.apply_dictation_snapshot(session, 1, "будет", cx));
                assert_eq!(editor.text, "Раньше будет позже");
                assert!(editor.apply_dictation_snapshot(session, 2, "может быть", cx));
                assert_eq!(editor.text, "Раньше может быть позже");
            });
        });
    }

    /// Не заменяет прежнюю гипотезу устаревшим снимком и не принимает чужую сессию.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn ignores_stale_revision_and_other_session(cx: &mut gpui::TestAppContext) {
        let (editor, _) = cx.add_window_view(|_, cx| Editor::for_composer(cx));
        let session = Uuid::new_v4();
        let other = Uuid::new_v4();
        cx.update(|app| {
            editor.update(app, |editor, cx| {
                assert!(editor.begin_dictation(session, cx));
                assert!(!editor.apply_dictation_snapshot(other, 1, "чужое", cx));
                assert!(editor.apply_dictation_snapshot(session, 2, "актуально", cx));
                assert!(!editor.apply_dictation_snapshot(session, 1, "устарело", cx));
                assert_eq!(editor.text, "актуально");
            });
        });
    }

    /// При отмене возвращает выделение, которое заменил первый снимок распознавания.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn cancel_restores_replaced_selection(cx: &mut gpui::TestAppContext) {
        let (editor, _) = cx.add_window_view(|_, cx| Editor::for_composer(cx));
        let session = Uuid::new_v4();
        cx.update(|app| {
            editor.update(app, |editor, cx| {
                editor.text = "Выбранный текст".into();
                editor.anchor = 0;
                editor.caret = editor.text.len();
                assert!(editor.begin_dictation(session, cx));
                assert!(editor.apply_dictation_snapshot(session, 1, "Надиктовано", cx));
                assert!(editor.cancel_dictation(session, true, cx));
                assert_eq!(editor.text, "Выбранный текст");
                assert_eq!(editor.selection(), 0.."Выбранный текст".len());
            });
        });
    }

    /// Ручная правка сохраняет последний снимок, а поздний хвост уже не меняет поле.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn manual_edit_freezes_latest_transcript(cx: &mut gpui::TestAppContext) {
        let (editor, _) = cx.add_window_view(|_, cx| Editor::for_composer(cx));
        let session = Uuid::new_v4();
        cx.update(|app| {
            editor.update(app, |editor, cx| {
                assert!(editor.begin_dictation(session, cx));
                assert!(editor.apply_dictation_snapshot(session, 1, "Речь", cx));
                let end = editor.text.len();
                editor.replace(end..end, "!", cx);
                assert_eq!(editor.text(), "Речь!");
                assert!(!editor.apply_dictation_snapshot(session, 2, "Речь менялась", cx));
                assert_eq!(editor.text(), "Речь!");
            });
        });
    }

    /// Переносит курсор с не-ASCII смещения на границу и позволяет продолжить ввод.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn revised_unicode_snapshot_keeps_manual_cursor_on_character_boundary(
        cx: &mut gpui::TestAppContext,
    ) {
        let (editor, _) = cx.add_window_view(|_, cx| Editor::for_composer(cx));
        let session = Uuid::new_v4();
        cx.update(|app| {
            editor.update(app, |editor, cx| {
                assert!(editor.begin_dictation(session, cx));
                assert!(editor.apply_dictation_snapshot(session, 1, "abc", cx));
                // Старый расчёт оставил бы курсор на байте 1 внутри первой буквы «я».
                editor.anchor = 1;
                editor.caret = 1;
                assert!(editor.apply_dictation_snapshot(session, 2, "яя", cx));
                assert_eq!(editor.text(), "яя");
                assert_eq!(editor.caret, "я".len());
                assert!(editor.text().is_char_boundary(editor.caret));
                editor.replace(editor.caret..editor.caret, "!", cx);
                assert_eq!(editor.text(), "я!я");
            });
        });
    }
}
