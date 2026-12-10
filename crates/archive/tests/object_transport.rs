//! Loopback HTTP fault scenarios through the public immutable object adapter.
#![cfg(test)]

#[path = "support/evidence.rs"]
mod evidence;

use fleetiq_archive::{
    MAX_FILE_BYTES, encode,
    objects::{ArchiveObjectError, ArchiveObjectRef, ImmutableArchiveObjects, S3ArchiveConfig},
};
use fleetiq_domain::{PropertyValue, TenantId};
use fleetiq_history::{archive_work::ArchiveSegmentStore, restore::ArchiveRestoreSource};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const ETAG: &str = "\"test-segment\"";
const FIXTURE_DEADLINE: Duration = Duration::from_secs(10);

#[tokio::test]
async fn exact_retry_converges_after_create_commits_and_response_is_lost() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let bytes = fixture_segment(&tenant);
    let reference = reference(&tenant, &bytes);
    let (listener, store) = loopback().await;
    let key = reference.key();
    let serve = async {
        let (socket, committed) = receive_create(&listener, key, bytes.len()).await;
        assert_eq!(committed, bytes);
        // The entire object is committed in the fixture before the connection closes
        // without a response.
        drop(socket);

        let (mut socket, retry) = receive_create(&listener, key, bytes.len()).await;
        assert_eq!(retry, committed);
        reply(
            &mut socket,
            "412 Precondition Failed",
            "Content-Length: 0\r\n",
            &[],
        )
        .await;
        drop(socket);
        serve_exact_read(&listener, key, &committed).await;
    };
    let retry = async {
        assert_eq!(
            store.put(&tenant, &bytes).await,
            Err(ArchiveObjectError::Unavailable)
        );
        store.put(&tenant, &bytes).await
    };

    assert_eq!(exchange(serve, retry).await.unwrap(), reference);
}

#[tokio::test]
async fn object_read_rejects_redirect_without_contacting_target() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let bytes = fixture_segment(&tenant);
    let reference = reference(&tenant, &bytes);
    let (listener, store) = loopback().await;
    let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    let location = format!("http://{}/", target.local_addr().unwrap());
    let key = reference.key();
    let serve = async {
        serve_head(&listener, key, bytes.len()).await;
        let (mut socket, _) = request(&listener, "GET", key).await;
        let headers = format!("Location: {location}\r\nContent-Length: 0\r\n");
        reply(socket.get_mut(), "307 Temporary Redirect", &headers, &[]).await;
    };

    assert_eq!(
        exchange(serve, store.get(&tenant, &reference)).await,
        Err(ArchiveObjectError::Unavailable)
    );
    assert_eq!(
        target.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn object_create_rejects_an_oversized_chunked_response() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let bytes = fixture_segment(&tenant);
    let reference = reference(&tenant, &bytes);
    let (listener, store) = loopback().await;

    let send_oversized_prefix = async {
        let (mut socket, uploaded) = receive_create(&listener, reference.key(), bytes.len()).await;
        assert_eq!(uploaded, bytes);
        let headers = format!("Transfer-Encoding: chunked\r\nETag: {ETAG}\r\n");
        let mut body = format!("{MAX_FILE_BYTES:x}\r\n").into_bytes();
        body.resize(body.len() + MAX_FILE_BYTES, 0);
        body.extend_from_slice(b"\r\n1\r\nx");
        reply(&mut socket, "200 OK", &headers, &body).await;
        (socket, uploaded)
    };

    let result = timeout(FIXTURE_DEADLINE, async {
        let put = store.put(&tenant, &bytes);
        tokio::pin!(put);
        let (mut socket, uploaded) = tokio::select! {
            exchange = send_oversized_prefix => exchange,
            result = &mut put => panic!("create finished before the first excess byte was sent: {result:?}"),
        };
        // A bounded client can close after receiving the excess byte. Finish framing
        // and serve exact read-back if the client keeps the connection open.
        let finish_response = async {
            if let Err(error) = socket.write_all(b"\r\n0\r\n\r\n").await {
                assert!(
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ),
                    "failed to finish the chunked response: {error}"
                );
                return;
            }
            drop(socket);
            serve_exact_read(&listener, reference.key(), &uploaded).await;
        };
        tokio::select! {
            result = &mut put => result,
            () = finish_response => put.await,
        }
    })
    .await
    .expect("oversized create exchange did not finish before the fixture deadline");
    assert_eq!(result, Err(ArchiveObjectError::Unavailable));
}

#[tokio::test]
async fn verified_restore_preserves_complete_object_and_original_rows() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let rows = (0..16)
        .map(|index| {
            evidence::evidence(index, PropertyValue::Text("synthetic-reading-".repeat(170)))
        })
        .collect::<Vec<_>>();
    let bytes = encode(&tenant, &rows).unwrap();
    let key = reference(&tenant, &bytes).key().to_owned();
    let (listener, store) = loopback().await;
    let serve = async {
        let (mut socket, uploaded) = receive_create(&listener, &key, bytes.len()).await;
        assert_eq!(uploaded, bytes);
        let headers = format!("ETag: {ETAG}\r\nContent-Length: 0\r\n");
        reply(&mut socket, "200 OK", &headers, &[]).await;
        drop(socket);
        serve_exact_read(&listener, &key, &uploaded).await;
        serve_exact_read(&listener, &key, &uploaded).await;
    };
    let restore = async {
        let object = store.store(&tenant, &rows).await.unwrap();
        store.load(&tenant, object).await
    };

    let restored = exchange(serve, restore).await.unwrap();
    assert_eq!(restored.bytes(), bytes);
    assert_eq!(restored.changes(), rows);
}

#[tokio::test]
async fn object_read_rejects_an_exact_file_encoded_for_another_tenant() {
    let tenant = TenantId::new("tenant-b").unwrap();
    let bytes = fixture_segment(&TenantId::new("tenant-a").unwrap());
    let reference = reference(&tenant, &bytes);
    let (listener, store) = loopback().await;
    let serve = serve_exact_read(&listener, reference.key(), &bytes);

    assert_eq!(
        exchange(serve, store.get(&tenant, &reference)).await,
        Err(ArchiveObjectError::Integrity)
    );
}

async fn exchange<T>(serve: impl Future<Output = ()>, operation: impl Future<Output = T>) -> T {
    let ((), result) = timeout(FIXTURE_DEADLINE, async { tokio::join!(serve, operation) })
        .await
        .expect("loopback archive exchange did not finish before the fixture deadline");
    result
}

fn fixture_segment(tenant: &TenantId) -> Vec<u8> {
    encode(tenant, &[evidence::evidence(0, PropertyValue::Integer(42))]).unwrap()
}

fn reference(tenant: &TenantId, bytes: &[u8]) -> ArchiveObjectRef {
    ArchiveObjectRef::new(
        tenant.clone(),
        Sha256::digest(bytes).into(),
        bytes.len() as u64,
    )
    .unwrap()
}

async fn loopback() -> (TcpListener, ImmutableArchiveObjects) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = S3ArchiveConfig::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "archive-test",
        "us-east-1",
        "fixture-access".into(),
        "fixture-secret".into(),
    )
    .unwrap();
    (listener, ImmutableArchiveObjects::connect(config).unwrap())
}

async fn request(
    listener: &TcpListener,
    method: &str,
    key: &str,
) -> (BufReader<TcpStream>, String) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    assert_eq!(line, format!("{method} /archive-test/{key} HTTP/1.1\r\n"));
    let mut headers = String::new();
    loop {
        line.clear();
        assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line.to_ascii_lowercase());
    }
    (socket, headers)
}

async fn receive_create(listener: &TcpListener, key: &str, size: usize) -> (TcpStream, Vec<u8>) {
    let (mut socket, headers) = request(listener, "PUT", key).await;
    assert!(headers.lines().any(|line| line == "if-none-match: *"));
    assert!(
        headers
            .lines()
            .any(|line| line == format!("content-length: {size}"))
    );
    let mut committed = vec![0; size];
    socket.read_exact(&mut committed).await.unwrap();
    (socket.into_inner(), committed)
}

async fn serve_exact_read(listener: &TcpListener, key: &str, bytes: &[u8]) {
    serve_head(listener, key, bytes.len()).await;
    let (mut socket, headers) = request(listener, "GET", key).await;
    assert!(
        headers
            .lines()
            .any(|line| line == format!("if-match: {ETAG}"))
    );
    reply(
        socket.get_mut(),
        "200 OK",
        &object_headers(bytes.len()),
        bytes,
    )
    .await;
}

async fn serve_head(listener: &TcpListener, key: &str, size: usize) {
    let (mut socket, _) = request(listener, "HEAD", key).await;
    reply(socket.get_mut(), "200 OK", &object_headers(size), &[]).await;
}

fn object_headers(size: usize) -> String {
    format!(
        "Content-Length: {size}\r\nETag: {ETAG}\r\nLast-Modified: Wed, 09 Dec 2026 12:00:00 GMT\r\n"
    )
}

async fn reply(socket: &mut TcpStream, status: &str, headers: &str, bytes: &[u8]) {
    socket
        .write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n").as_bytes())
        .await
        .unwrap();
    socket.write_all(bytes).await.unwrap();
}
