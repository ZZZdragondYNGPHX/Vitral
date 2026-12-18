use super::*;
use crate::clip_media::is_valid_sha256;
use crate::relay::{Delivery, VerifiedTemp};
use crate::sync::MAX_RELAY_FILE_BYTES;
use bytes::Bytes;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub(super) const IDLE_LIMIT: Duration = Duration::from_secs(60);
const CHUNK_LIMIT: Duration = Duration::from_secs(900);

fn upload_body(mut data: Bytes, sent: Arc<AtomicU64>, guard: OfflineGuard) -> reqwest::Body {
    let frames = std::iter::from_fn(move || {
        if data.is_empty() {
            return None;
        }
        if guard.require_online("relay chunk").is_err() {
            return Some(Err(std::io::Error::from(
                std::io::ErrorKind::ConnectionAborted,
            )));
        }
        let frame = data.split_to(data.len().min(64 * 1024));
        sent.fetch_add(frame.len() as u64, Ordering::Release);
        Some(Ok(frame))
    });
    reqwest::Body::wrap_stream(futures_util::stream::iter(frames))
}

fn check_upload_idle(
    last: &Cell<(u64, Instant)>,
    sent: u64,
    now: Instant,
) -> Result<(), VitralError> {
    let (previous, at) = last.get();
    if sent != previous {
        // The final frame starts a fresh window for the server response.
        last.set((sent, now));
    } else if now.duration_since(at) >= IDLE_LIMIT {
        return Err(VitralError::Io("relay chunk upload timed out".into()));
    }
    Ok(())
}

pub(super) fn validate(meta: &RelayMeta) -> Result<(), VitralError> {
    if !meta.is_file
        || meta.plain_size > MAX_RELAY_FILE_BYTES
        || meta.chunk_size as usize != RELAY_CHUNK_SIZE
        || meta.plain_size.div_ceil(meta.chunk_size as u64) != meta.chunk_count as u64
        || !is_valid_sha256(&meta.plain_sha256)
        || !is_valid_sha256(&meta.sha256)
    {
        return Err(VitralError::Integrity(
            "invalid relay chunk manifest".into(),
        ));
    }
    Ok(())
}

fn context(meta: &RelayMeta, index: u32) -> String {
    let last = u8::from(index + 1 == meta.chunk_count);
    format!("{}:{index}:{}:{last}", meta.transfer_id, meta.chunk_count)
}

fn path(id: &str, index: u32) -> String {
    format!("relay/{id}/{index:06}.enc")
}

fn chunk_client() -> Result<reqwest::Client, VitralError> {
    reqwest::Client::builder()
        .tls_backend_preconfigured(rustls_client_config().clone())
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(dav_http_error)
}

// Retry only an idempotent chunk request. Bytes clones share the ciphertext.
fn exchange(
    task: &Transfer,
    client: &KoofrDavClient,
    http: &reqwest::Client,
    rel: &str,
    body: Option<Bytes>,
) -> Result<Vec<u8>, VitralError> {
    run_on_blocking_network_thread(|| {
        let _online = client.guard.enter_online("relay chunk")?;
        network_runtime()?.block_on(async {
            // Retries share the same hard deadline.
            tokio::time::timeout(CHUNK_LIMIT, async {
                for attempt in 0..=2 {
                    let result = exchange_once(task, client, http, rel, body.as_ref()).await;
                    if !matches!(result, Err(VitralError::Io(_))) || attempt == 2 {
                        return result;
                    }
                    task.check()?;
                }
                unreachable!()
            })
            .await
            .map_err(|_| VitralError::Io("relay chunk exceeded 15 minutes".into()))?
        })
    })
}

async fn exchange_once(
    task: &Transfer,
    client: &KoofrDavClient,
    http: &reqwest::Client,
    rel: &str,
    body: Option<&Bytes>,
) -> Result<Vec<u8>, VitralError> {
    let progress = task.track_chunk();
    let last = Cell::new((0, Instant::now()));
    let exchange = async {
        let response = if let Some(bytes) = body {
            client
                .request(http, reqwest::Method::PUT, rel)?
                .header("Content-Length", bytes.len())
                .body(upload_body(
                    bytes.clone(),
                    progress.clone(),
                    client.guard.clone(),
                ))
                .send()
                .await
                .map_err(dav_http_error)?
        } else {
            let request = client.request(http, reqwest::Method::GET, rel)?;
            tokio::time::timeout(IDLE_LIMIT, request.send())
                .await
                .map_err(|_| VitralError::Io("relay chunk response headers timed out".into()))?
                .map_err(dav_http_error)?
        };
        let status = response.status();
        if status.is_server_error() || matches!(status.as_u16(), 408 | 429) {
            return Err(VitralError::Io(format!("relay chunk HTTP {status}")));
        }
        if !status.is_success() || status == reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(VitralError::Integrity(format!("relay chunk HTTP {status}")));
        }
        if let Some(bytes) = body {
            if progress.load(Ordering::Acquire) != bytes.len() as u64 {
                return Err(VitralError::Integrity(
                    "premature relay chunk acknowledgement".into(),
                ));
            }
            Ok(vec![])
        } else {
            read_bounded(response, RELAY_CHUNK_SIZE + 1024, |bytes| {
                progress.store(bytes as u64, Ordering::Relaxed);
            })
            .await
        }
    };
    client
        .guard
        .wait_online("relay chunk", exchange, || {
            if body.is_some() {
                check_upload_idle(&last, progress.load(Ordering::Acquire), Instant::now())?;
            }
            Ok(())
        })
        .await
}

pub(super) fn upload(
    task: &Transfer,
    client: &KoofrDavClient,
    source: Source<'_>,
    meta: &mut RelayMeta,
) -> Result<(), VitralError> {
    meta.format_version = 2;
    meta.plain_size = source.size()?;
    meta.chunk_size = RELAY_CHUNK_SIZE as u32;
    meta.chunk_count = meta.plain_size.div_ceil(RELAY_CHUNK_SIZE as u64) as u32;
    task.begin("webdav", meta.plain_size, meta.chunk_count);
    let mut reader = source.open()?;
    let http = chunk_client()?;
    let mut attempted = 0;
    let mut publishing = false;
    client.ensure_collections(&format!("relay/{}", meta.transfer_id))?;
    let result = (|| {
        let mut plain = Sha256::new();
        let mut chain = Sha256::new();
        let mut buffer = vec![0; meta.plain_size.min(RELAY_CHUNK_SIZE as u64) as usize];
        let mut done = 0;
        for i in 0..meta.chunk_count {
            let len = (meta.plain_size - done).min(RELAY_CHUNK_SIZE as u64) as usize;
            let chunk = &mut buffer[..len];
            for part in chunk.chunks_mut(64 * 1024) {
                task.check()?;
                reader
                    .read_exact(part)
                    .map_err(|e| VitralError::Io(e.to_string()))?;
                plain.update(&*part);
            }
            task.check()?;
            let enc = encrypt_envelope_v2(
                chunk,
                client.sync_key.as_deref(),
                "relay_chunk",
                &context(meta, i),
            )?;
            task.check()?;
            chain.update(Sha256::digest(&enc));
            meta.size += enc.len() as u64;
            attempted = i + 1;
            exchange(
                task,
                client,
                &http,
                &path(&meta.transfer_id, i),
                Some(enc.into()),
            )?;
            done += len as u64;
            task.advance(done, i + 1);
        }
        if reader
            .read(&mut [0])
            .map_err(|e| VitralError::Io(e.to_string()))?
            != 0
        {
            return Err(VitralError::Integrity(
                "relay file changed during upload".into(),
            ));
        }
        meta.plain_sha256 = format!("{:x}", plain.finalize());
        meta.sha256 = format!("{:x}", chain.finalize());
        task.check()?;
        publishing = true;
        publish_meta(client, meta)
    })();
    if result.is_err() && !task.cleanup_guard.is_pure_offline() {
        // A lost publication response is ambiguous. Never break a published transfer.
        let _ = cleanup_partial(
            task,
            client,
            &http,
            &meta.transfer_id,
            attempted,
            publishing,
        );
    }
    result
}

fn cleanup_partial(
    task: &Transfer,
    client: &KoofrDavClient,
    http: &reqwest::Client,
    id: &str,
    attempted: u32,
    publishing: bool,
) -> Result<(), VitralError> {
    run_on_blocking_network_thread(|| {
        network_runtime()?.block_on(send_http(&task.cleanup_guard, "relay rollback", async {
            tokio::time::timeout(Duration::from_secs(15), async {
                if publishing {
                    let response = client
                        .request(http, reqwest::Method::GET, &format!("relay/{id}.meta.json"))?
                        .send()
                        .await
                        .map_err(dav_http_error)?;
                    if response.status() != reqwest::StatusCode::NOT_FOUND {
                        return Ok(());
                    }
                }
                remove_collection(
                    &task.cleanup_guard,
                    client,
                    http,
                    &format!("relay/{id}/"),
                    (0..attempted).map(|i| path(id, i)),
                )
                .await
            })
            .await
            .map_err(|e| VitralError::Io(e.to_string()))?
        }))
    })
}

pub(super) fn download(
    task: &Transfer,
    client: &KoofrDavClient,
    meta: &RelayMeta,
    dir: Option<&Path>,
) -> Result<VerifiedTemp, VitralError> {
    let dir = dir.ok_or_else(|| VitralError::InvalidArgument("暂存收件需要 data_dir".into()))?;
    task.begin("webdav", meta.plain_size, meta.chunk_count);
    let mut temp = RelayTemp::create(&dir.join("relay-staged"))?;
    let mut plain = Sha256::new();
    let mut chain = Sha256::new();
    let mut done = 0;
    let http = chunk_client()?;
    for i in 0..meta.chunk_count {
        let enc = exchange(task, client, &http, &path(&meta.transfer_id, i), None)?;
        if !enc.starts_with(V2_MAGIC) {
            return Err(VitralError::Integrity(
                "expected authenticated relay chunk".into(),
            ));
        }
        chain.update(Sha256::digest(&enc));
        task.check()?;
        let chunk = decrypt_envelope_auto(
            &enc,
            client.sync_key.as_deref(),
            "relay_chunk",
            &context(meta, i),
        )?;
        if chunk.len() as u64 != (meta.plain_size - done).min(meta.chunk_size as u64) {
            return Err(VitralError::Integrity("relay chunk size mismatch".into()));
        }
        for part in chunk.chunks(64 * 1024) {
            task.check()?;
            plain.update(part);
            temp.write(part)?;
        }
        done += chunk.len() as u64;
        task.advance(done, i + 1);
    }
    if done != meta.plain_size
        || format!("{:x}", plain.finalize()) != meta.plain_sha256
        || format!("{:x}", chain.finalize()) != meta.sha256
    {
        return Err(VitralError::Integrity("relay digest mismatch".into()));
    }
    temp.verify(
        done,
        Delivery {
            protocol_id: &meta.transfer_id,
            file_name: &meta.file_name,
            is_file: true,
            sender: &meta.source_device_id,
            sha256: &meta.plain_sha256,
            webdav_sha256: Some(&meta.sha256),
        },
        || task.check(),
    )
}

async fn delete_status(
    guard: &OfflineGuard,
    client: &KoofrDavClient,
    http: &reqwest::Client,
    rel: &str,
) -> Result<reqwest::StatusCode, VitralError> {
    guard.require_online("relay cleanup")?;
    Ok(client
        .request(http, reqwest::Method::DELETE, rel)?
        .send()
        .await
        .map_err(dav_http_error)?
        .status())
}

async fn remove_collection(
    guard: &OfflineGuard,
    client: &KoofrDavClient,
    http: &reqwest::Client,
    folder: &str,
    children: impl Iterator<Item = String>,
) -> Result<(), VitralError> {
    let removed = |status: reqwest::StatusCode| {
        (status.is_success() && status != reqwest::StatusCode::MULTI_STATUS)
            || status == reqwest::StatusCode::NOT_FOUND
    };
    if removed(delete_status(guard, client, http, folder).await?) {
        return Ok(());
    }
    // Some servers reject DELETE on non-empty collections. Limit parallel
    // requests and retain the manifest if any child could not be removed.
    let check = |status| {
        if removed(status) {
            Ok(())
        } else {
            Err(VitralError::Io(format!("relay DELETE HTTP {status}")))
        }
    };
    let mut deletes = futures_util::stream::iter(children)
        .map(|rel| async move { delete_status(guard, client, http, &rel).await })
        .buffer_unordered(4);
    let mut result = Ok(());
    while let Some(status) = deletes.next().await {
        guard.require_online("relay cleanup")?;
        result = result.and(status.and_then(check));
    }
    result?;
    check(delete_status(guard, client, http, folder).await?)
}

pub(super) fn remove(
    client: &KoofrDavClient,
    folder: &str,
    children: impl Iterator<Item = String> + Send,
) -> Result<(), VitralError> {
    let http = dav_http_client(false)?;
    run_on_blocking_network_thread(|| {
        network_runtime()?.block_on(send_http(
            &client.guard,
            "relay cleanup",
            remove_collection(&client.guard, client, &http, folder, children),
        ))
    })
}

pub(super) fn remove_received(
    client: &KoofrDavClient,
    meta: &RelayMeta,
) -> Result<(), VitralError> {
    remove(
        client,
        &format!("relay/{}/", meta.transfer_id),
        (0..meta.chunk_count).map(|i| path(&meta.transfer_id, i)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_slow_upload_resets_idle_window_through_the_last_frame() {
        let start = Instant::now();
        let last = Cell::new((0, start));
        let at = |seconds| start + Duration::from_secs(seconds);
        for i in 1..=128 {
            check_upload_idle(&last, i * 65536, at(i)).unwrap();
        }
        let sent = 8 * 1024 * 1024;
        check_upload_idle(&last, sent, at(187)).unwrap();
        assert!(check_upload_idle(&last, sent, at(188)).is_err());
        assert!(check_upload_idle(&Cell::new((0, start)), 0, at(60)).is_err());
        assert_eq!(CHUNK_LIMIT, Duration::from_secs(900));
    }

    #[test]
    fn relay_rollback_falls_back_only_on_collection_rejection_and_obeys_offline() {
        let guard = OfflineGuard::new(false);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}", server.server_addr()),
            ..Default::default()
        };
        let task = Transfer::new(&guard);
        let client = KoofrDavClient::connect(&task.guard, &cfg).unwrap();
        let http = chunk_client().unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                for (method, path, status) in [
                    ("DELETE", "ok/", 204),
                    ("DELETE", "gone/", 404),
                    ("DELETE", "fallback/", 409),
                    ("DELETE", "fallback/000000.enc", 204),
                    ("DELETE", "fallback/", 204),
                    ("GET", "published.meta.json", 200),
                ] {
                    let req = server
                        .recv_timeout(Duration::from_secs(3))
                        .unwrap()
                        .unwrap();
                    assert_eq!(req.method().as_str(), method);
                    assert_eq!(req.url(), format!("/Vitral/relay/{path}"));
                    req.respond(tiny_http::Response::empty(status)).unwrap();
                }
            });
            for id in ["ok", "gone", "fallback", "published"] {
                cleanup_partial(&task, &client, &http, id, 1, id == "published").unwrap();
            }
            worker.join().unwrap();
        });
        guard.set_pure_offline(true);
        assert!(matches!(
            cleanup_partial(&task, &client, &http, "blocked", 1, false),
            Err(VitralError::PureOfflineViolation(_))
        ));
        assert!(server.try_recv().unwrap().is_none());
    }

    #[test]
    fn relay_manifest_enforces_authentication_and_bounds() {
        let path = "relay/id.meta.json";
        let meta = RelayMeta {
            transfer_id: "id".into(),
            is_file: true,
            format_version: 2,
            chunk_size: RELAY_CHUNK_SIZE as u32,
            chunk_count: 1024,
            plain_size: MAX_RELAY_FILE_BYTES,
            plain_sha256: "a".repeat(64),
            sha256: "b".repeat(64),
            ..Default::default()
        };
        let encode = |m: &RelayMeta| serde_json::to_vec(m).unwrap();
        let validate_bytes = |bytes: &[u8]| {
            let decoded = decode_relay_meta(bytes, path, None)?;
            validate_relay_meta(&decoded, path, bytes.starts_with(V2_MAGIC))
        };
        assert!(validate_bytes(&encode(&meta)).is_err());
        let signed = |m: &RelayMeta| {
            let enc = encrypt_envelope_v2(&encode(m), None, "relay_meta", "id").unwrap();
            validate_bytes(&enc)
        };
        assert!(signed(&meta).is_ok());
        for bad in [
            RelayMeta {
                plain_size: MAX_RELAY_FILE_BYTES + 1,
                chunk_count: 1025,
                ..meta.clone()
            },
            RelayMeta {
                chunk_size: 0,
                ..meta.clone()
            },
            RelayMeta {
                chunk_count: 0,
                ..meta.clone()
            },
            RelayMeta {
                chunk_size: u32::MAX,
                ..meta.clone()
            },
            RelayMeta {
                sha256: String::new(),
                ..meta.clone()
            },
            RelayMeta {
                is_file: false,
                ..meta.clone()
            },
            RelayMeta {
                format_version: 3,
                ..meta.clone()
            },
        ] {
            assert!(signed(&bad).is_err());
        }
    }

    #[test]
    fn relay_chunk_retries_only_transient_errors_and_bounds_ciphertext() {
        let guard = OfflineGuard::new(false);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}", server.server_addr()),
            ..Default::default()
        };
        let client = KoofrDavClient::connect(&guard, &cfg).unwrap();
        let http = chunk_client().unwrap();
        let task = Transfer::new(&guard);
        let worker = std::thread::spawn(move || {
            for status in [503, 502, 200, 403, 200] {
                let req = server
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                if status == 200 && req.url().ends_with("/big.enc") {
                    let limit = RELAY_CHUNK_SIZE + 1025;
                    let response = tiny_http::Response::new(
                        tiny_http::StatusCode(200),
                        vec![],
                        std::io::repeat(0).take(limit as u64),
                        None,
                        None,
                    );
                    let _ = req.respond(response);
                } else {
                    req.respond(
                        tiny_http::Response::from_data(b"ok".to_vec()).with_status_code(status),
                    )
                    .unwrap();
                }
            }
        });
        assert_eq!(
            exchange(&task, &client, &http, "relay/a/000000.enc", None).unwrap(),
            b"ok"
        );
        assert!(matches!(
            exchange(&task, &client, &http, "relay/a/000001.enc", None),
            Err(VitralError::Integrity(_))
        ));
        assert!(matches!(
            exchange(&task, &client, &http, "relay/a/big.enc", None),
            Err(VitralError::InvalidArgument(_))
        ));
        worker.join().unwrap();
    }

    #[test]
    fn remove_collection_treats_207_multistatus_as_incomplete_and_falls_back() {
        let guard = OfflineGuard::new(false);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}", server.server_addr()),
            ..Default::default()
        };
        let client = KoofrDavClient::connect(&guard, &cfg).unwrap();
        let worker = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for status in [207, 204, 204, 204] {
                let req = server
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                assert_eq!(req.method().as_str(), "DELETE");
                seen.push(req.url().to_string());
                req.respond(tiny_http::Response::empty(status)).unwrap();
            }
            seen
        });
        remove(
            &client,
            "relay/tx_207/",
            ["relay/tx_207/000000.enc".to_string(), "relay/tx_207/000001.enc".to_string()]
                .into_iter(),
        )
        .unwrap();
        let seen = worker.join().unwrap();
        assert_eq!(seen.len(), 4);
        assert!(seen[0].ends_with("/relay/tx_207/"));
        assert!(seen[3].ends_with("/relay/tx_207/"));
    }
}
