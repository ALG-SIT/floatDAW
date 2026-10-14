//! mmap read-ahead and underrun acceptance tests.

use float_media::load_wav_buffer;

#[test]
fn mapped_proxy_prefetches_and_reports_far_seek_underrun() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("proxy.wav");
    let mut writer = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for frame in 0..40_000 {
        writer.write_sample(frame as f32 / 40_000.0).unwrap();
    }
    writer.finalize().unwrap();

    let buffer = load_wav_buffer(&path).unwrap();
    assert_eq!(
        buffer.sample_at(100, 0).to_bits(),
        (100.0f32 / 40_000.0).to_bits()
    );
    let cursor = buffer.cursor(0, false).unwrap();
    let before = buffer.underruns();
    assert_eq!(cursor.sample_at(39_999, 0), 0.0);
    assert!(
        buffer.underruns() > before,
        "clip cursor misses must reach service metrics"
    );
    drop(cursor);
    let after_drop = buffer.underruns();
    assert!(after_drop > 0, "metrics survive cursor retirement");
    assert_eq!(buffer.sample_at(39_999, 0), 0.0);
    assert!(buffer.underruns() >= 1);
    std::thread::sleep(std::time::Duration::from_millis(10));
    assert_eq!(
        buffer.sample_at(39_999, 0).to_bits(),
        (39_999.0f32 / 40_000.0).to_bits()
    );
}
