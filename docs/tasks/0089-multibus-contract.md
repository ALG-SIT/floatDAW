# 0089 multibus 実グラフ契約（オーケストレーター決定、2026-09-14）

起点: `codex/host-contracts` @ 598c2b3。本契約は ADR-0089 の「Bus routing is explicit ...
Extra output and sidechain paths participate in latency compensation」を実装する具体仕様。

## 0. 起点で確認した欠陥（すべて統合ブランチ上）

- `GraphCompiler::compile_reusing` はポート付き send があると `UnsupportedPluginBusRouting` を返す。
- 1トラック内で `sandbox_gain_chain()` が最初の外部インスタンスだけを返す。built-in と外部の混在、
  2個目以降の外部インスタンスは処理されない。
- sandbox 転送ブロックは 128 フレーム固定。`render_block` に 256 フレームが来ると
  `process_block_rt` が 128 に切り詰め、後半 128 フレームは `output_frame` が None で無音。
- `process_buses_rt` は前ブロックの出力を「今回の frames」で読むため、可変ブロック長で出力数がずれる。

## 1. sandbox 転送契約（float-plugin-sandbox）

- `pub const MAX_SANDBOX_BLOCK_FRAMES: usize = 1024;` を共有メモリ容量とする。
  `DEFAULT_SANDBOX_BLOCK_FRAMES = 128` は既定の準備値として残す。
- `SandboxPrepareOptions::max_block_frames` は `1..=MAX_SANDBOX_BLOCK_FRAMES`。
  `SandboxGainChain::block_frames() -> usize` が準備済み最大ブロック長を返す。
  テスト tenant（gain/multibus）にも準備値を渡せる API を用意する。
- 転送レイテンシは「1回の process 呼び出し」。`dynamic_latency_samples()` は
  `child_delay + block_frames()`（128 固定の乗算をやめる）。
- 新 API（RT 版は無確保・無ロック、offline 版は有限待機）:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxBusBlock {
    /// 今回 outputs に書いたフレーム数 = 直前の呼び出しの frames（初回は 0）。
    pub output_frames: usize,
    /// 子プロセスの実出力なら true。未準備・不健康・検証失敗は false で、その場合も
    /// output_frames 分はゼロで埋める。
    pub ready: bool,
}
pub fn process_buses_rt_block(&self, frames: usize, inputs: &[SandboxInputBus<'_>],
    outputs: &mut [SandboxOutputBus<'_>]) -> SandboxBusBlock;
pub fn process_buses_offline_block(&self, frames: usize, inputs: &[SandboxInputBus<'_>],
    outputs: &mut [SandboxOutputBus<'_>]) -> SandboxBusBlock;
```

  - 検証失敗・不健康でも「呼び出し1回＝1ブロック分の計数」は進める（output_frames は
    直前の frames）。ホスト側 FIFO の計数が崩れないことが目的。
  - `frames > block_frames()` は検証失敗（outputs の先頭 output_frames をゼロ化、ready=false）。
  - outputs の各バッファは `block_frames()` 以上の長さを要求。mono の right は空。
  - 子は per-sequence のフレーム数を読む（新しいブロックの frames を古い sequence に適用しない）。
  - offline 版は直前 sequence の出力を `SANDBOX_HEARTBEAT_DEADLINE` 以内で待つ。期限切れ・
    子終了は ready=false で返り、ハングしない。RT コールバックから呼ばない。
  - 既存 `process_buses_rt` / `process_block_rt` などの既存呼び出しと既存テストは壊さない。
- 決定的 multibus tenant `builtin-test:dev.floatdaw.sandbox-multibus`（WIP を移植）:
  入力 0=Main stereo, 1=Sidechain stereo。出力 0=Main stereo, 1=Auxiliary mono。
  `main_out = main_in + 2 * side_in`、`aux = 3 * main_in.left`。状態 blob は `FDMB`。
  `SandboxGainChain::spawn_multibus_test(exe, latency)` と、host 探索を行う
  `SandboxGainChain::new_multibus_test(options) -> Result<Self, SandboxError>`（local fallback 無し）。

## 2. エンジン契約（float-engine）

- プラグイン ID: backend `Vst3`, id `dev.floatdaw.sandbox-multibus-test` → multibus tenant。
  既存 `dev.floatdaw.sandbox-gain-test` は gain tenant のまま。
- `GraphCompiler::with_max_block_frames(usize)`（既定 128、上限 1024）。外部インスタンスは
  この値で準備し、`render_*_block` の frames がこれを超える場合は内部で分割する。
- 外部インスタンスのレイテンシ L = `block_frames + child_delay`。ホストは各インスタンスに
  L フレームの 0 で事前充填した出力 FIFO を持ち、呼び出し毎に output_frames を push、
  frames を pop する。これにより **任意のブロック長列（128, 64, 100+28, 256 など）で
  同一の出力列**になる（決定的 tenant ではビット一致）。
- トラックのチェーンは宣言順の直列ステージ（built-in / CLAP retained chain / 外部）。
  各インスタンスは 1 ブロックに 1 回だけ処理する。built-in を外部の前後どちらに置いても有効。
- 実行順は全トラック（Audio/Midi/Bus）の DAG。通常 send とポート route の両方を辺にする。
  サイクルは `GraphCompileError::RoutingCycle`。Master は最後。
- ポート route の意味:
  - `source_output = Some(port)`: そのインスタンスの出力バス `port.bus`（物理 index）を
    インスタンス出力直後で取り出す。フェーダー・mute・solo・pan の影響を受けない（pre-fader send と同じ）。
    Auxiliary 出力は route 以外でマスターへ混ざらない。Main 出力を指定した場合もチェーンの流れは変わらない。
  - `source_output = None`: 従来どおりトラックの pre/post fader 出力（`pre_fader` に従う）。
  - `destination_input = Some(port)`: そのインスタンスの入力バス `port.bus` に加算する。
  - `destination_input = None`: 宛先トラック（Bus）の入力に加算（従来の send）。
  - `gain` と `enabled` は通常 send と同じ。mono/stereo 変換は planner の `PluginBusChannelMode`。
  - inactive バスや存在しない index、インスタンス未生成（degrade）のポート route は
    **グラフ全体を失敗させず** その route だけ無効化し、警告 `plugin_bus_route_unavailable`
    （instance_id = 該当ポートの instance）を出す。
- PDC（2026-09-14 改訂。初版の「負なら遅延 0 と警告」は典型的な sidechain で1ブロックずれるため撤回）:
  - lag = 信号がタイムラインから遅れているサンプル数。トラックのソースは `compensated_delay` だけ
    遅れて読まれ、非バイパスの各プロセッサーがレイテンシを足す。
  - ルーティング順に各トラックの入力 lag を「そのトラックへ入る全 route が挿入点に間に合う最小値」
    （最長経路）として求める。共通出力 lag M = max(入力 lag + チェーンレイテンシ)。
  - route の送り元トラックは入力 lag を最小値のまま保ち（タップを早く保つ）、公開する出力
    （pre/post fader とも）を M まで遅延する。フェーダーは聴こえる時刻で評価する。
    それ以外のトラックは従来どおりソースを `M − チェーン` だけずらす。
  - route 遅延 = 宛先 lag − 送り元 lag（常に ≥ 0）。ポート route のタップはすべて出力遅延の前。
  - 通常 send を受ける Bus は入力 lag を M とする。Bus のチェーン後レイテンシが M を超える既存の
    制約は変えない。宛先 lag が送り元より早くなる場合（Bus 経由などで解けない場合）だけ
    遅延 0 とし警告 `plugin_bus_route_latency_uncompensated`。
  - 例: A=[multibus]、B=[multibus]、A aux→B sidechain（L=128）。A 入力 lag 0、aux lag 128、
    B 入力 lag 128、M=256、A 出力遅延 128、route 遅延 0。マスターは 256 サンプル遅れで
    A_in + B_in + 6·A_in.left。
- sandbox 呼び出しはエンジン所有の atomic バスバッファ（`SandboxBusBuffer`）で行う
  （`process_bus_buffers_{rt,offline}_block`）。`&self` のグラフから unsafe なしで
  無確保に渡すため。スライス版 API と同じ検証・計数を共有する。
- sandbox が `ready=false` を返したとき（未準備・不健康・検証失敗）、エンジンは main 出力に
  **前回呼び出しの main 入力（L だけ遅延した dry）** を流し、aux 出力はゼロにする。
  sandbox API の「ゼロ埋め」はバッファ上の規定であり、エンジンは従来の sandbox 経路が
  不健康時に入力を素通ししていた挙動を、レイテンシを揃えたまま保つ（2026-09-14 レビュー指摘への判断）。
- バイパス中の外部インスタンスは呼び出さず、plane を素通しし、そのバス出力（route のタップ）は
  ゼロにする。FIFO と sandbox の計数は「呼ばれた回数」単位なので崩れない。再有効化直後に
  バイパス前の出力が最大 2L サンプル出るのは、built-in のバイパスが DSP メモリを保持するのと
  同じ意味論とし、既存のエフェクト切替ディクリックに任せる。
- デバイスのバッファサイズは Tauri の audio host が `EngineServiceThread::set_plugin_block_frames`
  で通知する。サンプルレート変換時は resampler の出力チャンクをデバイスバッファと一致させ、
  1デバイスコールバックにつきエンジン呼び出しを1回に保ち、入力最大フレーム数を渡す。
- RT 経路は無確保・無ロック。バッファ、FIFO、route 遅延はすべて compile 時に確保。
