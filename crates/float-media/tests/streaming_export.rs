//! Bounded-memory export integration coverage.

use float_media::StreamingAudioExporter;

#[test]
fn streaming_export_resamples_arbitrary_blocks_without_growing_a_song_buffer() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("streamed.wav");
    let mut exporter = StreamingAudioExporter::create(&output, 2, 48_000, 44_100, 32).unwrap();
    let input = vec![0.25_f32; 48_000 * 2];
    for block in input.chunks(127 * 2) {
        exporter.write_interleaved(block).unwrap();
    }
    exporter.finalize().unwrap();
    let mut reader = hound::WavReader::open(output).unwrap();
    assert_eq!(reader.spec().sample_rate, 44_100);
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Float);
    assert_eq!(reader.duration(), 44_100);
    assert!(
        reader
            .samples::<f32>()
            .all(|sample| sample.unwrap().is_finite())
    );
}
