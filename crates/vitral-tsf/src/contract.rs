use serde_json::{json, Value};

// Only the executed effect has an empty label. Palette previews must stay inert.
pub(crate) fn ai_transform(reply: &Value) -> Option<&Value> {
    let candidate = &reply["candidates"][0];
    let effect = &candidate["effect"];
    (candidate["text"] == "" && effect["type"] == "ai_transform").then_some(effect)
}

// Start rejected so range acquisition and SetText failures share the same path.
pub(crate) fn commit_receipt(reply: &Value, editor: &str, epoch: u64) -> Option<Value> {
    if reply["clipboard_commit"] == true {
        return None;
    }
    Some(json!({
        "commit_id": reply["commit_id"].as_u64()?,
        "composition_revision": reply["composition_revision"].as_u64()?,
        "is_partial": reply["is_partial"].as_bool()?,
        "editor_id": editor, "editor_epoch": epoch,
        "status": "Rejected"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_confirmed_transforms_forward_the_original_instruction() {
        for (mode, instruction) in [("fix_grammar", None), ("custom", Some("保留 A & B"))] {
            let effect = json!({"type":"ai_transform","mode":mode,"instruction":instruction});
            let mut reply = json!({"candidates":[{"text":"命令","effect":effect}]});
            assert!(ai_transform(&reply).is_none());
            reply["candidates"][0]["text"] = json!("");
            assert_eq!(ai_transform(&reply), Some(&effect));
        }
    }

    #[test]
    fn receipts_require_core_identity_and_exclude_clipboard() {
        let mut reply = json!({"commit_id":42,"composition_revision":7,"is_partial":true});
        assert_eq!(
            commit_receipt(&reply, "doc", 9),
            Some(json!({
                "commit_id":42,"composition_revision":7,"is_partial":true,
                "editor_id":"doc","editor_epoch":9,"status":"Rejected"
            }))
        );
        reply["clipboard_commit"] = json!(true);
        assert!(commit_receipt(&reply, "doc", 9).is_none());
        assert!(commit_receipt(&json!({"commit_text":"输入"}), "doc", 9).is_none());
    }
}
