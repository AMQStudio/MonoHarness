//! Checks the `display` items a plugin puts beside its result.

use monoharness_protocol::{DisplayItem, MAX_DISPLAY_ITEMS, MAX_DISPLAY_TEXT_BYTES, Receipt};
use serde_json::Value;

/// Keeps the valid items of `receipt` and returns how many were dropped. The rest of the result
/// is not touched.
pub(super) fn check_display(receipt: &mut Receipt) -> usize {
    let Some(detail) = receipt.detail.as_deref() else {
        return 0;
    };
    if !detail.contains("\"display\"") {
        return 0;
    }
    let Ok(Value::Object(mut result)) = serde_json::from_str::<Value>(detail) else {
        return 0;
    };
    let given = match result.remove("display") {
        Some(Value::Array(items)) => items,
        Some(_) => vec![Value::Null],
        None => return 0,
    };
    let count = given.len();
    let mut left = MAX_DISPLAY_TEXT_BYTES;
    let valid: Vec<DisplayItem> = given
        .into_iter()
        .take(MAX_DISPLAY_ITEMS)
        .filter_map(|item| serde_json::from_value::<DisplayItem>(item).ok())
        .filter(DisplayItem::is_valid)
        .map(|mut item| {
            item.cut(left);
            left -= item.text_len();
            item
        })
        .collect();
    let dropped = count - valid.len();
    if !valid.is_empty() {
        result.insert("display".to_owned(), serde_json::json!(valid));
    }
    receipt.detail = Some(Value::Object(result).to_string());
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::{ActionId, CapabilityId, ReceiptOutcome, Time};
    use serde_json::json;

    #[test]
    fn only_known_items_stay() {
        let diff = json!({ "type": "diff", "path": "a.txt", "change": "created", "patch": "" });
        let detail = json!({ "ok": true, "display": [
            diff, { "type": "chart", "data": [] }, { "type": "terminal", "command": " " }, 7,
        ]});
        let mut receipt = Receipt {
            action_id: ActionId::new("a"),
            capability_id: CapabilityId::new("x.y"),
            outcome: ReceiptOutcome::Done,
            reason_code: None,
            detail: Some(detail.to_string()),
            termination_reason: None,
            progress: None,
            delivered_units: None,
            h_act: None,
            timestamp_ms: Time::from_millis(1),
        };
        assert_eq!(check_display(&mut receipt), 3);
        let kept: Value = serde_json::from_str(&receipt.detail.expect("detail")).expect("json");
        assert_eq!(kept, json!({ "ok": true, "display": [diff] }));
    }
}
