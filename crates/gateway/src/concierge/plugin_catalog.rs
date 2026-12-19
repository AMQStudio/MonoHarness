//! `system.plugin_catalog`: the catalog of installable plugins.
use super::*;

pub(super) fn handle_plugin_catalog(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => return invalid_params(&msg),
    };
    let locale = req_non_empty_str(&args, "locale");
    if let Some(pid) =
        req_non_empty_str(&args, "plugin_id").or_else(|| req_non_empty_str(&args, "id"))
    {
        return match owner.marketplace_info(pid, locale) {
            Ok(mut v) => {
                let visual = owner.plugin_visual_metadata(pid, &[]);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "assistant_scope".to_owned(),
                        json!(visual.assistant_scope.as_str()),
                    );
                    obj.insert("managed".to_owned(), json!(owner.is_plugin_managed(pid)));
                }
                done(v)
            }
            Err(e) => refuse(
                "PLUGIN_CATALOG_FAILED",
                json!({ "code": "PLUGIN_CATALOG_FAILED", "message": e.message }),
            ),
        };
    }
    match owner.marketplace_catalog() {
        Ok(mut v) => {
            for key in ["entries", "online_plugins"] {
                if let Some(arr) = v.get_mut(key).and_then(Value::as_array_mut) {
                    for row in arr {
                        if let Some(obj) = row.as_object_mut()
                            && let Some(id) =
                                obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned)
                        {
                            // Keep catalog list inline under receipt size limit; full details via `plugin_id` / REST icon endpoints.
                            obj.remove("localized_copy");
                            obj.remove("icon_svg");
                            obj.remove("artifact");
                            obj.remove("waist2_compatibility");
                            let visual = owner.plugin_visual_metadata(&id, &[]);
                            obj.insert(
                                "assistant_scope".to_owned(),
                                json!(visual.assistant_scope.as_str()),
                            );
                            obj.insert("managed".to_owned(), json!(owner.is_plugin_managed(&id)));
                        }
                    }
                }
            }
            done(v)
        }
        Err(e) => refuse(
            "PLUGIN_CATALOG_FAILED",
            json!({ "code": "PLUGIN_CATALOG_FAILED", "message": e.message }),
        ),
    }
}
