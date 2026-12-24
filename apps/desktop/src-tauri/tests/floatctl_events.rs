//! `floatctl events` over the HTTP shim must survive chunk boundaries (#152).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::time::Duration;

#[test]
fn http_events_keep_multibyte_text_split_across_chunks() {
    let event = r#"{"event":"float://event","payload":{"name":"日本語のトラック"}}"#;
    let body = format!(": connected\n\ndata: {event}\n\n").into_bytes();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        assert!(stream.read(&mut request).unwrap() > 0);
        stream.set_nodelay(true).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n")
            .unwrap();
        // Split in the middle of the first multibyte character.
        let split = body.iter().position(|byte| !byte.is_ascii()).unwrap() + 1;
        for chunk in [&body[..split], &body[split..]] {
            write!(stream, "{:x}\r\n", chunk.len()).unwrap();
            stream.write_all(chunk).unwrap();
            stream.write_all(b"\r\n").unwrap();
            stream.flush().unwrap();
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = stream.write_all(b"0\r\n\r\n");
    });
    let directory = tempfile::tempdir().unwrap();
    let discovery = directory.path().join("automation.json");
    std::fs::write(
        &discovery,
        serde_json::json!({
            "socket_path": "",
            "token": "test-token",
            "http_url": format!("http://{address}"),
        })
        .to_string(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_floatctl"))
        .arg("--discovery")
        .arg(&discovery)
        .args(["events", "--count", "1", "--seconds", "10"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("{event}\n")
    );
}
