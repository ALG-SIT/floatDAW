# ADR-0091: 停止中もTimelineを除いたグラフをレンダリングする

- 状態: 採用
- 日付: 2026-09-19
- 担当: Float DAWの保守担当者

## 背景

Phase 0090ではdrum padをclickすると音を試聴できる機能を追加した。Commandはinstrumentへ届き、成功を返したが、音は聞こえなかった。

`RtProcessor::process`はトランスポート停止中に早期returnしていた。

```rust
if !self.transport.playing() {
    output.fill(0.0);
    return;
}
```

そのためTimeline外で行う操作は、先に再生を始めない限り聞こえなかった。対象はdrum padだけでなく、live MIDI 入力、controllerで保持中のnote、パラメーター プレビュー 操作、トランスポート停止時に鳴っていたnoteの末尾も含む。

RT コールバックはallocation-free、lock-freeを維持する。また、停止中にpositionを進めず、クリップを鳴らさず、metronomeを鳴らさず、note chaseを実行しない。

## 決定

トランスポート停止中もグラフをレンダリングし、Timeline由来の寄与だけを止める。

`CompiledGraph`に`timeline_idle`フラグを持たせ、ランタイムは各コールバックで`note_chase_enabled`と同じ方法で設定する。このフラグが有効な場合、各トラックのレンダリング処理はクリップ音声とタイムライン起点のMIDI送信だけを省略し、楽器の発音、エフェクトチェーン、停止位置のオートメーション、レベル計測は実行する。

ランタイムの停止経路も通常どおりpublished グラフをactivateして現在位置のblockをレンダリングする。ただしpositionを進めず、loop処理、metronome、declick transitionの記録を行わない。

## 理由

試聴pad、live note、プレビュー 操作を通常のグラフ経路でレンダリングすれば、トラック gain/panとeffect chainを含む実際の音を再生できる。グラフを別経路で作らずRT制約を保てる。

## 影響

- 停止中もpad audition、live note、プレビュー 操作を聞ける。
- トランスポート停止時はTimelineが所有するnoteとsustainを解放し、楽器のreleaseとエフェクトの余韻をレンダリングする。停止後のlive MIDIやpad auditionは引き続き使える。
- 停止位置のautomationがパラメーターを設定するため、playhead位置に対応した音を確認できる。
- グラフは再生中だけでなく連続して動くため、停止中も高負荷プロジェクトはCPUを使う。これはlive monitoringのために受け入れる。将来、一定時間音がなければsleepする仕組みを追加できる。
- Offline レンダリングとワーカー poolは同じflagを読み、clear状態を維持するため、deterministic レンダリングの結果は変えない。

## 検討した代替案

- **試聴時もトランスポートを再生する:** クリップを置いてからでないとdrum machineを聞けず、音色設計に使いにくいため採用しない。
- **グラフ外でinstrumentをレンダリングする:** padのeffect chain、トラック gain、panを通らず、実際に編集しているinstrumentの音と異なるため採用しない。
- **試聴ごとにグラフを開始・停止する:** hitごとのグラフ swapをRT境界外に保つ必要があり、試聴終了時に末尾も切れるため採用しない。

## 追補: グラフ切り替え中の停止（2026-10-29）

RT側が停止epochを観測しただけではノート解放の完了と扱わない。グラフ採用待ちやPDCエラーでコールバックを早期終了した場合も、解放要求をRT所有のフラグに保持し、次にレンダリングできるグラフへ渡す。待機中にStopとPlayが続いてもこの要求を失わない。新たな割り当て、ロック、プロジェクト状態の変更は行わない。

回帰テストはsustain付き長音の再生中にPDC容量エラーを注入し、その間に停止してから再生を再開する。PDC復旧後に元の保持音が収束することを検査する。note chaseを無効にし、新しく追跡されたノートと解放されず残ったノートを混同しない。
