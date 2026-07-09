"""Model input/output contract shared by training and future ml-worker wiring."""

from __future__ import annotations

FEATURE_NAMES: tuple[str, ...] = (
    "input_sample_rate_hz",
    "input_length_samples",
    "generator_frequency_hz",
    "analysis_before_sample_rate_hz",
    "analysis_before_channels",
    "analysis_before_frames",
    "integrated_lufs",
    "max_short_term_lufs",
    "true_peak_dbtp",
    "band_low_db",
    "band_low_mid_db",
    "band_mid_db",
    "band_high_mid_db",
    "band_high_db",
    "spectral_centroid_hz",
    "crest_factor_db",
    "silence_region_count",
    "clipping_region_count",
)

TARGET_NAMES: tuple[str, ...] = (
    "clip_gain_db",
    "track_volume_db",
    "track_pan",
    "eq_low_gain_db",
    "eq_mid_gain_db",
)

MODEL_INPUT_NAME = "audio_features"
MODEL_OUTPUT_NAME = "fx_parameters"
SCHEMA_VERSION = 1

