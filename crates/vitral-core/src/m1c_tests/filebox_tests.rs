use super::*;
use crate::filebox::CHUNK_SIZE;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::time::Instant;

const KEY: &str = "filebox-test-key";
const ROOT: &str = "/dav/Koofr/Vitral/filebox";

fn setup(mock: &InProcessWebDavMock, dir: &Path, device: &str) -> VitralCore {
    VitralCore::init(&json!({
        "data_dir":dir, "assets_dir":"/missing-assets", "device_id":device, "device_name":device,
        "koofr_endpoint":mock.koofr_endpoint(), "sync_key":KEY, "localsend_port":0,
    }).to_string()).unwrap()
}

fn cmd(core: &VitralCore, name: &str, args: Value) -> Value {
    commands::execute(core, name, &args).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn wait(core: &VitralCore, start: &Value, expected: &str) -> Value {
    assert_eq!(start["state"], "running");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = cmd(core, "filebox-transfer-status", start.clone());
        let task = &status["tasks"][0];
        assert_eq!(task["task_id"], start["task_id"]);
        assert_eq!(task["id"], start["id"]);
        if task["state"] != "running" {
            assert_eq!(task["state"], expected, "{task}");
            return task.clone();
        }
        assert!(Instant::now() < deadline, "{task}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn upload(core: &VitralCore, path: &Path, data: &[u8]) -> String {
    fs::write(path, data).unwrap();
    let start = cmd(core, "filebox-upload-start", json!({"path":path}));
    let status = wait(core, &start, "completed");
    assert_eq!(status["direction"], "upload");
    assert_eq!(status["bytes_done"], data.len());
    assert_eq!(status["bytes_total"], data.len());
    assert_eq!(status["local_path"], json!(path));
    let id = status["id"].as_str().unwrap();
    assert_eq!(id.len(), 32);
    assert!(id
        .bytes()
        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
    id.into()
}

#[test]
fn boundaries_incremental_refresh_events_and_manual_download() {
    let mock = InProcessWebDavMock::start_with_options(None, false);
    let dir = state_dir_for_test("filebox-boundaries");
    let sender = setup(&mock, &dir.0.join("a"), "a");
    let receiver = setup(&mock, &dir.0.join("b"), "b");
    let dest = dir.0.join("downloads");
    let path = dir.0.join("sample.bin");
    let refresh = || cmd(&receiver, "filebox-refresh", json!({}));
    assert_eq!(refresh()["files"], json!([]));
    let sender_seq = sender.sync_event_seq();
    for size in [0, 1, CHUNK_SIZE, CHUNK_SIZE + 1] {
        mock.clear_log();
        let data = vec![0xa5; size];
        let id = upload(&sender, &path, &data);
        let log = mock.log();
        let meta = format!("{ROOT}/{id}.meta.enc");
        assert_eq!(log.last().unwrap(), &("PUT".into(), meta.clone()));
        if size <= CHUNK_SIZE {
            assert_eq!(log.len(), 2, "{log:?}");
            assert_eq!(log[0], ("PUT".into(), format!("{ROOT}/{id}.bin.enc")));
        } else {
            assert!(log.ends_with(&[
                ("PUT".into(), format!("{ROOT}/{id}/000000.enc")),
                ("PUT".into(), format!("{ROOT}/{id}/000001.enc")),
                ("PUT".into(), meta.clone()),
            ]));
        }
        let encrypted = &mock.nodes.lock()[&meta].data.clone();
        let plain = sync::decrypt_envelope_auto(encrypted, Some(KEY), "filebox_meta", &id).unwrap();
        let manifest: Value = serde_json::from_slice(&plain).unwrap();
        if size == CHUNK_SIZE + 1 {
            let tail = mock.nodes.lock()[&format!("{ROOT}/{id}/000001.enc")]
                .data
                .clone();
            assert_eq!(
                sync::decrypt_envelope_v2(&tail, Some(KEY), "filebox_chunk", &format!("{id}:1:2"))
                    .unwrap(),
                [0xa5]
            );
            assert!(sync::decrypt_envelope_v2(
                &tail,
                Some(KEY),
                "filebox_chunk",
                &format!("{id}:0:2")
            )
            .is_err());
            assert!(sync::decrypt_envelope_v2(
                &tail,
                Some(KEY),
                "filebox_chunk",
                &format!("{id}:1:3")
            )
            .is_err());
        }
        assert_eq!(manifest["version"], 1);
        assert_eq!(manifest["sha256"], sha256_hex(&data));
        assert_eq!(manifest["size_bytes"], size);
        assert_eq!(sender.sync_event_seq(), sender_seq);
        assert_eq!(sender.filebox_list()[0]["is_own"], true);
        mock.clear_log();
        let seq = receiver.sync_event_seq();
        let first = refresh();
        assert_eq!(first["added_ids"], json!([id]));
        assert_eq!(first["files"][0]["local_path"], Value::Null);
        assert_eq!(first["files"][0]["is_own"], false);
        assert_eq!(
            mock.log(),
            [
                ("PROPFIND".into(), format!("{ROOT}/")),
                ("GET".into(), meta.clone())
            ]
        );
        assert_eq!(receiver.sync_event_seq(), seq + 1);
        mock.clear_log();
        assert_eq!(refresh()["added_ids"], json!([]));
        assert_eq!(receiver.sync_event_seq(), seq + 1);
        assert_eq!(mock.log(), [("PROPFIND".into(), format!("{ROOT}/"))]);
        let stale = dest.join(format!(".{id}.vitral.part"));
        if size == 1 {
            fs::write(&stale, b"another writer").unwrap();
        }
        let start = cmd(
            &receiver,
            "filebox-download-start",
            json!({"id":id,"target_dir":dest}),
        );
        let done = wait(&receiver, &start, "completed");
        if size == 1 {
            assert_eq!(fs::read(stale).unwrap(), b"another writer");
        }
        let local = PathBuf::from(done["local_path"].as_str().unwrap());
        assert_eq!(done["bytes_done"], size);
        assert_eq!(fs::read(&local).unwrap(), data);
        assert_eq!(receiver.filebox_list()[0]["local_path"], json!(local));
        assert!(mock.exists(&format!("filebox/{id}.meta.enc")));
        mock.clear_log();
        assert_eq!(
            cmd(&sender, "filebox-delete", json!({"id":id})),
            json!({"deleted":true,"cleanup_pending":false})
        );
        assert_eq!(mock.log()[0], ("DELETE".into(), meta));
        assert!(mock.list_files("filebox/").is_empty());
        assert_eq!(refresh()["removed_ids"], json!([id]));
        assert_eq!(fs::read(local).unwrap(), data);
    }
    assert!(dest.join("sample (3).bin").exists());
}

#[test]
fn background_poll_baseline_persistence_and_corrupt_siblings() {
    let mock = InProcessWebDavMock::start();
    let dir = state_dir_for_test("filebox-poll");
    let sender = setup(&mock, &dir.0.join("a"), "a");
    let path = dir.0.join("sample.txt");
    let first = upload(&sender, &path, b"test");
    let state = dir.0.join("b");
    let receiver = setup(&mock, &state, "b");
    let seq = receiver.sync_event_seq();
    receiver.poll_services().unwrap();
    await_sync_jobs(&receiver);
    assert_eq!(receiver.sync_event_seq(), seq);
    assert_eq!(receiver.filebox_list()[0]["id"], first);
    assert!(!mock
        .log()
        .iter()
        .any(|(m, p)| m == "GET" && p.ends_with(".bin.enc")));
    mock.clear_log();
    receiver.poll_services().unwrap();
    await_sync_jobs(&receiver);
    assert!(!mock.log().iter().any(|(_, p)| p.starts_with(ROOT)));
    drop(receiver);
    let receiver = setup(&mock, &state, "b");
    let second = upload(&sender, &path, b"new");
    let seq = receiver.sync_event_seq();
    mock.clear_log();
    receiver.poll_services().unwrap();
    await_sync_jobs(&receiver);
    assert_eq!(receiver.sync_event_seq(), seq + 1);
    assert_eq!(
        mock.log()
            .iter()
            .filter(|(m, p)| m == "GET" && p.starts_with(ROOT))
            .count(),
        1
    );
    assert_eq!(receiver.filebox_list().len(), 2);
    for (i, bytes) in [
        vec![1; 65537],
        sync::encrypt_envelope(b"{}", Some(KEY)).unwrap(),
        sync::encrypt_envelope_v2(b"{}", Some("wrong"), "filebox_meta", &"3".repeat(32)).unwrap(),
    ]
    .iter()
    .enumerate()
    {
        mock.write_file(
            &format!("filebox/{}.meta.enc", (i + 1).to_string().repeat(32)),
            bytes,
            1,
        );
    }
    let bad = cmd(&receiver, "filebox-refresh", json!({}));
    assert_eq!(bad["failed_count"], 3);
    assert_eq!(bad["files"].as_array().unwrap().len(), 2);
    assert_eq!(receiver.sync_event_seq(), seq + 1);
    mock.clear_log();
    receiver.filebox_refresh(true).unwrap();
    assert!(!mock.log().iter().any(|(m, _)| m == "GET"));
    assert_eq!(
        cmd(&receiver, "filebox-refresh", json!({}))["failed_count"],
        3
    );
    assert_eq!(mock.log().iter().filter(|(m, _)| m == "GET").count(), 3);
    let fd_path = dir.0.join("file-from-fd");
    let mut output = File::create(&fd_path).unwrap();
    std::io::Write::write_all(&mut output, b"old trailing data").unwrap();
    let start = receiver.filebox_download_file(&second, output).unwrap();
    wait(&receiver, &start, "completed");
    assert_eq!(fs::read(&fd_path).unwrap(), b"new");
    cmd(
        &receiver,
        "filebox-record-local",
        json!({"id":second,"local_uri":"content://file"}),
    );
    assert_eq!(
        wait(&receiver, &start, "completed")["local_uri"],
        "content://file"
    );
    let saved = fs::read_to_string(state.join("filebox-cache.json")).unwrap();
    assert!(!saved.contains(KEY));
    assert!(saved.contains("content://file"));
    fs::remove_file(&path).unwrap();
    assert!(sender
        .filebox_list()
        .iter()
        .all(|f| f["local_path"].is_null()));
}

#[test]
fn cancel_digest_mismatch_and_save_as_preserve_existing_files() {
    let mock = InProcessWebDavMock::start();
    let dir = state_dir_for_test("filebox-download");
    let core = setup(&mock, &dir.0, "a");
    let id = upload(&core, &dir.0.join("src"), b"correct");
    let body = format!("filebox/{id}.bin.enc");
    let out = dir.0.join("out");
    fs::create_dir(&out).unwrap();
    let dest = out.join("existing.txt");
    fs::write(&dest, b"unchanged").unwrap();
    let start = || {
        cmd(
            &core,
            "filebox-download-start",
            json!({"id":id,"save_as_path":dest}),
        )
    };
    let (hit, resume) = mock.arm_get_gate(&body);
    let task = start();
    hit.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(start(), task);
    assert_eq!(
        cmd(&core, "filebox-transfer-cancel", task.clone())["cancelled"],
        true
    );
    resume.send(()).unwrap();
    wait(&core, &task, "cancelled");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    assert_eq!(fs::read(&dest).unwrap(), b"unchanged");
    wait(&core, &start(), "completed");
    assert_eq!(fs::read(&dest).unwrap(), b"correct");
    let bad =
        sync::encrypt_envelope_v2(b"another", Some(KEY), "filebox_chunk", &format!("{id}:0:1"))
            .unwrap();
    mock.write_file(&body, &bad, 1);
    assert_eq!(wait(&core, &start(), "failed")["error_code"], "integrity");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    assert_eq!(fs::read(&dest).unwrap(), b"correct");
    assert!(mock.exists(&body));
    assert!(mock.exists(&format!("filebox/{id}.meta.enc")));
}

#[test]
fn missing_directory_upload_rollback_and_cleanup_pending() {
    let mock = InProcessWebDavMock::start();
    mock.nodes.lock().remove(ROOT);
    let dir = state_dir_for_test("filebox-rollback");
    let core = setup(&mock, &dir.0, "a");
    let path = dir.0.join("file.bin");
    let id = upload(&core, &path, b"data");
    assert_eq!(
        mock.log()[0],
        ("PUT".into(), format!("{ROOT}/{id}.bin.enc"))
    );
    assert!(mock
        .log()
        .iter()
        .any(|(m, p)| m == "MKCOL" && p.starts_with(ROOT)));
    let (hit, resume) = mock.arm_get_gate(&format!("filebox/{id}.bin.enc"));
    std::thread::scope(|s| {
        let worker = s.spawn(|| core.filebox_delete(&id).unwrap());
        hit.recv_timeout(Duration::from_secs(5)).unwrap();
        resume.send(()).unwrap();
        assert_eq!(
            worker.join().unwrap(),
            json!({"deleted":true,"cleanup_pending":true})
        );
    });
    assert!(core.filebox_list().is_empty());
    assert!(path.exists());
    let task = core
        .filebox_upload_file(File::open(&path).unwrap(), "bad-size".into(), 1)
        .unwrap();
    wait(&core, &task, "failed");
    assert_eq!(
        mock.list_files("filebox/"),
        [format!("filebox/{id}.bin.enc")]
    );
    assert!(core
        .filebox_upload_file(
            File::open(path).unwrap(),
            "too-big".into(),
            (8u64 << 30) + 1
        )
        .is_err());
}

#[test]
fn only_old_unpublished_bodies_are_collected() {
    let mock = InProcessWebDavMock::start_with_options(None, false);
    let dir = state_dir_for_test("filebox-gc");
    let core = setup(&mock, &dir.0, "a");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    for (ch, age) in [('a', 90000), ('b', 86000), ('c', 90000)] {
        let id = ch.to_string().repeat(32);
        mock.write_file(&format!("filebox/{id}.bin.enc"), b"body", now - age);
        mock.nodes.lock().insert(
            format!("{ROOT}/{id}"),
            MockDavNode {
                is_dir: true,
                data: vec![],
                mtime_secs: now - age,
            },
        );
        mock.write_file(&format!("filebox/{id}/000000.enc"), b"body", now - age);
        if ch == 'c' {
            mock.write_file(
                &format!("filebox/{id}.meta.enc"),
                b"invalid but published",
                1,
            );
        }
    }
    let active = "d".repeat(32);
    mock.nodes.lock().insert(
        format!("{ROOT}/{active}"),
        MockDavNode {
            is_dir: true,
            data: vec![],
            mtime_secs: now - 90000,
        },
    );
    let fresh = format!("filebox/{active}/000000.enc");
    mock.write_file(&fresh, b"new", now);
    mock.write_file("filebox/unrelated.bin.enc", b"other", 1);
    core.filebox_refresh(true).unwrap();
    assert!(mock.exists(&fresh));
    assert!(mock.exists("filebox/unrelated.bin.enc"));
    for ch in ['a', 'b', 'c'] {
        let id = ch.to_string().repeat(32);
        assert_eq!(mock.exists(&format!("filebox/{id}.bin.enc")), ch != 'a');
        assert_eq!(mock.exists(&format!("filebox/{id}/000000.enc")), ch != 'a');
    }
    assert!(mock.exists(&format!("filebox/{}.meta.enc", "c".repeat(32))));
    assert!(core.cloud_usage().unwrap()["filebox"].as_u64().unwrap() > 0);
}

#[test]
fn stale_refresh_cannot_cross_accounts() {
    let mock = InProcessWebDavMock::start();
    let dir = state_dir_for_test("filebox-scope");
    let sender = setup(&mock, &dir.0.join("a"), "a");
    let receiver = setup(&mock, &dir.0.join("b"), "b");
    upload(&sender, &dir.0.join("one"), b"first");
    receiver.filebox_refresh(false).unwrap();
    let id = upload(&sender, &dir.0.join("two"), b"second");
    let (hit, resume) = mock.arm_get_gate(&format!("filebox/{id}.meta.enc"));
    std::thread::scope(|s| {
        let worker = s.spawn(|| receiver.filebox_refresh(false));
        hit.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut cfg = receiver.input.lock().engine.config.clone();
        cfg.koofr_username = Some("second-user".into());
        receiver.apply_preferences(cfg).unwrap();
        resume.send(()).unwrap();
        assert!(worker.join().unwrap().is_err());
    });
    assert!(receiver.filebox_list().is_empty());
    let saved: Value = local::load(&dir.0.join("b"), "filebox-cache.json")
        .unwrap()
        .unwrap();
    assert_eq!(saved["items"], json!({}));
}

#[test]
fn cancelled_upload_rolls_back_before_publication() {
    let (hit, started) = std::sync::mpsc::channel();
    let (resume, blocked) = std::sync::mpsc::channel();
    let mock = InProcessWebDavMock::start_with_put_gate(Some((hit, blocked)));
    let dir = state_dir_for_test("filebox-cancel-upload");
    let core = setup(&mock, &dir.0, "a");
    let path = dir.0.join("source");
    fs::write(&path, b"cancel this").unwrap();
    let start = cmd(&core, "filebox-upload-start", json!({"path":path}));
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        cmd(&core, "filebox-transfer-cancel", start.clone())["cancelled"],
        true
    );
    resume.send(()).unwrap();
    wait(&core, &start, "cancelled");
    assert!(mock.list_files("filebox/").is_empty());
    assert!(core.filebox_list().is_empty());
    assert!(mock.log().iter().all(|(_, p)| !p.ends_with(".meta.enc")));
    assert_eq!(fs::read(path).unwrap(), b"cancel this");
}

#[test]
fn missing_meta_during_refresh_is_skipped() {
    let mock = InProcessWebDavMock::start();
    let dir = state_dir_for_test("filebox-missing-meta");
    let sender = setup(&mock, &dir.0.join("a"), "a");
    let receiver = setup(&mock, &dir.0.join("b"), "b");
    let id = upload(&sender, &dir.0.join("one"), b"first");
    let (hit, resume) = mock.arm_get_gate(&format!("filebox/{id}.meta.enc"));
    std::thread::scope(|s| {
        let worker = s.spawn(|| receiver.filebox_refresh(false).unwrap());
        hit.recv_timeout(Duration::from_secs(5)).unwrap();
        mock.nodes.lock().remove(&format!("{ROOT}/{id}.meta.enc"));
        resume.send(()).unwrap();
        let result = worker.join().unwrap();
        assert_eq!(result["failed_count"], 0);
        assert_eq!(result["files"], json!([]));
    });
}

#[test]
fn distinct_descriptors_and_password_rotation_during_transfer() {
    let mock = InProcessWebDavMock::start();
    let dir = state_dir_for_test("filebox-fds");
    let core = setup(&mock, &dir.0, "a");
    let id = upload(&core, &dir.0.join("source"), b"correct");
    let (hit, resume) = mock.arm_get_gate(&format!("filebox/{id}.bin.enc"));
    let start = |name| {
        core.filebox_download_file(&id, File::create(dir.0.join(name)).unwrap())
            .unwrap()
    };
    let first = start("a");
    hit.recv_timeout(Duration::from_secs(5)).unwrap();
    let second = start("b");
    assert_ne!(first["task_id"], second["task_id"]);
    let path = cmd(
        &core,
        "filebox-download-start",
        json!({"id":id,"target_dir":dir.0}),
    );
    let mut cfg = core.input.lock().engine.config.clone();
    cfg.koofr_password = Some("changed".into());
    core.apply_preferences(cfg).unwrap();
    resume.send(()).unwrap();
    for task in [first, second, path] {
        wait(&core, &task, "completed");
    }
    for name in ["a", "b", "source (1)"] {
        assert_eq!(fs::read(dir.0.join(name)).unwrap(), b"correct");
    }
}

#[test]
fn history_recovered_after_first_listing_remains_quiet() {
    let mock = InProcessWebDavMock::start();
    let dir = state_dir_for_test("filebox-late-history");
    let sender = setup(&mock, &dir.0.join("a"), "a");
    let receiver = setup(&mock, &dir.0.join("b"), "b");
    let id = upload(&sender, &dir.0.join("old"), b"old");
    let path = format!("filebox/{id}.meta.enc");
    let original = mock.nodes.lock()[&format!("{ROOT}/{id}.meta.enc")]
        .data
        .clone();
    mock.write_file(&path, b"bad", 1);
    receiver.filebox_refresh(true).unwrap();
    mock.write_file(&path, &original, 1);
    let seq = receiver.sync_event_seq();
    receiver.filebox_refresh(false).unwrap();
    assert_eq!(receiver.sync_event_seq(), seq);
    assert!(receiver.filebox_items(true).is_empty());
    assert_eq!(receiver.filebox_list().len(), 1);
    let fresh = upload(&sender, &dir.0.join("new"), b"new");
    receiver.filebox_refresh(true).unwrap();
    let arrivals = cmd(&receiver, "filebox-list", json!({"arrivals_only":true}));
    assert_eq!(arrivals["files"].as_array().unwrap().len(), 1);
    assert_eq!(arrivals["files"][0]["id"], fresh);
}

#[test]
fn cache_save_error_does_not_reverse_committed_transfers() {
    let mock = InProcessWebDavMock::start();
    let dir = state_dir_for_test("filebox-cache-write-error");
    let core = setup(&mock, &dir.0, "a");
    let cache = dir.0.join("filebox-cache.json");
    fs::remove_file(&cache).unwrap();
    fs::create_dir(&cache).unwrap();
    let id = upload(&core, &dir.0.join("sample"), b"saved");
    assert!(mock.exists(&format!("filebox/{id}.meta.enc")));
    let start = cmd(
        &core,
        "filebox-download-start",
        json!({"id":id,"target_dir":dir.0}),
    );
    wait(&core, &start, "completed");
    assert_eq!(fs::read(dir.0.join("sample (1)")).unwrap(), b"saved");
    core.filebox_record_local(&id, None, Some("content://saved".into()))
        .unwrap();
    assert_eq!(
        wait(&core, &start, "completed")["local_uri"],
        "content://saved"
    );
}
