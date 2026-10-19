# ADR-0114: 音声書き出しをFFmpegなしで行う

- Status: Accepted
- Date: 2026-10-19

## 背景

本アプリは、FLAC、MP3、M4A、AACの書き出しのために、FFmpeg 9.0.2とLAME 3.100をソースからビルドして同梱していた。FFmpegは別プロセスとして起動し、32 bit floatのPCMを標準入力で渡していた。

同梱するFFmpegは2.4 MBで、配布アプリの大きさにはほとんど影響しない。負担は配布の手順にある。FFmpegのソースの取得と署名の照合、configure、WindowsのMinGWによるクロスビルド、ビルド設定とライセンス資料の同梱を、梱包のたびに行う必要があった。

他のDAWでは、MP3の書き出しにLAMEだけを同梱するものが多い（REAPER、FL Studio、Audacity）。FFmpegを使う例はArdourに限られる。

## 決定

書き出しの形式と実装を次のとおりにする。FFmpegは同梱しない。

| 形式 | 実装 | ビット深度 | サンプルレート |
| --- | --- | --- | --- |
| WAV | `hound` | 16 / 24 / 32 bit float | 制限なし |
| FLAC | `flacenc`（Rust） | 16 / 24 bit | 制限なし |
| MP3 | LAMEを組み込んだ別プロセス`float-mp3-encoder` | 対象外（CBR 320 kbps） | 48 kHz以下 |
| M4A | ALAC（`float-alac`と自前のMP4コンテナ） | 16 / 24 bit（モノラルとステレオ） | 384 kHz以下 |

AACの書き出しは廃止する。拡張子`.aac`の書き出しは受け付けず、`.m4a`は常にALACで書き出す。AACの読み込みは残すので、既存の`.m4a`と`.aac`は引き続き読み込める。

### FLAC

`flacenc`の`encode_fixed_size_frame`で4096フレームごとにエンコードし、そのまま一時ファイルへ書く。STREAMINFOの総サンプル数、最小と最大のフレームの大きさ、MD5は、最後にファイルの先頭へ書き戻す。書き出しの長さによらず、メモリ使用量は一定である。

### M4A（ALAC）

`alac-encoder` 0.3.0（Apple公式のALACライブラリのRust移植、MIT OR Apache-2.0）は16 bitの入力しか受け付けず、入力のバイト列を`unsafe`で整列を確かめずに読み替える。そこで、このクレートの符号化部分を`crates/float-alac`へ取り込み、入力を`i32`のスライスにして`unsafe`を除き、24 bitに対応させた。

3チャンネル以上のALACには、チャンネル配置の情報とApple独自のチャンネル順への並べ替えが必要になる。本アプリの書き出しはモノラルとステレオなので、M4Aは1〜2チャンネルに限る。上流のライセンス文（MIT、Apache-2.0）は配布アプリの`third-party/alac/`に同梱する。

MP4コンテナは`float-media`で書く。音声データを`mdat`へ流し込み、最後に`moov`を付け足す。ALACには符号化による先頭の遅れがないので、edit listは書かない。

### MP3

LAMEはLGPLなので、本体へ静的リンクすると、利用者が改変したLAMEで本体を再リンクできるようにする必要がある。そこで、LAMEを組み込んだ小さな実行ファイル`float-mp3-encoder`を作り、今のFFmpegと同じく別プロセスとして起動する。このクレートはLGPL-2.1-or-laterとし、LAME 3.100のエンコーダー部分のソースをクレート内に置いて`cc`でビルドする。配布アプリには、ソースとライセンスを`third-party/lame/`として同梱する。

`mp3lame-sys`と`mp3lame-encoder`は使わない。どちらもLGPL-3.0で、Unixではautotoolsを要求する。本アプリはLGPL-3.0の部品を避けてきた（FFmpegも`--disable-version3`でビルドしていた）。

MP3はCBR 320 kbpsで書く。ファイルの先頭にはLAMEタグを置き、エンコーダーの遅れと終端の詰め物の長さを記録する。読み込み側はsymphoniaのgapless処理でこれを取り除く。

### 実行ファイルの探し方

`float-mp3-encoder`は、`float-plugin-host`と同じく本体と同じディレクトリに置く。製品版はPATHや環境変数から探さない。debug版は、同梱ファイルがない場合に限り、cargoの出力先（本体と同じディレクトリ）と`FLOAT_MP3_ENCODER_PATH`を使う。

### ファクトリーデモ

[ADR-0099](0099-factory-demo-manifests.md)のデモは、AACのステムを同梱している。既存のステムはそのまま残す。新しく作るデモと作り直すデモのステムはMP3（320 kbps）にする。

## 却下した案

| 案 | 却下した理由 |
| --- | --- |
| AACをOSのエンコーダー（AudioToolbox、Media Foundation）で書く | Windowsは192 kbpsと44.1 / 48 kHzが上限で、Linuxでは書けない。OSごとに出力が変わる |
| AACをlibfdk-aacで書く | ライセンスが独自で、特許の許諾を含まない |
| FFmpegをAAC専用に絞って残す | FFmpegのビルドと資料の同梱が残る |
| LAMEを共有ライブラリにして本体から読み込む | `unsafe_code = "forbid"`の本体へ動的読み込みとFFIを持ち込むことになる。別プロセスなら`unsafe`は`float-mp3-encoder`の中に閉じる |
| `alac-encoder`をそのまま使う | 24 bitに対応しない。入力の読み替えに未定義動作の余地がある |

## 結果

- 梱包からFFmpegのソース取得、configure、MinGWによるクロスビルドがなくなる。全エンコーダーがcargoでビルドされる。
- `.aac`への書き出しと、AACの`.m4a`の書き出しはできなくなる。Partnerや外部Agentが`.aac`を指定すると、対応形式を示すエラーになる。
- M4Aは可逆圧縮になり、ファイルはAACより大きくなる。
- 同梱するのは`float-mp3-encoder`とLAMEのソース、ライセンス、ALACエンコーダーのライセンス文である。About画面の謝辞はLAMEとALACエンコーダーを挙げる。

## 検証

- 各形式の書き出しを、symphoniaで読み戻して確かめる。FLACとALACは、量子化した後のPCMと全サンプルが一致すること、MP3は長さが入力と一致し、peakとRMSが入力に近いことを確かめる。
- `scripts/verify_installed_headless.py`で、配布アプリからFLAC、MP3、M4Aを書き出し、別のプロジェクトへ読み戻す。
