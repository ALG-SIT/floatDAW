# 0079 Audio import and waveform latency

## 目的

オーディオファイル追加時にUIが長時間待たされる問題を計測で特定し、最初のクリップ表示・再生可能化・波形表示までの体感待ち時間を短縮する。

## 設計境界

- RT callbackでdecode、ファイルI/O、allocation、lock待ちを行わない。
- 再生は既存proxy/CAS/MediaImportService契約を守る。元音源だけを直接デコードし続ける迂回経路を作らない。
- メディアのproject state追加はCommand/既存facade transaction経路を維持し、失敗やキャンセルで半端なMediaAsset/Clipを残さない。
- 波形は既存peak pyramidとWebGLの可視範囲集約を活用し、DOM波形へ戻さない。
- 速度改善はベンチマークと段階別計測（選択→応答、decode/proxy、peak生成、project commit、初回描画）で示す。
- 同一content hashの再読込では既存proxy/peakを安全に再利用する。

## 必須調査

- `import_media_new_track` / `import_media_to_track` から `float-media` のdecode、proxy、peak pyramid保存、Tauri応答、frontend refreshまでをトレースする。
- 長尺WAV、圧縮音源、複数ファイル、既存キャッシュあり／なしを分ける。
- 既存の0044/0045波形修正を読み、同じ問題を再導入しない。

## 受け入れ条件

1. import中もUIが操作可能で、ファイル単位の進捗・失敗・キャンセル可能性が分かる。少なくともメインスレッド／WebViewを長時間ブロックしない。
2. decode/proxy生成とpeak生成が直列で不要に待ち合っている場合は、安全なバックグラウンド／段階公開へ変更する。波形が後から届く場合もclip位置や長さが揺れない。
3. 可視領域の低解像度波形を優先し、高解像度peakは段階的に利用できる。キャッシュ済み再読込は再生成しない。
4. 30秒・5分程度のfixtureで段階別レイテンシを記録し、変更前後を報告する。環境差があるため絶対値だけでなく処理量とキャッシュヒットの証拠を残す。
5. import失敗・キャンセル・アプリ終了・project save/reopenで整合性を壊さない。

## 検証

- `cargo test -p float-media`
- desktop facade/import関連Rustテスト
- `cd apps/desktop && npm test && npx tsc -b && npm run build`
- 追加したベンチ／計測テスト

## Partial = Failure

スピナーだけ追加して処理時間やUIブロックを変えない、peak解像度を一律に落とす、またはキャッシュを無効化して見かけの初回だけ速くするのは未完了。

## 成果物

- コード・テスト・計測結果
- `docs/reports/0079_audio_import_and_waveform_latency_report.md`

