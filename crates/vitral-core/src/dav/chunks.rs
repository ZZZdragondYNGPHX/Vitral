use super::*;
use crate::filebox::{io, Meta, Transfer, CHUNK_SIZE};
use bytes::Bytes;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub(super) const IDLE_LIMIT: Duration = Duration::from_secs(60);
const CHUNK_LIMIT: Duration = Duration::from_secs(900);

fn upload_body(mut data: Bytes, sent: Arc<AtomicU64>, guard: OfflineGuard) -> reqwest::Body {
    let frames = std::iter::from_fn(move || {
        if data.is_empty() {
            return None;
        }
        if guard.require_online("filebox chunk").is_err() {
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
        return Err(VitralError::Io("filebox chunk upload timed out".into()));
    }
    Ok(())
}

fn path(id: &str, index: u32, count: u32) -> String {
    if count == 1 {
        format!("filebox/{id}.bin.enc")
    } else {
        format!("filebox/{id}/{index:06}.enc")
    }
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
        let _online = client.guard.enter_online("filebox chunk")?;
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
            .map_err(|_| VitralError::Io("filebox chunk exceeded 15 minutes".into()))?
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
                .map_err(|_| VitralError::Io("filebox chunk response headers timed out".into()))?
                .map_err(dav_http_error)?
        };
        let status = response.status();
        if body.is_some() && matches!(status.as_u16(), 404 | 409) {
            return Err(VitralError::NotFound(format!("filebox PUT HTTP {status}")));
        }
        if status.is_server_error() || matches!(status.as_u16(), 408 | 429) {
            return Err(VitralError::Io(format!("filebox chunk HTTP {status}")));
        }
        if !status.is_success() || status == reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(VitralError::Integrity(format!(
                "filebox chunk HTTP {status}"
            )));
        }
        if let Some(bytes) = body {
            if progress.load(Ordering::Acquire) != bytes.len() as u64 {
                return Err(VitralError::Integrity(
                    "premature filebox chunk acknowledgement".into(),
                ));
            }
            Ok(vec![])
        } else {
            read_bounded(response, CHUNK_SIZE + 1024, |bytes| {
                progress.store(bytes as u64, Ordering::Relaxed);
            })
            .await
        }
    };
    client
        .guard
        .wait_online("filebox chunk", exchange, || {
            if body.is_some() {
                check_upload_idle(&last, progress.load(Ordering::Acquire), Instant::now())?;
            }
            Ok(())
        })
        .await
}

pub(crate) fn upload_from_reader(
    task: &Transfer,
    client: &KoofrDavClient,
    mut reader: impl Read,
    meta: &mut Meta,
) -> Result<(), VitralError> {
    let count = meta.chunk_count();
    let http = chunk_client()?;
    let mut attempted = 0;
    let mut publishing = false;
    let result = (|| {
        if count > 1 {
            client.ensure_collections(&format!("filebox/{}", meta.id))?;
        }
        let mut plain = Sha256::new();
        let mut buffer = vec![0; meta.size_bytes.min(CHUNK_SIZE as u64) as usize];
        let mut done = 0;
        for i in 0..count {
            let len = (meta.size_bytes - done).min(CHUNK_SIZE as u64) as usize;
            let chunk = &mut buffer[..len];
            for part in chunk.chunks_mut(64 * 1024) {
                task.check()?;
                reader.read_exact(part).map_err(io)?;
                plain.update(&*part);
            }
            task.check()?;
            let enc = Bytes::from(encrypt_envelope_v2(
                chunk,
                client.sync_key.as_deref(),
                "filebox_chunk",
                &format!("{}:{i}:{count}", meta.id),
            )?);
            task.check()?;
            attempted = i + 1;
            let rel = path(&meta.id, i, count);
            let put = || exchange(task, client, &http, &rel, Some(enc.clone()));
            match put() {
                Err(VitralError::NotFound(_)) if count == 1 => {
                    client.ensure_collections("filebox")?;
                    put()?;
                }
                r => {
                    r?;
                }
            }
            done += len as u64;
            task.advance(done);
        }
        task.check()?;
        if reader.read(&mut [0]).map_err(io)? != 0 {
            return Err(VitralError::Integrity("上传期间文件大小发生变化".into()));
        }
        meta.sha256 = format!("{:x}", plain.finalize());
        let blob = meta.encode(client.sync_key.as_deref())?;
        task.begin_commit()?;
        publishing = true;
        exchange(task, client, &http, &meta.path(), Some(blob.into()))?;
        Ok(())
    })();
    if result.is_err() && !task.cleanup_guard.is_pure_offline() && (count > 1 || attempted > 0) {
        // A lost PUT response may hide a successful publication. Only roll back
        // a possibly published body if the server confirms metadata is absent.
        if let Err(e) = cleanup_partial(task, client, &http, &meta.id, count, attempted, publishing)
        {
            eprintln!("Vitral: filebox rollback: {e}");
        }
    }
    result
}

fn cleanup_partial(
    task: &Transfer,
    client: &KoofrDavClient,
    http: &reqwest::Client,
    id: &str,
    count: u32,
    attempted: u32,
    publishing: bool,
) -> Result<(), VitralError> {
    run_on_blocking_network_thread(|| {
        network_runtime()?.block_on(send_http(&task.cleanup_guard, "filebox rollback", async {
            tokio::time::timeout(Duration::from_secs(15), async {
                if publishing {
                    let response = client
                        .request(
                            http,
                            reqwest::Method::GET,
                            &format!("filebox/{id}.meta.enc"),
                        )?
                        .send()
                        .await
                        .map_err(dav_http_error)?;
                    if response.status() != reqwest::StatusCode::NOT_FOUND {
                        return Ok(());
                    }
                }
                let body = if count == 1 {
                    path(id, 0, 1)
                } else {
                    format!("filebox/{id}/")
                };
                remove_collection(
                    &task.cleanup_guard,
                    client,
                    http,
                    &body,
                    (0..attempted).map(|i| path(id, i, count)),
                )
                .await
            })
            .await
            .map_err(|e| VitralError::Io(e.to_string()))?
        }))
    })
}

pub(crate) fn download_to_writer(
    task: &Transfer,
    client: &KoofrDavClient,
    meta: &Meta,
    mut writer: impl Write,
) -> Result<(), VitralError> {
    let mut plain = Sha256::new();
    let mut done = 0;
    let http = chunk_client()?;
    let count = meta.chunk_count();
    for i in 0..count {
        let enc = exchange(task, client, &http, &path(&meta.id, i, count), None)?;
        task.check()?;
        let chunk = crate::sync::decrypt_envelope_v2(
            &enc,
            client.sync_key.as_deref(),
            "filebox_chunk",
            &format!("{}:{i}:{count}", meta.id),
        )?;
        if chunk.len() as u64 != (meta.size_bytes - done).min(CHUNK_SIZE as u64) {
            return Err(VitralError::Integrity("filebox chunk size mismatch".into()));
        }
        for part in chunk.chunks(64 * 1024) {
            task.check()?;
            plain.update(part);
            writer.write_all(part).map_err(io)?;
        }
        done += chunk.len() as u64;
        task.advance(done);
    }
    if done != meta.size_bytes || format!("{:x}", plain.finalize()) != meta.sha256 {
        return Err(VitralError::Integrity("filebox SHA-256 mismatch".into()));
    }
    task.check()?;
    writer.flush().map_err(io)
}

async fn delete_status(
    guard: &OfflineGuard,
    client: &KoofrDavClient,
    http: &reqwest::Client,
    rel: &str,
) -> Result<reqwest::StatusCode, VitralError> {
    guard.require_online("filebox cleanup")?;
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
    let status = delete_status(guard, client, http, folder).await?;
    if removed(status) {
        return Ok(());
    }
    let mut children = children.peekable();
    if !folder.ends_with('/') || children.peek().is_none() {
        return Err(VitralError::Io(format!("filebox DELETE HTTP {status}")));
    }
    // Some servers reject DELETE on non-empty collections.
    let check = |status| {
        if removed(status) {
            Ok(())
        } else {
            Err(VitralError::Io(format!("filebox DELETE HTTP {status}")))
        }
    };
    let mut deletes = futures_util::stream::iter(children)
        .map(|rel| async move { delete_status(guard, client, http, &rel).await })
        .buffer_unordered(4);
    let mut result = Ok(());
    while let Some(status) = deletes.next().await {
        guard.require_online("filebox cleanup")?;
        result = result.and(status.and_then(check));
    }
    result?;
    check(delete_status(guard, client, http, folder).await?)
}

pub(crate) fn remove(
    client: &KoofrDavClient,
    folder: &str,
    children: impl Iterator<Item = String> + Send,
) -> Result<(), VitralError> {
    let http = dav_http_client(false)?;
    run_on_blocking_network_thread(|| {
        network_runtime()?.block_on(send_http(
            &client.guard,
            "filebox cleanup",
            remove_collection(&client.guard, client, &http, folder, children),
        ))
    })
}

pub(crate) fn remove_body(client: &KoofrDavClient, meta: &Meta) -> Result<(), VitralError> {
    let count = meta.chunk_count();
    if count == 1 {
        remove(client, &path(&meta.id, 0, 1), std::iter::empty())
    } else {
        remove(
            client,
            &format!("filebox/{}/", meta.id),
            (0..count).map(|i| path(&meta.id, i, count)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filebox_slow_upload_resets_idle_window_through_the_last_frame() {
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
    fn filebox_rollback_falls_back_only_on_collection_rejection_and_obeys_offline() {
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
                    ("GET", "published.meta.enc", 200),
                ] {
                    let req = server
                        .recv_timeout(Duration::from_secs(3))
                        .unwrap()
                        .unwrap();
                    assert_eq!(req.method().as_str(), method);
                    assert_eq!(req.url(), format!("/Vitral/filebox/{path}"));
                    req.respond(tiny_http::Response::empty(status)).unwrap();
                }
            });
            for id in ["ok", "gone", "fallback", "published"] {
                cleanup_partial(&task, &client, &http, id, 2, 1, id == "published").unwrap();
            }
            worker.join().unwrap();
        });
        guard.set_pure_offline(true);
        assert!(matches!(
            cleanup_partial(&task, &client, &http, "blocked", 2, 1, false),
            Err(VitralError::PureOfflineViolation(_))
        ));
        assert!(server.try_recv().unwrap().is_none());
    }

    #[test]
    fn filebox_chunk_retries_only_transient_errors_and_bounds_ciphertext() {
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
                    let limit = CHUNK_SIZE + 1025;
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
            exchange(&task, &client, &http, "filebox/a/000000.enc", None).unwrap(),
            b"ok"
        );
        assert!(matches!(
            exchange(&task, &client, &http, "filebox/a/000001.enc", None),
            Err(VitralError::Integrity(_))
        ));
        assert!(matches!(
            exchange(&task, &client, &http, "filebox/a/big.enc", None),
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
            "filebox/tx_207/",
            [
                "filebox/tx_207/000000.enc".to_string(),
                "filebox/tx_207/000001.enc".to_string(),
            ]
            .into_iter(),
        )
        .unwrap();
        let seen = worker.join().unwrap();
        assert_eq!(seen.len(), 4);
        assert!(seen[0].ends_with("/filebox/tx_207/"));
        assert!(seen[3].ends_with("/filebox/tx_207/"));
    }
}
