use gent_types::ConversationActivityFact;
use serde_json::{Value, json};

const CURRENT: &str = "current";

pub(in crate::sqlite) fn value(fact: &ConversationActivityFact) -> serde_json::Result<Value> {
    let mut value = serde_json::to_value(fact)?;
    let Some(released) = fact.released() else {
        return Ok(value);
    };
    let field = match fact {
        ConversationActivityFact::GoalUpdated { .. } => "goal",
        _ => "cause",
    };
    let released = serde_json::to_value(released)?[field].take();
    let current = std::mem::replace(&mut value[field], released);
    value[CURRENT] = json!({ field: current });
    Ok(value)
}

pub(in crate::sqlite) fn text(fact: &ConversationActivityFact) -> serde_json::Result<String> {
    match fact {
        ConversationActivityFact::Terminal { .. }
        | ConversationActivityFact::GoalUpdated { .. } => {
            value(fact).map(|value| value.to_string())
        }
        fact => serde_json::to_string(fact),
    }
}

pub(in crate::sqlite) fn fact(text: &str) -> serde_json::Result<ConversationActivityFact> {
    match serde_json::from_str(text)? {
        ConversationActivityFact::Terminal { .. }
        | ConversationActivityFact::GoalUpdated { .. } => {
            let mut value = serde_json::from_str(text)?;
            restore(&mut value);
            serde_json::from_value(value)
        }
        fact => Ok(fact),
    }
}

pub(in crate::sqlite) fn payload(text: &str) -> rusqlite::Result<Value> {
    let mut payload = serde_json::from_str::<Value>(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    if let Some(activity) = payload.get_mut("activity") {
        restore(activity);
    }
    Ok(payload)
}

fn restore(activity: &mut Value) {
    if let Some(activity) = activity.as_object_mut()
        && let Some(Value::Object(current)) = activity.remove(CURRENT)
    {
        activity.extend(current);
    }
}

#[cfg(test)]
#[path = "stored_activity_tests.rs"]
mod tests;
