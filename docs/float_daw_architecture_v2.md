# Float DAW 技術選定・アーキテクチャ設計書 v2

作成日: 2026-06-11
対象: Float DAW(AI共同制作前提のDAW)の再設計
前提資料: `float_daw_concept_brief.md` / `float_daw_design_review_for_agent.md`(v1評価: 8/10)
v1からの主な変更: プロセスモデル修正、MCP標準Transport準拠、Plugin Model追加、Automation Model追加、Persistence強化、Media Proxy方式、AI Permission Model追加、Worker Pool後退

---

## 0. 中心命題

> **Float DAW は「AIが操作できるDAW」ではなく、「人間とAIが同じ編集言語を使うDAW」である。**

その編集言語が `Command` である。UIのドラッグも、AIの提案も、オートメーションの追加も、プラグインのプリセット読込も、すべて同一の `Command` 型に正規化されて `CommandBus` を通る。

**絶対規律(違反する実装はレビューで弾く):**

1. UIは状態を直接変更しない。UI操作は必ず `Command` に変換する
2. AI操作も同じ `Command` を発行する。AI専用の操作経路を作らない
3. `CommandBus` を通らない状態変更は存在しない
4. undo / redo / history / explanation / preview / permission は、すべて `Command` を基準にする

この一本化により、以下が単一の仕組みの帰結として得られる:

| 要件 | 帰結 |
|---|---|
| AIが主要操作を横断実行 | Commandが存在する操作 = AIが実行できる操作 |
| 説明可能性 | Commandの構造化差分から説明を機械生成 |
| undo・比較 | Command = undo単位。人間とAIの操作が同一履歴に並ぶ |
| 手動とAIの共存 | 同じ直列化キューを通るため状態の食い違いが構造的に起きない |
| 権限制御 | 許可するCommand種の制御 = AI権限の制御(§14) |

---

## 1. 技術スタック(結論一覧)

| レイヤ | 採用 | 補足 |
|---|---|---|
| オーディオエンジン | **Rust** | RT安全性・メモリ安全・モダンエコシステム |
| デスクトップシェル | **Tauri 2** | Core(Rust)/WebViewのプロセス分離。Electron比でRAM・配布サイズが大幅に軽い |
| UI | **React + TypeScript** | DOM側は文書的UI専用(§6) |
| タイムライン描画 | **WebGL2 自前レンダラ**(WebGPUへ段階移行) | WebGPUはSafari 26.0(2025/9)で標準化済みだが、旧macOSのWKWebViewでは使えないためWebGL2をベースラインとする |
| オーディオI/O | **cpal**(CoreAudio / WASAPI / ASIO) | 活発に保守。WASAPI/ALSAのRT優先度設定、ASIO int24等が近年追加 |
| デコード | **Symphonia** | wav/flac/mp3/aac/ogg。**import時のproxy生成にのみ使用**(§13) |
| リサンプリング | rubato | proxy生成・SRC変換用 |
| FFT / 解析 | realfft / rustfft | |
| タイムストレッチ | Signalsmith Stretch(C++/FFI) | `float-ffi` にunsafeを隔離 |
| プラグイン | **抽象化レイヤ + BuiltIn / CLAP(clack-host)→ VST3 → AU** | VST3 SDKは3.8(2025/10)で**MITライセンス化**。退路コストが大幅に低下(§12) |
| 内蔵エフェクト | CLAPプラグインとして自作 | ドッグフーディング |
| 状態管理 | コマンドソーシング + イミュータブルスナップショット(arc-swap) | |
| AI接続 | **Tool API を中核に、MCP stdio / MCP Streamable HTTP / 内部パネル(Tauri IPC)の3面**で公開 | MCP仕様(2025-11-25)の標準Transportはstdio + Streamable HTTPの2つ。WebSocketは標準ではないため不採用(必要時のみoptional bridge) |
| ML推論 | ONNX Runtime(ort)別プロセス | クラッシュ・RAM隔離 |
| プロジェクト形式 | ディレクトリ型 + **schema_version / migration / autosave / atomic save**(§11) | |
| ビルド/配布 | cargo workspace + Tauri bundler / GitHub Actions | mac universal / Windows |

v1からの選定変更点: MCP Transport(WebSocket→標準準拠)、VST3の位置づけ(ライセンス事情の好転により前倒し可能)、Symphoniaの役割(再生時デコード→import時proxy生成)。

---

## 2. プロセスモデル(v1の「単一プロセス」を修正)

Tauriは Core Process と WebView Process が分離している。オーディオエンジンは必ず **Core Process(Rust)側** に置く。

```text
Float DAW
├─ Tauri Core Process (Rust)
│  ├─ Engine Core
│  │   ├─ CommandBus(直列化・検証・適用)
│  │   ├─ Project State(イミュータブルスナップショット)
│  │   ├─ History / Undo / Redo(human + AI 共通)
│  │   └─ Persistence(autosave / recovery / migration)
│  ├─ Audio Service Thread(グラフ構築、ストリーミング先読み、proxy管理)
│  ├─ RT Audio Callback Thread(cpal。割当/ロック/I/O/syscallなし)
│  ├─ Tool API(AI操作の意味論を定義する単一実装)
│  │   ├─ MCP Server (stdio)
│  │   └─ MCP Server (Streamable HTTP, 127.0.0.1)
│  └─ ML Worker Manager(起動・監視・再起動)
│
├─ WebView Process
│  └─ React / TypeScript UI + WebGL2レンダラ
│     (Tauri IPC経由でCommand発行・StateDiff購読。状態は持たない)
│
├─ ML Worker Process(ONNX Runtime)
│  └─ 解析・ノイズ除去・ソース分離。未使用時はRAMゼロ
│
└─ (将来) Plugin Sandbox Process
   └─ クラッシュしやすい外部プラグインの隔離ホスト(Phase 4+)
```

通信経路:

- WebView → Core: Tauri IPC(Command発行、クエリ)
- Core → WebView: イベント(StateDiff、メーター集約30〜60fps、波形ピークはバイナリ転送)
- Service ↔ RT: lock-free ring buffer(rtrb)。グラフ更新はService側で構築→RT側はポインタ差し替えのみ。旧グラフのdropはService側で回収
- Core ↔ ML Worker: ローカルIPC(長さ付きフレーム or gRPC相当の軽量プロトコル)。ジョブは非同期、進捗イベントつき

### 2.1 RTスレッド規律(維持・明文化)

- audio callback内で: ヒープ確保しない / lockしない / ファイルI/Oしない / syscallしない
- UI・AI・MCPからRT状態を直接書き換えない(必ずService経由)
- ストリーミング再生の先読みはService側スレッドが行い、RTはリングから読むだけ
- パラメータ変更はサンプル位置つきイベントとして送り、RT側でスムージング

---

## 3. データモデル

### 3.1 Project(automationとplugin stateを追加)

```rust
struct Project {
    meta: ProjectMeta,            // schema_version, project_id, SR, tempo_map, 拍子
    tracks: Vec<Track>,
    mixer: MixerState,            // バス、センド、マスター
    pool: MediaPool,              // original + proxy + hash(§13)
}

struct Track {
    id: TrackId,
    kind: TrackKind,              // Audio / Midi / Bus / Master
    name: String,
    clips: Vec<Clip>,
    chain: Vec<EffectInstance>,
    automation: Vec<AutomationLane>,   // ← v2追加(§15)
    volume: Db, pan: Pan, mute: bool, solo: bool,
}

struct Clip {
    id: ClipId,
    range: BeatRange,
    content: ClipContent,         // AudioRef { media_id, offset, stretch, fades, gain } | MidiData
}

struct EffectInstance {           // ← v2でplugin state対応(§12)
    id: InstanceId,
    plugin_id: PluginId,          // backend種別を含む(builtin:eq, clap:..., vst3:...)
    params: ParamMap,
    state_blob: Vec<u8>,          // プラグイン内部状態(プリセット・IR等を含む完全状態)
    latency_samples: u32,         // PDC入力
    enabled: bool,
}
```

### 3.2 Command(automation・plugin state操作を追加)

```rust
enum Command {
    // トランスポート
    Play, Stop, Seek { to: BeatTime },
    // プロジェクト
    SetTempo { bpm: f64, at: Option<BeatTime> },
    // トラック
    AddTrack { kind: TrackKind, name: String },
    DeleteTrack { track: TrackId },                          // destructive
    SetTrackParam { track: TrackId, param: TrackParam, value: f64 },
    // クリップ
    MoveClip { clip: ClipId, to: BeatTime, track: Option<TrackId> },
    SplitClip { clip: ClipId, at: BeatTime },
    TrimClip { clip: ClipId, edge: Edge, to: BeatTime },
    SetFade { clip: ClipId, edge: Edge, length: BeatDuration, curve: FadeCurve },
    DeleteClip { clip: ClipId },                             // destructive
    // MIDI
    AddNotes { clip: ClipId, notes: Vec<Note> },
    // エフェクト
    InsertEffect { track: TrackId, plugin: PluginId, at: usize },
    SetEffectParam { instance: InstanceId, param: ParamId, value: f64 },
    SetEffectEnabled { instance: InstanceId, enabled: bool },
    LoadPluginPreset { instance: InstanceId, preset: PresetRef },   // ← v2追加
    ReplacePluginChain { track: TrackId, chain: Vec<PluginId> },    // destructive
    // オートメーション ← v2追加
    AddAutomationPoint { target: AutomationTarget, time: BeatTime, value: f64 },
    SetAutomationCurve { target: AutomationTarget, points: Vec<AutomationPoint> },
    ClearAutomation { target: AutomationTarget, range: Option<BeatRange> },
    // 複合
    Batch { label: String, commands: Vec<Command> },         // 1 undo単位・1説明単位
}
```

各Commandは次のメタ操作を実装する:

- `validate(&self, &Project) -> Result<(), CommandError>`(存在しないID等は適用前に拒否。エラーは構造化してAIに返し、自己修正を可能にする)
- `kind(&self) -> CommandKind`(権限判定に使用。§14)
- `describe(&self, &Project) -> StructuredDiff`(対象・操作・before→after。説明生成の事実部分)

### 3.3 履歴・プレビュー

- 履歴エントリ = `{actor: User|AI{session}, label, commands, structured_diff, timestamp}`
- AIの提案はドラフトブランチ(`base_snapshot + draft_commands`)に適用し、A/Bトグルで試聴比較 → 採用でコミット、却下で破棄
- イミュータブル構造のためブランチは安価。エンジンはスナップショット切替で再生対象を変える

---

## 4. AI操作レイヤ

### 4.1 Tool API(単一の意味論、3つの入口)

AI操作の意味論(ツールの定義・入出力・権限チェック)は Core Process 内の **Tool API** として一度だけ実装し、3つの入口から同じものを公開する:

```text
Tool API(単一実装)
├─ 内部AIパネル: Tauri IPC / in-process呼び出し(MCPを経由しない)
├─ MCP Server (stdio): Claude Desktop / Claude Code 等が子プロセスとして起動
├─ MCP Server (Streamable HTTP): 127.0.0.1バインド。常駐Float DAWへ外部エージェントが接続
└─ (optional) WebSocket bridge: 標準外。必要が生じた場合のみ追加
```

MCP仕様(2025-11-25)の標準Transportはstdioと Streamable HTTPの2つであり、これに準拠する。stdio用に薄いランチャ(`float-daw --mcp-stdio`、起動中のFloat DAW本体へ接続するブリッジ)を提供すると、Claude Desktop等の「子プロセス起動」モデルと常駐アプリの両立ができる。

### 4.2 ツール一覧

```text
Read:
  get_project_overview()          テンポ・拍子・トラック一覧・長さ・直近履歴
  get_track_detail(track_id)      クリップ配置・チェーン・automation・パラメータ
  get_mixer_state()               音量/パン/センド/メーターピーク統計
  get_selection()                 ユーザーの現在の選択(文脈把握)
  get_history(n)                  直近の操作(human + AI)

Analyze(MLワーカー併用、数値要約をテキストで返す = AIの「耳」):
  analyze_audio(target, kind)     ラウドネス、スペクトル要約、無音区間、クリップ検出

Write:
  propose_commands(batch)         ドラフト適用 → UI差分表示 → A/B試聴 → 採用/却下
  execute_commands(batch)         CommandPolicyが許可する安全な操作のみ即時適用

Preview:
  render_preview(range)           範囲をオフラインレンダリングし解析結果を返す
  compare_preview(base, draft)    2状態の解析差分(LUFS差、帯域バランス差など)

Explain:
  explain_last_change()           直近Batchの構造化差分
  explain_command_batch(batch)    任意Batchの事前説明(適用前に「何が起きるか」)
```

設計原則: 読み取りは意味単位で集約、書き込みは `propose_commands` / `execute_commands` の2本に一本化。ツールを安易に増やさない(LLMの操作精度を守る)。

### 4.3 説明可能性

- 事実部分(何をどう変えたか)はエンジンの `StructuredDiff` が保証する
- 平易な文章化・比喩・習熟度適応はLLMが担う
- この分担により、説明のハルシネーションを構造的に防ぐ

---

## 5. リアルタイムオーディオ(Worker Pool後退版)

「速い」より先に「落ちない・途切れない」。並列化は段階導入する。

```text
Phase 0–1: 単一audio callbackスレッド + prebuilt graph
  - 並列化しない。直列処理でxrunゼロを最優先
  - グラフはService側で完全構築し、RTは実行だけ
  - ストリーミング先読みリングのアンダーラン検出と計測を入れる

Phase 2: 静的なトラック単位分割
  - preallocated job buffer、起動時確保の固定ワーカー
  - lock-freeに近い通知(seqlock / event count)
  - 分割は静的(グラフコンパイル時に決定)。動的スケジューリングはまだしない

Phase 3+: deadline-aware worker pool
  - work-stealing、CLAP thread-pool拡張対応
  - 自動フリーズ/クリップキャッシュ(変更のないトラックはキャッシュ再生)
```

スケール戦略(多トラック耐性)は次の3層で、上から順に効かせる:

1. フリーズ/キャッシュ(CPU天井の実質撤廃。Phase 3)
2. 並列レンダリング(コア数スケール。Phase 2–3)
3. 無音スキップ・画面外メーター間引き(常時)

PDC(レイテンシ補償)は `EffectInstance.latency_samples` を入力に、グラフコンパイル時に解決する。

---

## 6. UI設計方針

役割分担を固定する:

```text
React / DOM(文書的UI):
  AIチャット、提案カード、設定、履歴パネル、差分説明、プラグインブラウザ

WebGL2(高頻度・大量描画):
  タイムライン、波形、メーター、ピアノロール、ミキサーの動的部分
```

- DOMでタイムライン・波形を描かない(絶対)
- WebGL2を共通ベースラインとし、WebGPUは検出時に有効化する描画バックエンド抽象を1枚かませる(macOS 26+/WebView2では順次WebGPUへ)
- メーター更新はCore側で30〜60fpsに集約してから送る(IPC乱発禁止)
- 波形ピークはバイナリ(ArrayBuffer)で転送
- レイアウト: 左=タイムライン(主役)、右=AIパネル(常駐・畳める)、下=ミキサー/エディタ

---

## 7. リスクと退路(v2更新)

| リスク | 影響 | 退路・対策 |
|---|---|---|
| WebView性能不足(タイムライン) | UI体験 | 描画はWebGL2に隔離済 → レンダラのみwgpuネイティブ移植可。エンジン無傷 |
| mac/Win WebView差異 | UI不具合 | GPU描画統一 + スクリーンショットE2E。差はDOM部に限定 |
| 旧macOSのWebGPU不可 | 描画性能 | WebGL2ベースライン方針で吸収済 |
| 外部プラグインのクラッシュ | DAW巻き込み | Phase 4でsandboxプロセス。それまではスキャナのみ隔離プロセス化(§12) |
| FFI境界(Signalsmith等) | 安全性 | `float-ffi` 1クレートにunsafeを閉じ込める |
| ツール増殖によるAI精度低下 | AI体験 | Read集約 + Write2本の現設計を維持 |
| history.jsonl破損 | 復旧不能 | 行単位CRC + 破損行以降の切り捨て復旧(§11) |

---

## 8. 開発フェーズ(修正版)

### Phase 0: AI操作可能な音声タイムライン(DAW全部を作らない)

```text
cpal出力 / wav import(proxy生成の骨格込み)/ 1〜4オーディオトラック
clip move・split・trim / track gain / mute・solo
WebGL2波形表示 / CommandBus / undo・redo / project save・load
Tool API: get_project_overview / propose_commands / execute_commands(safe)
```

この段階で検証すること(= Float DAWの核の検証):

- UI操作がCommandになる
- AI操作も同じCommandになる
- undoが効く
- 履歴に人間操作とAI操作が同じ形で残る
- AI提案をUIで採用/却下できる

### Phase 1: 編集ソフトとして成立

```text
複数トラック / fade / clip gain / simple mixer / peak pyramid
audio proxy生成の完成 / autosave / recovery / missing file handling / history.jsonl
```

### Phase 2: AI共同編集として成立

```text
analyze_audio / render_preview / A/B preview / 差分からの説明生成
CommandPolicy / propose-onlyモード / AI提案カード / パラメータメタデータ
静的トラック分割の並列化(RT安定が確認できた場合のみ)
```

### Phase 3: DAWらしさ

```text
内蔵EQ / 内蔵Comp(CLAP) / CLAP host minimal(clack-host)
plugin抽象化 / plugin state保存・復元 / PDC / automation実装 / bus・send
VST3ホスティング着手(SDKはMIT化済みのため法的障壁なし)
```

### Phase 4: 拡張

```text
VST3完成 / AU(macOS)/ MIDI・ピアノロール / ソース分離・ノイズ除去
ローカルLLM / plugin sandboxプロセス / deadline-aware worker pool
```

各フェーズ末の計測(固定): コールドスタート時間 / アイドルRAM / 64trプロジェクトのCPU・RAM / callback最悪処理時間 / xrun率 / 保存→強制終了→復旧の成功率。

---

## 9. リポジトリ構成

```text
float/
├── crates/
│   ├── float-core      # Project/Command/History/Policy(純粋ロジック)
│   ├── float-engine    # RTグラフ、cpal、(後に)worker pool
│   ├── float-plugin    # PluginBackend抽象 + builtin/clap/vst3/au(§12)
│   ├── float-dsp       # 内蔵エフェクトのDSP本体、解析
│   ├── float-media     # import/proxy/peak pyramid/cache(§13)
│   ├── float-persist   # save/load/migration/autosave/recovery(§11)
│   ├── float-tools     # Tool API + MCP(stdio / Streamable HTTP)
│   └── float-ffi       # Signalsmith等のunsafe境界
├── apps/
│   ├── desktop/        # Tauri 2(src-tauri + React UI)
│   └── ml-worker/      # ortベース推論プロセス
└── docs/
```

---

## 10. Process Model(章として明示)

§2の通り。要点の再掲:

- **Tauri Core Process**: Engine Core / Audio Service Thread / RT Callback Thread / CommandBus / Project State / History / Tool API・MCP / ML Worker Manager
- **WebView Process**: UIのみ。状態を持たず、Commandを発行しStateDiffを購読する
- **ML Worker Process**: ONNX推論。隔離・遅延起動・未使用時RAMゼロ
- **(将来)Plugin Sandbox Process**: 外部プラグイン隔離

オーディオエンジンをWebView側に置くことは、いかなる理由でも行わない。

---

## 11. Project Persistence

### 11.1 形式

```text
MySong.floatproj/
├── project.json        # 構造。schema_versionを必ず含む
├── history.jsonl       # コマンドログ(追記型、行単位CRC付き)
├── media/
│   ├── original/       # 取り込んだ元ファイル(または外部参照の記録)
│   └── proxy/          # 編集・再生用PCM(§13)
├── cache/
│   ├── peaks/          # 波形ピークピラミッド(.fpk)
│   └── freeze/         # フリーズ済みレンダリング
├── autosave/           # 周期スナップショット(世代管理、既定: 2分間隔×10世代)
└── recovery/           # クラッシュ検出時の復旧データ
```

```json
// project.json 冒頭
{
  "schema_version": 1,
  "app_version": "0.1.0",
  "project_id": "uuid",
  "sample_rate": 48000,
  "tempo_map": [],
  "tracks": []
}
```

### 11.2 保存・復旧の規律

- **Atomic save**: `project.json.tmp` に書く → `fsync` → `rename`。途中クラッシュで旧版が必ず残る
- **Autosave**: 編集アイドル時 + 周期。メインの `project.json` は触らず `autosave/` に世代保存
- **Recovery**: 起動時にロックファイル/クリーン終了マーカーを確認し、異常終了なら `autosave/` + `history.jsonl` 末尾から復旧を提案
- **history.jsonl破損検出**: 行単位CRC。破損行を検出したらそこまでで切り捨てて読み込み、警告を出す
- **Migration**: `schema_version` 不一致時はマイグレータ(v1→v2→…の純関数チェーン)を順に適用。マイグレーション前に元ファイルをバックアップ
- **Media hash**: 取り込み時にBLAKE3等でハッシュを記録。再リンク・重複検出・改変検出に使う
- **Missing file resolver**: 起動時に欠損メディアを列挙し、(1)再リンクUI (2)proxyが残っていればproxyで継続 (3)無音プレースホルダ、の順で提示
- **Cache rebuild**: `cache/` はいつ消えても `media/` から完全再生成できることを不変条件とする

Phase 1までに autosave / recovery / atomic save を必ず入れる。DAWは保存と復旧が弱いと信用を失う。

---

## 12. Plugin Model

### 12.1 Backend抽象

```rust
trait PluginBackend {
    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginDescriptor>;
    fn instantiate(&self, plugin_id: &PluginId) -> Result<Box<dyn PluginInstance>, PluginError>;
}

trait PluginInstance {
    fn activate(&mut self, sr: f64, max_block: usize) -> Result<(), PluginError>;
    fn process(&mut self, ctx: &mut ProcessContext);   // RTセーフ
    fn params(&self) -> &[ParamInfo];                  // id/名前/単位/範囲/平易な説明
    fn save_state(&self) -> Vec<u8>;                   // state_blob
    fn load_state(&mut self, blob: &[u8]) -> Result<(), PluginError>;
    fn latency_samples(&self) -> u32;
}
```

Backend実装順: **BuiltIn(Phase 0〜)→ CLAP(Phase 3, clack-host)→ VST3(Phase 3着手〜4)→ AU(Phase 4, macOSのみ)**。

VST3 SDKは3.8でMITライセンスへ移行したため、v1で想定していたライセンス上の障壁(GPL/proprietaryデュアル)は消えた。CLAP第一級の方針は維持しつつ、VST3対応の優先度を1フェーズ前倒しする。ユーザーの手持ちプラグイン資産は依然VST3が大半であり、実用DAWとしてはVST3が実質Mustである。

### 12.2 Plugin state

- `EffectInstance.state_blob` にプラグインの完全内部状態(プリセット、IR、サンプル参照等)を保存する。パラメータ値だけでは復元できないことを前提にする
- `LoadPluginPreset` をCommand化 → プリセット変更も履歴・undo・AI説明の対象になる
- state変更はCLAPの `state_dirty` 通知等を拾い、history上は「plugin内部状態の変更」として粗粒度に記録(全blobを毎回履歴に積まず、Batch採用時・保存時にスナップショット)

### 12.3 運用設計

- **Scan cache**: スキャン結果(descriptor + ファイルmtime/hash)を永続化し、起動時は差分スキャンのみ。スキャナは隔離プロセスで実行(壊れたプラグインのスキャンクラッシュで本体を巻き込まない)
- **Missing plugin**: 読込時に該当backend/pluginが見つからない場合、チェーン内にプレースホルダ(state_blob保持・バイパス)として保持。後で同プラグインが見つかれば完全復元
- **Crash / load failure**: instantiate失敗は構造化エラーでUI/AIに返す。プロセス内ホスティング中のクラッシュ対策はPhase 4のsandboxで対応し、それまでは「クラッシュレポート + 該当プラグインの自動ブラックリスト提案」で運用
- **PDC**: `latency_samples` をグラフコンパイル時に集計し補償

### 12.4 AIとの接続

- `ParamInfo` の平易な説明メタデータが、AIの提案・説明の材料になる(内蔵エフェクトは全パラメータに必ず付与)
- AIによるプラグイン操作は `SetEffectParam` / `LoadPluginPreset` / `InsertEffect` / `SetEffectEnabled` を基本とし、`ReplacePluginChain` はdestructive扱い(§14)

---

## 13. Media Import Model(proxy方式)

圧縮音源(MP3/AAC等)を直接編集素材として扱わない。シーク精度・ギャップレス性・RT負荷の観点で危険なため、import時にPCM proxyへ正規化する。

```text
import時パイプライン:
1. original を media/original/ にコピー(または外部参照として記録)+ hash計算
2. 編集用proxyを生成
   - 形式: PCM f32 / WAV(プロジェクトSRに変換、rubato)
   - 大容量素材はFLAC proxyも選択可(ディスク優先モード)
3. peak pyramid(.fpk、複数解像度min/max)を生成
4. project.json に original / proxy / hash / 生成パラメータを記録
```

- **再生・編集はproxyのみ**を使う(mmap + 先読みストリーミング、デコードなし)
- originalは再リンク・最終書き出し時の参照・メタデータ用に保持
- WAV/AIFF等の非圧縮importはproxy生成をスキップ可(SR一致時はoriginal=proxy扱い)
- `cache/` 同様、proxyとpeakは originalから再生成可能であることを不変条件とする
- RAM方針: proxyはmmapで全展開しない。デコード済みキャッシュという概念自体が消えるため、v1よりさらにRAM予測が立てやすくなる

---

## 14. AI Permission Model

### 14.1 CommandPolicy

```rust
struct CommandPolicy {
    allow_execute: bool,                       // falseならpropose-only
    allow_destructive: bool,
    require_confirmation_for: Vec<CommandKind>,
    max_batch_size: usize,
}

enum PermissionLevel {
    ReadOnly,                          // 状態取得のみ
    ProposeOnly,                       // 全書き込みがpropose経由
    ExecuteSafe,                       // 安全な小変更のみ即時実行可
    ExecuteDestructiveRequiresConfirm, // 破壊的操作はUI確認必須
}
```

destructive分類(初期): `DeleteTrack` / `DeleteClip` / `ClearAutomation(全範囲)` / `ReplacePluginChain` / `RemoveUnusedMedia` / `RenderOverwrite` / 正規化等の非可逆処理。

運用原則:

- AI操作は**原則 `propose_commands` に倒す**。`execute_commands` が通るのは安全な小変更のみ
- 権限は接続単位(内部パネル / MCP接続ごと)+ プロジェクト単位で設定
- 内部パネルの既定は `ExecuteSafe`、外部MCP接続の既定は `ProposeOnly`

### 14.2 外部接続のセキュリティ

```text
- Streamable HTTPは 127.0.0.1 バインドのみ(既定)
- 起動ごとのランダムauthトークン(接続時に必須)
- Originチェック(ブラウザ経由のCSRF対策)
- 初回接続時にUIで承認ダイアログ(接続元情報を表示)
- プロジェクトごとの許可記憶
- read-only / propose-onlyモードを接続単位で強制可能
- すべてのAI発行Commandをcommand logに記録(actor=AI{session}として履歴と統合)
```

ローカル限定でも油断しない。外部AIにDAW操作権限を渡す設計である以上、権限と監査ログは初期から入れる(Phase 2)。

---

## 15. Automation Model

### 15.1 データモデル(coreにはPhase 0から置く。実装はPhase 3)

```rust
struct AutomationLane {
    target: AutomationTarget,
    points: Vec<AutomationPoint>,      // time順ソート不変条件
}

enum AutomationTarget {
    TrackVolume(TrackId),
    TrackPan(TrackId),
    EffectParam { instance: InstanceId, param: ParamId },
}

struct AutomationPoint {
    time: BeatTime,
    value: f64,                        // 正規化値
    curve: CurveType,                  // Linear / Hold / Bezier{..}
}
```

### 15.2 設計上の位置づけ

- 「サビでボーカルを少し前に出して」のようなAI指示の最終着地点はautomationになることが多い。**AIの表現力の上限はautomation対応で決まる**ため、Command(`AddAutomationPoint` 等)とデータモデルはPhase 0のcoreに最初から含め、再生時評価(RTでの補間)とUI(レーン描画)をPhase 3で実装する
- RT評価: グラフコンパイル時にautomationをサンプル位置つきパラメータイベント列へ展開し、RT側は補間のみ(検索・確保なし)
- 静的な `SetTrackParam` とautomationの優先関係: laneが存在するパラメータはlaneが支配し、手動変更はポイント追加(latch的)かlane無効化を選ばせる——「手動とAIの結果が食い違う」事故をここでも防ぐ

---

## 16. 受け入れ条件(レビュー§8への対応表)

| 条件 | 対応箇所 |
|---|---|
| CommandBusを通らない状態変更が存在しない | §0 絶対規律 / §3 |
| AI操作とUI操作が同じ履歴に残る | §3.3 / §14.2 |
| Tauriのプロセス構造が正しい | §2 / §10 |
| MCPがstdio / Streamable HTTP標準 | §4.1 |
| plugin state保存の設計 | §12.2 |
| schema versionとmigration方針 | §11 |
| autosave / recovery / atomic save | §11.2 |
| media proxy方式 | §13 |
| AI操作権限モデル | §14 |
| Worker Poolを初期必須にしない | §5 / §8 |
