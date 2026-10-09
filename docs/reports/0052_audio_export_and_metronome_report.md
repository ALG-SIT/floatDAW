# オーディオ書き出しとメトロノーム機能の実装報告

## 1. 実装の概要

オーディオの書き出し（ミックスダウンとステム）と、メトロノームの機能を実装した。バックエンドでは、正確な音声処理と RT 安全性（メモリ確保なし）を保証する。Tauri のコマンドと、フロントエンド（React / TypeScript）の UI を接続した。

---

## 2. 設計と実装

### A. メトロノームの RT 安全性

- **クリック音のバッファを事前に生成する**：テンポマップ、拍子、サンプルレートに対応したクリック音のバッファを、非リアルタイムのスレッドでコンパイル時に生成し、`CompiledGraph` に保持する。強拍は 1000 Hz、弱拍は 500 Hz。いずれも 50 ms で、線形に減衰する。
- **拍の境界を正確に検出する**：ブロック内のサンプル範囲に対応する拍の境界を、テンポマップ（`tempo_map.sample_to_beat`）を使って算出する。
- **メモリ確保のない合成**：再生中のクリックの状態は、固定長の配列 `[ActiveClick; 4]` で管理する。リアルタイムのスレッド内で、メモリの確保やスレッドのロックを使わずに、出力バッファへミックスする。

### B. オーディオ書き出し（ミックスダウンとステム）

- **非同期の処理**：書き出しを開始すると、リアルタイム再生を `transport.stop()` で停止する。そのうえで別のスレッドを立ち上げ、非同期でレンダリングする。これにより、オーディオサービスのスレッドがブロックされない。
- **ディザリング**：16 bit の WAV 書き出しでは、決定論的な TPDF（三角確率密度関数）のノイズ生成器を使ってディザを適用する。24 bit と 32 bit float の書き出しは、元の精度を保つ。
- **ステムの書き出し**：プロジェクトを複製し、`tracks_mut()` を使って対象のトラックだけを `set_solo(true)` に設定する。そのソロの graph を作り、コンパイルしてレンダリングする。
- **進捗の通知**：レンダリングの進行に合わせて、`float://export-progress` イベントを Tauri 経由でフロントエンドへ送る。

### C. Tauri とフロントエンドの接続、権限（ACL）

- **Tauri のコマンド**：`set_metronome` と `export_audio` を追加した。`DesktopFacade` を通して `EngineService` の機能を公開する。
- **ACL の設定**：Tauri v2 の権限管理に従い、`capabilities/main.json` と `permissions/desktop-commands.toml` に `allow-set-metronome` と `allow-export-audio` を登録した。登録がないと、権限拒否（Permission Denied）になる。
- **UI のコンポーネントと操作**
  - ツールバーに、メトロノームのオン / オフのトグルボタンと、音量のスライダーを置いた。
  - 「Export Audio」のダイアログを実装した。出力先のパス（`tauri-plugin-dialog` のネイティブの保存ダイアログを呼び出す）、サンプルレート、ビット深度、書き出しの範囲、ステムの書き出しのチェックボックスを設定できる。
  - 書き出し中は、進捗バーと、現在レンダリングしているトラックの名前を表示する。完了とエラーも表示する。

---

## 3. 検証の結果

### A. 単体テストと統合テスト

`crates/float-engine/tests/export_and_metronome_tests.rs` を新規に作成し、次の項目を検証した。

1. **ミックスダウンの WAV**
   - 生成された WAV ファイルのヘッダー（spec、サンプルレート、ビット深度）が正しい。
   - ディザ後のサンプルデータが、オフラインのレンダリング結果（`render_current`）と、許容誤差（16 bit の精度で約 ±2.0 LSB 以内）の範囲で一致する。
2. **ステムの WAV**
   - 個々のトラックについて、個別の WAV ファイルが生成される。意図したとおりのソロのレンダリング結果と一致する。
3. **メトロノームの正確さと RT 安全性**
   - 小節の頭（ダウンビート）で、規定の周波数のサイン波が正しく発火する。
   - `assert_no_alloc::assert_no_alloc` マクロを使い、`RtProcessor::process` の実行中にヒープの割り当てが起きないことを検証する。

**テストの実行結果**：

```bash
$ cargo test --test export_and_metronome_tests
running 2 tests
test test_metronome_rendering ... ok
test test_audio_export_mixdown_and_stems ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.11s
```

### B. フロントエンドのテスト

型の整合性を含む、フロントエンド（TypeScript / React）の単体テストを実行した。

**テストの実行結果**：

```bash
$ npm run test
Test Files  10 passed (10)
     Tests  37 passed (37)
  Duration  179ms
```

### C. 静的解析とフォーマット

`cargo clippy` の警告は0件である。`cargo fmt` でコードを整形した。

---

## 4. 変更箇所

- **float-core**（`crates/float-core/src/`）
  - `project.rs`：`tracks_mut`、`set_mute`、`set_solo` を公開し、ドキュメントを加えた。
- **float-media**（`crates/float-media/src/`）
  - `lib.rs`：`resample_interleaved` を公開し、`export_audio_to_wav` を加えた。
- **float-engine**（`crates/float-engine/src/`）
  - `graph.rs`：テンポマップに応じたクリック音のバッファを事前に生成する処理を加えた。
  - `transport.rs`：メトロノームの有効フラグと音量を、アトミックな共有フィールドとして持つ。getter と setter を加えた。
  - `runtime.rs`：リアルタイムのスレッドで、メモリ確保なしにクリック音をミックスする処理を加えた。
  - `service.rs`：`ExportConfig` と `ExportProgress` の定義と、非同期の書き出し処理を加えた。
  - `tests/export_and_metronome_tests.rs`：新規追加（動作の検証と、メモリ確保がゼロであることの検証）。
- **float-desktop**（`apps/desktop/src-tauri/src/`）
  - `facade.rs`：`DesktopFacade` に `set_metronome` と `export_audio` を実装した。
  - `commands.rs`：`#[tauri::command]` として Tauri の API を公開した。
  - `lib.rs`：Tauri のコマンドを登録した。
  - `capabilities/main.json`：権限を追加した。
  - `permissions/desktop-commands.toml`：権限の定義を追加した。
- **フロントエンド**（`apps/desktop/src/`）
  - `types.ts`：`ExportConfig` と `ExportProgress` を追加し、`TransportView` にメトロノームの情報を加えた。
  - `state.test.ts`：モックオブジェクトの型の整合性を修正した。
  - `App.tsx`：ツールバーにメトロノームと書き出しのボタンを加え、書き出しの進捗ダイアログを実装した。
  - `styles.css`：書き出しのモーダルのスタイルを加えた。
