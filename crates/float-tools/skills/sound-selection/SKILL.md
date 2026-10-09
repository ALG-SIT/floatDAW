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
