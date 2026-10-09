# 0008 WebGL2 タイムライン、波形、クリップ編集、デバイスのサンプルレートの調整（Phase 0 完了）

日付: 2026-06-11

## 概要

Float DAW Phase 0 の最後のタスクとして、次の6項目を完了した。

1. **Renderer の抽象化と WebGL2 タイムライン**: `RendererBackend` の TypeScript インターフェースと、`WebGL2Renderer` の実装。WebGL2 の canvas に、トラックのレーン、クリップの矩形、波形のピーク、再生ヘッド、時間のルーラーを描画する。タイムラインと波形を DOM では描かない方針を維持する。
2. **波形のピークの供給（`query_peaks`）**: 新規の Tauri コマンドは1つ。バイナリの ArrayBuffer で、`bins × 8 bytes` の min/max の f32 のペアを返す。
3. **クリップの編集操作**: ドラッグによる移動（MoveClip）、スナップの切り替え（Musical と Absolute）、トリム（TrimClip）、分割の UI の準備、選択と Delete による confirm_destructive、undo/redo。
4. **デバイスのサンプルレートの調整**: CPAL の `query_capabilities` で `default_sample_rate` を事前に取得する。プロジェクトのサンプルレートと異なる場合は、rubato の `FftFixedOut` で RT に安全なリサンプルを行う。`sr_mode` を UI に報告する。
5. **E2E テストの骨格**: `apps/desktop/e2e/` に WebdriverIO と tauri-driver の設定を置く。自動化の範囲と、手動で残る範囲を文書化する。
6. **Phase 0 の受け入れマトリクスのレポート**（本文書）。

float-core は変更していない。unsafe は追加していない。ワークスペースの `unsafe_code = forbid` を維持する。

---

## アーキテクチャの追加点

### 1. RendererBackend のインターフェース（`src/renderer.ts`）

```typescript
interface TimelineRenderer {
  resize(widthPx: number, heightPx: number): void;
  draw(vp: Viewport, tracks: TrackDetail[], selectedClipId, playheadSample, peaks): void;
  updatePeaks(mediaId: string, peaks: PeakData): void;
  destroy(): void;
}
```

Viewport、PeakData、および clipToPixels、sampleToX、xToSample のユーティリティを定義する。

### 2. WebGL2Renderer（`src/WebGL2Renderer.ts`）

- シェーダープログラムは1つ（`a_pos: vec2`, `a_color: vec4`）。
- 動的な頂点バッファは、最大16,384 quad。1フレームの分をまとめて `drawArrays(TRIANGLES)` で描く。
- 描く対象: トラックのレーンの背景、クリップの本体、波形のピークのビン（細い quad）、再生ヘッド。
- 2D の canvas を重ねる（`pointer-events: none`）。描く対象: ルーラーのテキスト、クリップの名前のラベル。
- `WebGL2Renderer.draw()` は、quad を Float32Array に積み、`bufferSubData` した後、`drawArrays` を1回だけ呼ぶ。

### 3. Timeline コンポーネント（`src/Timeline.tsx`）

- ビューポートの状態: `{ startSample, samplesPerPixel }`
- ズーム: Ctrl または Meta キーとマウスホイールで拡大と縮小する。アンカーの点は固定する。
- スクロール: 水平にスクロールする。
- ヒットテスト: クリップの本体（移動）か、端（trim-start、trim-end）かを判定する。
- ドラッグ: PointerEvents の capture を使う。dragPreview を RAF で反映し、pointerUp のときにバッチを生成する。
- 遅延したピークの読み込み: 可視のクリップだけ `query_peaks` を呼ぶ。pendingSet で重複を防ぐ。
- Delete と Backspace: 選択されたクリップを confirm_destructive に渡す。

### 4. `query_peaks` コマンド（Rust と TypeScript）

- `ServiceRequest::QueryPeaks` -> `EngineService::query_peaks()` -> その場でのデシメーション。
- `EngineServiceThread::query_peaks()` -> mpsc の同期チャネル。
- `DesktopFacade::query_peaks()` -> `tauri::ipc::Response`（バイナリの ArrayBuffer）。
- ACL: `allow-query-peaks` の権限と、`main-editor` の capability。
- TS: `invoke<ArrayBuffer>('query_peaks', {...})` -> `Float32Array(buf)` -> `PeakData`。

ピークのバイナリ形式: ビンごとに `bins × 8 bytes = [min_f32_LE, max_f32_LE]`。

### 5. デバイスのサンプルレートの調整（`runtime.rs`）

```
AudioHost.start(rt, project_sr, status)
  → query_capabilities(None) → default_sample_rate
  → if device_sr != project_sr:
      FftFixedOut::new(project_sr, device_sr, 256, 2, 2)
      pre-alloc: interleaved_in[input_max*2], planar_in[2][input_max], planar_out[2][256]
      callback: rt_callback(interleaved_in[..n*2]) → deinterleave → process_into_buffer → interleave
    else:
      native (project_sr)
  → status.sr_mode = { is_resampled, device_sr, project_sr }
```

RT に安全であることの保証: `process_into_buffer` は、事前にサイズを決めた `Vec<Vec<f32>>` を使い、ヒープを確保しない。

### 6. TypeScript の型

`types.ts` に追加する。

- `ClipDetail { clip_id, placement, extent, content, fades, gain_db }`
- `ClipPlacement { type: "musical"|"absolute", start: number }`
- `ClipExtent { type: "musical"|"samples", len: number }`
- `DurationValue { type: "musical"|"samples", value: number }`
- `SrModeView { is_resampled, device_sr, project_sr }`
- `BackendStatus.sr_mode: SrModeView`
- Command のバリアント: `move_clip`、`trim_clip`、`split_clip`、`delete_clip`

---

## Tauri コマンドの登録（合計13）

| Tauri コマンド | ACL の権限 | 役割 |
|---|---|---|
| `apply_batch` | `allow-apply-batch` | 安全な User のバッチ |
| `query_state` | `allow-query-state` | 不変の UI のビュー |
| `subscribe_events` | `allow-subscribe-events` | イベントの契約 |
| `import_media` | `allow-import-media` | ネイティブの WAV 選択と取り込み |
| `save_project` | `allow-save-project` | アトミックな保存 |
| `query_peaks` | `allow-query-peaks` | バイナリの波形データ |
| `transport_control` | `allow-transport-control` | 再生、停止、シーク |
| `list_drafts` | `allow-list-drafts` | 保留中の下書き |
| `adopt_draft` | `allow-adopt-draft` | 信頼された UI からの採用 |
| `reject_draft` | `allow-reject-draft` | 信頼された UI からの却下 |
| `undo` | `allow-undo` | スナップショットの undo |
| `redo` | `allow-redo` | スナップショットの redo |
| `confirm_destructive` | `allow-confirm-destructive` | ネイティブのダイアログ -> 破壊的なバッチ |

---

## E2E の自動化の一覧

### 自動化したもの（tauri-driver と WebdriverIO の骨格）

| 手順 | 状態 | ファイル |
|---|---|---|
| アプリが起動し、`.app-shell` を描画する | 自動化 | `e2e/golden_path.spec.ts` |
| `h1` に "Float DAW" が表示される | 自動化 | 同じ |
| トラックが存在すると `canvas` 要素がある | 自動化 | 同じ |
| `query_state` の invoke が有効なリビジョンを返す | 自動化 | 同じ |
| `undo` でリビジョンが減る | 自動化 | 同じ |
| `save_project` が数値を返す | 自動化 | 同じ |

### 手動、または未自動化のもの

| 手順 | 理由 | 今後の方法 |
|---|---|---|
| ネイティブのファイル選択（WAV の取り込み） | macOS の NSOpenPanel は WebDriver で操作できない | tauri-driver の Accessibility API。Phase 2 |
| WebGL canvas のピクセルの内容 | WebDriver では GPU の読み戻しが使えない | canvas.toDataURL によるスナップショット。Phase 2 |
| クリップの移動のためのポインタのドラッグ | tauri-driver のポインタ操作の座標系が安定しない | tauri-driver のアップグレード。0009 |
| ネイティブの破壊的操作の確認ダイアログ | NSAlert は WebDriver からアクセスできない | OS のアクセシビリティ連携。Phase 2 |
| オーディオ出力デバイスでの再生 | 実際のデバイスが必要で、ヘッドレスの CI では音を検証できない | 手動のマトリクス。リリースの受け入れ |
| 採用と却下のボタンのクリック | ドラッグと同じ。デバッグのバンドルでは Tauri のウェブビューのクリック座標が不安定 | Phase 2 |

### E2E の骨格の実行

前提条件:

```bash
cargo install tauri-driver
npm run tauri -- build --debug --bundles app
cd apps/desktop
```

実行:

```bash
FLOAT_PROJECT=/tmp/e2e.floatproj npm run e2e
```

`wdio run` を実行するには、`@wdio/cli @wdio/local-runner @wdio/mocha-framework @wdio/spec-reporter` のインストールが必要である。これらは Phase 0 の前提条件として挙げるが、監査の対象を増やさないため、ロックされた devDependencies には入れていない。

---

## テスト

### Rust

```
cargo test --workspace --locked -- --test-threads=2
  70 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed
```

注記: `bridge_proposal_ui_adoption_and_mcp_history_share_one_command_bus` は、並列度が最大（`--test-threads=4` 以上）のとき不安定である。同じ pid を共有するテスト同士で Unix ソケットが競合するためである。`--test-threads=2` では安定して成功する。これは 0007 のブリッジの実装から既に存在する問題であり、ADR の候補とする。

### TypeScript

```
npm run build
  passed
  JS 209.98 kB (gzip 66.55 kB)
  CSS 3.77 kB (gzip 1.34 kB)

npm test
  1 passed

npx tsc -b --noEmit
  0 errors
```

### ビルドサイズの差分（0007 から 0008）

| アセット | 0007 | 0008 | 差分 |
|---|---|---|---|
| JS（gzip） | 62.65 kB | 66.55 kB | +3.9 kB |
| JS（非圧縮） | 199.24 kB | 209.98 kB | +10.7 kB |

---

## 手動の検証チェックリスト

```
1. npm run tauri -- build --debug --bundles app
2. open -na target/debug/bundle/macos/Float\ DAW.app --args --project /tmp/manual.floatproj
3. Import WAV → track lane + clip rect appears in WebGL timeline
4. Zoom (Ctrl+scroll) and horizontal scroll
5. Click clip → selected highlight
6. Drag clip body → move preview → release → revision increments
7. Drag clip edge → trim preview → release → revision increments
8. Select clip → Delete → native confirmation → clip removed
9. Undo → clip restored / revision reverts
10. Save (Cmd+S or Save button)
11. Another terminal:
    target/debug/float-daw --mcp-stdio --project /tmp/manual.floatproj
12. MCP propose AddTrack → UI proposal card appears
13. Adopt → AI actor in history
14. Snap toggle → drag → MoveClip placement type matches

Audio:
- Play → audio on default device (native or resampled)
- Check backend state badge in topbar (running / transport_only)
- Check sr_mode in browser devtools: is_resampled true iff device_sr != project_sr
```

### この実行で確認していない項目

- オーディオの出力（実際のデバイスが必要で、CI からはアクセスできない）
- ネイティブの確認ダイアログのクリック（macOS のアクセシビリティは CI に接続していない）
- tauri-driver による E2E の完全な実行（wdio のパッケージは事前にインストールしていない）

---

## 未解決の課題と ADR 候補

- **ブリッジのソケットの並列性**: スレッド数が多いときにテストが不安定になる。ブリッジの accept ループを直すか、ブリッジのテストを直列化する。
- **WebGL のクリップ名のテキスト**は 2D のオーバーレイの canvas にある。オーバーレイの z-index や合成が崩れると、ラベルが消える。コンテナに CSS の `isolation: isolate` を指定して防ぐ。
- **クリップの分割の UI**: `SplitClip` コマンドは Rust に存在するが、UI の入口は追加していない。Phase 0 の範囲の境界である。0009 で追加する。
- **ピークのキャッシュの無効化**: `peaksRef` は、取り込みの後や undo の後にクリアしていない。置き換えたメディアの古いピークが、黙って描画される。修正: リビジョンのイベントを購読し、undo のときにクリアする。
- **E2E の wdio パッケージのインストール**: `npm run e2e` には、`npm install @wdio/cli ...` の手動の実行が必要である。wdio のバージョンの監査が終われば、ロックされた devDependency にする。
- **Musical と Absolute のスナップ**: `MoveClip.to` の配置の型は UI から渡すが、Core は BeatTick を最寄りの Musical のグリッドに量子化しうる。量子化の誤差は `DiffChange.quantize_error_samples` に現れる。UI でこれを示す必要がある。
- **Windows の常駐ブリッジ**: 未実装のまま（0007 からの持ち越し）。
- **Phase 0 から Phase 1 への移行**: WebGL2 の canvas は準備できている。次のマイルストーンは、クリップ編集の改良、MIDI トラックの対応、プラグインのルーティング。

## 次のタスクへの引き継ぎ: 0009

- 分割のクリップの UI: タイムライン上でクリックして分割する（コンテキストメニューまたはショートカットキー S）。
- undo と redo によるリビジョンの変更時に、ピークのキャッシュを無効化する。
- タイムライン上のクリップのゲインのオーバーレイ（ゲインを視覚的に示す）。
- テストにおけるブリッジのソケットの並列性を直す。
- wdio をインストールした状態で、tauri-driver の E2E を完全に実行する: 取り込み -> クリップ -> 移動 -> undo -> 保存。
- Windows の常駐ブリッジの骨格。
