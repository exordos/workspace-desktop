//! Готовит безопасное представление серверной карточки опроса для клиентов.

use super::message_actions::{PollOption, poll_option_voters};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

/// Вопросы и доступность действий из подтверждённого снимка.
pub struct PollDisplay {
    pub questions: Vec<PollQuestionDisplay>, // Вопросы в серверном порядке.
    pub can_vote: bool, // Открытый первый срез с одним вопросом и однозначным выбором.
}

/// Один вопрос с ограниченным набором вариантов.
pub struct PollQuestionDisplay {
    pub id: Uuid,                        // UUID вопроса.
    pub text: String,                    // Пользовательский текст без выполнения разметки.
    pub options: Vec<PollChoiceDisplay>, // Варианты в серверном порядке.
}

/// Вариант и разрешённые атрибуты состояния текущего пользователя.
pub struct PollChoiceDisplay {
    pub id: Uuid,                 // UUID варианта.
    pub text: String,             // Подпись варианта.
    pub selected: bool,           // Подтверждённый личный голос.
    pub can_inspect_voters: bool, // Core подтверждает право посмотреть участников.
}

/// Разбирает подтверждённое тело, сохраняя разрешения на голосование и просмотр.
pub fn poll_display(payload: &Value) -> Option<PollDisplay> {
    if payload.get("kind")?.as_str()? != "poll" {
        return None;
    }
    let rows = payload.get("questions")?.as_array()?;
    if rows.is_empty() || rows.len() > 20 {
        return None;
    }
    let state = payload.get("_poll_state");
    let mut previous_questions = HashSet::new();
    let questions: Vec<_> = rows
        .iter()
        .map(|question| {
            let id = uuid_field(question, "uuid")?;
            if !previous_questions.insert(id) {
                return None;
            }
            project_question(question, payload, state, id)
        })
        .collect::<Option<_>>()?;
    let voted = questions
        .iter()
        .any(|question| question.options.iter().any(|choice| choice.selected));
    let can_vote = state
        .and_then(|state| state.get("is_closed"))
        .and_then(Value::as_bool)
        == Some(false)
        && payload.get("multiple_answers").and_then(Value::as_bool) == Some(false)
        && questions.len() == 1
        && (!voted || payload.get("allow_revote").and_then(Value::as_bool) == Some(true));
    Some(PollDisplay {
        questions,
        can_vote,
    })
}

/// Привязывает выбор и доступ к тому же вопросу, для которого сервер прислал состояние.
fn project_question(
    question: &Value,
    payload: &Value,
    state: Option<&Value>,
    id: Uuid,
) -> Option<PollQuestionDisplay> {
    let rows = question.get("options")?.as_array()?;
    if !(2..=100).contains(&rows.len()) {
        return None;
    }
    let selected: HashSet<_> = state
        .and_then(|state| state.get("my_votes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|vote| uuid_field(vote, "question_uuid") == Some(id))
        .filter_map(|vote| vote.get("option_uuids").and_then(Value::as_array))
        .flatten()
        .filter_map(|value| parse_uuid(value.as_str()?))
        .collect();
    let mut previous_choices = HashSet::new();
    let options = rows
        .iter()
        .map(|option| {
            let option_id = uuid_field(option, "uuid")?;
            if !previous_choices.insert(option_id) {
                return None;
            }
            Some(PollChoiceDisplay {
                id: option_id,
                text: option.get("text")?.as_str()?.to_owned(),
                selected: selected.contains(&option_id),
                can_inspect_voters: poll_option_voters(
                    payload,
                    PollOption {
                        question_id: id,
                        option_id,
                    },
                )
                .is_some_and(|voters| !voters.deadline_only),
            })
        })
        .collect::<Option<_>>()?;
    Some(PollQuestionDisplay {
        id,
        text: question.get("text")?.as_str()?.to_owned(),
        options,
    })
}

/// Читает ненулевой UUID из указанного поля серверного объекта.
fn uuid_field(value: &Value, field: &str) -> Option<Uuid> {
    parse_uuid(value.get(field)?.as_str()?)
}

/// Исключает пустые идентификаторы из доступных действий.
fn parse_uuid(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value).ok().filter(|id| !id.is_nil())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Использует личный выбор только из исходного вопроса и не раскрывает анонимных участников.
    #[test]
    fn projects_only_choices_and_permissions_for_the_exact_question() {
        let question = Uuid::from_u128(1);
        let other_question = Uuid::from_u128(2);
        let option = Uuid::from_u128(3);
        let second = Uuid::from_u128(4);
        let payload = json!({
            "kind":"poll", "is_anonymous":true, "results_visibility":"always",
            "multiple_answers":false, "allow_revote":false,
            "questions":[{"uuid":question,"text":"Вопрос","options":[
                {"uuid":option,"text":"Первый"},{"uuid":second,"text":"Второй"}
            ]}],
            "_poll_state":{"is_closed":false,"my_votes":[{"question_uuid":other_question,"option_uuids":[option]}]}
        });
        let first = poll_display(&payload).unwrap();
        assert!(first.can_vote);
        assert!(!first.questions[0].options[0].selected);
        assert!(!first.questions[0].options[0].can_inspect_voters);
        let mut voted = payload;
        voted["_poll_state"]["my_votes"][0]["question_uuid"] = json!(question);
        let first = poll_display(&voted).unwrap();
        assert!(first.questions[0].options[0].selected);
        assert!(!first.can_vote);
    }
}
