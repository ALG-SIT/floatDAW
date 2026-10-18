# EmbeddingGemma 2 ローカル検索の準備

Float DAWは、音声と自然言語の検索語を、EmbeddingGemma 2で同じ768次元のベクトル空間へ変換する。推論はアプリのプロセス内でRust（candle）により行い、Pythonは使わない。GPU（Metal）を優先し、GPUでモデルを読み込めない場合や推論に失敗した場合はCPUで計算する。推論は音声コールバックとは別のスレッドで行う。アプリはモデルを自動で取得せず、ローカルに置いたモデルファイルだけを読み込む。

## モデルの配置

EmbeddingGemma 2は、[Googleのmodel card](https://ai.google.dev/gemma/docs/embeddinggemma/model_card_2)に記載されたApache 2.0で提供される。Float DAWが使うrevisionは`914f7f89142e33e77833254d9c9b90c3cef7303b`である。

アプリは、Hugging Faceのキャッシュにあるこのrevisionのsnapshotを自動で見つける。探す場所は、`HF_HUB_CACHE`、`HF_HOME/hub`、`~/.cache/huggingface/hub`の順である。キャッシュへ取得するには、Hugging Faceにログインしてモデルの利用条件に同意した状態で、次のコマンドを実行する。

    hf download google/embeddinggemma-2 --revision 914f7f89142e33e77833254d9c9b90c3cef7303b

キャッシュ以外の場所に置く場合は、`config.json`、`model.safetensors`、`tokenizer.json`、`config_sentence_transformers.json`、`processor_config.json`を含むディレクトリを、次の設定ファイルの`model_dir`に指定する。

    ~/Library/Application Support/com.floatdaw.desktop/sound-library/embedding-runtime.json

設定ファイルの例を示す。どの項目も省略できる。

    {
      "model_dir": "/Volumes/Models/embeddinggemma-2",
      "device": "auto",
      "model_id": "google/embeddinggemma-2",
      "revision": "914f7f89142e33e77833254d9c9b90c3cef7303b"
    }

`model_dir`は絶対パスで書く。`device`は`auto`（GPU、使えなければCPU）か`cpu`である。設定値よりも環境変数`FLOAT_EMBEDDING_MODEL_DIR`、`FLOAT_EMBEDDING_DEVICE`、`FLOAT_EMBEDDINGGEMMA_MODEL`、`FLOAT_EMBEDDINGGEMMA_REVISION`を優先する。以前のPython版の設定にあった`python`と`timeout_seconds`は読み込めるが、使わない。headless runtimeで`FLOAT_CONFIG_DIR`に別の場所を指定した場合は、その場所の`sound-library`に同じファイルを置く。

## 動作

モデルは最初の要求で読み込み、2分間使われなければメモリから解放する。f32で読み込み、画像側のtowerは読み込まないため、使用メモリは約2.3 GBである。推論は同時に1件ずつ行い、検索語の推論は索引作成の次のバッチより先に処理する。モデルファイルがない場合は`not_available`を返し、ネットワークへ接続しない。

M4 Maxでの測定値を表1に示す。ベクトルは、Python版（sentence-transformers）で計算したものとcos類似度0.9999以上で一致する。

表1　1ファイルあたりの推論時間（2〜30秒のループ24件）

| デバイス | 推論時間 | モデルの読み込み |
| --- | --- | --- |
| GPU（Metal） | 約80 ms | 約0.8秒 |
| CPU | 約470〜790 ms | 約0.5秒 |

ビルドにはRust 1.97以降が必要である（candle 0.11がaarch64のf16 NEON命令を使うため）。
