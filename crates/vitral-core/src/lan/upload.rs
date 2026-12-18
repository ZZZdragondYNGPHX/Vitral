use super::*;
use crate::relay::{Delivery, RelayInbox, RelayTemp};
use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::mpsc;

type FrameQueue = Arc<Mutex<mpsc::Receiver<std::io::Result<Bytes>>>>;

struct UploadBody {
    queue: FrameQueue,
    remaining: u64,
    sent: Arc<AtomicU64>,
    guard: OfflineGuard,
}

impl Body for UploadBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        if self.guard.require_online("localsend upload").is_err() {
            return Poll::Ready(Some(Err(std::io::ErrorKind::ConnectionAborted.into())));
        }
        let next = std::task::ready!(self.queue.lock().poll_recv(cx));
        match next {
            Some(Ok(bytes)) => {
                self.remaining -= bytes.len() as u64;
                self.sent.fetch_add(bytes.len() as u64, Ordering::Release);
                Poll::Ready(Some(Ok(Frame::data(bytes))))
            }
            Some(Err(error)) => Poll::Ready(Some(Err(error))),
            None => Poll::Ready(Some(Err(std::io::ErrorKind::UnexpectedEof.into()))),
        }
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }
}

// After the last frame the peer still needs to sync and rehash the file.
fn upload_idle_limit(sent: u64, size: u64) -> Duration {
    let verification = if sent >= size {
        size / (16 * 1024 * 1024)
    } else {
        0
    };
    Duration::from_secs((60 + verification).min(600))
}

pub(super) fn send_body(
    task: &Transfer,
    url: String,
    source: Source<'_>,
    size: u64,
) -> Result<(), VitralError> {
    task.check()?;
    // reqwest 0.13 starts its read timeout *before* the body finishes sending.
    let client = reqwest::Client::builder()
        .tls_backend_preconfigured(crate::dav::rustls_client_config().clone())
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| VitralError::Io(e.to_string()))?;
    let mut reader = source.open()?;
    let (tx, rx) = mpsc::channel(2);
    let queue = Arc::new(Mutex::new(rx));
    let sent = Arc::new(AtomicU64::new(0));
    let request = client
        .post(url)
        .header("Content-Type", "application/octet-stream")
        .header("Content-Length", size)
        .body(reqwest::Body::wrap(UploadBody {
            queue: queue.clone(),
            remaining: size,
            sent: sent.clone(),
            guard: task.guard.clone(),
        }));
    run_on_blocking_network_thread(|| {
        let rt = network_runtime()?;
        let _online = task.guard.enter_online("localsend_v2_upload")?;
        std::thread::scope(|scope| {
            // Keep blocking disk I/O off the shared network runtime.
            let worker = std::thread::Builder::new()
                .name("vitral-relay-read".into())
                .spawn_scoped(scope, move || {
                    let mut left = size;
                    while left > 0 && task.check().is_ok() {
                        let mut buf = vec![0; left.min(64 * 1024) as usize];
                        let frame = reader.read_exact(&mut buf).map(|()| Bytes::from(buf));
                        let failed = frame.is_err();
                        left -= left.min(64 * 1024);
                        if tx.blocking_send(frame).is_err() || failed {
                            break;
                        }
                    }
                })
                .map_err(|e| VitralError::Io(e.to_string()))?;
            let last = std::cell::Cell::new((0, Instant::now()));
            let result = rt.block_on(task.guard.wait_online(
                "localsend_v2_upload",
                send_localsend_request(request),
                || {
                    let done = sent.load(Ordering::Acquire);
                    let (previous, at) = last.get();
                    if done != previous {
                        last.set((done, Instant::now()));
                        task.advance(done, 0);
                    } else if at.elapsed() >= upload_idle_limit(done, size) {
                        return Err(VitralError::Io("LocalSend upload timed out".into()));
                    }
                    Ok(())
                },
            ));
            queue.lock().close();
            worker
                .join()
                .map_err(|_| VitralError::Internal("relay reader panicked".into()))?;
            result?;
            if sent.load(Ordering::Acquire) != size {
                return Err(VitralError::Integrity(
                    "premature LocalSend acknowledgement".into(),
                ));
            }
            task.advance(size, 0);
            Ok(())
        })
    })
}

impl ReceiverState<'_> {
    pub(super) fn receive_upload(
        &self,
        req: &mut http::Request<'_>,
        query: &HashMap<String, String>,
    ) -> Result<(), u16> {
        let (dir, required) = {
            let staged = self.staged.lock();
            (staged.dir.clone(), staged.required)
        };
        let limit = if dir.is_some() {
            MAX_RELAY_FILE_BYTES
        } else {
            MAX_LOCALSEND_UPLOAD_BODY_BYTES as u64
        };
        if req.length.is_some_and(|len| len > limit) {
            return Err(413);
        }
        let param = |key: &str| query.get(key).filter(|s| !s.is_empty()).ok_or(400u16);
        let (sid, fid, token) = (param("sessionId")?, param("fileId")?, param("token")?);
        let (meta, sender) = {
            let mut sessions = self.sessions.lock();
            let session = sessions.get_mut(sid).ok_or(403u16)?;
            if session.last_active.elapsed() >= self.session_ttl
                || session.cancelled.load(Ordering::Acquire)
                || session.tokens.get(fid) != Some(token)
            {
                return Err(403);
            }
            let meta = session.files.get(fid).ok_or(400u16)?;
            if meta.size > limit {
                return Err(413);
            }
            if req.length.is_some_and(|len| len != meta.size) {
                return Err(400);
            }
            if session.uploaded.contains(fid) || !session.uploading.insert(fid.clone()) {
                return Err(409);
            }
            req.watch_session(session.cancelled.clone());
            (meta.clone(), session.sender.clone())
        };
        // No session, staging or core locks during network I/O or disk verification.
        let result = (|| {
            let mut temp = if let Some(dir) = &dir {
                Some(RelayTemp::create(&dir.join("relay-staged")).map_err(staging_error)?)
            } else if required {
                return Err(507);
            } else {
                None
            };
            let mut body = Vec::new();
            let mut hash = Sha256::new();
            let size = req.stream(meta.size, |part| {
                hash.update(part);
                if let Some(temp) = &mut temp {
                    temp.write(part).map_err(staging_error)?;
                } else {
                    body.extend_from_slice(part);
                }
                Ok(())
            })?;
            if size != meta.size {
                return Err(400);
            }
            let actual = format!("{:x}", hash.finalize());
            if meta
                .sha256
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case(&actual))
            {
                return Err(422);
            }
            if req.stopped() {
                return Err(403);
            }
            let name = if meta.file_name.is_empty() {
                fid.clone()
            } else {
                meta.file_name
            };
            if let (Some(temp), Some(dir)) = (temp, dir) {
                let id = meta.transfer_id.unwrap_or_else(|| format!("{sid}-{fid}"));
                let delivery = Delivery {
                    protocol_id: &id,
                    file_name: &name,
                    is_file: meta.is_file.unwrap_or(true),
                    sha256: &actual,
                    sender: &sender,
                    webdav_sha256: None,
                };
                let temp = temp
                    .verify(size, delivery, || {
                        if req.stopped() {
                            return Err(VitralError::Io("LocalSend cancelled".into()));
                        }
                        Ok(())
                    })
                    .map_err(staging_error)?;
                let inbox = {
                    let mut staged = self.staged.lock();
                    if staged.dir.as_ref() != Some(&dir) {
                        return Err(507);
                    }
                    if staged.inbox.is_none() {
                        // Standalone LocalSend listeners also use the durable ledger.
                        let files =
                            crate::VitralCore::load_staged_files(&dir).map_err(staging_error)?;
                        let mut inbox = RelayInbox::load(&dir, files).map_err(staging_error)?;
                        if let Some(events) = &staged.events {
                            inbox.events = events.clone();
                        }
                        staged.inbox = Some(Arc::new(Mutex::new(inbox)));
                    }
                    staged.inbox.clone().unwrap()
                };
                let mut inbox = inbox.lock();
                if req.stopped() {
                    return Err(403);
                }
                if inbox
                    .receive_staged_temp(&dir, temp)
                    .map_err(staging_error)?
                    .is_some()
                {
                    inbox.events.notify();
                }
            } else {
                let mut received = self.received.lock();
                if received.len() >= 128
                    || received
                        .iter()
                        .map(|item| item.size)
                        .sum::<usize>()
                        .saturating_add(body.len())
                        > MAX_LOCALSEND_UPLOAD_BODY_BYTES
                {
                    return Err(507);
                }
                received.push(ReceivedLocalSendTransfer {
                    session_id: sid.clone(),
                    file_id: fid.clone(),
                    file_name: name,
                    size: body.len(),
                    sha256_actual: actual,
                    data: body,
                });
            }
            Ok(())
        })();
        if let Some(session) = self.sessions.lock().get_mut(sid) {
            session.uploading.remove(fid);
            if result.is_ok() {
                session.uploaded.insert(fid.clone());
                session.last_active = Instant::now();
            }
        }
        result
    }
}

fn staging_error(error: VitralError) -> u16 {
    eprintln!("Vitral: LAN inbox: {error}");
    507
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;

    #[test]
    fn upload_allows_verification_only_after_the_last_frame() {
        let gib = 1_u64 << 30;
        for (size, seconds) in [
            (0, 60),
            (1024, 60),
            (4 * gib, 316),
            (8 * gib, 572),
            (10 * gib, 600),
        ] {
            assert_eq!(upload_idle_limit(size, size), Duration::from_secs(seconds));
            if size > 0 {
                assert_eq!(upload_idle_limit(size - 1, size), Duration::from_secs(60));
            }
        }
    }

    #[test]
    fn relay_upload_authenticates_before_continue_and_streams_chunked() {
        let guard = OfflineGuard::new(false);
        let receiver = LocalSendTransport::start_receiver(
            &guard,
            "127.0.0.1:0",
            LocalSendDeviceInfo::new("a", "A", 0),
        )
        .unwrap();
        let url = format!("{}/api/localsend/v2", receiver.base_url());
        let prepare = |size: u64| {
            let data = serde_json::json!({"info":{}, "files":{"f":{"size":size,"sha256":sha256_hex(b"hello")}}});
            let response = ureq::post(format!("{url}/prepare-upload"))
                .send(data.to_string().as_bytes())
                .unwrap()
                .body_mut()
                .read_to_string()
                .unwrap();
            let auth: PrepareUploadResponse = serde_json::from_str(&response).unwrap();
            format!(
                "sessionId={}&fileId=f&token={}",
                auth.session_id, auth.files["f"]
            )
        };
        let header = |query: &str| {
            let mut stream = TcpStream::connect(receiver.addr).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            write!(stream, "POST /api/localsend/v2/upload?{query} HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n").unwrap();
            BufReader::new(stream)
        };
        let status = |reader: &mut BufReader<TcpStream>| {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            line.split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u16>()
                .unwrap()
        };
        assert_eq!(
            status(&mut header(&prepare(
                MAX_LOCALSEND_UPLOAD_BODY_BYTES as u64 + 1
            ))),
            413
        );
        let dir = std::env::temp_dir().join(random_id("vitral-chunked").unwrap());
        receiver.stage_incoming_files(&dir);
        assert_eq!(status(&mut header(&prepare(MAX_RELAY_FILE_BYTES + 1))), 413);
        let query = prepare(5);
        assert_eq!(status(&mut header(&format!("{query}x"))), 403);
        assert!(!dir.exists());
        for (body, expected) in [
            ("6\r\n", 413),
            ("0\r\n\r\n", 400),
            ("5\r\nwrong\r\n0\r\n\r\n", 422),
            ("2\r\nhe\r\n3;test=x\r\nllo\r\n0\r\nX-End: ok\r\n\r\n", 200),
        ] {
            let mut stream = header(&query);
            assert_eq!(status(&mut stream), 100);
            stream.read_line(&mut String::new()).unwrap();
            assert_eq!(status(&mut header(&query)), 409);
            stream.get_mut().write_all(body.as_bytes()).unwrap();
            assert_eq!(status(&mut stream), expected);
            if expected != 200 {
                assert_eq!(
                    std::fs::read_dir(dir.join("relay-staged")).unwrap().count(),
                    0
                );
            }
        }
        assert_eq!(status(&mut header(&query)), 409);
        let staged = receiver.take_staged_files();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].sha256, sha256_hex(b"hello"));
        assert!(receiver.received().is_empty());

        let interrupted = prepare(5);
        let mut stream = header(&interrupted);
        assert_eq!(status(&mut stream), 100);
        stream.read_line(&mut String::new()).unwrap();
        stream.get_mut().write_all(b"5\r\nhe").unwrap();
        let root = dir.join("relay-staged");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        let sid = interrupted.split('&').next().unwrap();
        ureq::post(format!("{url}/cancel?{sid}"))
            .send_empty()
            .unwrap();
        let mut data = [0; 1];
        match stream.read(&mut data) {
            Ok(0) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            result => panic!("cancelled upload did not close: {result:?}"),
        }
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(status(&mut header(&interrupted)), 403);
        assert!(receiver.take_staged_files().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
