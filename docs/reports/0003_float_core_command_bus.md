# Float Core CommandBus / Project / History 実装レポート

- 日付: 2026-06-11
- 範囲: Float DAW Phase 0 の純粋なプロジェクト状態、トランザクショナルな CommandBus、ポリシー、履歴、undo/redo
- 設計の根拠:
  - `docs/float_daw_architecture_v3.md` §0, §3, §4, §11
  - `docs/archive/float_daw_architecture_v2.md` §3.2
  - `docs/float_daw_v3_3_final_patch.md` §1-§3

## 前提 ADR（0001 / 0002）の状態

前提となる2件の ADR は、いずれも Accepted の状態で存在する。

| ADR | 状態 |
|---|---|
| `docs/adr/0001-tempo-map-continuity-validation.md` | Accepted |
| `docs/adr/0002-quantize-error-sample-sign.md` | Accepted |

## モジュール構成

```text
crates/float-core/src/
  lib.rs
  time.rs             # existing canonical time model
  clip.rs             # existing v3.3 clip model
  project.rs          # Project/Track/Mixer/Media state
  command.rs          # Command vocabulary/capability/diff/apply logic
  command_bus.rs      # transactional pipeline/policy/revision/drafts
  history.rs          # actor/history/snapshot undo records

crates/float-core/tests/
  time_clip_properties.rs
  command_bus_properties.rs
```

`lib.rs` は5つのモデルモジュールすべてを再エクスポートする。`#![forbid(unsafe_code)]` と `#![deny(missing_docs)]` は引き続き有効である。

## 公開APIの概要

### `project`

- ID: `ProjectId`, `TrackId`, `InstanceId`, `AutomationLaneId`
- メタデータ: `ProjectMeta`, `TimeSignature`
- トラックの状態: `Track`, `TrackKind`, `TrackMixState`, `Pan`
- プレースホルダ: `EffectInstance`, `AutomationLane`
- ミキサーとメディア: `MixerState`, `MediaAsset`, `MediaStorageMode`
- 集約: `Project`, `ProjectError`
- 読み取りAPI: `Project::meta/tracks/mixer/pool/track/clip/validate`

`Project` と `Track` のフィールドはすべて非公開である。公開APIは不変の参照か、コピーしたスカラー値を返す。変更を行う補助関数は `pub(crate)` で、コマンドの適用からだけ使う。

### `command`

- コマンドのメタデータ: `CommandKind`, `COMMAND_KINDS`, `CommandCapability`, `CommandAvailability`, `PermissionClass`, `command_capability`
- コマンドのインターフェース: `CommandImpl::{validate, kind, describe}`
- トランザクションの単位: `Batch` / `CommandBatch`
- 利用可能なコマンドのペイロード型: `AddTrack`, `DeleteTrack`, `SetTrackParam`, `AddClip`, `MoveClip`, `SplitClip`, `TrimClip`, `SetFade`, `SetClipGain`, `SetClipTimebase`, `DeleteClip`
- 計画済みのペイロード型: `SetTempo`, `AddNotes`, `InsertEffect`, `SetEffectParam`, `SetEffectEnabled`, `LoadPluginPreset`, `ReplacePluginChain`, `AddAutomationPoint`, `SetAutomationCurve`, `ClearAutomation`
- 差分: `StructuredDiff`, `DiffChange`, `DiffTarget`, `DiffOperation`, `DiffValue`, `DiffImpact`, `ClipState`
- エラー: `CommandError`

個々のコマンドのペイロード型と、集約型の `Command` は、すべて `CommandImpl` を実装する。

### `command_bus`

- リビジョンとポリシー: `ProjectRevision`, `PermissionLevel`, `CommandPolicy`
- 適用の文脈と結果: `ApplyMode`, `ApplyContext`, `ApplyBatchResult`, `CommitResult`, `Draft`
- 履歴の移動の結果: `HistoryMoveResult`
- バス: `CommandBus::{new, with_revision, apply_batch, commit_draft, undo, redo}`
- コアのポリシー適用: `check_permission`

### `history`

- `HistoryEntryId`, `Timestamp`, `Actor`
- `SnapshotRef`, `UndoStrategy`, `HistoryEntry`

`Timestamp` は外部から渡される不透明な `i64` である。Float Core は時計を読まない。

## プロジェクトの状態と構造共有

実装は階層的な `Arc` によるコピーオンライト（CoW）を使う。

```text
Project
  Arc<ProjectMeta>
  Arc<Vec<Track>>
    Track
      Arc<Vec<Clip>>
      Arc<Vec<EffectInstance>>
      Arc<Vec<AutomationLane>>
  Arc<MixerState>
  Arc<Vec<MediaAsset>>
```

`Project::clone` は軽い処理である。コマンドは、変更するパスに沿ってだけ `Arc::make_mut` を呼ぶ。クリップを1つ編集すると、トラックのベクタは浅くコピーされ、選ばれたトラックのクリップのベクタがコピーされる。メタデータ、メディアプール、ミキサー、関係のないクリップのベクタ、履歴のスナップショットは共有されたままになる。

### ADR 候補: Arc CoW と永続コレクション

採用: 標準ライブラリの `Arc` と、順序を持つ `Vec` のコンテナ。

理由:

- コアのデータモデルに新しい依存関係を加えない。
- トラックとクリップの順序は `Vec` で自然に表せる。
- Phase 0 のプロジェクトは小さく、スナップショットと変更のない部分木は共有される。
- 所有権と変更の境界が明示的で、監査しやすい。

代替案:

- `im` の永続ベクタ／マップ: 大きなプロジェクトでパスの更新が漸近的に速いが、依存関係が増え、順序とインデックスの意味が変わる。
- 1つの `Arc<ProjectData>`: 単純だが、最初の編集ですべてのトラック、クリップ、ミキサー、プールを深くコピーするため、共有の利点が減る。

大規模プロジェクトでの実際のクローンと更新のベンチマークを取った後に再評価する。

## コマンドの利用可否

| コマンド | 利用可否 | 権限 | 補足 |
|---|---|---|---|
| AddTrack | 利用可能 | Safe | 呼び出し側が決定的な `TrackId` を渡す |
| DeleteTrack | 利用可能 | Destructive | 含まれるクリップも削除する |
| SetTrackParam | 利用可能 | Safe | 型付きの音量、パン、ミュート、ソロ |
| AddClip | 利用可能 | Safe | 配置、長さ、内容を明示する |
| MoveClip | 利用可能 | Safe | 配置と、任意で移動先のトラック |
| SplitClip | 利用可能 | Safe | 相対的な型付きオフセットと、呼び出し側が渡す右側の ID |
| TrimClip | 利用可能 | Safe | 差分によっては Destructive と分類される場合がある |
| SetFade | 利用可能 | Safe | 任意の型付き `Fade` |
| SetClipGain | 利用可能 | Safe | 有限の `Db` |
| SetClipTimebase | 利用可能 | Safe | 差分には必ず量子化の残差を含める |
| DeleteClip | 利用可能 | Destructive | スナップショットで正確に undo できる |
| SetTempo | 計画済み（Phase 1） | Safe | 下の判断を参照 |
| AddNotes | 計画済み（Phase 4） | Safe | MIDI／ピアノロールの段階 |
| InsertEffect | 計画済み（Phase 3） | Safe | 型のみ |
| SetEffectParam | 計画済み（Phase 3） | Safe | 型のみ |
| SetEffectEnabled | 計画済み（Phase 3） | Safe | 型のみ |
| LoadPluginPreset | 計画済み（Phase 3） | Safe | 型のみ |
| ReplacePluginChain | 計画済み（Phase 3） | Destructive | 型のみ |
| AddAutomationPoint | 計画済み（Phase 3） | Safe | 型のみ |
| SetAutomationCurve | 計画済み（Phase 3） | Safe | 型のみ |
| ClearAutomation | 計画済み（Phase 3） | Destructive | 型のみ |

現在のコマンドに `ProposeOnly` と `Disabled` の状態のものはない。両方の状態は表現されており、後で利用可否が変わったときに問い合わせられる。

### SetTempo の判断

`SetTempo` は `Planned { phase: 1 }` のままにする。

既存の時間・クリップのプロパティスイートは、異なる `TempoMap` の値に対して Musical と Absolute の動作をすでに検証している。今すぐテンポの変更を利用可能にするには、セグメントの挿入、後続の永続化されたサンプル起点の再計算、複数セグメントの編集の意味を定める必要がある。これらは今回の作業では確定していない。定数 BPM だけの部分的な実装は、誤解を招く公開契約になる。

## v2 §3.2 との差分

| v2 のコマンド／シグネチャ | Phase 0 の実装 | 差分と理由 |
|---|---|---|
| Play / Stop / Seek | 定義しない | トランスポートと実行時の操作で、純粋なプロジェクト編集の範囲外 |
| SetTempo `{ bpm, at: Option<BeatTime> }` | 型付き、Planned phase 1。`at: Option<BeatTick>` | v3 の正準時間型を使う。変更の意味は後に延期 |
| AddTrack `{ kind, name }` | 呼び出し側が渡す `id` を追加 | 純粋なコアを決定的にする。ランダムな ID の割り当てをしない |
| DeleteTrack `{ track }` | 同じ対象 | Destructive の権限分類を追加 |
| SetTrackParam `{ param, value: f64 }` | `TrackParam::{Volume(Db), Pan(Pan), Mute(bool), Solo(bool)}` | bool と f64、パラメータと値の不一致を防ぐ |
| AddClip のバリアントなし | `AddClip { track, clip, placement, extent, content }` | 取り込み結果の配置に必要 |
| MoveClip `{ to: BeatTime }` | `to: ClipPlacement` | Beat だけの API にせず、Musical と Absolute の両方を扱う |
| SplitClip `{ at: BeatTime }` | `at: DurationValue`、加えて `right_clip` | 相対的な型付きの分割と、決定的な新しい ID |
| TrimClip `{ edge, to: BeatTime }` | `new_length: DurationValue` | 結果の長さを明示する。Beat だけの API にしない |
| SetFade `{ length: BeatDuration, curve }` | `fade: Option<Fade>` | 1つのコマンドで型付きの領域と解除の操作を扱う |
| SetClipGain のバリアントなし | `SetClipGain { clip, gain: Db }` | Phase 0 に必要な部分集合 |
| v2 に SetClipTimebase のバリアントなし | `SetClipTimebase { clip, timebase }` | v3.3 の要件 |
| DeleteClip `{ clip }` | 同じ対象 | Destructive の権限分類を追加 |
| AddNotes | 型付き、Planned phase 4 | MIDI の実装は後に延期 |
| エフェクトのコマンド | 型付き、Planned phase 3 | 識別子と文字列はプレースホルダのみ |
| オートメーションのコマンド | 型付き、Planned phase 3 | 時間は `ClipPlacement`/`DurationValue` を使う。カーブの中身はプレースホルダのまま |
| `Command::Batch` の列挙バリアント | 独立した `Batch` / `CommandBatch` | コマンドの再帰的な入れ子を避け、トランザクションの境界を1つ明示する |

`AddClip` は、フェードを既定で「なし」、ゲインを既定で「単位」とする。その後の `SetFade` と `SetClipGain` は、それぞれ独立に説明でき、undo できる。

## トランザクションのパイプライン

`CommandBus::apply_batch` は、v3 §4 の5段階をそれぞれ独立した内部操作として持つ。

1. `validate_all`: 同じ基準スナップショットに対して、利用可否とコマンドの検証を行う。
2. `dry_run_apply`: 各コマンドを順に、クローンした下書きに対して再検証し、適用する。
3. `build_structured_diff`: コマンドの説明を再生し、再生した下書きがドライランの下書きと一致することを確かめる。
4. `check_permission`: コマンドの分類、確認の種類、コマンド数、差分の影響、結果レベルの Destructive な効果を確かめる。
5. `commit_atomically`: プロジェクトとリビジョンを置き換え、履歴のエントリを1つ追加する。または、コミットされていない `Draft` を返す。

ドライランでの2回目の検証は意図的に行う。設計の第1段階の基準スナップショットによる検証規則を保ちながら、先行するコマンドによって生じる相互作用を検出するためである。

提案の結果には、`base_revision`、元の `Batch`（ラベルとコマンド）、`StructuredDiff`、不変の下書きプロジェクトを含める。`commit_draft` は古いリビジョンを拒否し、パイプライン全体を再実行する。

### 差分に基づく権限

`check_permission` は次の項目を独立に確かめる。

- コマンドの種類（`DeleteTrack`、`DeleteClip`、および計画済みの Destructive な種類）。
- 結果の差分（`destructive_effects`。クリップを長さ0にするトリミングを含む）。
- コマンドの数。
- 影響を受けるエンティティの数。

クリップを3つ含むトラックを1つ削除すると、コマンド数は1、差分の影響は4になる。そのため、バッチのコマンド数の上限は通るが、結果の影響の上限では失敗しうる。

### ADR 候補: 差分の予算

仕様の `CommandPolicy` には、`max_diff_impact` という独立したフィールドがない。Phase 0 では `max_batch_size` を次の2つの上限として使う。

- 送信されたコマンドの最大数。
- 結果として影響を受けるエンティティの最大数。

これにより、必要な差分の独立したゲートを、永続化されるポリシーのスキーマを黙って拡張せずに実現する。独立して設定できる `max_diff_impact` を追加するかどうかは、後の ADR で決める。

## 履歴と undo

直接コミットのたびに、次の `HistoryEntry` を追加する。

```text
HistoryEntry {
  id,
  actor: User | AI { session_id },
  label,
  forward_commands,
  structured_diff,
  undo_strategy,
  timestamp,
}
```

Phase 0 のコミットはすべて次を選ぶ。

```text
UndoStrategy::Snapshot { before, after }
```

`undo` と `redo` は `CommandBus` のメソッドである。実行の権限を確かめ、正確に共有されたスナップショットを切り替え、履歴のカーソルを動かし、`ProjectRevision` を増やす。undo の後に新しくコミットすると、redo の末尾は切り捨てられる。

`InverseCommands` は v3 のハイブリッドモデル用に定義するが、まだ選択しない。スナップショットだけの方式は単純で、削除、分割とトリミングによるソース範囲の変更、バッチについて正確である。コマンドの正規化とマージの動作が安定してから、逆コマンドの選択を追加できる。

## テスト

`float-core` の最終結果:

| スイート | 成功 | 失敗 |
|---|---:|---:|
| 単体テスト（`time`） | 4 | 0 |
| CommandBus の integration | 11 | 0 |
| 既存の時間・クリップの integration | 11 | 0 |
| 合計 | 26 | 0 |

プロパティテスト:

- 既存の時間・クリップ: 8 プロパティ × 256 ケース = 2,048 ケース。
- トランザクショナルな部分適用: 1 プロパティ × 256 ケース = 256 ケース。
- 合計: 9 プロパティ、2,304 件の生成ケース。

部分適用のプロパティは、同じ新しい `TrackId` を持つ `AddTrack` を2つ送る。両方とも、基準スナップショットに対する第1段階の検証を通る。2つ目は、順次のドライランで失敗する。アサーションは `CommandBus` 全体を比較する。対象は、プロジェクト、リビジョン、履歴、履歴のカーソル、次の履歴 ID である。

求められる受け入れ要件とその確認:

1. 部分適用をしないこと: プロパティテスト。バス全体の一致を確かめる。
2. スナップショットによる undo／redo の往復: プロジェクトの一致と、リビジョンの増加を確かめる。
3. Destructive の拒否と確認: `DeleteTrack` で確かめる。
4. 計画済みコマンドのエラー: `SetTempo` で確かめる。`planned_phase = Some(1)` を含む。
5. コマンド数と差分の影響の上限: 独立してテストする。
6. 時間基準の差分の残差: 量子化誤差 `quantize_error_samples = -1` の場合を確かめる。
7. User と AI の actor: 時系列順の共有された1つの履歴。
8. 既存の時間・クリップのテスト: 11件すべてが成功する。

追加で確かめた内容は次のとおり。提案は変更しないこと、AddClip の値域を明示すること、利用可能なすべてのクリップ編集、トラックパラメータのすべてのバリアント、ソース範囲の更新、トラックをまたぐ移動、`DeleteClip`。

ワークスペースの結果:

- 通常のワークスペースの実行で、28 件成功、0 件失敗、1 件無視。
- 無視していた10,000回の basedrop の全件ゲートは、別に実行して成功した。
- Clippy: `-D warnings` で警告0件。
- rustdoc: `RUSTDOCFLAGS=-D warnings` で警告0件。
- フォーマットの確認: 成功。

## 設計上の解釈と ADR 候補

1. **階層的な Arc CoW**: 上記のとおり採用する。後で `im` と比較するベンチマークを取る。
2. **呼び出し側が渡す ID**: エンティティを作るコマンドは ID を持つ。これにより Float Core を決定的に保ち、コマンドの適用の中に隠れた乱数や I/O が入ることを防ぐ。
3. **基準による検証と下書きでの再検証**: 第1段階は v3 の文言どおりに行う。第2段階はコマンド間の衝突を検出する。第1段階はすべてのコマンドを基準スナップショットに対して検証するため、同じバッチの中で先に作ったエンティティを参照することはできない。そのような依存を支えるには、段階的な検証の設計を変える必要がある。
4. **差分の予算**: `max_batch_size` は、ポリシーのスキーマに独立したフィールドが加わるまで、影響を受けるエンティティの数も制限する。
5. **スナップショットだけの選択**: `InverseCommands` は型として定義するが、Phase 0 では選択しない。
6. **分割とトリミングの意味**: 分割点は相対的な `DurationValue` である。トリミングでは結果の長さを指定する。オーディオのソース範囲は、タイムラインの長さに比例して分割する。より詳しいストレッチモードの編集の意味は、永続化のスキーマが安定する前に確定させる。
7. **不透明なタイムスタンプ**: Float Core は呼び出し側が渡す `i64` を保存する。エポックと単位はまだ定めない。
8. **プロジェクトとコマンドの serde は後に延期**: 既存の葉の値（時間、クリップ、メディア）はシリアライズできる。一方で、Arc を使う集約の状態と、コマンドと履歴のエンベロープは、保存トランザクションのスキーマのタスクを待つ。

本実装では、オーディオ、UI、MCP、ファイル I/O、スレッドの生成、クロックへのアクセス、unsafe コードを追加していない。

## 未解決事項と次のタスクへの引き継ぎ

保存トランザクション Phase 0 の最小要件として次を行う。

- `Project`、`Command`、`StructuredDiff`、`ProjectRevision`、現在の状態の永続化について、安定した serde のエンベロープを定義する。
- Arc を使う状態を、可変フィールドを公開せずに値としてシリアライズする。
- `schema_version` を保存し、読み込み時に検証と移行を行う。
- マニフェストと現在の状態の関係に `project_revision` を含める。
- 履歴は監査と undo のための情報とし、唯一の復旧元にしない。
- タイムスタンプの単位と、ID の割り当ての責任を、アプリケーションの境界で定める。
- トラック、ミキサー、メディアの保存モード、クリップ、テンポマップについて、プロジェクトの保存と読み込みのラウンドトリップのテストを追加する。
- 履歴のスナップショットをメモリ上だけに置くか、永続化されたスナップショットの参照を持たせるかを決める。
- ポリシーの永続化が固まる前に、差分の影響を表す独立したポリシーのフィールドを決める。
- Tool API のクライアントが、1つのバッチで AddTrack の後に AddClip を実行することに依存する前に、依存するコマンドのバッチの意味を定義する。

## 実行したコマンド

```text
cargo check -p float-core
  passed

cargo test -p float-core --test command_bus_properties
  11 passed, 0 failed

cargo fmt --all -- --check
  passed

cargo test --workspace --locked
  28 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed, 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed, documentation generated with 0 warnings

cargo test -p float-engine --test basedrop_adoption_gate --locked -- --ignored
  full 10,000-swap gate: 1 passed, 0 failed
```
