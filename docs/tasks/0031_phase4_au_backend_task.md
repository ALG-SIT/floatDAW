# タスク0031: Phase 4 AU(Audio Unit)バックエンド(macOS)

担当: **Codex**(macOS システムフレームワーク ABI・sandbox 規律が核)。設計書 v3 §9「AU は Phase 4(macOS のみ)。`BackendKind::Au` は最初から型に存在」/ PluginBackend 抽象。前提: 既存 `crates/float-plugin`(PluginBackend 抽象 + backend_kind)、`crates/float-plugin-sandbox`(子プロセス隔離)、`crates/float-vst3`(FFI パターンの参考)。

## 0. スコープと境界(厳守)

macOS の Audio Unit(AUv2/AudioComponent)をホストする**バックエンドを PluginBackend 抽象に載せる**。変更してよい crate: 新規 `crates/float-au`(AU FFI + backend)、`crates/float-plugin`(`BackendKind::Au` の登録・ディスパッチ)、必要なら `crates/float-plugin-sandbox`(AU 子プロセスホスト)。**`crates/float-engine` RT callback/graph・`crates/float-ml`・`apps/ml-worker`・`crates/float-tools` 意味層・`apps/desktop` には触れない**(0032 が並行で core/engine/desktop を触る)。

**核(必達):**
1. **AU コンポーネント発見(scan)**: `AudioComponentFindNext` 等でシステムの AU(kAudioUnitType_Effect 中心)を列挙し、descriptor(type/subtype/manufacturer/name)を返す。
2. **instantiate + 基本レンダ**: AU を生成・初期化し、`AudioUnitRender`(または AUv3 経路)でオフライン/ブロックレンダを通す(sine 等の合成信号でラウンドトリップ検証)。外部 AU コードは既存方針どおり**子プロセスで実行**(sandbox)。
3. **PluginBackend 統合**: `BackendKind::Au` として既存抽象に載せ、instantiate 失敗の構造化エラー・パラメータ列挙を最低限提供。

## 1. 現実的な割り切り(honest partial 可)

- 完全な AUv3(AVAudioUnit / app-extension)対応や GUI は対象外。AUv2 AudioComponent の effect ホストを核とする。
- 実 AU が CI/環境で見つからない場合、システム内蔵 AU(例: Apple 製の AULowpass 等の kAudioUnitType_Effect)で検証。見つからない環境では発見数0でも壊れないこと(degrade)。テストは「発見経路が動く」ことと、内蔵 AU があれば render まで、を検証。到達しない部分は報告書に正直に明記。
- FFI は `objc`/`core-foundation`/`coreaudio-sys` 等のクレート利用可(web 調査可)。`unsafe` は FFI 境界に限定し、float-vst3 の既存パターンに倣う。**注意: system framework(AudioToolbox/AudioUnit/CoreAudio)は worktree でも利用可能なので、API 誤用は必ずビルドで顕在化させること。**

## 2. 不変制約

- 変更範囲: float-au(新規)/ float-plugin / float-plugin-sandbox のみ。engine/ml/tools/desktop 非変更。
- RT 聖域: 外部 AU は子プロセスのみ。ホスト RT callback を変更しない。allocation-gated を壊さない(engine 非変更で維持)。
- workspace lint 尊重。`cargo fmt`/`clippy --workspace --all-targets -- -D warnings` 通過。
- ルート `Cargo.toml` に新 crate member 追加。

## 3. 成果物

- `crates/float-au`(+ plugin/sandbox 配線)。テスト: AU 発見経路 / (内蔵 AU があれば)instantiate+render / 構造化エラー / degrade(AU 不在)。
- 報告書 `docs/reports/0031_phase4_au_backend.md`(ステータス・受け入れマトリクス・テスト名・検証結果・未達正直列挙・引き継ぎ)。
- 必要なら ADR(AU バックエンド境界 / sandbox での AU ホスト)。

## 4. 受け入れ条件(テスト名付き)

1. AU コンポーネント発見が動く(descriptor 列挙)。
2. (内蔵 AU があれば)instantiate + block render ラウンドトリップ。無い環境では degrade で壊れない。
3. `BackendKind::Au` が PluginBackend 抽象に載る。instantiate 失敗の構造化エラー。
4. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。
5. engine/ml/tools/desktop 未変更(`git status`)。allocation-gated 違反0維持。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。到達点と未達(AUv3/GUI/実 AU 検証範囲)を正直に。引き継ぎ。

作業完了後コミットしないこと。報告書必須。web 調査可(AudioComponent / AudioUnitRender / coreaudio-sys)。
