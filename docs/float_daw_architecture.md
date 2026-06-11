# Float DAW 技術選定・アーキテクチャ設計書

作成日: 2026-06-11
対象: Float DAW(AI共同制作前提のDAW)の再設計
前提資料: `float_daw_concept_brief.md`

---

## 0. 設計の最重要判断(先に結論)

コンセプト資料の核は「AIがDAWの外から助言するのではなく、中で操作する」こと。
これを技術設計に翻訳すると、最も重要な決定は **言語でもUIフレームワークでもなく、「編集操作の表現形式」** になる。

> **すべての編集操作を、人間・AI共通の「コマンド」として表現する。**
> UIのドラッグもAIの指示も、同じ `Command` 型に正規化されてエンジンに届く。

この一点から、Must要件のほとんどが自動的に導かれる:

| Must要件 | コマンド一本化による解決 |
|---|---|
| AIが主要操作を横断的に実行できる | コマンドが存在する操作 = AIが実行できる操作。専用AI機能を別途作らない |
| AIの操作内容を説明できる | 各コマンドが構造化された意図・対象・差分を持つ → 説明文を機械生成できる |
| 取り消し・比較がしやすい | コマンド = undoの単位。履歴は人間操作とAI操作が同一タイムラインに並ぶ |
| 手動とAIが衝突しない | 同じ直列化されたコマンドキューを通るので、状態の食い違いが構造的に起きない |
| AIが状態を把握できる | コマンド適用後の状態スナップショットをそのままAIに見せられる |

技術スタックはこの設計を最も無理なく実現できるものを選ぶ。

---

## 1. 技術スタック(結論一覧)

| レイヤ | 採用 | 主な理由 |
|---|---|---|
| オーディオエンジン | **Rust** | RT安全性、メモリ安全、ゼロコスト抽象、モダンなエコシステム |
| デスクトップシェル | **Tauri 2** | システムWebView利用でRAMが軽い。Rustエンジンと同一プロセスで結合できる |
| UI | **React + TypeScript** | 開発速度、エコシステム、maluyuuの既存スタック(TS)と地続き |
| タイムライン描画 | **WebGL2 自前レンダラ**(将来WebGPU) | 数百トラックの波形をDOMで描くのは不可能。GPU描画+仮想化が必須 |
| オーディオI/O | **cpal**(CoreAudio / WASAPI / ASIO) | クロスプラットフォーム、Rustネイティブ |
| デコード | **Symphonia** | pure Rust、wav/flac/mp3/aac/ogg対応 |
| リサンプリング | **rubato** | 高品質SRC、RTセーフな使い方が可能 |
| FFT / 解析 | **realfft / rustfft** | 標準的 |
| タイムストレッチ | **Signalsmith Stretch**(C++/FFI) | 品質と実績。Rustバインディングを薄く書く |
| プラグイン規格 | **CLAP 第一級**(clack)、VST3は後続 | モダン、MIT、スレッドプール/ポリ調変調などDAW側に有利な設計 |
| 内蔵エフェクト | **CLAPプラグインとして自作** | ドッグフーディング。内蔵/外部の境界をなくす |
| 状態管理 | **コマンドソーシング + イミュータブル構造**(im / arc-swap) | undo/redo・AI説明・プレビュー分岐の基盤 |
| AI接続 | **DAW内蔵 MCPサーバ**(WebSocket + stdio) | Claude/ローカルLLMを差し替え可能。エージェント側を選ばない |
| ML推論 | **ONNX Runtime(ort)** 別プロセスワーカー | ノイズ除去・ソース分離など。クラッシュ隔離とRAM隔離 |
| プロジェクト形式 | **ディレクトリ型: JSON(構造) + バイナリ(波形/ピーク)** | 可読・diff可能・部分ロード |
| ビルド/配布 | cargo workspace + Tauri bundler / GitHub Actions | mac(universal)・Windows両対応 |

### 1.1 なぜ JUCE / C++ ではないか

JUCEはDAW開発の王道だが、今回の要件と照らすと:

- 「モダンであること」に対して、C++のメモリ管理・ビルドシステム・モジュール性は重い負債になる
- UIフレームワークとしてのJUCEは古典的で、AIチャット・差分表示・学習支援UIのような「文書的UI」の生産性が低い
- maluyuuの主戦力スタック(TS/Python/Rust寄りのモダン環境)と乖離する
- ただし**DSPの参考実装・アルゴリズム資料としては一級**なので、設計の参照先としては使う

### 1.2 なぜ Electron ではなく Tauri か

- Electron: Chromium同梱でベースRAM 300MB級、配布サイズ100MB級
- Tauri: macはWKWebView、WinはWebView2(OS側に存在)を使うため、ベースRAMが数十MB、配布も10MB台
- 「必要以上にRAMを食わない」要件に直結する
- リスクは**WebViewのレンダリング差異**(mac=WebKit、Win=Chromium)。対策として、音に関わる描画(波形・メーター・タイムライン)は**WebGL2キャンバスに統一**し、ブラウザ差の出るDOM描画はパネル・チャット・設定画面に限定する

### 1.3 なぜ egui / iced(全Rust UI)ではないか

検討に値する対抗馬。利点はWebView差異ゼロ・単一言語。
見送る理由:

- Float DAWのUIは「タイムライン(GPU描画)」と「AIチャット・説明・比較・学習支援(文書的UI)」の二面性を持つ。後者のリッチさ(マークダウン表示、差分ハイライト、インタラクティブな提案カード)はWeb技術が圧倒的に速い
- ただし**エンジンとUIの境界をIPC的に切る設計にしておく**(後述)ので、将来UIだけegui等へ載せ替える退路は残る

---

## 2. プロセス・スレッドアーキテクチャ

```
┌─────────────────────────────── Float DAW (単一プロセス) ───────────────────────────────┐
│                                                                                        │
│  ┌────────────── UI (WebView) ──────────────┐      ┌──────── MCP Server ────────┐      │
│  │ React/TS                                 │      │ WebSocket :auto / stdio    │      │
│  │ ・タイムライン (WebGL2)                   │      │ tools: query_* / command   │      │
│  │ ・ミキサー / ピアノロール                  │      └─────────────┬──────────────┘      │
│  │ ・AIチャット / 提案カード / 差分ビュー      │                    │                     │
│  └───────────────┬──────────────────────────┘                    │                     │
│         Tauri IPC│(commands/events)                              │                     │
│                  ▼                                               ▼                     │
│  ┌──────────────────────────── Engine Core (Rustサービススレッド) ─────────────────────┐ │
│  │  CommandBus ─→ Validator ─→ Apply(Project State) ─→ History(undo/redo)            │ │
│  │  Project State: イミュータブルスナップショット (arc-swap)                            │ │
│  │  StateDiff events ─→ UI / MCP 双方へ配信                                           │ │
│  └───────┬─────────────────────────────────────────────────────────┬─────────────────┘ │
│          │ lock-free ring buffer (rtrb)                            │ IPC               │
│          ▼                                                         ▼                   │
│  ┌─────────────── RT Audio ───────────────┐        ┌────────── ML Worker ───────────┐  │
│  │ オーディオコールバックスレッド (cpal)     │        │ 別プロセス (ort / ONNX)         │  │
│  │ + Audio Worker Pool (グラフ並列処理)     │        │ ノイズ除去 / 分離 / 解析        │  │
│  │ 割当なし・ロックなし・syscallなし         │        │ クラッシュ・RAM隔離             │  │
│  └─────────────────────────────────────────┘        └────────────────────────────────┘  │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

### 2.1 スレッド規律(DAWの生命線)

- **RTオーディオスレッド**: コールバック内でヒープ割当・ロック・I/O・syscallを一切しない。エンジンとの通信は `rtrb`(SPSCロックフリーリング)経由のメッセージのみ
- **オーディオグラフの更新**: サービススレッドで新グラフを構築 → リングで「ポインタ差し替え」メッセージを送る → RTスレッドはアトミックに切替、旧グラフはサービススレッド側で回収(RT側でdropしない)
- **Audio Worker Pool**: コア数-1のワーカースレッドを高優先度で常駐。グラフをトポロジカルに分割し、依存のないトラックチェーンを並列レンダリング(work-stealing)。これが「トラック数が増えても耐える」「マシンパワーを最大限使う」の本体
- **パラメータ**: UI/AIからの変更はサンプル正確なイベントとしてリングで送り、RT側でスムージング(クリックノイズ防止)

### 2.2 なぜエンジンを別プロセスにしないか

レイテンシとメモリ共有の観点で、オーディオエンジンはUIと同一プロセス(別スレッド)が正解。ただし:

- **MLワーカーは別プロセス**(数百MB〜GB級のモデルRAMを、使わないときは完全に解放できる。クラッシュしてもDAWは落ちない)
- 将来的にプラグインのサンドボックス化(別プロセスホスティング)を視野に入れる場合も、CLAPはこの分離と相性がよい

---

## 3. データモデルとコマンドシステム(設計の心臓部)

### 3.1 プロジェクト状態

```rust
struct Project {
    meta: ProjectMeta,          // 名前、テンポマップ、拍子、SR
    tracks: Vec<Track>,         // 順序つき
    mixer: MixerState,          // バス、センド、マスター
    pool: MediaPool,            // 参照しているオーディオ/MIDI素材
}

struct Track {
    id: TrackId,
    kind: TrackKind,            // Audio / Midi / Bus / Master
    name: String,
    clips: Vec<Clip>,
    chain: Vec<EffectInstance>, // CLAPインスタンスの列
    volume: Db, pan: Pan, mute: bool, solo: bool,
}

struct Clip {
    id: ClipId,
    range: BeatRange,           // タイムライン上の位置(拍基準)
    content: ClipContent,       // AudioRef { source, offset, stretch, fades, gain } | MidiData
}
```

状態は `im`(永続データ構造)または Arc ベースの構造共有でイミュータブルに保持し、`arc-swap` で現行スナップショットを公開する。
**スナップショットがそのままAIへの「現在の状態」になる**(JSONシリアライズして `query_project` で返すだけ)。コピーコストは構造共有により小さい。

### 3.2 Command(人間・AI共通の操作言語)

```rust
enum Command {
    // トランスポート
    Play, Stop, Seek { to: BeatTime },
    // プロジェクト
    SetTempo { bpm: f64, at: Option<BeatTime> },
    // トラック
    AddTrack { kind: TrackKind, name: String },
    SetTrackParam { track: TrackId, param: TrackParam, value: f64 },
    // クリップ
    MoveClip { clip: ClipId, to: BeatTime, track: Option<TrackId> },
    SplitClip { clip: ClipId, at: BeatTime },
    TrimClip { clip: ClipId, edge: Edge, to: BeatTime },
    SetFade { clip: ClipId, edge: Edge, length: BeatDuration, curve: FadeCurve },
    // MIDI
    AddNotes { clip: ClipId, notes: Vec<Note> },
    // エフェクト
    InsertEffect { track: TrackId, plugin: PluginId, at: usize },
    SetEffectParam { instance: InstanceId, param: ParamId, value: f64 },
    // 複合
    Batch { label: String, commands: Vec<Command> },  // 1 undo単位
}
```

設計上の規律:

1. **UIはコマンドを生成する皮にすぎない。** ドラッグ終了 = `MoveClip` 発行。直接状態を触るUIコードを書かない
2. **AIも同じコマンドを発行する。** AI専用の操作経路を作らない(これが「おまけAI機能」化を防ぐ構造的な保証)
3. **各コマンドは検証→適用→差分通知の3段。** 不正なコマンド(存在しないID等)は適用前に拒否され、AIにはエラーが構造化されて返る → AIが自己修正できる
4. **`Batch` がAI操作の基本単位。** 「ボーカルを前に出して」→ AIは `Batch { label: "ボーカルを前に出す", commands: [SetTrackParam(vocal, Volume, +2dB), SetEffectParam(comp, ...)] }` を発行。undoも説明もこの単位

### 3.3 履歴・プレビュー・比較(Must: 確認・比較・取り消し)

- **履歴 = 適用済みコマンドの列**(コマンドソーシング)。undoは逆コマンド適用 or スナップショット復元のハイブリッド
- **プレビューモード**: AIの提案は即適用せず「ドラフトブランチ」に適用できる
  - 内部的には `base_snapshot + draft_commands` の別系列
  - UIは A/B トグルで「適用前 / 適用後」を再生比較(エンジンはスナップショット切替で実現。イミュータブル構造なのでブランチが安価)
  - ユーザーが「採用」→ draftのコマンド列が本履歴にコミットされる
- 履歴の各エントリは `{who: User|AI, label, commands, timestamp}` を持ち、**履歴パネルで人間とAIの操作が同じ時間軸に並ぶ**(資料6.3の「往復する体験」の可視化)

### 3.4 プロジェクトファイル形式

```
MySong.floatproj/
├── project.json        # 構造(トラック・クリップ・ミキサー)。人間可読・git diff可能
├── history.jsonl       # コマンドログ(追記型)。「残す」志向と直結する制作履歴
├── media/              # 取り込んだ or 参照するオーディオ
└── cache/
    ├── peaks/          # 波形ピークピラミッド(.fpk)
    └── freeze/         # フリーズ済みレンダリング
```

- JSONを正とすることで、**AIがプロジェクト構造を読む・説明する・(極端には)直接生成する**ことが容易
- `history.jsonl` は「この曲がどう作られたか」のログそのもの。後から制作過程を振り返れる

---

## 4. AI操作レイヤ(MCPサーバ設計)

### 4.1 なぜMCPか

- DAW側は「状態の読み取り」と「コマンドの発行」をツールとして公開するだけでよく、**エージェント実装(Claude API / ローカルLLM / 将来の何か)から完全に独立する**
- Claude Desktop / Claude Code / 自作エージェントから同じFloat DAWを操作できる(開発・デバッグにも効く)
- maluyuuの既存知識(Discord bot、RAG構成、ローカルLLM運用)とそのまま接続する

DAW内に**WebSocketベースのMCPサーバ**を常駐させ、加えてアプリ内蔵のチャットUIは同じツール群を内部呼び出しで使う(内蔵AI体験と外部エージェント接続が同一API)。

### 4.2 ツール設計(粒度が成否を分ける)

ツールは「DAW操作1個 = ツール1個」にすると数十個に膨れてLLMの精度が落ちる。**読み取り系は意味単位で集約、書き込み系はコマンドをそのまま通す**のがよい。

```
読み取り(状態把握):
  get_project_overview()        → テンポ・拍子・トラック一覧・長さ・直近の操作履歴
  get_track_detail(track_id)    → クリップ配置・チェーン・パラメータ
  get_mixer_state()             → 音量/パン/センド/メーターのピーク統計
  analyze_audio(clip_id, kind)  → ラウドネス、スペクトル要約、無音区間、クリップ検出
                                   (MLワーカー併用。数値要約をテキストで返す)
  get_selection()               → ユーザーが今選択している対象(文脈把握に重要)
  get_history(n)                → 直近の操作(人間/AI両方)

書き込み(操作):
  execute_commands(batch)       → §3.2のCommand Batchを発行。検証エラーは構造化して返す
  propose_commands(batch)       → ドラフトとして提案(即適用しない)。UIに提案カードが出る
  render_preview(range)         → 指定範囲をオフラインレンダリングし、解析結果を返す
                                   (AIが「自分の編集結果を聴いて確かめる」ための耳)

学習支援:
  explain_last_change()         → 直近Batchの差分から説明を生成するための構造化データ
```

ポイント:

- **`propose_commands` と `execute_commands` の二段構え**が、資料5.4「勝手に不可逆な編集をしない」の実装形。破壊的・大規模な編集はAI側ポリシーで `propose` に倒す
- **`render_preview` + `analyze_audio` がAIの「耳」**になる。LLMは音を直接聴けないが、ラウドネス・スペクトル重心・帯域バランス・クレストファクタ等の数値要約があれば「低域が暴れている」を検出して根拠つきで提案できる。Float DAWの差別化はここに宿る
- すべての書き込みはCommandBusを通るので、**AIに与える権限の調整 = 許可するコマンド種の調整**という単純な形になる(初心者モードでは破壊的コマンドを propose 限定にする、など)

### 4.3 説明可能性の実装

- 各 `Command` は `describe(&self, project) -> Description` を実装し、「対象・操作・変更前→変更後」の構造化データを返す
- 初心者向け文章化はLLMに任せる(構造化差分 → 平易な日本語)。**事実部分はエンジンが保証し、言い回しだけAIが担う**ので、説明のハルシネーションを構造的に防げる
- UIの提案カード: `ラベル / 何をするか(箇条書き) / [試聴A/B] [適用] [却下] / 詳しく(パラメータ表)` の定型

### 4.4 エージェント本体

- 既定はクラウドLLM(Claude API)。設定でローカル(Ollama / MLX)へ切替可能
- システムプロンプトに「現在のプロジェクト要約 + ユーザー習熟度設定 + 直近履歴」を注入
- 会話・操作ログはプロジェクトに保存(`history.jsonl` と相互参照)→「この提案はあの会話から来た」が追える

---

## 5. オーディオエンジン詳細

### 5.1 オーディオグラフ

- ノード = トラックチェーン(クリップ再生 → インサートFX列 → フェーダ/パン)、バス、センド、マスター
- グラフはサービススレッドでコンパイル(トポロジカルソート + 並列実行プラン)し、RT側へ差し替え
- 処理は固定ブロック(例: 128サンプル内部、デバイスバッファと分離)で、プラグインのレイテンシ補償(PDC)をグラフコンパイル時に解決

### 5.2 「トラック数が増えても耐える」ための3段構え

1. **並列レンダリング**: 依存のないトラックをWorker Poolで同時処理(コア数にスケール)
2. **フリーズ/クリップキャッシュ**: 変更のないトラック・クリップは事前レンダリング結果をディスクキャッシュから流すだけにする(自動フリーズ。編集が入ったら無効化)。CPUの天井を実質撤廃する
3. **非アクティブ最適化**: 無音区間のチェーン処理スキップ、画面外トラックのメーター計算間引き

### 5.3 「RAMを食わない」ための方針

- オーディオ素材は**全展開せず、mmap + Symphoniaのオンデマンドデコード + 先読みリング**でストリーミング(デコード済みLRUキャッシュに上限を設定、既定512MB程度・設定可)
- 波形表示は**ピークピラミッド**(複数解像度のmin/max事前計算ファイル `.fpk`)。ズームレベルに応じた階層だけ読む。生波形をUIに送らない
- MLモデルは別プロセスなので、未使用時はRAMゼロ

### 5.4 内蔵エフェクト(初期セット)

CLAPとして実装(将来単体配布も可能になる副産物つき):

- Utility(ゲイン/位相/MS)、Parametric EQ(可視化つき)、Compressor、**Multiband Comp/EQ**(過去実装の再設計)、Limiter、Saturator、Delay、Reverb(FDN系)、Gate
- すべてのパラメータに `id / 名前 / 単位 / 範囲 / 平易な説明` のメタデータを持たせる → AIの説明・提案の材料になる(資料4.8の要件)

### 5.5 タイムストレッチ・ピッチ

- Signalsmith Stretch をFFIで採用(品質・ライセンスMIT)。クリップの `stretch` 属性として非破壊適用
- リアルタイムは品質固定、バウンス時は高品質設定

---

## 6. UI設計方針(技術面のみ)

- **タイムライン/ミキサー/ピアノロール**: 単一のWebGL2レンダラ(自前シーングラフ、インスタンス描画)。仮想化(可視範囲のみ描画)、ピーク取得はTauri IPC経由でバイナリ転送(`ArrayBuffer`)
- **メーター類**: RTスレッド → サービス → UIへ30〜60fpsで集約配信(per-frameのIPC乱発をしない)
- **AIパネル**: 通常のReact。チャット、提案カード、差分ビュー、履歴タイムライン
- レイアウトの大枠: 左=トラック/タイムライン(主役)、右=AIパネル(畳める)、下=ミキサー/エディタ。**AIパネルはモードではなく常駐**(資料2.1「横で支援する」の物理的表現)

---

## 7. リスクと退路

| リスク | 影響 | 退路 |
|---|---|---|
| WebView性能がタイムラインで不足 | UI体験 | 描画はWebGL2に既に隔離済 → 最悪レンダラだけwgpuネイティブ層へ移植(エンジン無傷) |
| mac/Win WebView差異 | UI不具合 | GPU描画統一+E2Eスクリーンショットテスト。差が出るのはDOM部のみ |
| CLAPエコシステムの普及度 | 外部プラグイン資産 | VST3ホスティング(vst3-sys)をPhase 3で追加。内部規格はCLAPのまま |
| RustのオーディオFFI境界(C++ DSP) | 安全性 | FFI層を1クレートに隔離、unsafeをそこに閉じ込める |
| ツール数増によるLLM操作精度低下 | AI体験 | 読み取り集約+`execute_commands`一本化の現設計を維持。ツールを安易に増やさない |

---

## 8. 開発フェーズ(作って→測って→直す)

**Phase 0: Walking Skeleton(最初に縦に1本通す)**
cpal出力 / wav再生 / 1オーディオトラック / クリップ配置 / WebGL2波形表示 / CommandBus+undo / MCPで `play` `get_project_overview` `execute_commands(MoveClip)` が通る
→ この時点で「AIがDAWを操作する」コアが検証できる。ここを最速で。

**Phase 1: 音声編集コア**
クリップ分割/トリム/フェード/ゲイン、複数トラック、ピークピラミッド、ストリーミング再生、保存/読込、履歴パネル

**Phase 2: ミキシングとAI体験**
内蔵EQ/Comp(CLAP)、バス/センド、`analyze_audio` + `render_preview`、提案カード(propose/A/B比較)、説明生成

**Phase 3: MIDIと拡張**
ピアノロール、内蔵シンセ(簡易でよい)、外部CLAPホスティング、VST3、オーディオWorker Pool本格化・自動フリーズ

**Phase 4: ML支援**
ONNXワーカー(ノイズ除去 → ソース分離)、習熟度適応、テンプレート化

各フェーズ末に計測項目を固定する: コールドスタート時間 / アイドルRAM / 64trプロジェクトのCPU・RAM / コールバック内最悪処理時間(xrun率)。

---

## 9. リポジトリ構成案

```
float/
├── crates/
│   ├── float-core      # Project/Command/History(純粋ロジック、no_std寄りに保つ)
│   ├── float-engine    # RTグラフ、cpal、worker pool
│   ├── float-dsp       # 内蔵エフェクト群(CLAP)、解析
│   ├── float-media     # Symphonia、ピークピラミッド、キャッシュ
│   ├── float-mcp       # MCPサーバ(ツール定義はfloat-coreのCommandから生成)
│   └── float-ffi       # Signalsmith等のunsafe境界
├── apps/
│   ├── desktop/        # Tauri 2(src-tauri + React UI)
│   └── ml-worker/      # ortベース推論プロセス
└── docs/
```

`float-core` をUI/エンジン/MCPから独立させておくことが、テスト容易性と「コマンド一本化」の規律を守る物理的な仕掛けになる。
