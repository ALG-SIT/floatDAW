---
name: sound-selection
description: トラックの役割と制作条件に合う音源、パッチ、奏法、音の性格を選ぶ。
---

# 音色選び

トラックの楽器、パッチ、奏法、音の性格を変えるときに使う。役割、音域、区間での振る舞い、利用可能な音源とプラグイン、目標の音を確認する。実際のruntimeで使える音を選ぶ。

1. capabilityとoffline/realtimeのレンダー可否を確認し、fidelityと代替処理の制約を記録する。
2. 同じフレーズとvelocity範囲で候補を比較する。全体の中で聴き、必要に応じてsoloも使う。音色の比較ではラウドネスを合わせ、実際のミックス音量は別に評価する。
3. アタック、sustain、release、音域、倍音、ステレオの性格、役割を評価する。音色の交換よりvoicingや奏法の変更が適切かも確認する。
4. 転換と長い音で、クリック、切断、余韻、奏法の不一致を確認する。
5. 選んだ音の識別子と理由、利用できない依存を記録し、全体を再レンダリングする。

バランスは[ミックス](../mixing/SKILL.md)、役割と音域は[編曲](../arrangement/SKILL.md)、比較方法は[評価](../evaluation/SKILL.md)を参照する。

`get_factory_instrument_catalog`と`get_plugin_catalog`で音を取得する。`load_factory_instrument`、`load_factory_drum_kit`、`load_instrument_sample`、`clear_instrument_sample`の前にschemaを取得する。保存するロードには現在のproject revisionを渡す。

`trigger_instrument_note`と`preview_plugin_editor_parameter`は一時的な試聴である。試聴の音符をreleaseし、採用する値はCommandで反映する。音色のロード後は以前の音声測定を使わず、新しいrevisionをレンダー・測定してから完了を報告する。

## 保存した音とループ

音の検索には`search_sounds`を使う。`query`は文章、`source_id`は既存ループ・保存音色・トラックプリセットの音声であり、どちらか一方を指定する。`kind`は検索先を絞る。類似度は音の良し悪しや正解の確率ではない。モデルが使えない場合は検索方法と理由を読み、名前による一致を音声の一致と説明しない。

ループは`load_loop_into_track`へ検索結果の安定ID、読み込み先、位置、現在のrevisionを渡す。返されたjobを`get_import_status`で完了まで確認し、実際のクリップ位置と音声を確かめる。取り込みの完了でrevisionが進むため、別の編集を並行して送らず、完了後の状態を取得してから次の編集を行う。プラグインは挿入後に音色を読み込み、実際の発音を確認する。`list_plugin_presets`、`search_plugin_sounds`、`load_plugin_preset`、`load_plugin_sound`のschemaを必要に応じて取得する。

画面でしか設定できない音源は`open_plugin_editor`で対象を示す。接続先エージェントにcomputer useがあれば、その機能でプラグイン画面を操作する。画面を開く要求の成功だけで、音色選択や発音が成功したと扱わない。選択後は状態を保存し、復元と発音を確認する。

再利用する音色は名前を付けて保存する。有用な楽器・エフェクト・SENDバスの組み合わせは`save_track_preset`で保存する。`list_track_presets`と`search_sounds`で検索し、`load_track_preset`で新しいトラックへ呼び出す。保存音の試聴を検索に使う場合は、その試聴範囲とFXの適用範囲を確認する。
