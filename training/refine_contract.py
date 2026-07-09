"""Model input/output contract for the refine adjustment model."""

from __future__ import annotations

FEATURE_NAMES: tuple[str, ...] = (
    # Audio features (18 dimensions)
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
    # Routing (3 dimensions, one-hot: replace, extend, adjust)
    "routing_replace",
    "routing_extend",
    "routing_adjust",
    # Intent/preference direction (1 dimension: numerical preference)
    "preference_direction",
)

TARGET_NAMES: tuple[str, ...] = (
    "clip_gain_db",
    "track_volume_db",
    "track_pan",
    "eq_low_gain_db",
    "eq_mid_gain_db",
)

MODEL_INPUT_NAME = "refine_input"
MODEL_OUTPUT_NAME = "refine_output"
SCHEMA_VERSION = 1
