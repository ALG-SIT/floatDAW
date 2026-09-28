"""Mix restore v2 feature, target, and ONNX contract."""

FEATURE_NAMES = (
    "loudness_lufs",
    "true_peak_dbtp",
    "crest_factor_db",
    "band_sub_rel_db",
    "band_low_rel_db",
    "band_lowmid_rel_db",
    "band_mid_rel_db",
    "band_highmid_rel_db",
    "band_presence_rel_db",
    "band_air_rel_db",
    "spectral_center_log2_khz",
    "lr_balance_db",
    "lr_correlation",
    "side_to_mid_db",
)
TARGET_NAMES = (
    "track_volume_db_delta",
    "track_pan_delta",
    "eq_low_gain_db_delta",
    "eq_mid_gain_db_delta",
)
FEATURE_DIM = len(FEATURE_NAMES)
TARGET_DIM = len(TARGET_NAMES)
MODEL_INPUT_NAME = "mix_features"
MODEL_OUTPUT_NAME = "mix_correction"
CONTRACT = "mix-restore-v2"
SCHEMA_VERSION = 1
