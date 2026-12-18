use crate::sync::base64_decode;
use crate::{InlineOptions, InputState};
#[cfg(feature = "experimental-extensions")]
use crate::{continuum, entities, living, memory, ret::RetentionEngine};
use crate::{
    clip::ClipboardPayload,
    eng::{SwipeDir, MOD_LANG_TOGGLE, MOD_VOICE_HOLD},
    hw::HwMode,
    imp::LexiconFormat,
    VitralCore,
};
use serde::de::DeserializeOwned;
use serde_json::{json, to_value, Value};
use std::{error::Error, path::Path};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn arg<T: DeserializeOwned>(v: &Value, name: &str) -> Result<T> {
    Ok(serde_json::from_value(
        v.get(name)
            .ok_or_else(|| format!("missing {name}"))?
            .clone(),
    )?)
}

fn string<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .ok_or_else(|| format!("expected string {name}").into())
}

fn optional<T: DeserializeOwned>(v: &Value, name: &str) -> Result<Option<T>> {
    v.get(name).filter(|v| !v.is_null()).map(|_| arg(v, name)).transpose()
}

fn keycode(key: &str) -> Result<u32> {
    Ok(match key {
        "space" | "Space" => 32,
        "Return" | "Enter" => 13,
        "Escape" => 27,
        "BackSpace" | "Backspace" => 8,
        "Home" => 0xff50,
        "Left" => 0xff51,
        "Right" => 0xff53,
        "Page_Up" | "PageUp" => 0xff55,
        "Page_Down" | "PageDown" => 0xff56,
        "End" => 0xff57,
        "Delete" => 0xffff,
        "" => 0,
        key if key
            .strip_prefix('F')
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| (1..=35).contains(&n)) =>
        {
            0xffbd + key[1..].parse::<u32>()?
        }
        "Shift" => 0xffe1,
        _ if key.len() == 1 => u32::from(key.as_bytes()[0]),
        _ => return Err(format!("unknown key {key}").into()),
    })
}

fn voice_target(v: &Value) -> Result<crate::VoiceTarget<'_>> {
    Ok(crate::VoiceTarget {
        owner: v.get("owner_id").map(|_| string(v, "owner_id")).transpose()?,
        session: optional(v,"session_id")?,
    })
}

fn extension_domain(cmd: &str) -> bool {
    matches!(cmd, "clipboard-entities" | "voice-edit-command")
        || matches!(cmd.split_once('-'), Some(("living" | "memory" | "continuum" | "template" | "palette" | "retroactive", _)))
}

fn command_schema(v: &Value) -> Result<u32> {
    match v.get("schema_version") {
        None => Ok(1),
        Some(version) if version == 1 => Ok(1),
        Some(version) if version == vitral_protocol::PROTOCOL_VERSION => Ok(vitral_protocol::PROTOCOL_VERSION),
        _ => Err("unsupported schema_version".into()),
    }
}

pub fn execute(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    if v["is_password"] == true || v["no_personalized_learning"] == true || v["field_kind"] == "password" {
        match cmd {
            "predict-request" => return Ok(to_value(core.predict_cancel())?),
            "quick-paste-state" | "on-ime-open" | "dismiss-quick-paste" | "hide-quick-paste-for-input" =>
                return Ok(to_value(crate::QuickPasteState::default())?),
            "on-ime-close" => {
                core.on_ime_close();
                return Ok(to_value(crate::QuickPasteState::default())?);
            }
            "consume-quick-paste" => return Ok(to_value(crate::QuickPasteConsumeResult::default())?),
            _ if extension_domain(cmd) || cmd.starts_with("ai-inline")
                || cmd.starts_with("profile-") || cmd.starts_with("personalization-")
                || cmd.starts_with("context-") || cmd.starts_with("predict-") || cmd == "commit-receipt" =>
                return Err("当前输入框禁止读取上下文".into()),
            _ => {}
        }
    }
    let schema = matches!(cmd, "process-text-char" | "voice-push-rms").then(|| command_schema(v)).transpose()?;
    let mut result = match cmd {
        "context-next-hints" => json!({"hints": core.context_next_hints(
            v["context_before"].as_str().unwrap_or(""), v["prediction_text"].as_str(),
        )}),
        "predict-request" => to_value(core.predict_request(serde_json::from_value(v.clone())?))?,
        "predict-poll" => to_value(core.predict_poll(v.get("id").map(|_| arg(v, "id")).transpose()?))?,
        "predict-cancel" => to_value(core.predict_cancel())?,
        "predict-accept" => {
            let unconfirmed = v["unconfirmed"] == true || v["status"] == "DispatchedUnconfirmed";
            json!({"accepted":core.predict_accept_with_options(arg(v, "id")?, string(v, "text")?, unconfirmed)?})
        }
        "predict-dismiss" => json!({"dismissed":core.predict_dismiss_with_text(
            arg(v, "id")?,
            v.get("text").filter(|value| !value.is_null()).map(|_| string(v, "text")).transpose()?,
        )?}),
        "profile-state" => core.profile_state(),
        "profile-distill" => { core.profile_distill()?; core.profile_state() },
        "profile-update" => { core.profile_update(serde_json::from_value(v.clone())?)?; core.profile_state() },
        "profile-clear" => { core.profile_clear()?; core.profile_state() },
        "configure" => {
            let clear_pw = v.get("clear_koofr_password").and_then(Value::as_bool).unwrap_or(false);
            core.apply_preferences_clearing_secrets(serde_json::from_value(v.clone())?, clear_pw)?;
            json!({"ok":true,"shortcuts":core.input.lock().engine.config.shortcuts})
        }
        "personalization-stats" => to_value(core.personalization_stats())?,
        "personalization-clear" => to_value(core.clear_learned_habits())?,
        "storage" => to_value(core.cloud_usage()?)?,
        "set-pure-offline" => {
            core.set_pure_offline(arg(v, "enabled")?);
            json!({"pure_offline":core.is_pure_offline()})
        }
        "is-pure-offline" => json!({"pure_offline":core.is_pure_offline()}),
        "set-power-save" => {
            core.set_power_save(arg(v, "enabled")?);
            json!({"power_save":core.is_power_save()})
        }
        "set-schema" => {
            core.set_schema(arg(v, "schema")?);
            json!({"schema":v["schema"]})
        }
        "set-opencc-mode" => {
            core.set_opencc_mode(arg(v, "mode")?);
            json!({"mode":v["mode"]})
        }
        "models-state" => to_value(core.models_state())?,
        "models-download" => to_value(core.models_download(string(v, "id")?)?)?,
        "models-cancel" => to_value(core.models_cancel(string(v, "id")?)?)?,
        "models-set-enabled" => to_value(core.models_set_enabled(string(v, "id")?, arg(v, "enabled")?)?)?,
        "models-delete" => to_value(core.models_delete(string(v, "id")?)?)?,
        "models-refresh-catalog" => to_value(core.models_refresh_catalog(v.get("url").filter(|v| !v.is_null()).map(|_| string(v, "url")).transpose()?)?)?,
        "reload-assets" => to_value(core.reload_assets()?)?,
        "on-app-focus" => to_value(core.on_app_focus_with_learning_flag(
            string(v, "app_id")?,
            v.get("no_personalized_learning").map(|_| arg(v, "no_personalized_learning")).transpose()?.unwrap_or(false),
        )?)?,
        "reset-commit-context" => { core.reset_commit_context(); json!({"ok":true}) },
        "notify-deleted-chars" => { core.notify_deleted_chars(arg(v, "count")?); json!({"ok":true}) },
        "process-key" | "process-text-char" => {
            let mut flags = 0;
            for m in v["modifiers"].as_array().into_iter().flatten() {
                flags |= match m.as_str() {
                    Some("lang_toggle") => MOD_LANG_TOGGLE,
                    Some("voice_hold") => MOD_VOICE_HOLD,
                    Some("Shift" | "shift") => 1,
                    Some("Control" | "ctrl") => 4,
                    Some("Alt" | "alt") => 8,
                    _ => return Err(format!("unknown modifier {m}").into()),
                };
            }
            let swipe = if v["swipe_dir"].is_null() {
                SwipeDir::None
            } else {
                arg(v, "swipe_dir")?
            };
            let key = if cmd == "process-key" { string(v, "keycode")? } else {
                v["char"].as_str().or(v["ch"].as_str()).or(v["text"].as_str()).or(v["keycode"].as_str()).ok_or("missing char")?
            };
            if cmd == "process-text-char" || !key.is_ascii() {
                let mut chars = key.chars();
                let ch = chars.next().filter(|_| chars.next().is_none()).ok_or("expected one Unicode scalar")?;
                to_value(core.process_text_char(ch, flags, swipe)?)?
            } else {
                to_value(core.process_key(keycode(key)?, flags, swipe)?)?
            }
        }
        "shortcuts-state" => {
            let st = core.input.lock();
            json!({"bindings":st.engine.config.shortcuts,"actions":crate::shortcuts::ShortcutAction::ALL.map(|action| json!({"id":action,"label":action.label()}))})
        }
        "shortcut-match" => {
            let key = crate::shortcuts::normalize_key(string(v, "key")?)?;
            let st = core.input.lock();
            to_value(st.engine.config.shortcuts.iter().find(|b| !b.key.is_empty() && b.key == key).map(|b| b.action))?
        }
        "shortcut-key" => to_value(core.shortcut_key(string(v, "key")?)?)?,
        "set-syllable-split" => to_value(core.set_syllable_split(arg(v, "enabled")?)?)?,
        "set-preedit-cursor" => to_value(core.set_preedit_cursor(arg(v, "cursor_utf8")?)?)?,
        "candidate-state" => to_value(core.candidate_state()?)?,
        "select-candidate" => to_value(core.select_candidate(arg(v, "idx")?)?)?,
        "pin-candidate" => to_value(core.pin_candidate(arg(v, "idx")?)?)?,
        "erase-candidate" => to_value(core.erase_candidate(arg(v, "idx")?)?)?,
        "hw-begin" => {
            let mode = match v["mode"].as_str() {
                Some("ContinuousLattice") => HwMode::ContinuousLattice,
                Some("PhoneticLookup") => HwMode::PhoneticLookup,
                _ => arg(v, "mode")?,
            };
            core.hw_begin(mode);
            json!({"ok":true})
        }
        "hw-push-stroke" => {
            to_value(core.hw_push_stroke(&arg::<Vec<_>>(v, "points")?, arg(v, "pen_up")?)?)?
        }
        "hw-end" => {
            if v["defer_learning"] == true {
                let (payload, commit_id) = core.hw_end_deferred()?;
                let mut out = to_value(payload)?;
                if let (Some(id), Some(obj)) = (commit_id, out.as_object_mut()) {
                    obj.insert("commit_id".into(), json!(id));
                }
                out
            } else {
                to_value(core.hw_end()?)?
            }
        }
        "hw-clear" => {
            core.hw_clear();
            json!({"ok":true})
        }
        "hw-override-slot" => {
            to_value(core.hw_override_slot(arg(v, "slot_idx")?, arg(v, "candidate_idx")?)?)?
        }
        "hw-confirm" => {
            if v["defer_learning"] == true {
                let (commit_text, commit_id) = core.hw_confirm_with_defer(true)?;
                json!({"commit_text": commit_text, "commit_id": commit_id})
            } else {
                json!({"commit_text": core.hw_confirm()?})
            }
        }
        "import-lexicon" => {
            let format = match v["format_hint"].as_str() {
                None => LexiconFormat::Auto,
                Some("dict.yaml") => LexiconFormat::DictYaml,
                _ => arg(v, "format_hint")?,
            };
            to_value(core.import_lexicon(Path::new(string(v, "path")?), format)?)?
        }
        "clipboard-push" | "clipboard-ingest-remote" => {
            let payload: ClipboardPayload = if v["payload"].is_string() {
                serde_json::from_value(
                    json!({
                        "content": v["payload"],
                        "source_device": v["source_device"].as_str().unwrap_or(""),
                    }),
                )?
            } else {
                arg(v, "payload")?
            };
            if cmd == "clipboard-push" {
                let force = v["force"]
                    .as_bool()
                    .or_else(|| v["payload"]["force"].as_bool())
                    .unwrap_or(false);
                let sensitive = v["sensitive"]
                    .as_bool()
                    .or_else(|| v["payload"]["sensitive"].as_bool())
                    .unwrap_or(false);
                let (state, skipped) = core.clipboard_push_checked_with_status(payload, force, sensitive)?;
                let mut state = to_value(state)?;
                if skipped { state["skipped"] = json!(true); }
                state
            } else {
                to_value(core.clipboard_ingest_remote_checked(payload, arg(v, "is_cold_boot")?)?)?
            }
        }
        "clipboard-push-image" => {
            let (state, skipped) = core.clipboard_push_image_with_status(
                v["file_path"].as_str().map(Path::new), None, v["raw_bytes_b64"].as_str(),
                v["source_name"].as_str().map(str::to_owned), v["source_url"].as_str().map(str::to_owned),
                v["timestamp_ms"].as_u64(), v["from_file_drop"].as_bool().unwrap_or(false),
                v["sensitive"].as_bool().unwrap_or(false),
            )?;
            let mut state = to_value(state)?;
            if skipped { state["skipped"] = json!(true); }
            state
        }
        "clipboard-delete" => to_value(core.clipboard_delete(string(v, "id")?)?)?,
        "clipboard-edit" => {
            to_value(core.clipboard_edit(string(v, "id")?, string(v, "content")?.to_owned())?)?
        }
        "clipboard-set-group" => {
            let group: Option<String> = v
                .get("group")
                .map(|_| arg(v, "group"))
                .transpose()?
                .flatten();
            to_value(core.clipboard_set_group(string(v, "id")?, group.as_deref())?)?
        }
        "clipboard-promote" => to_value(core.clipboard_promote_with_plain_text(
            string(v, "id")?,
            v.get("as_plain_text")
                .map(|_| arg(v, "as_plain_text"))
                .transpose()?
                .unwrap_or(false),
        )?)?,
        "clipboard-merge-paste" => {
            let ids: Vec<String> = arg(v, "ids")?;
            let separator = v.get("separator")
                .map(|_| string(v, "separator"))
                .transpose()?
                .unwrap_or("\n");
            json!({"text":core.clipboard_merge_paste(&ids, separator)?,"count":ids.len()})
        }
        "clipboard-ocr-image" => core.clipboard_ocr_image(
            v.get("id").map(|_| string(v, "id")).transpose()?,
            v.get("sha256").map(|_| string(v, "sha256")).transpose()?,
        )?,
        "clipboard-set-ocr-text" => core.clipboard_set_ocr_text(
            v.get("id").map(|_| string(v, "id")).transpose()?,
            v.get("sha256").map(|_| string(v, "sha256")).transpose()?,
            string(v, "text")?,
        )?,
        "clipboard-fetch-blob" => core.clipboard_fetch_blob(string(v, "sha256")?)?,
        "clipboard-export-image" => {
            core.clipboard_export_image(string(v, "sha256")?, Path::new(string(v, "dest_path")?))?;
            json!({"ok":true})
        }
        "clipboard-set-paused" => to_value(core.clipboard_set_paused(arg(v, "paused")?))?,
        "clipboard-media-stats" => core.clipboard_media_stats(),
        "clipboard-state" => to_value(core.clipboard_state())?,
        "sync-status" | "sync-health" => to_value(core.sync_status())?,
        "cloud-check" => { core.check_cloud_connection()?; json!({"connected": true}) },
        "poll-services" => to_value(core.poll_services()?)?,
        "sync-now" => to_value(core.sync_now()?)?,
        "clipboard-poll" => to_value(core.poll_clipboard()?)?,
        "sync-event-seq" => json!(core.sync_event_seq()),
        "sync-wake" => {
            core.wake_sync_events();
            json!({"ok": true})
        }
        "sync-wait-event" => json!(core.wait_sync_event(
            arg(v, "since_seq")?, optional(v, "timeout_ms")?.unwrap_or(1000),
        )),
        "clipboard-poll-fast" => to_value(core.poll_clipboard_fast()?)?,
        "clipboard-poll-current" => to_value(core.poll_clipboard_current()?)?,
        "clipboard-lan-revision" => json!(core.clipboard_lan_revision()),
        "hide-quick-paste-for-input" => { core.hide_quick_paste_for_input(); to_value(core.quick_paste_state())? },
        "quick-paste-state" => to_value(core.quick_paste_state())?,
        "consume-quick-paste" => to_value(core.consume_quick_paste_if(optional::<String>(v, "expected_id")?.as_deref()))?,
        "on-ime-open" => to_value(core.on_ime_open())?,
        "on-ime-close" => to_value(core.on_ime_close())?,
        "dismiss-quick-paste" => to_value(core.dismiss_quick_paste_if(optional::<String>(v, "expected_id")?.as_deref()))?,
        "clipboard-pin" => {
            let code = v.get("shortcut_code").map(|code| {
                if code.is_null() { Ok(None) } else { string(v, "shortcut_code").map(Some) }
            }).transpose()?;
            to_value(core.clipboard_pin_update(string(v, "id")?, code)?)?
        }
        "clipboard-unpin" => to_value(core.clipboard_unpin(string(v, "id")?)?)?,
        "clipboard-clear-unpinned" => to_value(core.clipboard_clear_unpinned())?,
        "relay-sync-devices" => to_value(core.sync_devices()?)?,
        "relay-poll-auto" => json!({"files":core.poll_relay_inbox_auto()?}),
        "relay-discover" => to_value(core.discover_devices()?)?,
        "relay-stop-discovery" => {
            core.stop_discovery();
            json!({"ok": true})
        }
        "relay-devices-mru" => to_value(core.relay_devices_mru())?,
        "relay-local-device" => core.relay_local_device(),
        "relay-remove-device" => json!({"removed":core.relay_remove_device(string(v, "device_id")?)?}),
        "relay-send-start" => core.start_transfer(Some((
            string(v, "device_id")?, string(v, "path_or_text")?, arg(v, "is_file")?,
        )))?,
        "relay-poll-start" => core.start_transfer(None)?,
        "relay-transfer-status" => core.relay_tasks.status(optional::<String>(v, "task_id")?.as_deref()),
        "relay-transfer-cancel" => json!({"cancelled":core.relay_tasks.cancel(string(v, "task_id")?)}),
        "relay-send" => {
            let data = string(v, "path_or_text")?;
            let is_file = v.get("is_file").and_then(Value::as_bool)
                .unwrap_or_else(|| Path::new(data).is_file());
            to_value(core.relay_send(string(v, "device_id")?, data, is_file)?)?
        }
        "relay-poll-inbox" => to_value(core.relay_poll_inbox()?)?,
        "relay-cleanup-orphans" => to_value(core.relay_cleanup_orphans()?)?,
        "voice-start" => json!({"ok":true,"session_id":core.start_voice_session(voice_target(v)?)?}),
        "voice-push-pcm" | "voice-push-rms" => {
            let bytes = base64_decode(string(v, "pcm_i16_b64")?)?;
            if bytes.len() % 2 != 0 {
                return Err("incomplete PCM sample".into());
            }
            let samples: Vec<_> = bytes
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect();
            let (session,rms,count,limit) = core.push_voice(voice_target(v)?, &samples)?;
            json!({"session_id":session,"sample_count":count,"rms_level":rms,"limit_reached":limit})
        }
        "voice-preview" => {
            let preview = core.preview_voice(voice_target(v)?)?;
            json!({
                "transcript": preview.transcript,
                "language": preview.language,
                "duration_ms": preview.duration_ms,
                "sample_count": preview.sample_count,
            })
        }
        "voice-stop" => to_value(core.stop_voice(voice_target(v)?)?)?,
        "llm-unload" => {
            core.unload_idle_models();
            json!({"ok":true})
        }
        "ai-inline" | "ai-inline-start" => {
            let options = InlineOptions {
                app: v["app_id"].as_str(), owner: v["owner_id"].as_str(),
                editor_id:v["editor_id"].as_str(), editor_epoch:optional(v,"editor_epoch")?,
                instruction: v["custom_instruction"].as_str().or(v["instruction"].as_str()).map(str::to_owned),
                password: v["is_password"] == true, disable_remote: v["allow_remote_ai"] == false,
            };
            let mode = arg(v, "mode")?;
            let text = string(v, "text")?;
            let lang = v["target_lang"].as_str().unwrap_or_default();
            if cmd == "ai-inline" { to_value(core.inline_edit(mode, text, lang, options)?)? }
            else { to_value(core.start_inline_edit(mode, text, lang, options)?)? }
        }
        "ai-inline-route" => json!({"route":core.ai_inline_route(), "pure_offline":core.is_pure_offline()}),
        "ai-inline-poll" | "ai-inline-cancel" => {
            let st = core.input.lock();
            let owner = st.inline_owner(v["owner_id"].as_str(),
                !v["editor_id"].is_null() || !v["editor_epoch"].is_null());
            if !owner.starts_with("standalone:") { check_editor(&st, v)?; }
            if cmd == "ai-inline-poll" {
                to_value(core.ai_inline_tasks.poll_for_owner(&owner, arg(v,"id")?)?)?
            } else {
                json!({"cancelled":core.ai_inline_tasks.cancel_for_owner(&owner,optional(v,"id")?)})
            }
        }
        "privacy-audit" => core.privacy_audit(),
        "privacy-audit-clear" => { core.privacy_audit_clear(); json!({"ok":true}) },
        "restore-from-koofr" => {
            let mut result = to_value(core.restore_from_koofr(&v["config"].to_string())?)?;
            let st = core.input.lock();
            result["preferences"] = json!({
                "schema": st.engine.schema, "opencc_mode": st.engine.opencc_mode, "shortcuts": st.engine.config.shortcuts,
                "clipboard_ring_capacity": st.engine.config.clipboard_ring_capacity,
                "frecency_half_life_sec": st.retention.half_life_sec
            });
            result
        }
        _ => {
            let version = command_schema(v)?;
            let mut value = execute_v1(core, cmd, v)?;
            if let Some(object) = value.as_object_mut() { object.insert("schema_version".into(), json!(version)); }
            value
        },
    };
    if let Some(version) = schema { result["schema_version"] = json!(version); }
    enrich_clipboard_paths(core, &mut result);
    Ok(result)
}

fn execute_v1(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    Ok(match cmd {
        "editor-context" => {
            let epoch = core.editor_context(serde_json::from_value(v.clone())?)?;
            json!({"ok":true,"editor_epoch":epoch})
        }
        "process-batch-syllables" => to_value(core.process_batch_syllables(&arg::<Vec<_>>(v, "syllables")?)?)?,
        "select-candidate-checked" => {
            let revision = optional(v, "snapshot_revision")?.or(optional(v, "expected_revision")?);
            let id = optional(v, "candidate_id")?.or(optional(v, "expected_id")?);
            if revision.is_none() && id.is_none() {
                return Err("missing candidate_id or snapshot_revision".into());
            }
            to_value(core.select_candidate_checked(arg(v, "idx")?, revision, id)?)?
        }
        "apply-clue-chip" => {
            let mut st = core.input.lock();
            let action = st.engine.apply_clue_chip(string(v, "clue")?);
            #[cfg(feature = "experimental-extensions")]
            let action = st.with_living(action);
            to_value(action)?
        }
        "commit-receipt" => commit_receipt(core, v)?,
        "predict-accept-word" => {
            let text = string(v, "text")?;
            let unconfirmed = v["unconfirmed"] == true || v["status"] == "DispatchedUnconfirmed";
            let accepted = core.predict_accept_word_with_options(arg(v, "id")?, text, unconfirmed)?;
            json!({"accepted":accepted, "text":crate::predict::extract_word_prefix(text)})
        }
        "models-check-readiness" => to_value(core.models.check_readiness(
            string(v, "id")?,
            optional(v, "target")?.unwrap_or(crate::models::ModelReadiness::SelfChecked),
        )?)?,
        "voice-cancel" => {
            core.cancel_voice_target(voice_target(v)?)?;
            json!({"ok":true})
        }
        "voice-spans" => {
            let mut st = core.input.lock();
            let target = voice_target(v)?;
            if !target.recorder() { st.require_context()?; }
            let voice = target.get(&mut st)?;
            json!({"session_id":voice.session_id,"active":voice.active,"spans":voice.spans,"rms_level":voice.rms_level})
        }
        "hw-disambiguate-async" => {
            let started = v["poll"] != true && core.hw_disambiguate_async()?;
            let st = core.input.lock();
            st.require_context()?;
            json!({"started":started,"running":st.hw_refining == Some(st.hw.revision),"revision":st.hw.revision,"result":st.hw.snapshot()?})
        }
        "relay-poll-staged" => json!({"files":core.relay_poll_staged()?}),
        "relay-list-staged" => json!({"files":core.relay_list_staged()}),
        "relay-discard-staged" => json!({"discarded":core.relay_discard_staged(string(v, "transfer_id")?)?}),
        "sandbox-eval" => sandbox_eval(core, v)?,
        _ => extension_command(core, cmd, v)?,
    })
}

#[cfg(feature = "experimental-extensions")]
fn extension_command(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    Ok(match cmd {
        "living-state" | "retroactive-query" | "retroactive-apply" | "living-insert-hole"
        | "living-fill-hole" | "living-lock-span" => living_command(core, cmd, v)?,
        "palette-query" | "palette-execute" | "clipboard-entities" | "template-list" | "template-render"
        | "template-upsert" | "template-delete" => palette_command(core, cmd, v)?,
        "voice-edit-command" => {
            let st = core.input.lock();
            st.require_context()?;
            let mut locks: Vec<String> = optional(v, "locked_spans")?.unwrap_or_default();
            locks.extend(
                st.living
                    .active
                    .iter()
                    .flat_map(|c| &c.spans)
                    .filter(|s| s.lock != living::SpanLock::Unlocked)
                    .map(|s| s.surface.clone()),
            );
            let draft = v["current_draft"]
                .as_str()
                .or(v["text"].as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| st.living.render_surface());
            json!({"edit":crate::voice_edit::parse_and_plan_voice_edit(string(v,"command")?, &draft, &locks)})
        }
        _ if cmd.starts_with("memory-") => memory_command(core, cmd, v)?,
        _ if cmd.starts_with("continuum-") => continuum_command(core, cmd, v)?,
        _ => return Err(format!("unknown command {cmd}").into()),
    })
}

#[cfg(not(feature = "experimental-extensions"))]
fn extension_command(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    if !extension_domain(cmd) {
        return Err(format!("unknown command {cmd}").into());
    }
    let st = core.input.lock();
    if cmd != "continuum-state" {
        check_editor(&st, v)?;
    }
    let mut result = match cmd {
        "living-state" => json!({
            "active":null, "last_committed":null, "surface":"", "composition_id":null,
            "revision":null, "has_unfilled_holes":false, "editor_epoch":st.editor_epoch
        }),
        "memory-state" => json!({
            "terms":{}, "facts":{}, "app_styles":{}, "active_project":null,
            "app_project_bindings":{}, "revision":0
        }),
        "continuum-state" => json!({
            "available":false, "device_id":"", "grants":[], "session":null,
            "active_sessions":[], "capabilities":[]
        }),
        "template-list" => json!({"templates":[]}),
        "clipboard-entities" => json!({"entities":[]}),
        _ => return Err(crate::error::VitralError::InvalidArgument("扩展模块未启用".into()).into()),
    };
    result["extension_enabled"] = json!(false);
    Ok(result)
}

fn check_editor(st: &InputState, v: &Value) -> Result<()> {
    st.require_context()?;
    if optional::<u64>(v, "editor_epoch")?.is_some_and(|e| e != st.editor_epoch)
        || v["editor_id"].as_str().is_some_and(|id| id != st.editor_id)
    {
        return Err("编辑器已变化".into());
    }
    Ok(())
}

fn commit_receipt(core: &VitralCore, v: &Value) -> Result<Value> {
    let mut st = core.input.lock();
    check_editor(&st, v)?;
    #[cfg(feature = "experimental-extensions")]
    st.living.expire_recent(RetentionEngine::now_epoch_ms());
    let id = optional::<u64>(v,"commit_id")?;
    let session = optional::<u64>(v,"session_id")?;
    let revision = optional::<u64>(v,"composition_revision")?.or(optional(v,"revision")?);
    let partial = optional::<bool>(v,"is_partial")?;
    let applied = v["committed"] != false && v["success"] != false && v["status"] == "Applied";
    if id.is_none() && session.is_none() {
        return Ok(json!({"accepted":false}));
    }
    let index = st.pending_commits.iter().position(|p|
        p.editor_id == st.editor_id && p.editor_epoch == st.editor_epoch
        && id.is_none_or(|id| id == p.stamp.commit_id)
        && revision.is_none_or(|r| r == p.stamp.composition_revision)
        && partial.is_none_or(|partial| partial == p.stamp.is_partial)
        && session.is_none_or(|s| p.voice_session == Some(s))
        && v["text"].as_str().is_none_or(|text| text == p.text)
    ).ok_or("上屏回执已失效")?;
    if !applied {
        if v["committed"] == false || v["success"] == false || matches!(v["status"].as_str(),Some("Rejected"|"Stale")) {
            let rejected = st.pending_commits.remove(index).expect("matched receipt");
            if rejected.stamp.is_partial && index == st.pending_commits.len() {
                st.engine.clear_pending_phrase();
            }
        }
        return Ok(json!({"accepted":false}));
    }
    let pending = st.pending_commits.remove(index).expect("matched receipt");
    let changes = core.apply_commit(&mut st, pending);
    let dirty = changes.retention;
    let background = st.engine.config.background_sync;
    if dirty && background { core.mark_tier1_dirty(&mut core.sync.lock(),true); }
    drop(st);
    #[cfg(feature = "experimental-extensions")]
    if changes.memory { core.persist_memory()?; }
    if dirty {
        core.schedule_semantic_context();
        if !background { core.sync_tier1_best_effort(crate::Tier1Sync::Changed); }
    }
    Ok(json!({"accepted":true}))
}

#[cfg(feature = "experimental-extensions")]
fn living_command(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    let mut st = core.input.lock();
    if cmd == "living-insert-hole" && !st.privacy(false).can_use_personal_memory() {
        return Ok(json!({"candidates":[]}));
    }
    check_editor(&st, v)?;
    st.living.expire_recent(RetentionEngine::now_epoch_ms());
    let mut extra = json!({});
    match cmd {
        "living-state" => {}
        "retroactive-query" => {
            let query = v["query"]
                .as_str()
                .or(v["code"].as_str())
                .or(v["pinyin"].as_str())
                .ok_or("missing query")?;
            if st.living.active.is_none() && st.living.last_committed.is_none() {
                let text = v["text"].as_str().unwrap_or(&st.context_before).to_owned();
                st.snapshot_text(&text, living::SpanOrigin::Pinyin);
            }
            extra["targets"] = to_value(st.retroactive_targets(query, v["clue"].as_str())?)?;
        }
        "retroactive-apply" => {
            let active = st.living.active.is_some();
            let current = st
                .living
                .active
                .as_ref()
                .or(st.living.last_committed.as_ref())
                .ok_or("没有可回改的句子")?;
            if optional::<u64>(v, "expected_revision")?.is_some_and(|r| r != current.revision)
                || optional::<u64>(v, "composition_id")?.is_some_and(|id| id != current.id)
            {
                return Err("句子版本已变化".into());
            }
            let observed = v["observed_editor_text"]
                .as_str()
                .or(v["expected_full_text"].as_str())
                .or(v["text"].as_str());
            if !active && observed.is_none() {
                return Err("需要编辑器原文".into());
            }
            let patch = st
                .living
                .build_atomic_patch(arg(v, "span_id")?, string(v, "replacement")?, observed)?;
            if active {
                st.freeze_preedit()?;
            }
            let mut text = patch.expected_full_text.clone();
            text.replace_range(patch.utf8_range.0..patch.utf8_range.1, &patch.replacement);
            extra["text"] = json!(text);
            extra["patch"] = to_value(patch)?;
        }
        "living-insert-hole" => {
            st.freeze_preedit()?;
            let id = st.living.insert_hole(optional(v, "hint")?);
            let terms: Vec<_> = if st.restricted { Vec::new() } else { st
                .memory
                .recall_terms_for_context(st.app(), None, "", RetentionEngine::now_epoch_ms())
                .into_iter()
                .map(|t| (t.canonical.clone(), f64::from(t.confirmed_count)))
                .collect() };
            extra["span_id"] = json!(id);
            extra["candidates"] = json!(st.living.rank_hole_candidates(id, &terms, &[]));
        }
        "living-fill-hole" => {
            let text = v["surface"].as_str().or(v["text"].as_str()).ok_or("missing text")?;
            st.living
                .fill_hole(arg(v, "span_id")?, text, optional(v, "origin")?.unwrap_or_default())?;
        }
        "living-lock-span" => {
            st.living.lock_span(
                arg(v, "span_id")?,
                optional(v, "lock")?.unwrap_or(living::SpanLock::UserConfirmed),
            )?;
            st.freeze_preedit()?;
        }
        _ => unreachable!(),
    }
    let current = st.living.active.as_ref().or(st.living.last_committed.as_ref());
    extra["active"] = to_value(&st.living.active)?;
    extra["last_committed"] = to_value(&st.living.last_committed)?;
    extra["surface"] = json!(current.map(|c| c.render_surface()).unwrap_or_default());
    extra["composition_id"] = json!(current.map(|c| c.id));
    extra["revision"] = json!(current.map(|c| c.revision));
    extra["has_unfilled_holes"] = json!(st.living.has_unfilled_holes());
    extra["editor_epoch"] = json!(st.editor_epoch);
    Ok(extra)
}

#[cfg(feature = "experimental-extensions")]
fn palette_command(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    let mut st = core.input.lock();
    check_editor(&st, v)?;
    let selection = v["selection"].as_str();
    let clipboard = v["clipboard_text"].as_str();
    match cmd {
        "palette-query" => {
            let input = v["input"].as_str().or(v["query"].as_str()).ok_or("missing input")?;
            let candidates = core.palette_query(&st, input, selection, clipboard)?;
            st.palette_revision = st.palette_revision.wrapping_add(1);
            st.palette_candidates = candidates;
            Ok(json!({"candidates":st.palette_candidates, "snapshot_revision":st.palette_revision}))
        }
        "palette-execute" => {
            let id = optional::<u64>(v, "id")?
                .or(optional(v, "candidate_id")?)
                .or(v["candidate"]["id"].as_u64());
            let candidate = if let Some(id) = id {
                st.palette_candidates.iter().find(|c| c.id == id)
            } else {
                st.palette_candidates.get(arg::<usize>(v, "idx")?)
            }
            .ok_or("候选已失效")?;
            if optional::<u64>(v, "snapshot_revision")?.is_some_and(|r| r != st.palette_revision) {
                return Err("候选已更新".into());
            }
            // Only execute a previously issued effect. Never trust a client-supplied label or action.
            let effect = candidate.effect.clone();
            let mut action = to_value(core.execute_effect(&mut st, effect.clone())?)?;
            action["effect"] = to_value(effect)?;
            Ok(action)
        }
        "clipboard-entities" => {
            st.require_context()?;
            let text = v["text"]
                .as_str()
                .or(clipboard)
                .map(str::to_owned)
                .or_else(|| {
                    if st.restricted {
                        return None;
                    }
                    let sync = core.sync.lock();
                    let entry = if let Some(id) = v["id"].as_str() {
                        sync.clipboard.export_ring().into_iter().find(|e| e.id == id)
                    } else {
                        sync.clipboard.current().current_copy.clone()
                    }?;
                    Some(entry.media.and_then(|m| m.ocr_text).unwrap_or(entry.content))
                })
                .unwrap_or_default();
            let field = optional(v, "field_kind")?.unwrap_or(st.field_kind);
            Ok(json!({"entities":entities::rank_entities_for_field(&entities::extract_entities(&text), field)}))
        }
        "template-list" => Ok(json!({"templates":st.templates})),
        "template-render" => {
            let id = v["template_id"]
                .as_str()
                .or(v["id"].as_str())
                .ok_or("missing template_id")?;
            let template = st
                .templates
                .iter()
                .find(|t| t.id == id && t.scope_app.as_deref().is_none_or(|app| app == st.app()))
                .ok_or("模板不存在")?;
            let vars = optional(v, "vars")?.unwrap_or_default();
            let text = clipboard.map(str::to_owned).or_else(|| {
                if st.restricted {
                    return None;
                }
                core.sync
                    .lock()
                    .clipboard
                    .current()
                    .current_copy
                    .as_ref()
                    .map(|c| c.content.clone())
            });
            Ok(to_value(entities::render_template(
                template,
                &vars,
                text.as_deref(),
                selection,
                &[],
            ))?)
        }
        "template-upsert" | "template-delete" => {
            let mut templates = st.templates.clone();
            if cmd == "template-upsert" {
                let tpl: entities::SnippetTemplate =
                    serde_json::from_value(v.get("template").unwrap_or(v).clone())?;
                if tpl.id.trim().is_empty() || tpl.body.is_empty() {
                    return Err("模板标识和正文不能为空".into());
                }
                templates.retain(|t| t.id != tpl.id);
                templates.push(tpl);
            } else {
                let id = string(v, "id")?;
                templates.retain(|t| t.id != id);
            }
            core.persist("templates.json", &templates)?;
            st.templates = templates;
            st.palette_candidates.clear();
            Ok(json!({"ok":true,"templates":st.templates}))
        }
        _ => unreachable!(),
    }
}

#[cfg(feature = "experimental-extensions")]
fn memory_command(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    let mut st = core.input.lock();
    check_editor(&st, v)?;
    let now = RetentionEngine::now_epoch_ms();
    if cmd == "memory-recall" {
        let query = v["query"].as_str().unwrap_or_default();
        let terms = st.memory.recall_terms_for_context(st.app(), None, query, now);
        let hits = st.memory.search_facts_and_terms(query, st.app(), None, now);
        let (hotwords, aliases) = st.memory.export_asr_hotwords_and_aliases(st.app(), None, now, 64);
        return Ok(json!({"terms":terms,"items":hits,"hotwords":hotwords,"aliases":aliases,
            "protected_entities":st.memory.export_protected_entities(st.app(), None, now)}));
    }
    if cmd == "memory-state" {
        return Ok(to_value(&st.memory)?);
    }
    let mut store = st.memory.clone();
    let mut id = None;
    let changed = match cmd {
        "memory-upsert-term" => {
            let input = v.get("term").unwrap_or(v);
            let mut term = to_value(memory::ScopedTerm {
                source: memory::TermSource::ManualEntry,
                created_at_ms: now,
                updated_at_ms: now,
                ..Default::default()
            })?;
            term.as_object_mut()
                .unwrap()
                .extend(input.as_object().ok_or("expected term")?.clone());
            store.upsert_term(serde_json::from_value(term)?)
        }
        "memory-delete-term" => store.delete_term(string(v, "id")?),
        "memory-record-correction" => {
            id = store.record_explicit_correction(
                string(v, "wrong")?,
                string(v, "correct")?,
                v["reading"].as_str().or(v["pinyin"].as_str()).unwrap_or_default(),
                optional(v, "scope")?.unwrap_or_default(),
                now,
            );
            id.is_some()
        }
        "memory-upsert-fact" => {
            let input = v.get("fact").unwrap_or(v);
            let mut fact = to_value(memory::MemoryFact {
                updated_at_ms: now,
                source: "manual".into(),
                ..Default::default()
            })?;
            fact.as_object_mut()
                .unwrap()
                .extend(input.as_object().ok_or("expected fact")?.clone());
            store.upsert_fact(serde_json::from_value(fact)?)
        }
        "memory-delete-fact" => {
            let mut fact = store
                .facts()
                .get(string(v, "id")?)
                .filter(|f| !f.deleted)
                .ok_or("记忆不存在")?
                .clone();
            fact.deleted = true;
            fact.updated_at_ms = now.max(fact.updated_at_ms);
            store.upsert_fact(fact)
        }
        "memory-set-active-project" => store.set_active_project(v["project"].as_str()),
        "memory-bind-app-project" => store.bind_app_to_project(string(v, "app_id")?, v["project"].as_str()),
        "memory-set-app-tone" => store.set_manual_tone(string(v, "app_id")?, v["tone"].as_str()),
        _ => return Err(format!("unknown command {cmd}").into()),
    };
    if !changed {
        return Err("无效、已删除或受保护的记忆".into());
    }
    st.memory = store;
    st.refresh_memory();
    st.palette_candidates.clear();
    core.prediction.clear_cache();
    let revision = st.memory.revision();
    drop(st);
    core.persist_memory()?;
    Ok(json!({"ok":true,"id":id,"revision":revision}))
}

fn sandbox_eval(core: &VitralCore, v: &Value) -> Result<Value> {
    let input = v["input"].as_str().or(v["text"].as_str()).unwrap_or_default();
    let assets = core.input.lock().engine.config.assets_dir.clone();
    let sandbox = VitralCore::init(
        &json!({
            "assets_dir":assets, "pure_offline":true, "platform":"android",
            "schema":v["schema"].as_str().unwrap_or("rime_ice"), "adaptive_learning":false,
            "profile_distill_enabled":false, "data_dir":"", "cache_dir":""
        })
        .to_string(),
    )?;
    #[cfg(feature = "experimental-extensions")]
    if input.starts_with(['=', '/']) {
        return palette_command(
            &sandbox,
            "palette-query",
            &json!({"input":input, "selection":v["selection"],"clipboard_text":v["clipboard_text"]}),
        );
    }
    let mut action = sandbox.candidate_state()?;
    if input.chars().any(crate::ret::is_cjk) && !input.contains(';') {
        #[cfg(feature = "experimental-extensions")]
        sandbox.input.lock().snapshot_text(input, living::SpanOrigin::Pinyin);
    } else {
        for ch in input.chars() {
            action = sandbox.process_text_char(ch, 0, SwipeDir::None)?;
        }
    }
    #[cfg(feature = "experimental-extensions")]
    if let Some(query) = v["query"].as_str() {
        let mut result = living_command(&sandbox, "retroactive-query", &json!({"query":query, "clue":v["clue"]}))?;
        if let (Some(id), Some(replacement)) =
            (result["targets"][0]["span_id"].as_u64(), v["replacement"].as_str())
        {
            result["applied"] = living_command(
                &sandbox,
                "retroactive-apply",
                &json!({
                    "span_id":id,"replacement":replacement,"observed_editor_text":result["surface"]
                }),
            )?;
        }
        result["segments"] = to_value(crate::eng::segmenter::segment_mixed_input(input))?;
        return Ok(result);
    }
    let mut result = if v["clue"].is_string() {
        execute_v1(&sandbox, "apply-clue-chip", v)?
    } else {
        to_value(action)?
    };
    result["segments"] = to_value(crate::eng::segmenter::segment_mixed_input(input))?;
    Ok(result)
}

#[cfg(feature = "experimental-extensions")]
fn continuum_command(core: &VitralCore, cmd: &str, v: &Value) -> Result<Value> {
    use continuum::{ContinuumEvent, EditorBinding, PairedDeviceGrant};
    let sid = v["session_id"].as_str().unwrap_or_default();
    // Snapshot only this session's points, then release both the editor and transport locks for inference.
    let recognition = if cmd == "continuum-poll" {
        let st = core.input.lock();
        check_editor(&st, v)?;
        core.offline_guard.require_online("continuum")?;
        let paths = st.engine.model_paths.clone();
        let input = core.with_continuum(&mut core.sync.lock(), |manager| {
            manager.check_binding(sid, &st.editor_id, st.editor_epoch, RetentionEngine::now_epoch_ms())?;
            Ok(manager.handwriting_input(sid))
        })?;
        drop(st);
        input.map(|i| i.recognize(paths).map(|text| (i.seq,text))).transpose()?
    } else { None };
    let st = core.input.lock();
    if !matches!(cmd, "continuum-cancel" | "continuum-revoke-device" | "continuum-state") {
        check_editor(&st, v)?;
        core.offline_guard.require_online("continuum")?;
    }
    let mut sync = core.sync.lock();
    let base_url = if matches!(cmd, "continuum-pair-accept" | "continuum-open" | "continuum-session-ticket") {
        core.ensure_receiver(&mut sync, st.engine.config.localsend_port)?;
        core.lan_session.lock().as_ref().ok_or("接收器未启动")?.lan_url()?
    } else { String::new() };
    let name = sync.device_name.clone();
    let now = RetentionEngine::now_epoch_ms();
    let policy = st.privacy(core.is_pure_offline());
    let device = sync.device_id.clone();
    if cmd == "continuum-send" && v["base_url"].is_string() {
        let grant: PairedDeviceGrant = arg(v, "grant")?;
        if sid.is_empty() || grant.device_id != device {
            return Err("无效的发送端授权".into());
        }
        let url = string(v, "base_url")?;
        let seq = arg(v, "seq")?;
        drop(sync);
        drop(st);
        if v["draft"].is_object() {
            crate::lan::LocalSendTransport::send_draft_handoff(
                &core.offline_guard,
                url,
                &grant,
                sid,
                seq,
                &arg(v, "draft")?,
            )?;
        } else {
            crate::lan::LocalSendTransport::send_continuum_message(
                &core.offline_guard,
                url,
                &grant,
                sid,
                seq,
                &arg(v, "payload")?,
            )?;
        }
        return Ok(json!({"sent":true}));
    }
    let peer = v["peer_device_id"]
        .as_str()
        .or(v["device_id"].as_str())
        .unwrap_or_default();
    let result = core.with_continuum(&mut sync, |manager| {
        let invalid = |s: &str| crate::error::VitralError::InvalidArgument(s.into());
        let parse = |error: Box<dyn Error>| invalid(&error.to_string());
        let save_grants = |m: &continuum::ContinuumManager| {
            core.persist("continuum-grants.json", &m.grants.values().collect::<Vec<_>>())
        };
        if matches!(cmd, "continuum-cancel" | "continuum-poll" | "continuum-session-ticket"
            | "continuum-accept-offer" | "continuum-commit-ack" | "continuum-send")
            || (cmd == "continuum-handoff-take" && !sid.is_empty())
        {
            if v["editor_epoch"].as_u64().is_some_and(|epoch| epoch != st.editor_epoch)
                || v["editor_id"].as_str().is_some_and(|id| id != st.editor_id) {
                return Err(invalid("编辑器已变化"));
            }
            manager.check_binding(sid, &st.editor_id, st.editor_epoch, now)?;
        }
        Ok(match cmd {
            "continuum-cancel" => json!({"cancelled":manager.cancel_session(sid)}),
            "continuum-session-ticket" => json!({"ticket":manager.ticket(sid,&base_url,&name,now)?}),
            "continuum-commit-ack" => {
                let unconfirmed = v["status"] == "DispatchedUnconfirmed";
                let applied = manager.commit_ack_with_status(
                    sid,
                    string(v, "commit_id").map_err(parse)?,
                    arg(v, "applied").map_err(parse)?,
                    unconfirmed,
                )?;
                json!({"applied": applied, "unconfirmed": unconfirmed})
            }
            "continuum-pair-challenge" => json!({"challenge":manager.create_pairing_challenge(now)?}),
            "continuum-pair-accept" => {
                let grant = manager.accept_pairing(string(v,"challenge").map_err(parse)?, peer,
                    v["device_name"].as_str().unwrap_or(peer), arg(v,"capabilities").map_err(parse)?, now)?;
                if let Err(error) = save_grants(manager) {
                    manager.revoke_device(peer);
                    return Err(error);
                }
                json!({"grant":grant, "base_url":base_url, "target_device_id":device, "paired":true})
            }
            "continuum-revoke-device" => {
                let revoked = manager.revoke_device(peer);
                if revoked { save_grants(manager)?; }
                json!({"revoked":revoked})
            }
            "continuum-state" => {
                let grants: Vec<_> = manager.grants.values().map(|g| json!({
                    "device_id":g.device_id,"device_name":g.device_name,"capabilities":g.capabilities,
                    "paired_at_ms":g.paired_at_ms,"revoked":g.revoked
                })).collect();
                let active: Vec<_> = manager.active_sessions(now).into_iter()
                    .filter(|s| policy.can_use_continuum() && s.binding.editor_id == st.editor_id
                        && s.binding.editor_epoch == st.editor_epoch).cloned().collect();
                let session = manager.session(sid).filter(|s| policy.can_use_continuum()
                    && s.binding.editor_id == st.editor_id && s.binding.editor_epoch == st.editor_epoch);
                json!({"device_id":device,"grants":grants,"session":session,"active_sessions":active,
                    "capabilities":["voice_mic","handwriting_pad","draft_handoff","clue_assist"],
                    "available":policy.can_use_continuum()})
            }
            "continuum-open" => {
                let binding = EditorBinding { editor_id:st.editor_id.clone(), editor_epoch:st.editor_epoch,
                    app_id:st.app().into(), is_sensitive:!policy.can_use_continuum() };
                let session = manager.open_session(binding, peer, arg(v,"capability").map_err(parse)?,
                    optional(v,"ttl_ms").map_err(parse)?.unwrap_or(60_000), now, policy.pure_offline)?;
                let mut result = json!(session);
                result["ticket"] = manager.ticket(&session.session_id,&base_url,&name,now)?;
                result
            }
            "continuum-send" => {
                // Local loopback follows exactly the authenticated LAN ingestion path.
                let grant = manager.session_grant(sid,peer)?;
                let seq = arg(v,"seq").map_err(parse)?;
                let draft = v["draft"].is_object();
                let frame = if draft { grant.seal_draft(sid, seq, &arg(v,"draft").map_err(parse)?)? }
                    else { grant.seal_message(sid, seq, &arg(v,"payload").map_err(parse)?)? };
                json!({"sent":manager.ingest_authenticated(&frame, draft, now)?})
            }
            "continuum-poll" => {
                let mut updates = if let Some((seq,text)) = recognition {
                    manager.publish_handwriting(sid,seq,text)?
                } else { vec![] };
                let mut selected = manager.take_session_events(sid);
                selected.append(&mut updates);
                let events: Vec<_> = selected.into_iter().map(|event| match event {
                    ContinuumEvent::Message { session_id, seq, payload } => json!({"type":"message","session_id":session_id,"seq":seq,"payload":payload}),
                    ContinuumEvent::Draft { session_id, seq, draft_id, revision } => json!({"type":"draft","session_id":session_id,"seq":seq,"draft_id":draft_id,"revision":revision}),
                }).collect();
                let session = manager.session(sid).filter(|s| s.binding.editor_id == st.editor_id && s.binding.editor_epoch == st.editor_epoch);
                json!({"events":events,"session":session})
            }
            "continuum-accept-offer" => json!({"commit_id":v["commit_id"],"session_id":sid,"commit_text":manager.accept_offer(sid,
                string(v,"commit_id").map_err(parse)?, &st.editor_id, st.editor_epoch)?}),
            "continuum-handoff-stage" => {
                manager.stage_draft_handoff(arg(v,"draft").map_err(parse)?, now)?;
                json!({"ok":true})
            }
            "continuum-handoff-take" => json!({"draft":manager.take_draft_handoff_for_session(
                string(v,"draft_id").map_err(parse)?,
                arg(v,"expected_revision").map_err(parse)?,
                (!sid.is_empty()).then_some(sid),
                now)?}),
            _ => return Err(invalid("unknown continuum command")),
        })
    })?;
    Ok(result)
}

fn enrich_clipboard_paths(core: &VitralCore, value: &mut Value) {
    match value {
        Value::Array(values) => {
            for value in values {
                enrich_clipboard_paths(core, value);
            }
        }
        Value::Object(object) => {
            if let Some(media) = object.get_mut("media").and_then(Value::as_object_mut) {
                if let Some(sha) = media
                    .get("sha256")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    if let Ok(store) = core.clipboard_blob_store() {
                        if let Some(path) = store.blob_path(&sha) {
                            media.insert("blob_path".into(), json!(path));
                        }
                        if let Some(path) = store.thumb_path(&sha) {
                            media.insert("thumb_path".into(), json!(path));
                        }
                    }
                }
            }
            for value in object.values_mut() {
                enrich_clipboard_paths(core, value);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    fn core() -> VitralCore {
        VitralCore::init(r#"{"schema":"rime_ice","platform":"android","device_id":"desktop"}"#).unwrap()
    }

    fn run(core: &VitralCore, cmd: &str, args: Value) -> Value {
        execute(core, cmd, &args).unwrap_or_else(|e| panic!("{cmd}: {e}"))
    }

    #[test]
    fn relay_missing_explicit_file_is_not_text() {
        let dir = std::env::temp_dir().join(format!("vitral-missing-{}", std::process::id()));
        let error = execute(&core(), "relay-send", &json!({
            "device_id": "peer", "path_or_text": dir.join("gone.txt"), "is_file": true
        })).unwrap_err();
        assert!(matches!(error.downcast_ref::<crate::VitralError>(), Some(crate::VitralError::NotFound(_))), "{error}");
    }

    #[test]
    fn stale_quick_paste_actions_preserve_new_copy() {
        let core = core();
        core.on_ime_open();
        for (id, timestamp_ms) in [("a", 10), ("b", 20)] {
            core.clipboard_push(ClipboardPayload {
                id: Some(id.into()), content: id.into(), timestamp_ms,
                mime_type: "text/plain".into(), source_device: "test".into(), ..Default::default()
            });
        }
        let stale = json!({"expected_id":"a"});
        let latest = run(&core, "quick-paste-state", json!({}));
        assert_eq!(latest["quick_paste"]["id"], "b");
        let result = run(&core, "consume-quick-paste", stale.clone());
        assert!(result["consumed"].is_null());
        assert_eq!(result["state"], latest);
        assert_eq!(run(&core, "dismiss-quick-paste", stale), latest);
        let result = run(&core, "consume-quick-paste", json!({"expected_id":"b"}));
        assert_eq!(result["consumed"]["id"], "b");
        assert!(core.quick_paste_state().quick_paste.is_none());
    }

    #[test]
    fn sync_wait_is_bounded_and_wake_interrupts_it() {
        use std::time::Duration;
        let core = core();
        let seq = core.sync_event_seq();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let waiter = &core;
            scope.spawn(move || tx.send(waiter.wait_sync_event(seq, 10_000)).unwrap());
            assert_eq!(rx.recv_timeout(Duration::from_secs(6)).unwrap(), seq);
        });
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| run(&core, "sync-wait-event", json!({
                "since_seq": seq, "timeout_ms": u64::MAX
            })));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!waiter.is_finished());
            let start = std::time::Instant::now();
            run(&core, "sync-wake", json!({}));
            assert_ne!(waiter.join().unwrap(), seq);
            assert!(start.elapsed() < Duration::from_secs(1));
        });
    }

    #[cfg(not(feature = "experimental-extensions"))]
    #[test]
    fn disabled_extension_queries_are_empty_and_writes_are_rejected() {
        let core = core();
        for (cmd, field, empty) in [
            ("living-state", "active", Value::Null),
            ("memory-state", "terms", json!({})),
            ("continuum-state", "active_sessions", json!([])),
            ("template-list", "templates", json!([])),
            ("clipboard-entities", "entities", json!([])),
        ] {
            let state = run(&core, cmd, json!({}));
            assert_eq!(state["extension_enabled"], false);
            assert_eq!(state.get(field), Some(&empty));
        }
        for cmd in ["retroactive-query", "retroactive-apply", "living-insert-hole", "living-fill-hole",
            "living-lock-span", "palette-query", "palette-execute", "template-render", "template-upsert",
            "template-delete", "memory-recall", "memory-set-active-project", "continuum-open", "voice-edit-command"] {
            let err = execute(&core, cmd, &json!({})).unwrap_err();
            assert!(matches!(err.downcast_ref::<crate::error::VitralError>(),
                Some(crate::error::VitralError::InvalidArgument(message)) if message == "扩展模块未启用"), "{cmd}: {err}");
        }
    }

    #[test]
    fn public_return_learns_casing_and_unicode_never_hits_keysyms() {
        let core = core();
        for ch in "MyWidget".chars() {
            core.process_touch_key(ch as u32, 0, SwipeDir::None, Default::default())
                .unwrap();
        }
        let commit = core
            .process_touch_key(0xff0d, 0, SwipeDir::None, Default::default())
            .unwrap();
        assert_eq!(commit.commit_text.as_deref(), Some("MyWidget"));
        core.acknowledge(commit);
        assert_eq!(run(&core, "personalization-stats", json!({}))["english_count"], 1);
        for ch in ["（", "；", "－"] {
            let action = run(&core, "process-key", json!({"keycode":ch}));
            assert!(action["commit_text"].as_str().unwrap().starts_with(ch), "{action}");
            assert_eq!(action["undo_commit_chars"], 0);
        }
        let action = run(&core, "process-batch-syllables", json!({"syllables":["ni","hao"]}));
        assert_eq!(action["candidates"][0]["text"], "你好");
        let old = &action["candidates"][0];
        let checked =
            json!({"idx":0,"snapshot_revision":old["snapshot_revision"],"candidate_id":old["candidate_id"]});
        run(&core, "process-key", json!({"keycode":"m"}));
        assert!(execute(&core, "select-candidate-checked", &checked).is_err());
    }

    #[test]
    fn private_payload_precedes_dispatch_and_validation() {
        let core = core();
        core.clipboard_push(serde_json::from_value(json!({"content":"secret"})).unwrap());
        for flags in [json!({"is_password":true}), json!({"no_personalized_learning":true}), json!({"field_kind":"password"})] {
            for cmd in ["memory-record-correction", "memory-recall", "memory-clear", "template-list",
                "template-upsert", "template-delete", "living-fill-hole", "living-insert-hole",
                "retroactive-apply", "palette-query", "continuum-state", "clipboard-entities",
                "voice-edit-command", "ai-inline-start", "commit-receipt", "context-next-hints",
                "predict-accept", "profile-clear", "personalization-clear"] {
                assert_eq!(execute(&core, cmd, &flags).unwrap_err().to_string(), "当前输入框禁止读取上下文", "{cmd}");
            }
            assert_eq!(run(&core, "predict-request", flags.clone())["status"], "skipped");
            for cmd in ["quick-paste-state", "on-ime-open", "consume-quick-paste"] {
                assert!(!run(&core, cmd, flags.clone()).to_string().contains("secret"));
            }
        }
        assert_eq!(core.consume_quick_paste().consumed.unwrap().content, "secret");
    }

    #[test]
    fn command_schema_accepts_legacy_and_current_versions() {
        let core = core();
        for cmd in ["editor-context", "process-text-char"] {
            for version in [1, vitral_protocol::PROTOCOL_VERSION] {
                assert_eq!(run(&core, cmd, json!({"schema_version":version,"keycode":"a","char":"a"}))["schema_version"], version);
            }
            assert!(execute(&core, cmd, &json!({"schema_version":99})).is_err());
        }
    }

    #[test]
    fn password_policy_blocks_public_and_json_entry_points() {
        let core = core();
        let args = json!({"is_password":true,"mode":"polish","text":"secret","target_lang":"","capability":"voice_mic","device_id":"mobile"});
        for cmd in [
            "ai-inline",
            "ai-inline-start",
            "clipboard-entities",
            "continuum-open",
            "palette-query",
            "memory-recall",
        ] {
            assert!(execute(&core, cmd, &args).is_err());
        }
        run(
            &core,
            "editor-context",
            json!({"editor_id":"password","is_password":true,"context_before":"secret"}),
        );
        for cmd in [
            "ai-inline",
            "ai-inline-start",
            "clipboard-entities",
            "continuum-open",
            "palette-query",
            "memory-recall",
            "commit-receipt",
        ] {
            let mut normal = args.clone();
            normal["is_password"] = json!(false);
            assert!(execute(&core, cmd, &normal).is_err());
        }
        assert!(core.input.lock().context_before.is_empty());
        assert!(core.ai_inline(crate::ai::AiMode::Polish, "secret", "").is_err());
        assert!(core
            .ai_inline_start(crate::ai::AiMode::Polish, "secret", "", None)
            .is_err());
        assert_eq!(
            run(&core, "predict-request", json!({"context_before":"secret"}))["status"],
            "skipped"
        );
        for ch in "MyWidget".chars() {
            core.process_key(ch as u32, 0, SwipeDir::None).unwrap();
        }
        core.process_key(13, 0, SwipeDir::None).unwrap();
        assert_eq!(core.personalization_stats().english_count, 0);
    }

    #[test]
    fn prediction_feedback_keeps_only_short_context() {
        let core = VitralCore::init(r#"{"assets_dir":"/missing-assets","pure_offline":true}"#).unwrap();
        core.input
            .lock()
            .retention
            .context_bigrams
            .insert("你好".into(), [("朋友".into(), 8.)].into());
        let before = "前".repeat(198) + "你好";
        let result = run(
            &core,
            "predict-request",
            json!({"context_before":before,"app_id":"editor"}),
        );
        assert_eq!(result["text"], "朋友");
        let feedback = run(&core, "predict-accept", json!({"id":result["id"],"text":"朋友"}));
        assert_eq!(feedback["accepted"], true);
        let st = core.input.lock();
        assert!(st.retention.context_bigrams.keys().all(|s| s.chars().count() <= 8));
        assert!(st
            .retention
            .context_bigrams
            .contains_key(&crate::predict::safe_learning_context_tail(&before)));
    }

    #[cfg(feature = "experimental-extensions")]
    #[test]
    fn retroactive_patch_validates_context_and_correction_reaches_all_modalities() {
        let core = core();
        let original = "请通知林言周四开会";
        run(
            &core,
            "editor-context",
            json!({"app_id":"mail","editor_id":"draft","editor_epoch":8}),
        );
        let result = run(&core, "retroactive-query", json!({"text":original,"query":"yan","clue":"女"}));
        let target = &result["targets"][0];
        assert_eq!(target["target_text"], "言");
        assert!(target["candidates"].as_array().unwrap().contains(&json!("妍")));
        let mut patch = json!({"span_id":target["span_id"],"expected_revision":result["revision"],
            "replacement":"妍","observed_editor_text":"请通知林言周五开会"});
        assert!(execute(&core, "retroactive-apply", &patch).is_err());
        patch["observed_editor_text"] = json!(original);
        let applied = run(&core, "retroactive-apply", patch.clone());
        assert_eq!(applied["patch"]["expected_span_text"], "言");
        assert_eq!(applied["text"], "请通知林妍周四开会");
        assert!(execute(&core, "retroactive-apply", &patch).is_err());
        run(
            &core,
            "memory-record-correction",
            json!({"wrong":"林言","correct":"林妍","reading":"lin yan"}),
        );
        let action = run(&core, "process-batch-syllables", json!({"syllables":["lin","yan"]}));
        assert_eq!(action["candidates"][0]["text"], "林妍");
        let (ctx, aliases) = VitralCore::speech_context(&core.input.lock());
        assert_eq!(ctx.hotwords[0], "林妍");
        assert!(aliases.contains(&("林言".into(), "林妍".into())));
        let ai = core.ai_inline_context(&core.input.lock(), &InlineOptions::default()).unwrap();
        assert!(ai.protected.contains(&"林妍".to_owned()));
    }

    #[cfg(feature = "experimental-extensions")]
    #[test]
    fn palette_and_sandbox_preserve_personal_state() {
        let core = core();
        let before = run(&core, "memory-state", json!({}));
        let seq = core.input.lock().retention.crdt_seq;
        let expression = "=(1280+360)*0.85";
        let result = run(&core, "palette-query", json!({"input":expression}));
        assert_eq!(result["candidates"][0]["effect"]["text"], "1394");
        let result = run(
            &core,
            "palette-query",
            json!({"input":"/camel","selection":"my widget"}),
        );
        assert_eq!(result["candidates"][0]["effect"]["text"], "myWidget");
        assert_eq!(
            run(&core, "palette-execute", json!({"id":result["candidates"][0]["id"]}))["commit_text"],
            "myWidget"
        );
        for c in expression.chars() {
            core.process_key(c as u32, 0, SwipeDir::None).unwrap();
        }
        let action = core.candidate_state().unwrap();
        assert!(matches!(
            action.candidates[0].effect,
            Some(crate::CandidateEffect::EvalResult { .. })
        ));
        assert_eq!(core.select_candidate(0).unwrap().commit_text.as_deref(), Some("1394"));
        let mixed = run(&core, "sandbox-eval", json!({"input":"yongRustchongxie"}));
        assert_eq!(mixed["candidates"][0]["text"], "用 Rust 重写");
        let demo = run(
            &core,
            "sandbox-eval",
            json!({"input":"交给林言确认","query":"yan","clue":"女","replacement":"妍"}),
        );
        assert_eq!(demo["applied"]["text"], "交给林妍确认");
        assert_eq!(core.input.lock().retention.crdt_seq, seq);
        assert_eq!(run(&core, "memory-state", json!({})), before);
        assert!(core.clipboard_state().ring.is_empty());
        assert!(core.input.lock().living.last_committed.is_none());
    }

    #[cfg(feature = "experimental-extensions")]
    #[test]
    fn ticket_is_bound_and_poll_cancel_and_ack_are_session_local() {
        let core = core();
        run(&core,"editor-context",json!({"editor_id":"draft","editor_epoch":5}));
        let challenge = run(&core,"continuum-pair-challenge",json!({}));
        let pair = run(&core,"continuum-pair-accept",json!({"device_id":"phone","challenge":challenge["challenge"],
            "capabilities":["handwriting_pad","voice_mic"]}));
        let open = |cap| run(&core,"continuum-open",json!({"device_id":"phone","capability":cap}));
        let a = open("voice_mic");
        let b = open("handwriting_pad");
        let ticket = &b["ticket"];
        assert_eq!(ticket["base_url"],pair["base_url"]);
        assert!(!ticket["base_url"].as_str().unwrap().contains("0.0.0.0"));
        assert_ne!(ticket["grant"]["shared_secret_hex"],pair["grant"]["shared_secret_hex"]);
        assert_eq!(ticket["session"]["binding"]["editor_epoch"],5);
        let state = run(&core,"continuum-state",json!({}));
        assert_eq!(state["active_sessions"].as_array().unwrap().len(),2);
        assert!(!state.to_string().contains("shared_secret"));
        assert!(core.clipboard_state().ring.is_empty());
        let args = |session:&Value| json!({"session_id":session["session_id"]});
        let renewed = run(&core,"continuum-session-ticket",args(&b));
        let send = |ticket:&Value| execute(&core,"continuum-send",&json!({"device_id":"phone",
            "session_id":b["session_id"],"base_url":ticket["base_url"],"grant":ticket["grant"],"seq":1,
            "payload":{"type":"stroke_batch","strokes":[[0.1,0.5,0],[0.9,0.5,120]],"pen_up":true}}));
        let send_stroke = |ticket:&Value| crate::lan::LocalSendTransport::send_continuum_message(
            &core.offline_guard,ticket["base_url"].as_str().unwrap(),
            &serde_json::from_value(ticket["grant"].clone()).unwrap(),b["session_id"].as_str().unwrap(),1,
            &continuum::ContinuumPayload::StrokeBatch {strokes:vec![(0.1,0.5,0),(0.9,0.5,120)],pen_up:true,target_slot:None});
        assert!(send(ticket).is_err());
        assert!(send_stroke(ticket).is_err());
        send_stroke(&renewed["ticket"]).unwrap();
        run(&core,"continuum-send",json!({"session_id":a["session_id"],"device_id":"phone","seq":1,
            "payload":{"type":"preview_text","text":"a","revision":1,"stable_prefix":""}}));
        assert!(execute(&core,"continuum-poll",&json!({"session_id":a["session_id"],"editor_epoch":6})).is_err());
        assert_eq!(run(&core,"continuum-poll",args(&a))["events"].as_array().unwrap().len(),1);
        run(&core,"continuum-cancel",args(&a));
        let poll = run(&core,"continuum-poll",args(&b));
        assert_eq!(poll["events"][0]["payload"]["type"],"preview_text");
        assert_eq!(poll["events"][1]["payload"]["type"],"final_offer");
        assert!(core.input.lock().hw.strokes.is_empty());
        let mut offer = args(&b);
        offer["commit_id"] = poll["events"][1]["payload"]["commit_id"].clone();
        for applied in [false,true] {
            let text = run(&core,"continuum-accept-offer",offer.clone());
            assert_eq!(text["commit_text"],poll["session"]["latest_preview"]);
            offer["applied"] = json!(applied);
            run(&core,"continuum-commit-ack",offer.clone());
        }
        assert!(execute(&core,"continuum-accept-offer",&offer).is_err());
    }

    #[cfg(feature = "experimental-extensions")]
    #[test]
    fn focus_and_offline_revoke_outstanding_offers() {
        let core = core();
        run(&core, "editor-context", json!({"editor_id":"draft","editor_epoch":1}));
        let challenge = run(&core, "continuum-pair-challenge", json!({}));
        run(
            &core,
            "continuum-pair-accept",
            json!({"challenge":challenge["challenge"],"device_id":"phone","capabilities":["voice_mic"]}),
        );
        assert!(!run(&core, "continuum-state", json!({}))
            .to_string()
            .contains("shared_secret"));
        let open = || {
            run(
                &core,
                "continuum-open",
                json!({"peer_device_id":"phone","capability":"voice_mic"}),
            )
        };
        let session = open();
        let id = &session["session_id"];
        run(
            &core,
            "continuum-send",
            json!({"peer_device_id":"phone","session_id":id,"seq":1,
            "payload":{"type":"final_offer","text":"hello","commit_id":"once","revision":1}}),
        );
        run(&core, "editor-context", json!({"editor_id":"draft","editor_epoch":2}));
        assert!(execute(
            &core,
            "continuum-accept-offer",
            &json!({"session_id":id,"commit_id":"once"})
        )
        .is_err());
        assert!(execute(&core, "continuum-poll", &json!({"session_id":id})).is_err());
        let session = open();
        core.set_pure_offline(true);
        assert!(execute(
            &core,
            "continuum-open",
            &json!({"peer_device_id":"phone","capability":"voice_mic"})
        )
        .is_err());
        core.set_pure_offline(false);
        assert_eq!(
            run(&core, "continuum-poll", json!({"session_id":session["session_id"]}))["session"]["state"],
            "cancelled"
        );
    }

    #[test]
    fn receipt_requires_positive_status_and_preserves_identical_partial_tail() {
        let core = VitralCore::init(r#"{"schema":"rime_ice","assets_dir":"/missing-assets","background_sync":true}"#).unwrap();
        run(&core,"editor-context",json!({"editor_id":"doc","editor_epoch":9}));
        let before = core.input.lock().retention.crdt_seq;
        for status in ["Rejected","Stale","DispatchedUnconfirmed","Applied"] {
            core.process_batch_syllables(&["ni".into(),"hao".into()]).unwrap();
            let action = core.select_candidate(0).unwrap();
            let receipt = json!({"commit_id":action.commit_id,"composition_revision":action.composition_revision,
                "editor_id":"doc","editor_epoch":9,"status":status,"committed":status!="Applied"});
            assert_eq!(run(&core,"commit-receipt",receipt)["accepted"],false);
            assert_eq!(core.input.lock().retention.crdt_seq,before);
            assert!(!core.sync.lock().backup_pending);
        }
        let choices = core.process_batch_syllables(&["ni".into(),"ni".into()]).unwrap();
        let idx = choices.candidates.iter().position(|c| c.text == "你").unwrap();
        let action = core.select_candidate(idx).unwrap();
        assert!(action.is_partial);
        assert_eq!(action.commit_text.as_deref(),Some("你"));
        assert_eq!(action.candidates[0].text,"你");
        let mut receipt = json!({"commit_id":action.commit_id,"composition_revision":action.composition_revision,
            "editor_id":"doc","editor_epoch":9,"is_partial":true,"text":"你","status":"Applied"});
        for (key,bad) in [("composition_revision",json!(9999)),("editor_epoch",json!(8)),
            ("commit_id",json!(0)),("is_partial",json!(false)),("editor_id",json!("wrong"))] {
            let mut wrong = receipt.clone();
            wrong[key] = bad;
            assert!(execute(&core,"commit-receipt",&wrong).is_err());
        }
        assert_eq!(run(&core,"commit-receipt",receipt.clone())["accepted"],true);
        assert!(execute(&core,"commit-receipt",&receipt).is_err());
        assert!(core.input.lock().retention.crdt_seq > before);
        assert_eq!(core.input.lock().engine.raw_input(),"ni");
        assert_eq!(core.candidate_state().unwrap().candidates[0].text,"你");
        let second = core.select_candidate(0).unwrap();
        assert_ne!(action.commit_id,second.commit_id);
        receipt["commit_id"] = json!(second.commit_id);
        run(&core,"editor-context",json!({"editor_id":"other"}));
        assert!(execute(&core,"commit-receipt",&receipt).is_err());
    }

    #[test]
    fn an_unconfirmed_prefix_cannot_learn_a_phrase_from_the_tail_receipt() {
        let core = VitralCore::init(r#"{"schema":"rime_ice","assets_dir":"/missing-assets"}"#).unwrap();
        let choices = core.process_batch_syllables(&["ni".into(), "ni".into()]).unwrap();
        let index = choices.candidates.iter().position(|c| c.text == "你").unwrap();
        let first = core.select_candidate(index).unwrap();
        assert!(first.is_partial);
        let receipt = json!({"commit_id":first.commit_id, "status":"DispatchedUnconfirmed"});
        assert_eq!(run(&core, "commit-receipt", receipt)["accepted"], false);
        core.acknowledge(core.select_candidate(0).unwrap());
        let st = core.input.lock();
        assert!(!st.retention.user_phrases.contains_key("你你"));
        assert!(!st.retention.frecency.contains_key("你你"));
    }

    #[cfg(feature = "experimental-extensions")]
    #[test]
    fn scoped_candidates_and_prediction_only_confirm_the_source() {
        for scope in [json!({"app":"mail"}),json!({"session":"draft"}),json!({"project":"work"})] {
            let core = core();
            run(&core,"editor-context",json!({"editor_id":"draft","app_id":"mail"}));
            run(&core,"memory-set-active-project",json!({"project":"work"}));
            let id = run(&core,"memory-record-correction",json!({"wrong":"林言","correct":"林妍",
                "reading":"lin yan","scope":scope}))["id"].as_str().unwrap().to_owned();
            let before = core.input.lock().retention.crdt_seq;
            for (syllables,word) in [(vec!["lin","yan"],"林妍"),(vec!["wo","lin","yan"],"我林妍")] {
                let choices = core.process_batch_syllables(&syllables.into_iter().map(str::to_owned).collect::<Vec<_>>()).unwrap();
                let idx = choices.candidates.iter().position(|c| c.text == word).unwrap();
                assert_eq!(choices.candidates[idx].scoped_sources[0].id,id);
                core.acknowledge(core.select_candidate(idx).unwrap());
            }
            let phrase = run(&core,"memory-record-correction",json!({"wrong":"今天下午请联系项目负责人林言","correct":"今天下午请联系项目负责人林妍",
                "scope":scope}))["id"].as_str().unwrap().to_owned();
            let prediction = run(&core,"predict-request",json!({"context_before":"今天下午请联系项目负责人","app_id":"mail"}));
            assert!(prediction["candidates"].as_array().unwrap().contains(&json!("林妍")),"{scope}: {prediction}");
            assert_eq!(run(&core,"predict-accept",json!({"id":prediction["id"],"text":"林妍"}))["accepted"],true);
            let st = core.input.lock();
            assert_eq!(st.memory.terms()[&id].confirmed_count,3);
            assert_eq!(st.memory.terms()[&phrase].confirmed_count,2);
            assert_eq!(st.retention.crdt_seq,before);
            assert!(st.retention.user_phrases.is_empty() && st.retention.frecency.is_empty());
            assert!(st.memory.app_styles().is_empty() && st.profile.latest("mail").is_none());
            assert!(st.engine.speech_context_before().is_empty());
            assert!(!core.sync.lock().backup_pending);
        }
    }

    #[test]
    fn restricted_or_private_holes_and_handwriting_never_recall_or_store_hints() {
        for flags in [json!({"is_password":true}),json!({"no_personalized_learning":true}),json!({})] {
            let core = core();
            #[cfg(feature = "experimental-extensions")]
            run(&core,"memory-record-correction",json!({"wrong":"林言","correct":"林妍","reading":"lin yan"}));
            run(&core,"editor-context",flags.clone());
            {
                let mut st = core.input.lock();
                st.restricted = flags == json!({});
                #[cfg(feature = "experimental-extensions")]
                st.refresh_memory();
                st.engine.model_paths.handwriting = Some("/missing".into());
                st.retention.pin_word("林妍");
            }
            #[cfg(feature = "experimental-extensions")]
            assert_eq!(run(&core,"living-insert-hole",json!({}))["candidates"],json!([]));
            #[cfg(not(feature = "experimental-extensions"))]
            assert!(execute(&core, "living-insert-hole", &json!({})).is_err());
            let seq = core.input.lock().retention.crdt_seq;
            core.hw_begin(HwMode::PhoneticLookup);
            core.hw_push_stroke(&[crate::StrokePoint{x:0.,y:1.,timestamp_ms:0},
                crate::StrokePoint{x:1.,y:1.,timestamp_ms:50}],true).unwrap();
            core.hw_end().unwrap();
            core.hw_confirm().unwrap();
            assert!(!core.hw_disambiguate_async().unwrap());
            assert!(core.input.lock().engine.lookup_hints.is_empty());
            assert_eq!(core.input.lock().retention.crdt_seq,seq);
            let hint = crate::hw::Mode1Candidate {ch:"林".into(),toned_pinyin:String::new(),
                xiaohe_code:String::new(),confidence:1.};
            core.input.lock().engine.lookup_hints.push(hint.clone());
            run(&core,"editor-context",json!({"editor_id":"other"}));
            assert!(core.input.lock().engine.lookup_hints.is_empty());
            core.input.lock().engine.lookup_hints.push(hint);
            core.on_ime_close();
            assert!(core.input.lock().engine.lookup_hints.is_empty());
        }
    }

    #[cfg(feature = "experimental-extensions")]
    #[test]
    fn clipboard_palette_and_ai_effects_have_explicit_origins() {
        let core = core();
        let ctx = crate::palette::PaletteContext {
            clipboard_text:Some("13800138000".into()),
            clipboard_items:vec![("id".into(),"Record Alpha".into(),Some("Text Beta".into()))],
            ..Default::default()
        };
        for input in ["/clip","/clip Alpha","/ocr Beta","/ent"] {
            let effect = crate::palette::query_palette(input,&ctx)[0].effect.clone();
            let mut st = core.input.lock();
            st.snapshot_text("之前",living::SpanOrigin::Pinyin);
            let action = core.execute_effect(&mut st,effect).unwrap();
            assert!(action.clipboard_commit && action.commit_id.is_none());
            assert!(st.living.last_committed.is_none() && st.pending_commits.is_empty());
            assert!(st.engine.speech_context_before().is_empty());
        }
        for (query,mode) in [("/fix",crate::AiMode::FixGrammar),("/ai 缩短",crate::AiMode::Custom)] {
            let result = run(&core,"palette-query",json!({"input":query}));
            let effect = &result["candidates"][0]["effect"];
            assert_eq!(effect["mode"],json!(mode));
            if mode == crate::AiMode::Custom { assert_eq!(effect["instruction"],"缩短"); }
        }
    }

    #[test]
    fn voice_sessions_isolate_recorder_and_limit_is_nonfatal() {
        let core = core();
        run(&core,"editor-context",json!({"editor_id":"draft"}));
        let start = |owner| run(&core,"voice-start",json!({"owner_id":owner}))["session_id"].clone();
        let recorder = start("desktop_recorder");
        let ime = start("draft");
        assert_ne!(recorder,ime);
        for cmd in ["voice-push-pcm","voice-push-rms","voice-preview","voice-stop","voice-cancel"] {
            assert!(execute(&core,cmd,&json!({"owner_id":"desktop_recorder","session_id":ime,"pcm_i16_b64":"AAA="})).is_err());
        }
        let args = json!({"owner_id":"desktop_recorder","session_id":recorder,"pcm_i16_b64":"AAAAAA=="});
        assert_eq!(run(&core,"voice-push-rms",args.clone())["sample_count"],2);
        run(&core,"editor-context",json!({"editor_id":"next"}));
        core.reset_commit_context();
        core.on_ime_close();
        assert!(execute(&core,"voice-preview",&json!({"owner_id":"draft","session_id":ime})).is_err());
        {
            let mut st = core.input.lock();
            let voice = st.voice_owners.get_mut("desktop_recorder").unwrap();
            assert_eq!(voice.samples.len(),2);
            voice.samples.resize(crate::VoiceSession::MAX_SAMPLES - 1,0);
        }
        for count in [1,0] {
            let result = run(&core,"voice-push-pcm",args.clone());
            assert_eq!(result["limit_reached"],true);
            assert_eq!(result["sample_count"],count);
        }
        let result = run(&core,"voice-stop",args);
        assert_eq!(result["sample_count"],crate::VoiceSession::MAX_SAMPLES);
        assert_eq!(result["duration_ms"],300000);
        assert!(core.input.lock().pending_commits.is_empty());
    }

    #[cfg(feature = "experimental-extensions")]
    #[test]
    fn live_holes_hold_the_sentence_and_shortcuts_keep_preedit() {
        let core = core();
        let action = run(&core, "process-batch-syllables", json!({"syllables":["ni","hao"]}));
        let before = run(&core, "living-state", json!({}));
        for shortcut in [
            crate::shortcuts::ShortcutAction::Lookup,
            crate::shortcuts::ShortcutAction::Handwriting,
            crate::shortcuts::ShortcutAction::RetroactiveFix,
            crate::shortcuts::ShortcutAction::ContinuumAssist,
        ] {
            let next = VitralCore::run_function(&mut core.input.lock(), shortcut);
            assert_eq!(next.preedit.text, action["preedit"]["text"]);
            assert_eq!(before, run(&core, "living-state", json!({})));
        }
        let hole = run(&core, "living-insert-hole", json!({}));
        assert!(core.process_key(13, 0, SwipeDir::None).is_err());
        run(&core, "process-batch-syllables", json!({"syllables":["shi","jie"]}));
        let seq = core.input.lock().retention.crdt_seq;
        let held = core.select_candidate(0).unwrap();
        assert_eq!(core.input.lock().retention.crdt_seq,seq);
        assert!(!core.sync.lock().backup_pending);
        assert!(core.input.lock().pending_commits.is_empty());
        assert!(held.commit_text.is_none());
        assert_eq!(held.preedit.text, "你好〔?〕世界");
        run(
            &core,
            "living-fill-hole",
            json!({"span_id":hole["span_id"],"text":"，"}),
        );
        let commit = core.process_key(32, 0, SwipeDir::None).unwrap();
        assert_eq!(commit.commit_text.as_deref(),Some("你好，世界"));
        assert_eq!(core.input.lock().retention.crdt_seq,seq);
        core.acknowledge(commit);
        assert!(core.input.lock().retention.crdt_seq > seq);
    }

    #[test]
    fn voice_cancel_frees_audio_and_receipt_is_single_use() {
        let core = core();
        core.voice_start();
        assert!(core.voice_push_pcm_with_rms(&[2_000; 500]).unwrap() > 0.);
        core.voice_cancel();
        assert_eq!(core.input.lock().voice.samples.capacity(), 0);
        assert!(core.voice_push_pcm(&[0]).is_err());
        core.voice_start();
        core.voice_push_pcm(&[0; 4800]).unwrap();
        core.voice_stop().unwrap();
        let mut st = core.input.lock();
        #[cfg(feature = "experimental-extensions")]
        assert!(st.memory.app_styles().is_empty());
        let session = st.voice.session_id;
        st.stage_external_commit("请明天开会", Some(session));
        let args = json!({"source":"voice","session_id":session,"text":"请明天开会","committed":true,"status":"Applied"});
        drop(st);
        run(&core, "commit-receipt", args.clone());
        assert!(execute(&core, "commit-receipt", &args).is_err());
        #[cfg(feature = "experimental-extensions")]
        assert_eq!(core.input.lock().memory.app_styles()["unknown"].sample_count, 1);
    }
}
