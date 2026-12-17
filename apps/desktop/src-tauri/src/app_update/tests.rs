use super::*;

// Public test vector from minisign-verify 0.2.5 (MIT), not a Float DAW key.
const KEY: &str = "untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
const SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1556193335\tfile:test\ny/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==";
const ENDPOINT: &str =
    "https://github.com/test-owner/test-releases/releases/latest/download/latest.json";
const ASSET: &str =
    "https://github.com/test-owner/test-releases/releases/download/v0.5.0/Float-DAW.app.tar.gz";

fn source_fixture() -> Source {
    Source::parse(ENDPOINT, &STANDARD.encode(KEY)).unwrap()
}

#[test]
fn refuses_missing_keys_and_non_release_feeds() {
    assert!(Source::parse(ENDPOINT, "").is_none());
    assert!(Source::parse(ENDPOINT, &STANDARD.encode("not a key")).is_none());
    for endpoint in [
        "",
        "http://github.com/test-owner/test-releases/releases/latest/download/latest.json",
        "https://github.com.evil.example/test-owner/test-releases/releases/latest/download/latest.json",
        "https://***@github.com/test-owner/test-releases/releases/latest/download/latest.json",
        "https://github.com/test-owner/test-releases/releases/latest/download/latest.json?x=1",
        "https://github.com/test-owner/test-releases/releases/download/v0.5.0/latest.json",
    ] {
        assert!(
            Source::parse(endpoint, &STANDARD.encode(KEY)).is_none(),
            "{endpoint}"
        );
    }
}

#[test]
fn accepts_only_newer_stable_matching_platform_release_assets() {
    let source = source_fixture();
    let current = Version::new(0, 4, 0);
    let select = |version: &str, asset: &str, target: &str, signature: &str| {
        let json = serde_json::json!({ "version": version, "platforms": {
            "darwin-aarch64": { "url": asset, "signature": signature }
        }});
        select_offer(
            serde_json::from_value(json).unwrap(),
            &current,
            &source,
            target,
        )
    };
    let offer = select(
        "v0.5.0",
        ASSET,
        "darwin-aarch64",
        &STANDARD.encode(SIGNATURE),
    )
    .unwrap()
    .unwrap();
    assert_eq!(offer.version, Version::new(0, 5, 0));
    assert!(offer.package.is_none());
    for old in ["0.4.0", "0.3.9"] {
        assert!(
            select(old, ASSET, "darwin-aarch64", "ignored")
                .unwrap()
                .is_none()
        );
    }
    for (version, asset, target, sig) in [
        ("0.5.0-rc.1", ASSET, "darwin-aarch64", "sig"),
        ("0.6.0", ASSET, "darwin-aarch64", "sig"),
        ("0.5.0", ASSET, "darwin-x86_64", "sig"),
        ("0.5.0", ASSET, "darwin-aarch64", ""),
        (
            "0.5.0",
            "https://github.com/untrusted/test-releases/releases/download/v0.5.0/a.app.tar.gz",
            "darwin-aarch64",
            "sig",
        ),
    ] {
        assert!(matches!(
            select(version, asset, target, sig),
            Err(UpdateError::CheckFailed)
        ));
    }
}

#[test]
fn verifies_tauri_signature_envelope_and_refuses_tampered_bytes() {
    let source = source_fixture();
    let signature = STANDARD.encode(SIGNATURE);
    assert_eq!(source.verify(b"test", &signature), Ok(()));
    assert_eq!(
        source.verify(b"Test", &signature),
        Err(UpdateError::SignatureFailed)
    );
    assert_eq!(
        source.verify(b"test", "malformed"),
        Err(UpdateError::SignatureFailed)
    );
    let tampered_comment = STANDARD.encode(SIGNATURE.replace("file:test", "file:other"));
    assert_eq!(
        source.verify(b"test", &tampered_comment),
        Err(UpdateError::SignatureFailed)
    );
}
