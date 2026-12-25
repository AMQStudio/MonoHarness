# Design

Every function on the list was checked for callers in production code, the lab and tests. "Lines" counts the function
only. The coordinator's list has 171 functions; all have a verdict here.

Rules for the deletion:

1. Delete a function, run the compiler, then delete what became unused (fields, types, re-exports).
2. A named test that only asserts the deleted function is deleted.
3. A named test that asserts behaviour a user or plugin can see is kept and calls the production function instead.
4. If a deletion would change a prompt, an event or a wire message, stop: the verdict was wrong. Leave it and report it.

## Missing wire (a behaviour bug) (15 functions, 319 lines)

| Functions | Verdict and reason |
|---|---|
| `reconsider_digests_from_events` (valve/valve.rs, 44), `cancel_queued_digests` (valve/valve.rs, 21), `drain_due_digests` (valve/valve.rs, 17), `pending_items` (valve/quiet_hours.rs, 3), `digest_queue_mut` (valve/valve.rs, 3), `proactive_cap_tracker` (valve/valve.rs, 3) | `proactive-delivery`: held messages are never delivered; replaced by the commitment book, then deleted |
| `replay_peer_loop_from_events` (valve/snapshot.rs, 77) | `proactive-delivery`: the bot-loop count is never fed; read from core state, then this copy goes |
| `update_lesson_credence` (core/skills.rs, 26), `record_cited_outcome` (core/lib.rs, 20), `link_action_to_procedure` (core/lib.rs, 3) | `skill-self-improvement`: results of learned procedures and lessons are never recorded |
| `cancel_action_on_body` (gateway/waist2.rs, 28) | Stop never reaches the plugin; fixed in another task |
| `can_access_historical_actor_item` (gateway/identity.rs, 27) | `guardrail-wires`: private items from before an account link stay visible; the rule moves into `VisibleScope`, then this copy goes |
| `query_body_state` (gateway/waist2.rs, 23) | `resume-turns-after-restart`: open actions are never settled after a restart |
| `should_activate_for` (gateway/supervisor.rs, 13) | `remove-unused-code` task 4: plugins with `on_capability`, `on_place` or `on_ui` never start on demand; the fix is small, no security effect |
| `narrow_hook_decision` (gateway/supervisor.rs, 11) | `guardrail-wires`: a plugin's "deny" is ignored |

## Superseded or dead: delete with its tests (112 functions, 1344 lines)

**The web chat uses sessions; only `chat_turn_submit*` of this file is used**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `chat_attachment_stage` | gateway/chat.rs | 63 | `gateway/webui_first_tests.rs::attachment_staged_via_owner_reaches_provider_request` |
| `chat_places_list` | gateway/chat.rs | 43 | `gateway/webui_first_tests.rs::chat_places_lifecycle_and_history` |
| `chat_history` | gateway/chat.rs | 34 | `gateway/webui_first_tests.rs::chat_places_lifecycle_and_history` |
| `chat_places_create` | gateway/chat.rs | 31 | `gateway/webui_first_tests.rs::chat_places_lifecycle_and_history` |
| `chat_places_rename` | gateway/chat.rs | 24 | `gateway/webui_first_tests.rs::chat_places_lifecycle_and_history` |
| `chat_places_delete` | gateway/chat.rs | 14 | `gateway/webui_first_tests.rs::chat_places_lifecycle_and_history` |

**The variant with more arguments is used**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `start_with_configured_core` | gateway/runtime.rs | 23 | `gateway/gateway_tests.rs::config_loaded_carries_configured_daily_token_budget`<br>`gateway/gateway_tests.rs::soul_core_config_loads_and_rejects_bad_inputs` |
| `issue_session` | web/auth.rs | 22 | `web/auth.rs::sessions_issue_lookup_and_revoke` |
| `try_handle_slash_command_with_descriptors` | gateway/commands.rs | 19 | none |
| `prepare_request` | gateway/provider.rs | 19 | `gateway/gateway_tests.rs::gateway_sends_configured_headers_and_per_purpose_limits_via_mock_provider`<br>`gateway/registry_admin_tests.rs::purpose_alias_routes_classify_to_its_alias_and_reason_to_the_main_alias` |
| `with_provider` | gateway/provider.rs | 17 | `gateway/gateway_tests.rs::gateway_sends_configured_headers_and_per_purpose_limits_via_mock_provider`<br>`gateway/gateway_tests.rs::invoke`<br>`gateway/provider.rs::concurrency_limit_fails_closed_without_provider_invocation` |
| `step_queued` | core/lib.rs | 11 | `core/core_foundation.rs::three_class_queue_priority_overflow_and_single_preemption_receipt` |
| `execute_service_with` | cli/service.rs | 10 | `cli/service.rs::openrc_dry_run_and_install_generate_expected_script`<br>`cli/service.rs::openrc_web_and_both_targets_set_need_dependency_and_order`<br>`cli/service.rs::systemd_print_install_status_and_uninstall_work_cleanly`<br>`cli/service.rs::systemd_web_and_both_targets_generate_ordered_units_and_lifecycle`<br>`cli/service.rs::windows_print_install_uninstall_and_status_json` |
| `execute_prepared` | gateway/provider.rs | 10 | `gateway/gateway_tests.rs::gateway_sends_configured_headers_and_per_purpose_limits_via_mock_provider`<br>`gateway/registry_admin_tests.rs::purpose_alias_routes_classify_to_its_alias_and_reason_to_the_main_alias` |
| `answer_with_descriptors` | gateway/percept_commands.rs | 9 | none |
| `fade_stale_vectors_by_log_age` | store/lib.rs | 9 | `store/store_suite.rs::vector_fade_releases_vectors_below_petrov_threshold_while_keeping_events` |
| `start_turn` | web/turn_registry.rs | 9 | `web/audit_regression_tests.rs::active_turns_and_reattach_stream_replay_running_and_tombstone` |
| `admit_event` | core/episodes.rs | 7 | `core/beliefs_sleep_c6.rs::episode_merge_guards_preserve_people_and_place_boundaries` |
| `revoke_session` | web/auth.rs | 5 | `web/auth.rs::sessions_issue_lookup_and_revoke` |
| `enqueue_in_class` | core/lib.rs | 4 | none |
| `build_fts5_match_query` | store/text.rs | 4 | `store/text.rs::chat_json_envelopes_unwrap_before_fts5_indexing_and_querying` |
| `mark_eligible` | gateway/preview.rs | 3 | `gateway/preview.rs::hub_delivers_to_subscribers_only_and_unsubscribes_on_drop` |
| `take_eligible` | gateway/preview.rs | 3 | `gateway/preview.rs::hub_delivers_to_subscribers_only_and_unsubscribes_on_drop` |
| `command_context` | gateway/waist2.rs | 3 | `gateway/ownership_tests.rs::config_apply_writes_bak_preserves_comments_and_reloads_valve` |
| `dispatch_action` | gateway/waist2.rs | 3 | `gateway/guest_tests.rs::working_cue_dispatches_chat_typing_and_tool_routes_by_capability`<br>`gateway/mcp_integration_tests.rs::mcp_servers_register_capabilities_gate_through_valve_and_fail_closed`<br>`gateway/multi_body_tests.rs::connect_configured_bodies_isolates_failing_plugin_from_valid_sibling`<br>`gateway/multi_body_tests.rs::dynamic_place_cleaned_up_on_disconnect_and_reclaimable`<br>`gateway/multi_body_tests.rs::dynamic_place_routing_registers_on_percept_emit_and_dispatches_action` |
| `resolve_asset_source` | web/assets.rs | 3 | `web/assets.rs::asset_discovery_order_env_beats_exe_beats_embedded` |

**No caller, or a value that is never set; delete the unused field with it**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `draw_bernoulli` | core/rng.rs | 16 | `core/rng.rs::draw_is_deterministic_per_seed_and_event_id` |
| `variance` | core/credence.rs | 9 | none |
| `check_promise_conflict` | core/lib.rs | 9 | none |
| `reliability_mean` | core/mod.rs | 8 | none |
| `verify_gist_conflict` | core/lib.rs | 8 | none |
| `is_web_invocation` | cli/lib.rs | 7 | `cli/cli_tests.rs::None`<br>`cli/cli_tests.rs::web_subcommand_parses_flags_accurately` |
| `rubber_stamp_rate` | valve/approvals.rs | 7 | none |
| `upsert_task` | web/working_context.rs | 7 | none |
| `context_entries` | core/skills.rs | 6 | none |
| `visible_lessons` | core/skills.rs | 6 | `core/skills.rs::skill_book_forget_scrubs_events_and_visible_scope_gates_lesson_audience` |
| `should_recalibrate` | core/mod.rs | 6 | none |
| `unregister_out_of_band_control_body` | gateway/waist2.rs | 6 | none |
| `canonical_ui_root` | web/plugin_ui.rs | 6 | none |
| `register_waiter` | web/working_context.rs | 6 | `web/working_context.rs::question_book_codec_and_single_shot_waker` |
| `with_stderr` | gateway/logging.rs | 5 | none |
| `query_tools` | gateway/prequeue.rs | 5 | none |
| `shell_quote` | cli/update.rs | 3 | `cli/update.rs::shell_and_ps_quoting_escape_embedded_quotes` |
| `set_dialogue_act_head` | core/lib.rs | 3 | none |
| `set_knowledge_cutoff` | core/lib.rs | 3 | `reason/render_tests.rs::scripted_and_mock_openai_providers_consume_rendered_context_plan_identically` |
| `set_domain_calibration` | core/lib.rs | 3 | none |
| `remaining_capacity` | core/queue.rs | 3 | none |
| `is_restart_required` | gateway/config_schema.rs | 3 | none |
| `activity_list` | gateway/mod.rs | 3 | none |
| `is_allow_all` | store/vectors.rs | 3 | none |
| `snapshot_coords` | valve/valve.rs | 3 | none |
| `is_running` | web/turn_registry.rs | 3 | none |
| `register_web_body` | web/web_body.rs | 3 | none |
| `sorted_bg_tasks` | web/working_context.rs | 3 | none |

**Production starts plugins through `PluginSupervisor::start_enabled`; the tests check a path nobody runs**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `connect_configured_plugins` | gateway/runtime.rs | 80 | `gateway/plugins_and_commands_tests.rs::connect_configured_plugins_injects_plugin_config_state_and_rbac_env_vars`<br>`gateway/plugins_and_commands_tests.rs::secrets_toml_env_forwards_into_plugins_respects_process_env_and_redacts_logs` |
| `connect_configured_bodies` | gateway/runtime.rs | 27 | `gateway/multi_body_tests.rs::connect_configured_bodies_isolates_failing_plugin_from_valid_sibling` |
| `new_for_soul` | gateway/supervisor.rs | 19 | none |
| `with_plugin_env` | gateway/plugins.rs | 4 | none |

**Old event builders and readers**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `derived_from_chain` | core/mod.rs | 54 | none |
| `from_v1` | core/mod.rs | 19 | none |
| `decision_trace` | core/mod.rs | 9 | none |
| `current_format` | core/types.rs | 6 | none |

**Belief details without a producer**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `convention_bias_at` | core/credence.rs | 19 | `core/beliefs_sleep_c6.rs::k_corrob_taint_never_upgrades_and_conventions_discounted` |
| `record_convention_observation` | core/lib.rs | 19 | `core/beliefs_sleep_c6.rs::k_corrob_taint_never_upgrades_and_conventions_discounted` |
| `rebuild_from_log` | core/credence.rs | 17 | `core/beliefs_sleep_c6.rs::told_credence_cited_vs_uncited_decay_robustness_and_domain_isolation`<br>`core/credence.rs::memdrift_domain_isolation_three_timescale_decay_and_immutable_owner_signed_anchors` |
| `with_counts` | core/credence.rs | 10 | `core/credence.rs::memdrift_domain_isolation_three_timescale_decay_and_immutable_owner_signed_anchors` |
| `effective_preference_at` | core/credence.rs | 5 | `core/credence.rs::memdrift_domain_isolation_three_timescale_decay_and_immutable_owner_signed_anchors` |
| `is_uncorroborated_stranger_claim` | core/credence.rs | 4 | `core/beliefs_sleep_c6.rs::k_corrob_taint_never_upgrades_and_conventions_discounted` |

**The model layer returns `ModelResult` directly**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `unwrap_json_text_path` | reason/render.rs | 22 | none |
| `output_format_record` | reason/mod.rs | 15 | `reason/reason_suite.rs::pilot_output_format_failure_fixtures_record_and_reject_in_strict_schema` |
| `into_core_input` | reason/mod.rs | 9 | none |
| `to_core_input` | reason/mod.rs | 6 | `reason/reason_suite.rs::http_failure_classification_timeout_and_zero_secret_leakage_keep_loop_alive` |
| `to_model_failure_input` | reason/parse.rs | 6 | none |
| `strict_explicit_nulls` | reason/parse.rs | 6 | `reason/reason_suite.rs::consolidate_round_trip_tolerates_rubric_fields_and_persists_indexed_gist`<br>`reason/reason_suite.rs::malformed_acts_produce_failed_wake_naming_the_wrong_field_and_rubric_decodes` |

**Command buttons are created but dropped before they reach a channel (`actions: _`); delete buttons and pending actions together**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `handle_action` | gateway/commands.rs | 51 | `gateway/commands.rs::action_callback_foreign_and_expired_denied`<br>`gateway/commands.rs::promises_pagination_actions_round_trip_and_consume_once` |

**The async version is used**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `handle_body_disconnect` | gateway/waist2.rs | 28 | none |
| `enrich_percept_sync` | gateway/prequeue.rs | 11 | `gateway/prequeue_tool_rag_tests.rs::embedding_gemma2_sidecar_http_and_stdio_and_config_builder_produce_tagged_256d` |
| `embed_text_blocking` | gateway/prequeue.rs | 7 | none |

**Access is decided inside the action door (`pass1_action`)**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `check_rbac` | valve/valve.rs | 19 | `valve/guest_access.rs::admitted_guest_is_default_denied_unlisted_capabilities_while_member_base_and_owner_work`<br>`valve/rbac.rs::rbac_never_widens_line1_line2_or_taint_quarantine`<br>`valve/rbac.rs::valve_action_rbac_narrows_and_strict_mode_holds_with_pending_approval` |
| `cedar_role_ids` | valve/roles.rs | 13 | none |
| `eval_tool_risk` | valve/policy.rs | 9 | none |
| `effective_approval_mode` | valve/rbac.rs | 3 | `valve/rbac.rs::rbac_tiers_owner_only_globs_places_and_role_settings` |

**Condition and response embeddings are always empty in production; delete with the matching branch**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `set_response_embeddings` | core/lib.rs | 21 | `core/expectations_c4.rs::response_prediction_answered_expired_content_miss_and_slow_place_duration` |
| `set_expectation_embeddings` | core/lib.rs | 15 | `core/expectations_c4.rs::classify_plan_refuses_when_condition_or_trigger_content_is_missing`<br>`core/expectations_c4.rs::classify_plans_carry_trigger_and_condition_across_silence_reask_goal_and_condition_paths`<br>`core/expectations_c4.rs::free_text_condition_bands_and_goal_reached_and_expiry`<br>`reason/render_tests.rs::render_contract_reason_classify_and_consolidate_all_carry_trigger_and_capabilities` |

**Marketplace installs use the download path**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `register_local_plugin_install` | gateway/marketplace.rs | 29 | `gateway/owner.rs::sequential_plugin_installs_merge_without_evicting_existing_plugins` |
| `https_clone_url` | gateway/marketplace.rs | 3 | none |
| `installed_plugin_binary_path` | gateway/marketplace.rs | 3 | none |

**Summary of summaries was never connected to sleep**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `tier2_temporal_rollup_candidates` | core/episodes.rs | 20 | `core/episodes.rs::audience_isolation_and_tier2_rollup_never_cross_audiences_and_forget_scrubs_slots` |
| `active_threads_for_scope` | core/episodes.rs | 15 | `core/episodes.rs::streaming_3w_disentangles_interleaved_threads_and_caps_at_six_slots` |

**The MCP client connects tools only; resources return with a feature that needs them**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `list_resources` | gateway/mcp_client.rs | 25 | `gateway/mcp_client.rs::list_and_read_resources` |
| `read_resource` | gateway/mcp_client.rs | 3 | `gateway/mcp_client.rs::list_and_read_resources` |

**`main.fallbacks` is filled from the registry**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `with_fallback` | gateway/provider.rs | 20 | `gateway/provider.rs::circuit_breaker_opens_on_transient_failures_fails_over_and_recovers_via_half_open`<br>`gateway/provider.rs::fallback_behavior_parameterized_by_failure_class`<br>`gateway/provider.rs::fallback_does_not_trip_on_non_transient_auth_errors` |
| `main_route_names` | gateway/provider.rs | 6 | `gateway/registry_admin_tests.rs::registry_provider_resolves_key_and_endpoint_from_secrets_and_the_registry` |

**`resolve` is used**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `to_protocol_link` | gateway/identity.rs | 10 | none |
| `resolve_stream` | gateway/identity.rs | 10 | `gateway/identity_tests.rs::bilateral_challenge_ttl_attempts_no_raw_secrets_retroactive_isolation_and_replay` |
| `heuristic_merge_threshold_mu` | gateway/identity.rs | 3 | `gateway/identity_tests.rs::config_person_precedence_and_invariant_locks` |

**Configuration reload builds a new Guardrails instance**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `reload_policies` | valve/valve.rs | 9 | none |
| `set_rule_enabled` | valve/valve.rs | 9 | `valve/valve_v1.rs::toggleability_disables_only_target_rule_and_logs_changes`<br>`valve/valve_v1.rs::valve_self_snapshot_zero_drift_parity_and_exhaustive_reason_guide`<br>`valve/valve_v2.rs::quiet_hours_dst_transitions_c_daily_digests_and_emergency_override` |

**Production narrows access with `apply_rbac_narrowing`**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `rbac_narrowing` | gateway/souls.rs | 15 | `gateway/souls.rs::webui_first_config_fields_validate_persist_and_clear` |

**Recall keeps its own access times**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `mark_cited` | core/engine.rs | 9 | `core/engine.rs::recall_time_mode_controls_superseded_visibility_and_separates_recalled_vs_cited` |
| `current_only` | core/engine.rs | 5 | `core/engine.rs::recall_time_mode_controls_superseded_visibility_and_separates_recalled_vs_cited`<br>`store/store_suite.rs::e2e_core_step_auto_indexes_vectors_paraphrase_recall_and_backfill_on_reopen`<br>`store/store_suite.rs::e2e_segmented_store_recall_respects_vector_top_k_at_1000_memories` |

**Role `settings` can be configured but nothing reads them; delete the setting too**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `effective_settings` | valve/rbac.rs | 11 | `valve/rbac.rs::rbac_tiers_owner_only_globs_places_and_role_settings` |

**Only the registry is used**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `preset_registry_document` | gateway/provider_presets.rs | 9 | `gateway/registry_admin_tests.rs::provider_presets_valid` |

**`resolve_plugin_icon_path` is used**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `plugin_icon_path` | gateway/plugins.rs | 7 | none |

**Secrets are loaded by `load_secrets_toml_file`**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `from_secrets_file` | reason/secrets.rs | 7 | `reason/reason_suite.rs::secrets_rejected_in_scenario_or_soul_files_and_loaded_from_env_or_secrets_file` |

**The soul of an interaction is never set and never checked; one owner per installation, so nothing leaks; delete the field too**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `set_soul` | gateway/interactions.rs | 6 | `gateway/soul_isolation_tests.rs::commands_and_interactions_soul_scoping` |

**Marked as test override; production reads the soul registry. The test should set the registry**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `set_soul_instructions` | gateway/provider.rs | 3 | none |
| `set_soul_max_concurrent_turns` | gateway/provider.rs | 3 | `gateway/provider.rs::concurrency_limit_fails_closed_without_provider_invocation` |

**Unused conformance entry**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `run_core_conformance_seam` | conformance/lib.rs | 5 | none |

**Owner checks use `owner_actor_id`**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `is_owner_account` | gateway/identity.rs | 5 | `gateway/identity_tests.rs::config_person_precedence_and_invariant_locks`<br>`gateway/identity_tests.rs::owner_escalation_guard_refuses_unconfirmed_link_and_never_elevates_linked_accounts` |

**Errors are cleaned by `redact_secrets` and the diagnostic sink**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `redact_text` | reason/secrets.rs | 3 | `reason/secrets.rs::provider_keys_never_appear_in_debug_or_redacted_text` |

**Secondary hooks move to the gateway in `guardrail-wires`**

| Function | File | Lines | Tests that name it |
|---|---|---|---|
| `add_secondary_hook` | valve/valve.rs | 3 | `valve/valve_v1.rs::first_and_last_ordering_overrides_widening_and_logs_across_all_doors`<br>`valve/valve_v1.rs::secondary_hook_can_narrow_and_partial_strip_widening_is_merged` |


## Keep: test support or check (41 functions, 478 lines)

| Functions | Verdict and reason |
|---|---|
| `verify_hard_forget_erasure` (core/tck_hooks.rs, 46), `inject_receipt` (core/tck_hooks.rs, 26), `dump` (core/tck_hooks.rs, 24), `run_neutral_fallback_probe` (core/tck_hooks.rs, 23), `advance_to` (gateway/clock.rs, 17), `approve_action_signed` (valve/valve.rs, 16), `connect_ndjson_body` (gateway/runtime.rs, 14), `corrupt_latest_snapshot_byte` (core/mem_store.rs, 12), `encode_with_version_for_test` (core/mod.rs, 8), `is_clean` (core/tck_hooks.rs, 8), `wait_concierge_ready` (gateway/owner.rs, 7), `with_hot_connection` (store/lib.rs, 7), `advance_by` (gateway/clock.rs, 6), `telemetry_snapshot` (reason/genai_adapter.rs, 6), `with_stream_pacing` (reason/scripted.rs, 5), `with_synchronous` (store/schema.rs, 4), `fail_next_append_for_kind` (core/mem_store.rs, 3), `set_fallback` (reason/scripted.rs, 3), `with_overrides` (valve/policy.rs, 3), `register_item_audience` (valve/snapshot.rs, 3), `from_replies` (reason/scripted.rs, 3) | test support |
| `record_budget_event` (core/lib.rs, 24), `record_belief` (core/lib.rs, 23), `local_stdio` (reason/embeddinggemma2.rs, 18), `local_http` (reason/embeddinggemma2.rs, 16) | used by the lab and by tests to write events directly |
| `duplicate_idempotency` (protocol/waist2.rs, 11), `untrusted_prompts_in_last_hour` (valve/approvals.rs, 7), `trusted_prompts_in_last_hour` (valve/approvals.rs, 7), `eval_self_modify` (valve/policy.rs, 7), `load_or_init` (web/auth.rs, 7), `is_corrupt` (gateway/souls.rs, 3), `has_partition_mismatch` (reason/mod.rs, 3), `has_session` (web/auth.rs, 3), `session_cookie_value` (web/auth.rs, 3), `turn_reply_texts` (web/sse.rs, 3) | test view of internal state |
| `rel_path_for` (gateway/attachments.rs, 23), `ref_count` (gateway/attachments.rs, 15), `decoded_cache_len` (gateway/attachments.rs, 3) | test check that media are encrypted and erased |
| `log_declass_token` (core/lib.rs, 37) | privacy: only called by lab and tests, so a signed permission to quote cannot be created. Fails closed. Belongs to a future owner action |
| `verify_shard_checksum` (store/shards.rs, 11) | integrity: a sealed file is never checked. Call it when a sealed file is opened (`remove-unused-code` task 4) |
| `is_fts5_secure_delete_enabled` (store/text.rs, 10) | test check of a security setting |

## False positive (3 functions, 16 lines)

| Functions | Verdict and reason |
|---|---|
| `visit_map` (gateway/mod.rs, 10), `deref` (reason/mod.rs, 3) | called by the language or a library (`Visitor`, `Deref`, `Debug` style) |
| `debug` (gateway/runlog.rs, 3) | used through the log sink |
