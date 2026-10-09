# Float DAW v3.2 時間・実行境界の補足

作成日: 2026-06-11
位置づけ: v3基本設計とv3.1補遺の境界条件を明確にする設計パッチ。中心となるCommand、Batch、Undo、ProjectStateとRuntimeGraphの分離、メディアproxy、プラグインstate blob、Prompt Injection Boundary、Tauri／MCP権限制御を引き継ぐ。

この文書は当時の実装開始前要求を記録する。現在の保存形式とAgent権限は[ADR-0107](adr/0107-single-file-project-container.md)、[ADR-0108](adr/0108-single-file-project-on-every-os.md)、[ADR-0109](adr/0109-shared-production-skills-api.md)を優先する。過去の`.floatproj`はフォルダ形式だったが、現在は単一ファイル形式である。当初の外部MCPに関する`ProposeOnly`の記述は接続方式ごとの旧設計であり、現在の権限は認証principalに付与されたgrantで決まる。各Phaseは当時の計画を示し、実装済みとは限らない。

---

## 1. 時間モデル

### 1.1 問題の確認

v3.1の`PPQ=960`と「clip位置をBeatTickだけで保存する」方式では、120BPM／48kHzで1 tickは約25 samplesとなり、音声クリップを任意のサンプル位置へ配置できない。波形編集、トランジェント合わせ、位相合わせ、ループの継ぎ目、PDC検証で問題になる。

### 1.2 二つの時間基準とClipPlacement

既存DAWの慣行に合わせる（REAPERのitem timebase「Time／Beats」、Pro Toolsのsample-based／tick-based trackに相当）。音楽的な編集とサンプル精度の編集は、単一の時間表現では両立しないことを設計の前提とする。

```rust
const TICKS_PER_QUARTER: i64 = 960_000;   // 960から変更

// 整数の二正系(f64を内部正にしない方針は維持)
struct BeatTick(i64);      // 音楽時間。1/960_000 quarter note
struct SampleTime(i64);    // 絶対時間。プロジェクトSRのサンプル位置

enum TimeBase {
    Musical,        // tempo変更に追従(グリッド上の音楽的位置が不変)
    AbsoluteSample, // tempo変更に不動(絶対サンプル位置が不変)
}

enum TimelineAnchor {
    Musical(BeatTick),
    Absolute(SampleTime),
}

struct ClipPlacement {
    anchor: TimelineAnchor,
    timebase: TimeBase,     // anchorと整合(Musical⇔Musical / Absolute⇔AbsoluteSample)
}

impl ClipPlacement {
    fn resolve_to_sample(&self, tempo_map: &TempoMap) -> SampleTime {
        match self.anchor {
            TimelineAnchor::Musical(t)  => tempo_map.beat_to_sample(t),
            TimelineAnchor::Absolute(s) => s,
        }
    }
}
```

### 1.3 既定値と切替

```text
- MIDI clip / グリッド吸着で置かれたclip      : Musical(BeatTick)
- 音声clipの自由配置(snap無効・sample nudge) : Absolute(SampleTime)
- 音声clipでも「小節に追従させたい」場合       : ユーザー/AIがMusicalへ切替可能
- 切替Command: SetClipTimebase { clip, timebase }
    切替時はtempo_mapで現在位置を解決し、もう一方のanchor表現へ変換して保存
    (位置は動かさない。表現だけ変わる)
- tempo変更時の挙動はtimebaseが決める:
    Musical        → サンプル位置が変わる(音楽的位置は不変)
    AbsoluteSample → サンプル位置不変(小節グリッドとの相対位置が変わる)
```

PPQは`960_000`へ引き上げ、MIDIノートなど音楽時間を使う項目の分解能を高める。ただし、任意のtempoでサンプル位置を整数tickに完全変換できる保証はないため、音声の自由配置では常に`AbsoluteSample`を正とする。PPQの引き上げは音楽時間の精度を改善するものであり、Absolute anchorの代わりにはならない。

### 1.4 変換と丸め

```text
- beat↔sample変換の実装は float-core のRust実装のみを「正」とする
- Tool API / UI へは変換済みの値(両表現)を返す。TS側でbeat↔sample変換を再実装しない
  (round-half-away-from-zeroのRust依存を他言語へ漏らさない)
- 負のタイムラインは禁止: BeatTick >= 0 / SampleTime >= 0 をvalidateで強制
  (負値roundingのプラットフォーム差・property test負担を構造的に消す)
- TempoMapセグメントにstart_sampleを保持し誤差をセグメント内に閉じる方針は維持
```

### 1.5 受け入れ条件(Phase 0に追加)

```text
- audio clipを任意のsample位置に置ける
- AbsoluteSample clipはtempo変更後もabsolute sample位置が変わらない
- Musical clipはtempo変更でsample位置が正しく変わる
- 同一audio clipをsample単位で1000回nudgeしても累積誤差ゼロ(整数往復で示す)
- export/import roundtripでclip start sampleが一致する(Absolute clipで検証)
- SetClipTimebase往復(Musical→Absolute→Musical)で位置が不変
```

---

## 2. Plugin実行時所有権

### 2.1 問題の確認

「CompiledGraphはplugin instanceを所有しない」という方針は、グラフ破棄時にdeactivateを実行させない点で正しい。一方、RT threadがService所有のregistryを検索してinstanceへ触れる設計では、RT pathに検索やlockが入り、可変参照の競合やretire競合を招く。

### 2.2 制御側とRT側の分離および直接参照

```rust
struct RuntimeInstanceRegistry {
    instances: SlotMap<InstanceHandle, RuntimePluginInstance>,  // Service/Main側のみが触る
}

struct RuntimePluginInstance {
    id: InstanceId,
    control: PluginControlSide,        // Service/Main側: activate/deactivate/state/gui/param flush
    rt: Shared<RtPluginProcessor>,     // RT側: process()だけを持つ軽量ハンドル(basedrop::Shared)
}

struct CompiledGraph {
    nodes: Vec<CompiledNode>,
}

enum CompiledNode {
    Plugin {
        instance_id: InstanceId,                 // 監査・diff用(RT pathでは使わない)
        processor: Shared<RtPluginProcessor>,    // ← registry lookup不要。直接参照を埋め込む
    },
    // Clip / Gain / Sum ...
}
```

- グラフコンパイル時(Service側)に `Shared<RtPluginProcessor>` のcloneをノードへ埋め込む。RT pathにはmutex・registry・hashmap lookupが一切入らない
- `RtPluginProcessor` のmutable処理状態は「同時にRT処理を行うグラフは1つ」というエンジン不変条件で保護する(新旧グラフのswap境界はコールバック単位。旧グラフの最終コールバック完了後にのみ新グラフが同一processorを呼ぶ)
- retireシーケンス: (1) Serviceが新グラフをswap → (2) 旧グラフ(Shared)への参照がRT側から消える → (3) basedrop Collectorが回収 → (4) 回収完了後にのみ Serviceが該当instanceの `control.deactivate()` → drop。`RetirePlan { retired_graph, retired_processors }` で追跡する

### 2.3 受け入れ条件(Phase 0/3に追加)

```text
- RT process pathにmutex / registry lookup / hashmap lookupが入らない(コードレビュー項目+計測)
- plugin remove後も旧graphが処理中ならrt processorは生存する(stress testで検証)
- collector通過後にのみcontrol sideをdeactivate/dropする(順序をassertで強制)
```

### 2.4 CLAPインスタンスのライフサイクル状態機械

```text
Discovered → Loaded → Instantiated → Activated → Processing
                                         ↑            ↓
                                     Deactivated ← Retired
                                         ↓
                                      Dropped

規律:
- activate / deactivate / drop は Main/Service側のみ
- process だけがRT側
- Retired = グラフから外れたがRT参照が残存しうる状態(collector待ち)
- pluginがmain-thread callbackを要求する場合のために、
  Service→Main の main-thread callback queue を最初から設計に置く
- CLAP GUIはminimal hostのout-of-scope(維持)。ただしGUIがmain thread要件を
  持つことだけ型(PluginControlSide::request_main_thread)に先行して入れておく
```

---

## 3. basedrop採用ゲート

basedropは用途に合う一方、0.1系の小規模crateであるため、RT安全の中核として無条件に採用しない。

```text
basedrop adoption gate(Phase 0で実施):
- PoC: graph swap stress 10,000回(再生継続中のグラフ差し替え)
- callback内 alloc/dealloc ゼロを計測で確認(assert_no_allocフック or 計測ツール)
- SharedCell利用箇所をMiri / Loom相当の範囲で検査
- 用途限定: SharedCellは「RTが読む / Serviceが差し替える」にのみ使う
  録音データ等のFIFO転送には使わない(そこはring buffer: rtrb)
- fallback: 依存更新停止・不具合時に備え、独自 RetiredGraphQueue + epoch回収の
  設計案をdocs/rt-memory-fallback.mdとして保持する(gate不合格時はこちらへ)
```

---

## 4. 保存トランザクション: 読み込み規則とクラッシュ地点の検証表

manifestをcommitの基準とし、クラッシュが各段階で起きた場合の読み込み規則を定める。

```rust
enum LoadDecision {
    UseCurrent,
    UseProjectBak,
    UseAutosave { generation: u32 },
    EnterRecovery { reason: RecoveryReason },
}
```

```text
Load rule(優先順):
1. manifests/current.json を読む
2. manifest.project_json_hash と project.json の実hashが一致し、
   manifestが参照するblobs/proxyが存在する場合のみ UseCurrent
3. 不一致・欠損の場合、検証順: project.json.bak → autosave latest → recovery candidate
   (各候補もhash・参照存在を検証してから採用)
4. staging/ は未コミットとして破棄候補(ユーザー確認後に削除)
5. blobs / proxy は、manifest または autosave/history snapshot から参照される
   もののみlive扱い。それ以外はGC候補(即時削除しない)
6. history.jsonl は project_revision 以下のentryのみ採用。
   projectより先行するentryは「未反映作業の監査ログ」として隔離保存し、
   recovery UIで「この操作が未保存でした」の提示に使う
```

受け入れ条件（Phase 1）:

```text
- crash point matrix を作成する: save手順(tmp書込→fsync→rename→manifest書込→…)の
  各ステップ直後にkillし、すべてのケースでload結果が上記ruleどおり定義済みであること
- manifestとproject.jsonの不一致時にsilent loadしない(必ずLoadDecisionをUIに提示)
```

---

## 5. Command schemaの取得

Command schemaはPhase 0–2ではtoolとして取得する。

```text
get_command_schema(kind) -> JSON Schema        # Command種ごとの詳細schema
get_capabilities() -> {
    allowed_command_kinds, schema_version,
    tool_api_version, mcp_protocol_version,
    schema_uri (optional),
}
```

理由: MCP clientごとにResource対応、UI、使いやすさが異なるため、tool responseで返す方法が最も確実である。Phase 3以降にMCP Resourcesを導入する場合も、toolは残す。

---

## 6. Preview cacheのライフサイクル

```rust
struct PreviewRenderCache {
    draft_id: DraftId,
    project_revision: ProjectRevision,
    range: SampleRange,
    audio_hash: Blake3Hash,
    expires_at: Instant,
}
```

```text
invalidation:
- draftが更新されたら無効
- base project revisionが変わったら無効
- sample rate / audio backend変更で無効
budget:
- 既定保持: 最大3案 または 合計512MBまで(設定可)
- 採用/却下が確定したdraftのcacheは即GC対象
```

---

## 7. Automation対象の安定性

`EffectParam { instance, param }` の `instance` はchain編集で変わるため、laneの復帰に安定識別子を導入する。

```rust
struct EffectInstance {
    id: InstanceId,                 // project内の永続ID
    stable_slot_id: EffectSlotId,   // chain内の「意味的スロット」。replace/reorderを跨いで追跡
    plugin_id: PluginId,
    // ... (v3 §3.1のまま)
}

struct AutomationTargetRef {
    instance_id: InstanceId,
    stable_slot_id: Option<EffectSlotId>,
    plugin_id: PluginId,
    param_id: ParamId,
    param_name_hint: String,        // 最終手段の照合・UI表示用
}
```

```text
復元時のreconnect優先順位:
1. same instance_id + same param_id                  → 自動復帰
2. same stable_slot_id + same plugin_id + same param_id → 自動復帰
3. same plugin_id + same param_id                     → ユーザー確認の上で復帰
4. 上記いずれも不成立                                  → Orphaned(v3.1のOrphan Policyへ)
```

---

## 8. Golden audio test: bit-exactと許容差の分類

```text
Bit-exact要求(サンプル完全一致):
- clip placement(配置のみ、処理なし)
- gain = 0dB pass-through
- mute / solo routing
- pluginなしoffline render
- BuiltIn native vs 同一DSP直接呼び出し(同一buffer分割条件)

Tolerance要求(閾値以内):
- 浮動小数DSP一般
- resampling(rubato)
- time stretch(Signalsmith)
- CLAP wrapper経由(同一DSPでもbuffer分割・処理順で微差が出るため、
  「同一出力」回帰テストはRMS/peak差分閾値で判定する)
- プラットフォーム依存SIMD経路

GoldenAudioMode:
- Exact
- PeakErrorBelow(f32)
- RmsErrorBelow(f32)
- SpectralSimilarityBelowThreshold
```

Phase 3受け入れ条件の「自家製CLAPがBuiltIn時と同一出力」(v3 §13)は、`Exact` ではなく `PeakErrorBelow + RmsErrorBelow` で判定する、と読み替える。

---

## 9. ライセンス遵守の対象拡張

Rust依存(cargo-deny / cargo-about)に加え、配布物全体を対象にする。

```text
License Compliance:
- cargo-about                        : Rust依存
- npm/pnpm license checker (CI)      : frontend依存
- asset manifest                     : icon / font / サンプル素材(出所・ライセンスを記録)
- SDK manifest                       : VST3 SDK / ASIO SDK / ONNX Runtime バイナリの再配布条件
- WebView runtime / Tauri本体 / installer・bundler関連の表記
- 上記すべてを THIRD_PARTY_NOTICES.md に統合し、ビルド時に生成・検証

Symphonia(MPL-2.0、ファイル単位コピーレフト):
- 原則 fork / 改変しない
- 改変が必要になった場合は third_party_patches/symphonia/ にpatchを保存し、
  MPL-2.0のソース開示義務を追跡する
```

---

## 10. Tauri commandの公開制御

Tauriのcapabilitiesはwindow/webview単位でIPCアクセスを制御するが、登録済みcustom commandは既定で全window/webviewから呼べる点に注意し、明示的に絞る。

```text
1. invoke_handler登録commandの最小化:
   登録するのは thin façade のみ(apply_batch / query_state / subscribe_events 程度)。
   「UI都合の便利command」を増やさない。機能追加はCommand型の追加で表現する
2. custom commandごとにACL permission(allow/deny)を定義し、
   src-tauri/capabilities/ のcapabilityファイルでwindow/webviewごとに参照する。
   既定許可に依存しない(deny-by-default運用)
3. window labelの厳密管理:
   capabilityはwindow/webview labelで合成される(複数capabilityに属すと権限がマージされる)。
   main-editor / ai-panel を分ける場合、labelをglobに頼らず完全一致で指定し、
   意図しない合成が起きないことをCIでcapabilityファイルをlintして検証する
   (multiwebview構成では windows ではなく webviews フィールドで指定する)
4. 全入口同一パイプライン(再確認):
   Tauri IPC / MCP stdio / MCP HTTP / 内部AI のすべてが同一の apply_batch
   (validate → dry-run → diff → permission → commit)を通る。
   WebView由来のCommandもuntrustedとしてCore側で再検証する(v3.1の方針を維持)
```

---

## 11. MCPヘッダとトークンの区別(v3.1 D/Frontend Security章へ追記)

```text
Streamable HTTPで扱う3つの識別子を混同しない:

- MCP-Protocol-Version (HTTPヘッダ) : クライアントが使用するMCP仕様版。
  initialize時にnegotiateし、以後のリクエストでヘッダ検証する
- MCP-Session-Id (HTTPヘッダ)       : MCP transportセッション識別子。
  サーバが発行し、セッション継続・再接続の管理に使う
- Float DAW auth token              : Float DAW独自の認可secret。
  起動セッション単位で生成+接続単位で発行(v3 §6.3)。
  Authorizationヘッダで運搬し、MCP-Session-Idと役割を混ぜない

MCP-Session-Idは「どの会話か」、auth tokenは「入ってよいか」。
セッションIDの知識をもって認可と見なさない。
```

---

## 12. 依存・表記の小修正

```text
- cpal: 「0.18.0」のようなpatch固定表記をやめ「cpal 0.18.x」系列で記述。
  実際の採用版はCargo.lockで固定する
- AudioBackendAdapter acceptanceに backend capability query を追加:
    sample format / supported buffer sizes / default sample rate /
    exclusive・shared mode / realtime priority availability
  を構造化して返せること(UIのオーディオ設定画面とエンジン初期化が共用)
```

---

## 13. Phase受け入れ条件への追記(差分のみ)

```text
Phase 0(追加):
- Time Model: §1.5の全条件
- basedrop adoption gate(§3)合格、不合格時はfallback設計へ切替判断
- RT process pathにlookup/lockなし(§2.3)

Phase 1(追加):
- crash point matrix完備、manifest不一致時にsilent loadしない(§4)

Phase 2(追加):
- get_command_schema / get_capabilities がtoolとして動作(§5)
- preview cacheのinvalidation・budgetが実装される(§6)

Phase 3(追加):
- automation reconnect優先順位(§7)の1→2→3→Orphanedが動作
- golden audioのExact/Tolerance分類で回帰テストが運用される(§8)
- CLAP lifecycle state machine(§2.4)どおりの遷移をassertで強制
```

---
