# EmbeddingGemma 2 ローカル検索の準備

音声と自然言語検索語を同じ768次元ベクトル空間へ変換します。推論workerはPythonで実行し、音声コールバックと別の処理として扱います。アプリはモデルを自動取得せず、HubとTransformersのoffline modeを有効にしてキャッシュ済みモデルだけを読み込みます。

## 初回セットアップ

EmbeddingGemma 2は[Googleのmodel card](https://ai.google.dev/gemma/docs/embeddinggemma/model_card_2)に記載されたApache 2.0で提供されます。Apple Silicon対応のPython 3.12を用意し、専用venvへ推論依存を導入します。venvと設定はGUIアプリとheadless runtimeが共有するApplication Supportへ保存します。

    APP_SUPPORT="$HOME/Library/Application Support/com.floatdaw.desktop"
    VENV="$APP_SUPPORT/sound-search-runtime/venv"
    python3 -m venv "$VENV"
    "$VENV/bin/pip" install -r training/requirements-embeddinggemma.txt
    HF_HUB_OFFLINE=0 TRANSFORMERS_OFFLINE=0 "$VENV/bin/python" -c 'import torch; from sentence_transformers import SentenceTransformer; SentenceTransformer("google/embeddinggemma-2", revision="914f7f89142e33e77833254d9c9b90c3cef7303b", device="mps" if torch.backends.mps.is_available() else "cpu", config_kwargs={"vision_config": None}, model_kwargs={"dtype": torch.float32})'

最後のコマンドは対象revisionをローカルで確認し、必要なモデルファイルがない場合だけ取得します。アプリ実行中のモデル取得は無効です。

設定ファイルは次の場所に置きます。

    ~/Library/Application Support/com.floatdaw.desktop/sound-library/embedding-runtime.json

headless runtimeでFLOAT_CONFIG_DIRに別の場所を指定した場合、GUIアプリもその場所を使うように同じファイルを配置します。次の手順は既存ファイルを上書きしない設定作成例です。

    APP_SUPPORT="$HOME/Library/Application Support/com.floatdaw.desktop"
    VENV="$APP_SUPPORT/sound-search-runtime/venv"
    CONFIG="$APP_SUPPORT/sound-library/embedding-runtime.json"
    mkdir -p "$(dirname "$CONFIG")"
    if [ ! -e "$CONFIG" ]; then
      python3 - "$CONFIG" "$VENV/bin/python" <<'PY'
    import json, os, sys
    path, python = sys.argv[1:]
    data = {
        "python": python,
        "model_id": "google/embeddinggemma-2",
        "revision": "914f7f89142e33e77833254d9c9b90c3cef7303b",
        "timeout_seconds": 180,
    }
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as stream:
        json.dump(data, stream, indent=2)
        stream.write("\n")
    PY
    fi

設定JSONではpythonを必須にし、model_id、revision、timeout_secondsは省略できます。timeoutは1〜600秒です。設定値よりFLOAT_EMBEDDING_PYTHON、FLOAT_EMBEDDINGGEMMA_MODEL、FLOAT_EMBEDDINGGEMMA_REVISION、FLOAT_EMBEDDING_TIMEOUT_SECSを優先します。

EmbeddingGemma workerは同時に1件だけ動きます。2件目以降はbusyとして返ります。依存関係またはrevisionがローカルにない場合はnot_availableとして返し、ネットワークへ接続しません。
