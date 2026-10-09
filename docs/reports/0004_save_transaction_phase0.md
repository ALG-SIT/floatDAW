# Save Transaction Phase 0 と同一バッチ内の依存関係レポート

- 日付: 2026-06-11
- 範囲: ADR-0003、`float-core` の依存関係のあるバッチ、`float-persist` の Phase 0 の保存と読み込み

対象の実装コミット: `3385119c330598b0dcd5011d3c91e2f620ee5e26`。

## ADR-0003 と依存関係のあるバッチ

[`ADR-0003`](../adr/0003-intra-batch-dependency-validation.md) を採用した。

トランザクションの各段階の責務は次のとおり。

1. `validate_all`: 空でないラベル、コマンド単体の構造的な妥当性、利用可否を確かめる。
2. `dry_run_apply`: 各コマンドについて、それより前のすべてのコマンドを適用した下書きに対して、参照と状態に依存する制約を検証し、そのうえで適用する。
3. 差分の再生、権限の確認、アトミックなコミットは変更しない。

`CommandImpl::validate` は、渡された `Project` に対して完全な検証を行う。より狭い構造的な検証器を使うのは CommandBus の第1段階だけである。

受け入れテスト:

| ケース | 結果 |
|---|---|
| 新しいトラックを対象とする `AddTrack` の後の `AddClip` | 1つのバッチとしてコミットされる |
| 依存するバッチの後の undo | トラックとクリップが1回の undo で両方とも削除される |
| 別の存在しないトラックを対象とする `AddTrack` の後の `AddClip` | `TrackNotFound` |
| 依存するバッチの失敗 | 失敗の前後で `CommandBus` が完全に一致する |
| 順次適用中の ID の重複による失敗 | 失敗の前後で `CommandBus` が完全に一致する |

`float-core` の結果: 28 件成功、0 件失敗。

## プロジェクトの JSON スキーマ

`float-persist::ProjectEnvelope` が安定したスキーマを持つ。`Project` と、Arc を使う集約は、値のベクタにコピーする。読み込みでは、検証付きのコアのコンストラクタを通して、Arc の所有権を新しく組み立てる。

ルートのフィールド:

| フィールド | 意味 |
|---|---|
| `schema_version` | `1` に固定 |
| `app_version` | 書き込んだアプリケーションのバージョン |
| `project_id` | 安定した UUID |
| `sample_rate` | プロジェクトのサンプルレート |
| `tempo_map` | 起点を持つテンポのセグメント |
| `time_signature` | 分子と分母 |
| `tracks` | トラック、クリップ、ミックスの状態、エフェクトとオートメーションのプレースホルダ |
| `mixer` | マスタートラックのルーティング |
| `pool` | `storage_mode` を含むメディアの記録 |
| `project_revision` | コミット済みの CommandBus のリビジョン |

履歴とコマンドはシリアライズしない。`history.jsonl` は Phase 1 に残す。

例:

```json
{
  "schema_version": 1,
  "app_version": "0.1.0",
  "project_id": "00000000-0000-0000-0000-000000000007",
  "sample_rate": 48000,
  "tempo_map": {
    "sample_rate": 48000,
    "segments": [
      {
        "start_beat": 0,
        "start_sample": 0,
        "bpm": 120.0,
        "curve": "constant"
      }
    ]
  },
  "time_signature": {
    "numerator": 4,
    "denominator": 4
  },
  "tracks": [
    {
      "id": "00000000-0000-0000-0000-000000000007",
      "kind": "audio",
      "name": "Voice",
      "clips": [],
      "chain": [],
      "automation": [],
      "volume": 0.0,
      "pan": 0.0,
      "mute": false,
      "solo": false
    }
  ],
  "mixer": {
    "master_track": null
  },
  "pool": [],
  "project_revision": 1
}
```

本番の `serde_json` の依存関係は `float_roundtrip` を有効にする。これは `schema.rs` に記載している。BPM、ゲイン、パン、ストレッチ率の f64 の値は、最下位ビットを変えずにラウンドトリップする。永続化のテストは、人が読みやすい小数に限らず、これらの値を生成して検証する。

## 保存のトランザクション

公開のエントリポイント:

```text
save_project(project_dir, project, revision, app_version)
```

実装した手順:

1. `project.json` をエンコードし、そのバイト列の BLAKE3 ハッシュを計算する。
2. `project.json.tmp` を書き込み、fsync する。
3. 現在の `project.json` が存在するなら、一時的なバックアップとしてコピーして fsync し、`project.json.bak` をアトミックに公開する。
4. `project.json` をアトミックに置き換え、POSIX では親ディレクトリを fsync する。
5. `manifests/current.json.tmp` を書き込み、fsync する。
6. `manifests/current.json` をアトミックに置き換え、POSIX では親を fsync する。

POSIX では、現在のファイルを置き換える前にバックアップを公開する。置き換えた後は古い inode を名前で指せなくなるためである。この順序により、どのクラッシュの時点でも必要な前世代が残る。新しい現在のファイルとマニフェストが揃うまで、現在のマニフェストは古い現在のファイルを指し続ける。

マニフェストは次の内容を持つ。

```json
{
  "project_json_hash": "<64 lowercase BLAKE3 hex characters>",
  "project_revision": 1,
  "schema_version": 1
}
```

`staging/`、自動保存、復旧用のストレージ、GC、正常終了のマーカー、ディレクトリの予約は追加していない。

## 読み込みの規則

公開のエントリポイント:

```text
load_project(project_dir) -> LoadOutcome
```

`LoadOutcome` は必ず `LoadDecision` を公開する。

- `UseCurrent`
- `UseProjectBak { reason }`
- `EnterRecovery { reason }`

現在のファイルを選ぶのは、次のすべてを満たす場合だけである。マニフェストの解析が成功する。スキーマが対応している。プロジェクトのハッシュが完全に一致する。プロジェクトの JSON が解析でき、コアの検証を通る。リビジョンとスキーマのメタデータが一致する。

バックアップを選ぶときは、現在のマニフェストと一致することを要求しない。Phase 0 には、信頼できる独立したバックアップ用のマニフェストがない。そのため、バックアップの整合性は、JSON の解析とコアの検証が完全に成功することを意味する。両方の候補が失敗した場合は、プロジェクトを返さない。

スキーマのバージョンが一致しない場合は `EnterRecovery::SchemaMismatch` を返す。Phase 0 には移行の連鎖はない。

## クラッシュのシミュレーション

すべてのケースで一時ディレクトリを使い、ファイルの状態を明示的に操作する。

| シミュレートした状態 | 期待される判断 | 結果 |
|---|---|---|
| プロジェクトが完全で、マニフェストも一致する | `UseCurrent` | 成功 |
| `project.json.tmp` だけがあり、現在のファイル、マニフェスト、bak はない | `EnterRecovery(ManifestMissing, BackupMissing)` | 成功 |
| `project.json` が壊れていて、前世代のバックアップは有効 | `UseProjectBak(ProjectHashMismatch)` | 成功 |
| 新しい現在のファイルと古いマニフェスト | `UseProjectBak(ProjectHashMismatch)` | 成功 |
| マニフェストが壊れていて、前世代のバックアップは有効 | `UseProjectBak(ManifestInvalid)` | 成功 |
| ハッシュが一致せず、バックアップもない | `EnterRecovery(NoValidProject)` | 成功 |
| 未対応のマニフェストのスキーマ | `EnterRecovery(SchemaMismatch)` | 成功 |

バックアップの世代のテストでは、世代1と世代2を保存し、現在のファイルを壊す。そのうえで、選ばれたバックアップがリビジョンを含めて世代1と一致することを確かめる。

## OS の境界

OS ごとの置き換えの動作はすべて次のファイルに分離している。

```text
crates/float-persist/src/platform.rs
```

| プラットフォーム | 実装 |
|---|---|
| macOS／POSIX | 同じボリューム内での `std::fs::rename`、その後に親ディレクトリの `fsync` |
| Windows、宛先が存在する | 先に `ReplaceFileW` |
| Windows、宛先が存在しない | `MoveFileExW(MOVEFILE_REPLACE_EXISTING \| MOVEFILE_WRITE_THROUGH)` |
| その他のターゲット | 親ディレクトリの fsync を行わない rename |

unsafe コードは Windows 専用の FFI の呼び出し2か所に限る。`ReplaceFileW` と `MoveFileExW` にそれぞれ1か所ずつである。ソースと宛先の UTF-16 バッファは不変で、NUL で終端し、呼び出しごとに存続する。テストした macOS の経路では、unsafe コードはコンパイルされない。

Windows の関数のシグネチャは `windows-sys 0.61.2` に対して確認した。`#[cfg(windows)]` の単体テストが、MoveFileEx のフォールバックのフラグを検証する。この環境には macOS 向けの Rust ターゲットしかインストールされていないため、Windows のコンパイルと実行時の動作は実行していない。共有違反と、ファイルシステムごとの置き換えの保証は、Windows の CI で扱う。

## テスト結果

永続化の検証範囲:

- プロパティテスト1件。64件のプロジェクトを生成する。
- 生成するすべてのプロジェクトは、次を含む。複数のトラック。両方の配置のバリアント。両方の長さのバリアント。フェードなし、および Linear と EqualPower のフェード。3種類のメディア保存モードすべて。3種類のストレッチモードすべて。MIDI。ミキサーのマスターへのルーティング。エフェクトとオートメーションのプレースホルダ。
- 保存と読み込みで、`Project`、`ProjectRevision`、`app_version` の全体を比較する。
- マニフェストの BLAKE3 を、保存されたバイト列と厳密に比較する。

最終結果:

| スイート | 成功 | 失敗 | 無視 |
|---|---:|---:|---:|
| `float-core` | 28 | 0 | 0 |
| `float-engine` の通常のゲート | 2 | 0 | 1 |
| `float-persist` | 6 | 0 | 0 |
| ワークスペースの合計 | 36 | 0 | 1 |
| basedrop の10,000回の全件ゲート（別実行） | 1 | 0 | 0 |

プロパティの合計: 2,368 件の生成ケース（既存の core の 2,304 件と、永続化の 64 件）。

Clippy、警告をエラーにした rustdoc、rustfmt の確認は、いずれも警告とフォーマットの差分が0件で成功した。

## ADR 候補と未解決の作業

1. **安定した JSON の浮動小数点の方針**: サードパーティのプロジェクト書き込み側が現れる前に、`serde_json + float_roundtrip` を互換性の要件として固定するか、正準の数値エンコードを定める。
2. **バックアップの整合性のメタデータ**: `.bak` について解析とモデルの検証に頼らず、保存された世代ごとに独自のマニフェストとハッシュを持たせるかどうかを Phase 1 で決める。
3. **保存の並行性**: Phase 0 にはプロセス間のロックがない。複数の書き込み側が、固定の `.tmp` パスで競合しうる。UI と自動保存が同時に保存する前に、所有権とロックの ADR が必要である。
4. **POSIX のバックアップの順序**: 置き換えの前にバックアップを公開する順序を、正規の耐久性の手順として文書化する。ネットワークや非ローカルのファイルシステムでの動作も含める。
5. **Windows の置き換えの保証**: 共有違反、ウイルス対策やファイルインデクサの干渉、ReplaceFile のフォールバックの分類、ファイルシステムの動作について、Windows の CI とクラッシュの実行時テストを追加する。
6. **移行の連鎖**: スキーマの不一致では、意図的に復旧で止める。移行とバージョンの交渉は Phase 1 以降に残す。
7. **Phase 1 の永続化**: ステージング、自動保存の世代、復旧 UI の候補、history.jsonl の CRC、参照されるアセットの検証、遅延した GC は未実装。

## 次のタスクへの引き継ぎ: AudioBackendAdapter と WAV 再生

- `CommandBus::with_revision(loaded.project, loaded.revision)` で実行時の状態を構築する。
- `ProjectMeta.sample_rate` をプロジェクトのタイムラインのレートとして扱う。バックエンドのデバイスのネゴシエーションは `AudioBackendAdapter` の内側に置く。
- `MediaAsset.proxy_ref` は `float-media` またはアプリケーションのサービスのコードで解決する。`float-core` にファイル I/O を追加しない。
- WAV の取り込みと再生では、プロジェクトが所有するプロキシの境界を保つ。プロジェクトの状態は Command と CommandBus を通して更新する。
- コミット済みの編集の後、現在の CommandBus のプロジェクトとリビジョンを使って `save_project` を呼ぶ。この Phase 0 の永続化の経路では、履歴はメモリ上だけに置く。
- バックエンドとデバイスの状態は実行時の状態であり、`project.json` に追加しない。

## 実行したコマンド

```text
cargo test --workspace --locked
  baseline: 28 passed, 0 failed, 1 ignored
  final: 36 passed, 0 failed, 1 ignored

cargo test -p float-core --locked
  28 passed, 0 failed

cargo test -p float-persist --locked
  6 passed, 0 failed
  persistence property: 64 generated cases

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed, 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed, 0 warnings

cargo fmt --all -- --check
  passed

cargo test -p float-engine --test basedrop_adoption_gate --locked -- --ignored
  full 10,000-swap gate: 1 passed, 0 failed

cargo fetch --locked --target x86_64-pc-windows-msvc
  fetched windows-sys 0.61.2 for source/signature verification

```
