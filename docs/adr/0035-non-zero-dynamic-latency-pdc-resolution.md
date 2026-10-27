# ADR-0035: 動的レイテンシーの変更時にPDCを再解決する

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

`host-checker`や`adelay`などのVST3 プラグインは、再生中の状態やパラメーター変更に応じてprocessing レイテンシーを変える場合がある。hostは`IComponentHandler::restartComponent(kLatencyChanged)`通知を受け取り、DAW全体のPDCを再計算・適用する必要がある。再計算しなければ、出力音声の位相や再生同期がずれる。

## 決定

動的レイテンシー変更を検出し、次の順でPDCを再解決する。

1. C++ブリッジの`FloatComponentHandler::restartComponent`は、`flags`に`kLatencyChanged`（値8、`1 << 3`）が含まれると、共有メモリ上のアトミックな領域`restart_component_flags`に対応するビットを設定する。
2. child processはmain loopで`restart_component_flags`の`1 << 3`をpollingする。検出時にVST3の`setActive(false)`から`setActive(true)`などの再設定を行い、`IAudioProcessor::getLatencySamples()`から最新サンプル数を得る。新しい値をshared メモリの`child_delay_samples`へ書き込み、flagをresetする。
3. ホストは`dynamic_latency_samples()`を監視する。初期値からの変更を検出すると`AudioGraph::resolve_pdc()`を呼ぶ。`resolve_pdc()`は各トラックの`compensated_delay`（`AtomicU32`）を一括適用状態で更新し、再生を止めずにRTスレッドの補正遅延を同期する。

### 追補（2026-07-07）

Task 0021のcloseout review §6.4で、上記「delay バッファー lengthの頻繁なresize」という影響説明が広すぎると確認した。実装済みRT パスは、PDC再解決時にdelay lineをresizeしない。

- `resolve_pdc()`は`chain_latency`と`compensated_delay`（`AtomicU32`）をアトミックに保存する。
- RTレンダリングでは`compensated_delay`をAcquireで読み込み、事前確保済みバッファーの読み出し位置を調整する。
- RT レンダリング パスはdelay lineをresizeしない。
- local 代替処理 delay arrayは左右それぞれ`[AtomicU32; 4096]`として事前確保する。
- sandbox プラグインの報告レイテンシーは`MAX_SANDBOX_LATENCY_SAMPLES = 4096`でclampし、固定128-sample トランスポート レイテンシーを加えてPDCへ報告する。

## 理由

レイテンシー変更をRT外で検出し、事前確保済みバッファーの参照位置だけを調整すれば、再生を止めずに補正を更新し、RT中のメモリ確保を避けられる。

## 影響

- `host-checker`やlook-ahead limiterのような動的レイテンシー プラグインの変更を再生中に反映し、位相ずれを補正する。
- 補正値はアトミックかつ非同期に更新する。`pdc_resolve_during_callback_path_is_allocation_free`回帰テストで、コールバック経路がメモリを確保しないことを確認する。Task 0021レポート§6.4も根拠とする。
- レイテンシー変更が頻繁な場合でもRT delay lineはresizeしない。4096-sample clampは既知の制限であり、超過検出の表示はTask 0023に割り当てる。上限を動的に増やす場合はRT resizeではなく、将来の非RT グラフ再コンパイルで行う。

### 追補（2026-10-27）：VST3起動時のレイテンシーをclampしない

上記の4096-sample clampは、決定的なtest tenantとlocal代替処理が持つ固定長delay lineの上限である。VST3 childではプラグイン自身が遅延を加えるので、PDCへ報告する値をこの上限で切ると、補償だけが不足する。4113 sampleを報告して実際に4113 sample遅らせるVST3 childでは、dryトラックの補償が4096 sampleで止まり、出力が17 sampleずれた。

そこで、VST3 childのREADYで受け取ったレイテンシーは、clampせずに`child_delay_samples`へ書き込む。graphはこの値をPDCのdelay容量（65536 frame）とtransport履歴の容量と比べ、収まらない場合はcompile全体を`GraphCompileError::PdcCapacityExceeded`で拒否する。Serviceはそのbatchを適用せず、公開中のgraph、revision、historyを維持する。

`restartComponent(kLatencyChanged)`の通知もraw値を公開する。同じ値の再通知ではREADY時の補償値を維持する。異なる値への変更ではgraphの再compileと容量検査が必要であり、旧graphとchildの音声の切替を保証するfenceは資格付けされていない。
