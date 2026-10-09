# Float DAW 編集モデルとアーキテクチャ

作成日: 2026-06-11
対象: AIと人間の共同制作を前提としたFloat DAWの再設計
設計範囲: 共通Command、保存、音声処理、外部連携
主な設計項目: Batchの一括適用、Hybrid Undo、正本の明確化、メディア保存方式、プラグインstate blobのcontent-addressed化、BuiltInとCLAPの関係整理、Tool APIの版管理、未実装Commandの公開制御、Prompt Injection Boundary、3つの依存境界の分離、OSごとのatomic save、各Phaseの受け入れ条件

---

この文書は設計時点の基本構想を記録する。現在の保存形式とAgent権限は[ADR-0107](adr/0107-single-file-project-container.md)、[ADR-0108](adr/0108-single-file-project-on-every-os.md)、[ADR-0109](adr/0109-shared-production-skills-api.md)を優先する。過去の`.floatproj`はフォルダ形式だったが、現在は単一ファイル形式である。また、当初の外部MCP接続に関する`ProposeOnly`の記述は接続方式ごとの旧設計であり、現在の権限は認証principalに付与されたgrantで決まる。各Phaseの記述は当時の計画を示し、現行実装の状態を示すものではない。

## 0. 編集モデルと設計境界

> Float DAW は「AIが操作できるDAW」ではなく、「人間とAIが同じ編集言語を使うDAW」である。

編集言語 = `Command`。UI操作もAI操作も同一の `Command` に正規化され、`CommandBus` を通る。

絶対規律:

1. UIは状態を直接変更しない。UI操作は必ず `Command` に変換する
2. AI操作も同じ `Command` を発行する。AI専用の操作経路を作らない
3. `CommandBus` を通らない状態変更は存在しない
4. undo／redo／履歴／preview／説明／権限は `Command` を基準にする

保存状態の役割:

```text
- project.json                    = 現在状態の正(canonical current state)
- media/proxy + plugin state_blob = 再生可能状態(playable state)
- history.jsonl                   = 監査・制作履歴・説明・undo補助ログ
                                    (唯一の復旧経路にはしない。replayは「可能なら使う」)
```

コマンドソーシングは説明可能性とundoのための仕組みであって、永続化の主役ではない。長期再現性は「スナップショット + メディア + plugin state」で担保する。

---

## 1. 技術構成

| レイヤ | 採用 | 責務と条件 |
|---|---|---|
| オーディオエンジン | Rust | RT安全性・メモリ安全 |
| デスクトップシェル | Tauri 2 | OS提供WebView(Win: WebView2 / mac: WKWebView)を使うため配布サイズを抑えやすい。RAM使用量は実装依存のため断定せず、Phaseごとの計測項目として固定する |
| UI | React + TypeScript | DOM側は文書的UI専用 |
| タイムライン描画 | Renderer abstraction: Baseline = WebGL2 / Optional = WebGPU(実行時feature detectionでのみ有効化) | Phase 0–2でWebGPUを必須にしない。「Safari 26ならWKWebViewでも必ず同挙動」とは仮定しない |
| オーディオI/O | cpal — ただし `AudioBackendAdapter` の背後に隔離 | cpalのバージョン差分・backend差分をアプリ全体に漏らさない(§5.1) |
| デコード | Symphonia(import時のproxy生成専用) | 再生経路にデコーダを置かない |
| リサンプリング | rubato | proxy生成・SRC変換 |
| FFT / 解析 | realfft / rustfft | |
| タイムストレッチ | Signalsmith Stretch(FFI、`float-ffi` に隔離) | |
| プラグイン | PluginBackend抽象(backend_kind必須)+ BuiltIn(native)→ CLAP → VST3 → AU | 内蔵エフェクトは案A: 初期はBuiltIn nativeで直接ロード、Phase 3で同一DSPをCLAP wrapperとしても提供(§9.1) |
| 状態管理 | イミュータブルスナップショット + transactionalなCommandBus | |
| AI接続 | Tool API(単一実装)+ MCP stdio / Streamable HTTP / 内部パネル(Tauri IPC) | versioning・権限・injection境界を§6で規定 |
| ML推論 | ONNX Runtime(ort)別プロセス | |
| プロジェクト形式 | 単一ファイルのコンテナと編集用の作業コピー、schema_version、migration、autosave | [ADR-0107](adr/0107-single-file-project-container.md)、[ADR-0108](adr/0108-single-file-project-on-every-os.md) |
| ビルド/配布 | cargo workspace + Tauri bundler / GitHub Actions | |

依存関係の分離: 外部依存のうち交換可能性が必要な3箇所——音声入出力(cpal)、プラグインbackend、描画backend——は、それぞれ1つのAdapter traitの背後に閉じ込める。アプリコードはAdapterだけに依存する。

---

## 2. プロセスモデル

```text
Float DAW
├─ Tauri Core Process (Rust)
│  ├─ Engine Core
│  │   ├─ CommandBus(transactional: validate → dry-run → diff → permission → commit)
│  │   ├─ Project State(イミュータブルスナップショット)
│  │   ├─ History(HistoryEntry + UndoStrategy)
│  │   └─ Persistence(atomic save / autosave / recovery / migration)
│  ├─ Audio Service Thread(グラフ構築、proxy先読み)
│  ├─ RT Audio Callback Thread(AudioBackendAdapter→cpal)
│  ├─ Tool API(versioned。AI操作の意味論の単一実装)
│  │   ├─ MCP Server (stdio)
│  │   └─ MCP Server (Streamable HTTP, 127.0.0.1, session token)
│  └─ ML Worker Manager
│
├─ WebView Process: React/TS UI + Renderer(WebGL2 baseline)。状態を持たない
├─ ML Worker Process: ONNX推論。隔離・遅延起動
├─ Plugin Scanner Process: スキャン専用の短命隔離プロセス(Phase 3〜)
└─ Plugin Sandbox Process: 外部音源とエフェクトの子ホスト
```

RTスレッドの制約: callback内ではヒープ確保、ロック、ファイルI/O、syscallを行わない。ServiceとRT間はlock-free ring bufferを使う。グラフの構築とRT側での差し替えはServiceが担い、旧グラフもService側で回収する。

---

## 3. データモデル

### 3.1 Project

```rust
struct Project {
    meta: ProjectMeta,            // schema_version, project_id, SR, tempo_map, 拍子
    tracks: Vec<Track>,
    mixer: MixerState,
    pool: Vec<MediaAsset>,        // ← v3: storage_mode付き(§10)
}

struct Track {
    id: TrackId,
    kind: TrackKind,
    name: String,                 // ※ untrusted data(§11.3)
    clips: Vec<Clip>,
    chain: Vec<EffectInstance>,
    automation: Vec<AutomationLane>,
    volume: Db, pan: Pan, mute: bool, solo: bool,
}

struct EffectInstance {           // ← v3: state_blobを直接持たずrefで参照
    id: InstanceId,
    plugin_id: PluginId,          // backend_kind(builtin/clap/vst3/au)を必ず含む
    params: ParamMap,
    state_ref: Option<StateBlobRef>,
    latency_samples: u32,
    enabled: bool,
}

struct StateBlobRef {
    hash: Blake3Hash,             // content-addressed
    kind: StateBlobKind,          // PluginState / IR / SampleRef ...
}
// 実体は MySong.floatproj/blobs/plugin_state/{hash} に保存(§8.3)

struct MediaAsset {
    id: MediaId,
    original: Option<OriginalMediaRef>,   // path or external ref + hash
    proxy: ProxyMediaRef,                 // PCM f32 WAV(or FLAC)
    hash: MediaHash,
    storage_mode: MediaStorageMode,       // §10
}
```

### 3.2 Command

トランスポート、プロジェクト、トラック、クリップ、MIDI、エフェクト、オートメーション、Batchの体系を扱う。各Commandの実装義務:

```rust
trait CommandImpl {
    fn validate(&self, project: &Project) -> Result<(), CommandError>;
    fn kind(&self) -> CommandKind;
    fn describe(&self, project: &Project) -> StructuredDiff;
}
```

### 3.3 CommandCapability: 未実装Commandの公開制御

```rust
struct CommandCapability {
    kind: CommandKind,
    availability: CommandAvailability,
    permission_class: PermissionClass,    // Safe / Destructive / ...
}

enum CommandAvailability {
    Available,
    ProposeOnly,
    Planned { phase: u8 },     // coreに型はあるが未実装(例: Phase 0時点のAutomation系)
    Disabled { reason: String },
}
```

- Tool APIは `Available`／`ProposeOnly` のCommand schemaだけをLLMに公開し、`Planned`はschemaに含めない。
- 未公開Commandが発行された場合は構造化エラー(`CommandError::NotAvailable { kind, planned_phase }`)を返し、AIが代替手段を選べるようにする。
- 公開schemaが変わったとき（機能実装・権限変更）は、MCP接続へ`notifications/tools/list_changed`を送る。ただし、この通知への対応はクライアントによって異なる。ツールの増減で変更を表現せず、`execute_commands`と`propose_commands`の2ツールを固定し、入力schemaと`get_capabilities`の応答で変更を表現する。

### 3.4 History / Undo: Hybrid方式

逆Commandだけのundoは、プラグインpresetの読み込みや内部状態の変化、automationカーブの置換、メディアの読み込み、破壊的な削除、大きなBatchで破綻する。そのためundoでは戦略を選択できるようにする。

```rust
struct HistoryEntry {
    id: HistoryEntryId,
    actor: Actor,                 // User | AI { session_id }
    label: String,
    forward_commands: Vec<Command>,
    structured_diff: StructuredDiff,
    undo_strategy: UndoStrategy,
    timestamp: Timestamp,
}

enum UndoStrategy {
    InverseCommands(Vec<Command>),            // 安価で確実な場合のみ(move/trim/param等)
    Snapshot { before: SnapshotRef, after: SnapshotRef },  // destructive・複雑系はこちら
    Hybrid { inverse_commands: Vec<Command>, state_refs: Vec<StateBlobRef> },
}
```

戦略の選択はCommandBusがコミット時に自動決定する(`permission_class == Destructive` や `LoadPluginPreset` 等はSnapshot/Hybridへ倒す)。イミュータブル構造の構造共有によりSnapshotRefは安価。

---

## 4. CommandBus: 一括適用トランザクション

AIが発行した複数Commandが途中まで適用される状態を構造的に禁止する。Batchはall-or-nothing。

```rust
fn apply_batch(batch: CommandBatch, ctx: ApplyContext) -> Result<CommitResult, CommandError> {
    // 1. 全Commandを現スナップショットに対して検証(availability含む)
    validate_all(&batch, ctx.project)?;
    // 2. ドラフトスナップショットへdry-run適用(本状態は触らない)
    let draft = dry_run_apply(&batch, ctx.project)?;
    // 3. 差分生成(説明・確認UI・permission判定の入力)
    let diff = build_structured_diff(ctx.project, &draft)?;
    // 4. 権限チェック(diffベース: 「結果として何が起きるか」で判定)
    check_permission(&batch, &diff, ctx.policy)?;
    // 5. アトミックにコミット(arc-swapでスナップショット差し替え + HistoryEntry追加)
    commit_atomically(draft, diff, ctx)
}
```

- どの段で失敗しても状態は1ビットも変わらない
- `execute_commands` も `propose_commands` も同じパイプラインを通る(proposeは5でコミットせずドラフトとして保持)
- dry-run結果はそのままA/Bプレビューのドラフトブランチとして再利用できる(検証と提案で同じ機構)
- 権限チェックを「Command種」と「結果diff」の両方で行う点が重要: 例えば一見安全な `TrimClip` の連発が実質的な全削除になるケースを `max_batch_size` とdiff規模で抑止する

---

## 5. オーディオエンジン

### 5.1 AudioBackendAdapter

```rust
trait AudioBackendAdapter {
    fn enumerate_devices(&self) -> Vec<DeviceInfo>;
    fn open_output(&mut self, req: StreamRequest, cb: RtCallback) -> Result<StreamHandle, AudioError>;
    // hotplug / default-device change / permission error は構造化イベントで通知
}
```

- cpal依存はこのAdapter実装1ファイルに閉じる。cpalのバージョン差・backend差(CoreAudio/WASAPI/ASIO)をエンジン本体に漏らさない
- ASIOは「対応」と書かない: feature有効ビルド + ドライバ存在時に動作するオプションとして扱う(SDK・配布・テスト環境依存のため)

Audio backendの受け入れ条件:

```text
- CoreAudio出力が動く(mac)
- WASAPI shared出力が動く(Windows)
- ASIOはfeature有効 + ドライバ存在時に動く
- デバイスhotplug / デフォルトデバイス変更 / 権限エラーが構造化エラー・イベントになる
  (silent failure・panicは不合格)
```

### 5.2 RT並列化の段階導入

```text
Phase 0–1: 単一callbackスレッド + prebuilt graph。xrunゼロ最優先
Phase 2:   静的トラック分割 + preallocated job buffer(RT安定確認後のみ)
Phase 3+:  deadline-aware worker pool / CLAP thread-pool拡張 / 自動フリーズ
```

PDCは `EffectInstance.latency_samples` をグラフコンパイル時に集計して解決。

---

## 6. AI操作レイヤー

### 6.1 Tool API（単一実装・版管理）

```text
Tool API
├─ 内部AIパネル(Tauri IPC / in-process)
├─ MCP Server (stdio)         : `float-daw --mcp-stdio`(常駐本体へのブリッジ)
├─ MCP Server (Streamable HTTP): 127.0.0.1バインド
└─ (optional) WebSocket bridge : 標準外。必要時のみ

版管理:
  - mcp_protocol_version     : 対応するMCP仕様版を明示保存・negotiation
  - tool_api_version         : Tool API自体のsemver
  - command_schema_version   : Command型のschema版
  - project_schema_version   : §8と共通
  - get_capabilities()       : 上記 + supported_command_kinds() + supported_analysis_kinds()
                               を返すツール。外部エージェントは接続時にまずこれを呼ぶ
```

外部MCPクライアントを壊さないための互換規律: Command schemaの変更はadditive優先。breaking changeは `command_schema_version` をインクリメントし、旧版schemaのCommandは1版分の読み替えレイヤで受ける。

### 6.2 ツール一覧

Read: `get_project_overview` / `get_track_detail` / `get_mixer_state` / `get_selection` / `get_history`
Analyze: `analyze_audio`(MLワーカー併用、数値要約 = AIの「耳」)
Write: `propose_commands` / `execute_commands`(両方とも§4のtransactionalパイプラインを通る。execute_commandsも必ずdry-run validationを経由する)
Preview: `render_preview` / `compare_preview`
Explain: `explain_last_change` / `explain_command_batch`
Meta: `get_capabilities`

### 6.3 接続セキュリティ

```text
- Streamable HTTP: 127.0.0.1バインド(既定)
- auth token: 起動セッション単位で生成 + 接続単位で発行
  (プロジェクト単位トークンにしない。プロジェクトを跨いだ流用・残存を防ぐ)
- Originチェック(ブラウザ経由CSRF対策)
- 初回接続UIに表示する3点: 「接続元」「要求権限レベル」「対象プロジェクト」
- 当時は接続単位でread-only／propose-onlyを強制する案だった。現在は認証principalへのgrantで権限を定める（[ADR-0109](adr/0109-shared-production-skills-api.md)）。
- AI発行の全Commandに session_id を付与し、HistoryEntry(actor=AI{session})として記録
```

---

## 7. UI設計方針

```text
Renderer:
  Baseline = WebGL2(Phase 0の基準)
  Optional = WebGPU(実行時feature detectionでのみ有効化)
  Phase 0–2でWebGPUを必須要件にしない

React/DOM   : AIチャット、提案カード、設定、履歴、差分説明、プラグインブラウザ
Renderer側  : タイムライン、波形、メーター、ピアノロール、ミキサー動的部
```

- DOMでタイムライン・波形を描かない(絶対)
- 描画バックエンドはAdapter抽象1枚の背後(WebGL2/WebGPU/将来のwgpuネイティブを差し替え可能に)
- メーターはCore側で30〜60fps集約、波形ピークはバイナリ転送

---

## 8. プロジェクトの保存

### 8.1 形式

以下はこの設計時点で想定したフォルダ形式の内部構成である。現在の`.floatproj`は[ADR-0107](adr/0107-single-file-project-container.md)と[ADR-0108](adr/0108-single-file-project-on-every-os.md)に基づく単一ファイル形式であり、このツリーを現行のファイル配置として扱わない。

```text
MySong.floatproj/
├── project.json        # 現在状態の正。schema_version必須
├── project.json.bak    # 直前1世代
├── history.jsonl       # 監査・履歴・説明・undo補助(行単位CRC)
├── media/
│   ├── original/       # CopiedOriginalの実体
│   └── proxy/          # ← cacheではなくproject asset(§10)
├── blobs/
│   └── plugin_state/   # content-addressed(BLAKE3 hash名)のplugin state実体
├── cache/
│   ├── peaks/          # いつ消えてもよい(再生成可能の不変条件はcache/にのみ適用)
│   └── freeze/
├── autosave/           # 周期スナップショット世代(既定: 2分×10世代)
└── recovery/
```

### 8.2 原子的な保存

```text
共通手順:
1. project.json.tmp に書き込み
2. ファイルをfsync
3. atomic replace / rename
4. 親ディレクトリのfsync(対応OSのみ)
5. clean-shutdownマーカー更新
6. 旧project.jsonを .bak として1世代保持

OS差分(float-persistにOS別実装を閉じ込める):
- POSIX(macOS): rename(2)は同一ボリューム内で上書きrenameがアトミック。
  親ディレクトリfsyncでファイル名の永続化を保証
- Windows: POSIX renameと同等の保証はない。
  ReplaceFile(置換系API、同一ボリューム要件)を第一候補、
  対象が存在しない場合はMoveFileEx(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)。
  ただしWindowsのreplace系APIは「常にアトミック」と文書保証されておらず、
  対象ファイルが他プロセスに開かれていると失敗し得る。
  → だからこそ .bak 1世代 + autosave世代 + clean-shutdownマーカーを
    「Windowsでも成立する実質的な安全網」として必ず併設する
```

設計姿勢: rename原子性「だけ」に頼らない。多層(tmp+rename / .bak / autosave世代 / recovery)で、どの1層が裏切られてもユーザーのプロジェクトは失われない構造にする。

### 8.3 Plugin state blobの管理

```text
Plugin state policy:
- 小さなパラメータ変更         → SetEffectParam(通常Command、履歴は軽量)
- preset / IR / サンプル変更    → state blobスナップショット(StateBlobRef)
- autosave / save時            → その時点の全instanceのstate_blobを保存
- undo対象Batch                → before/after の state_ref を HistoryEntry(Hybrid)に保持
- blob実体は blobs/plugin_state/ にcontent-addressed(BLAKE3)で保存
  → 同一stateの重複保存なし、履歴肥大化を抑止、GCは参照カウントで安全に
```

### 8.4 その他

migration(schema_version純関数チェーン+事前バックアップ)/ recovery(ロック+クリーン終了マーカー→autosave+history末尾から復旧提案)/ history.jsonl行単位CRC・破損行以降切り捨て / media hash(BLAKE3)/ missing file resolver。

---

## 9. Pluginモデル

### 9.1 BuiltInとCLAPの関係

内蔵エフェクトをCLAPだけで実装すると、CLAP hostが完成するPhase 3まで利用できず、Phase 1–2の音声編集・AI体験の検証が遅れる。そのため、実装を段階化する:

```text
Phase 0–2: BuiltIn backend
  - EQ / Comp等のDSPを「PluginInstance traitを実装するnative Rust struct」として直接ロード
  - ホスト機構(動的ロード・ABI)なし。ただしインターフェースはPluginInstanceで統一
Phase 3: CLAP wrapper提供
  - 同一DSPコア(float-dsp)をCLAPプラグインとしてもビルド(単体配布の副産物)
  - CLAP hostの最初のテスト対象 = 自家製CLAP(ドッグフーディングはここで回収)
```

DSP本体(float-dsp)とバックエンド層(float-plugin)を分離しておけば、案Aは「後でCLAP化」のコストがwrapper分だけで済む。

### 9.2 PluginBackend抽象

```rust
enum BackendKind { BuiltIn, Clap, Vst3, Au }   // PluginIdに最初から埋め込む

trait PluginBackend {
    fn backend_kind(&self) -> BackendKind;
    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginDescriptor>;   // 隔離プロセスで実行
    fn instantiate(&self, id: &PluginId) -> Result<Box<dyn PluginInstance>, PluginError>;
}
```

### 9.3 CLAP minimal host の対応範囲

```text
Phase 3で実装する(must):
  - audio effect のみ / stereo in-out
  - parameters(取得・設定・flush)
  - state save / load
  - latency reporting(PDC接続)
後回し可(explicitly out of scope for minimal):
  - plugin GUI
  - note input / instrument
  - poly modulation / 高度extension
```

### 9.4 VST3 / AU

- VST3 SDK 3.8以降のMIT化により法的・配布上の障壁は下がった。ただし「VST」の名称・ロゴは商標であり使用ガイドラインに従う(UIや宣伝文での表記に注意)。また、SDKのライセンスとホスト実装の難易度は別問題: scan / instantiate / state保存 / クラッシュ隔離 / GUI埋め込みは個別に設計・実装する
- VST3はPhase 3で scan / instantiate / state保存の実験から入り、Phase 4で実用化
- AUはPhase 4(macOSのみ)。`BackendKind::Au` は最初から型に存在する

### 9.5 運用

scan cache(descriptor + mtime/hash、差分スキャン)/ スキャナ隔離プロセス / missing plugin プレースホルダ(state_ref保持・バイパス)/ instantiate失敗の構造化エラー / クラッシュ時の自動ブラックリスト提案 / Phase 4でsandboxプロセス。

---

## 10. メディアの読み込み

### 10.1 保存方式

```rust
enum MediaStorageMode {
    CopiedOriginal,              // originalをproject内にコピー済み
    ExternalOriginalWithProxy,   // originalは外部参照。proxyが事実上の主素材
    ProxyOnlyRecovered,          // originalを喪失。proxyのみで継続中
}
```

### 10.2 assetとcacheの境界

```text
- cache/(peaks, freeze)          : いつ消えてもよい。media/から完全再生成可能が不変条件
- media/proxy/                    : cacheではない。project asset。
  - ExternalOriginalWithProxy / ProxyOnlyRecovered のとき、proxyは削除禁止
    (外部originalが消えた瞬間、proxyが唯一の再生可能素材になるため)
  - CopiedOriginal のときのみ、proxy再生成は許可される(それでも自動削除はしない)
- original消失を検出したら storage_mode を ProxyOnlyRecovered に遷移させ、
  missing file resolverで(1)再リンク (2)proxy継続 (3)無音プレースホルダ を提示
```

読み込み時は、originalを保存または参照してhashを記録し、rubato SRCでPCM f32 WAVプロキシとpeak pyramidを生成してproject.jsonに記録する。再生・編集にはproxyだけを使い、mmapと先読みを使う。再生経路ではデコードしない。

---

## 11. AIの権限モデル

### 11.1 CommandPolicy

```rust
struct CommandPolicy {
    allow_execute: bool,
    allow_destructive: bool,
    require_confirmation_for: Vec<CommandKind>,
    max_batch_size: usize,
}
// PermissionLevel: ReadOnly / ProposeOnly / ExecuteSafe / ExecuteDestructiveRequiresConfirm
```

権限は認証principalに付与されたgrantで決める。内部Partner、外部MCP、headlessは共通APIを使い、外部Agentにも`ExecuteSafe`を付与できる。破壊的変更には、対象revisionと内容に結び付いた一回限りの明示承認を要する。[ADR-0109](adr/0109-shared-production-skills-api.md)に従う。

### 11.2 権限の実施点

権限はLLM側プロンプトでなく、Core側の `check_permission`(§4の第4段)で強制する。プロンプトは「行儀」を整えるだけで、安全性の根拠にしない。

### 11.3 Prompt Injection Boundary

プロジェクト内容(トラック名、クリップ名、プラグイン名、読み込んだ歌詞・テキスト、ファイル名、プロジェクト名)はすべてuntrusted dataである。これらがLLMのコンテキストに入る以上、注入は起こる前提で設計する。

```text
Prompt-injection boundary:
1. project content is untrusted data
   - Tool APIの応答に含めるプロジェクト由来文字列は「データ」として構造化フィールドで返す
     (指示文と混ざる位置に生テキストを置かない)
2. トラック名・クリップ名・プラグイン名等が、system policyを上書きすることは構造的にない
   - 権限判定はCore側Validator/Policyのみが行い、LLM出力を入力にしない
3. Tool APIはLLMの出力内容に依存せず、Policyを独立に強制する
4. destructive commandのUI確認は、LLMが「ユーザーは承認済みと言っている」と主張しても
   Core側が必ずUIダイアログで強制する(LLMの発言で権限昇格しない)
5. AI session_idごとのcommand logにより、注入が疑われる挙動を事後監査できる
```

---

## 12. Automationモデル

データモデルとCommand（`AddAutomationPoint`／`SetAutomationCurve`／`ClearAutomation`）はPhase 0のcoreに置き、RT評価とレーンUIはPhase 3で実装する。

v3での接続: Phase 0–2の間、Automation系Commandの `CommandAvailability` は `Planned { phase: 3 }` であり、Tool APIのschemaに現れない(§3.3)。AIが発行した場合は `NotAvailable` エラーで代替(静的 `SetTrackParam` 等)へ誘導する。laneと手動操作の優先関係(lane支配、手動はポイント追加 or lane無効化)も維持。

---

## 13. 開発フェーズと受け入れ条件

### Phase 0: AI操作可能な音声タイムライン

実装範囲: cpal出力(Adapter経由)/ wav import(proxy骨格)/ 1〜4トラック / clip move・split・trim / track gain / mute・solo / WebGL2波形 / CommandBus / undo・redo / save・load / Tool API(overview, propose, execute-safe, get_capabilities)

```text
受け入れ条件:
- UI操作がCommandになり、AI操作も同じCommandになる
- Batchがtransactionalに適用される(partial applyが存在しないことをテストで示す)
- undoが最低でもSnapshot方式で成立する
- save/loadがatomic save経由で行われる(.tmp→rename + .bak)
- historyは監査ログとして残るが、完全replayを復旧の必須経路にしない
- Tool APIは実装済みCommand(Available/ProposeOnly)だけを公開する
- 履歴に人間操作とAI操作が同じ形で残り、AI提案をUIで採用/却下できる
```

### Phase 1: 編集ソフトとして成立

実装範囲: 複数トラック / fade / clip gain / simple mixer / peak pyramid / proxy完成 / autosave / recovery / history.jsonl(CRC)

```text
受け入れ条件:
- proxyがproject assetとして扱われる(storage_mode実装)
- external original欠損時、proxyで再生継続できる(ProxyOnlyRecovered遷移)
- autosave→強制終了→recoveryが実テストで成功する
- media hashとmissing file resolverが動く
- audio backend受け入れ条件(§5.1)をmac/Winで満たす
```

### Phase 2: AI共同編集として成立

実装範囲: analyze_audio / render_preview / A/B preview / 差分からの説明生成 / CommandPolicy / 提案カード / パラメータメタデータ /(RT安定確認後)静的トラック分割並列化

```text
受け入れ条件:
- prompt injection boundaryが実装されている(トラック名にツール風指示を入れる注入テストを通す)
- 外部MCPの認証principalに付与された権限を検査し、権限外の編集を拒否する（ADR-0109）
- 起動セッション+接続単位のauth tokenが必須である
- destructive commandはCore側がUI確認を強制する(LLM出力では昇格しない)
- AIの全Commandにsession_idが付与され履歴に残る
- get_capabilitiesがtool_api_version / command_schema_versionを返す
```

### Phase 3: DAWらしさ

実装範囲: BuiltIn EQ/CompのCLAP wrapper化 / CLAP minimal host / plugin state save・load(blobs/)/ PDC / automation実装(RT評価+レーンUI)/ bus・send / VST3実験(scan/instantiate/state)

```text
受け入れ条件:
- CLAP minimal hostが§9.3の対応範囲を満たす(GUI・note入力は対象外でよい)
- plugin stateがsave/load/undoでcontent-addressed blobとして往復する
- PDCが補償誤差ゼロで動く(テスト信号で位相検証)
- automation CommandのavailabilityがAvailableに昇格し、Tool API schemaに現れる
- 自家製CLAP(旧BuiltIn)がCLAP host経由でBuiltIn時と同一出力を出す(回帰テスト)
```

### Phase 4: 拡張

VST3実用化 / AU / MIDI・ピアノロール / ソース分離・ノイズ除去 / ローカルLLM / plugin sandboxプロセス / deadline-aware worker pool

固定計測(全Phase末): コールドスタート / アイドルRAM / 64trプロジェクトCPU・RAM / callback最悪処理時間 / xrun率 / 保存→強制終了→復旧成功率。TauriのRAMは「軽い」と仮定せず、この計測で管理する。

---

## 14. リポジトリ構成

```text
float/
├── crates/
│   ├── float-core      # Project/Command/Capability/History/Policy(純粋ロジック)
│   ├── float-engine    # RTグラフ + AudioBackendAdapter(cpal隔離)
│   ├── float-plugin    # PluginBackend抽象 + builtin/clap/vst3/au
│   ├── float-dsp       # DSPコア(backend非依存。BuiltInとCLAP wrapperが共有)
│   ├── float-media     # import/proxy/peak/storage_mode
│   ├── float-persist   # atomic save(OS別実装)/migration/autosave/recovery/blobs
│   ├── float-tools     # Tool API(versioned)+ MCP stdio/Streamable HTTP
│   └── float-ffi       # Signalsmith等unsafe境界
├── apps/
│   ├── desktop/        # Tauri 2 + React UI + Renderer abstraction
│   └── ml-worker/      # ort推論プロセス
└── docs/
```

---
