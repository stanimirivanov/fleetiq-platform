//! Loopback HTTP fault scenarios through the public immutable object adapter.

#[path = "support/evidence.rs"]
mod evidence;

use fleetiq_archive::{
    MAX_FILE_BYTES, encode,
    objects::{ArchiveObjectError, ArchiveObjectRef, ImmutableArchiveObjects, S3ArchiveConfig},
};
use fleetiq_domain::{PropertyValue, TenantId};
use fleetiq_history::{archive_work::ArchiveSegmentStore, restore::ArchiveRestoreSource};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

const ETAG: &str = "\"test-segment\"";

#[tokio::test]
async fn exact_retry_converges_after_create_commits_and_response_is_lost() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let bytes = fixture_segment(&tenant);
    let reference = reference(&tenant, &bytes);
    let (listener, store) = loopback().await;
    let key = reference.key().to_owned();
    let expected = bytes.clone();
    let server = tokio::spawn(async move {
        let (socket, committed) = receive_create(&listener, &key, expected.len()).await;
        assert_eq!(committed, expected);
        // The entire object is committed in the fixture before the connection closes without a response.
        drop(socket);

        let (mut socket, retry) = receive_create(&listener, &key, expected.len()).await;
        assert_eq!(retry, committed);
        reply(
            &mut socket,
            "412 Precondition Failed",
            "Content-Length: 0\r\n",
            &[],
        )
        .await;
        drop(socket);
        serve_exact_read(&listener, &key, &committed).await;
    });

    assert_eq!(
        store.put(&tenant, &bytes).await,
        Err(ArchiveObjectError::Unavailable)
    );
    assert_eq!(store.put(&tenant, &bytes).await.unwrap(), reference);
    server.await.unwrap();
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
    let key = reference.key().to_owned();
    let server = tokio::spawn(async move {
        serve_head(&listener, &key, bytes.len()).await;
        let (mut socket, _) = request(&listener, "GET", &key).await;
        let headers = format!("Location: {location}\r\nContent-Length: 0\r\n");
        reply(socket.get_mut(), "307 Temporary Redirect", &headers, &[]).await;
    });

    assert_eq!(
        store.get(&tenant, &reference).await,
        Err(ArchiveObjectError::Unavailable)
    );
    server.await.unwrap();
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

    let serve = async {
        let (mut socket, uploaded) = receive_create(&listener, reference.key(), bytes.len()).await;
        assert_eq!(uploaded, bytes);
        let headers = format!("Transfer-Encoding: chunked\r\nETag: {ETAG}\r\n");
        let mut body = format!("{MAX_FILE_BYTES:x}\r\n").into_bytes();
        body.resize(body.len() + MAX_FILE_BYTES, 0);
        body.extend_from_slice(b"\r\n1\r\nx\r\n0\r\n\r\n");
        reply(&mut socket, "200 OK", &headers, &body).await;
        drop(socket);

        // An unbounded client could otherwise verify this successfully committed object.
        serve_exact_read(&listener, reference.key(), &uploaded).await;
        std::future::pending::<()>().await;
    };

    let result = tokio::select! {
        result = store.put(&tenant, &bytes) => result,
        () = serve => unreachable!(),
    };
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
    let expected = bytes.clone();
    let server = tokio::spawn(async move {
        let (mut socket, uploaded) = receive_create(&listener, &key, expected.len()).await;
        assert_eq!(uploaded, expected);
        let headers = format!("ETag: {ETAG}\r\nContent-Length: 0\r\n");
        reply(&mut socket, "200 OK", &headers, &[]).await;
        drop(socket);
        serve_exact_read(&listener, &key, &uploaded).await;
        serve_exact_read(&listener, &key, &uploaded).await;
    });

    let object = store.store(&tenant, &rows).await.unwrap();
    let restored = store.load(&tenant, object).await.unwrap();
    assert_eq!(restored.bytes(), bytes);
    assert_eq!(restored.changes(), rows);
    server.await.unwrap();
}

#[tokio::test]
async fn object_read_rejects_an_exact_file_encoded_for_another_tenant() {
    let tenant = TenantId::new("tenant-b").unwrap();
    let bytes = fixture_segment(&TenantId::new("tenant-a").unwrap());
    let reference = reference(&tenant, &bytes);
    let (listener, store) = loopback().await;
    let key = reference.key().to_owned();
    let server = tokio::spawn(async move { serve_exact_read(&listener, &key, &bytes).await });

    assert_eq!(
        store.get(&tenant, &reference).await,
        Err(ArchiveObjectError::Integrity)
    );
    server.await.unwrap();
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
