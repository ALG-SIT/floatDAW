# 実装要求と受け入れ条件

機能の要求、設計境界、機械判定できる受け入れ条件を記録する。現在の実装は[機能と設計の一覧](../current_implementation_status.md)、測定結果は[検証レポート](../reports/README.md)を参照する。

| 内容 | ファイル |
| --- | --- |
| [タスク0026: ml-worker 骨格 + 隔離プロセス管理](0026_phase4_ml_worker_skeleton_task.md) | `0026_phase4_ml_worker_skeleton_task.md` |
| [タスク0027: 埋め込み推論 + EP フォールバック実行 + content-addressed キャッシュ](0027_phase4_ml_embedding_ep_cache_task.md) | `0027_phase4_ml_embedding_ep_cache_task.md` |
| [タスク0028: オフライン合成ペア生成ジョブ基盤](0028_phase4_data_factory_task.md) | `0028_phase4_data_factory_task.md` |
| [タスク0029: 埋め込みの product-facing 利用](0029_phase4_semantic_layer_uses_task.md) | `0029_phase4_semantic_layer_uses_task.md` |
| [タスク0030: VST3 実用化ハードニング + エディタ GUI(best-effort)](0030_phase4_vst3_practical_gui_task.md) | `0030_phase4_vst3_practical_gui_task.md` |
| [タスク0031: AU(Audio Unit)バックエンド(macOS)](0031_phase4_au_backend_task.md) | `0031_phase4_au_backend_task.md` |
| [タスク0032: MIDI + ピアノロール](0032_phase4_midi_pianoroll_task.md) | `0032_phase4_midi_pianoroll_task.md` |
| [タスク0033: オフライン解析ジョブ](0033_phase4_source_separation_denoise_task.md) | `0033_phase4_source_separation_denoise_task.md` |
| [タスク0034: 締切を考慮したワーカープール（トラックの静的並列化）](0034_phase4_deadline_worker_pool_task.md) | `0034_phase4_deadline_worker_pool_task.md` |
| [タスク0035: 系統B(refine journal)→ 統一訓練データセット化](0035_phase5_journal_to_dataset_task.md) | `0035_phase5_journal_to_dataset_task.md` |
| [タスク0036: audio-to-parameter 訓練パイプライン → ONNX](0036_phase5_training_pipeline_task.md) | `0036_phase5_training_pipeline_task.md` |
| [タスク0037: 意図ベクトル推定の本格化](0037_phase5_intent_vector_estimation_task.md) | `0037_phase5_intent_vector_estimation_task.md` |
| [タスク0038: opt-in 共有(特徴量形式・粒度選択・local-first)](0038_phase5_optin_sharing_task.md) | `0038_phase5_optin_sharing_task.md` |
| [タスク0039: 訓練モデル → propose/refine 統合(§9.3 退路の昇格)](0039_phase5_model_integration_task.md) | `0039_phase5_model_integration_task.md` |
| [タスク0040: 評価指標(§7 パートナー検証メトリクス)の実装](0040_phase5_partner_metrics_task.md) | `0040_phase5_partner_metrics_task.md` |
| [タスク0041: refine モデル訓練(§9.3 退路の完全昇格)](0041_phase5_refine_model_task.md) | `0041_phase5_refine_model_task.md` |
| [0042: desktop起動時ダイアログのメインスレッド・デッドロック修正](0042_desktop_startup_dialog_deadlock.md) | `0042_desktop_startup_dialog_deadlock.md` |
| [0043: UI大幅修正 — アレンジメント統合トラックヘッダ + ミキサービュー](0043_ui_overhaul_arrangement_mixer.md) | `0043_ui_overhaul_arrangement_mixer.md` |
| [0044: アレンジメント不具合修正 + DAW必須のクリップ編集操作の一括実装](0044_arrangement_editing_and_fixes.md) | `0044_arrangement_editing_and_fixes.md` |
| [0045: 波形部分描画の再発修正 + 再生開始レイテンシの改善](0045_waveform_and_playback_latency.md) | `0045_waveform_and_playback_latency.md` |
| [0046: 波形描画の実プロジェクト実測修正 + 再生中パラメータ操作の音切れ解消](0046_waveform_ground_truth_and_param_dropouts.md) | `0046_waveform_ground_truth_and_param_dropouts.md` |
| [0047: パラメータのリアルタイムプレビューとコミット時ポップノイズの解消](0047_realtime_param_preview.md) | `0047_realtime_param_preview.md` |
| [0048: 編集コマンドの音声反映保証とコミット確定時の重さ解消](0048_track_edit_audio_reflection_and_commit_perf.md) | `0048_track_edit_audio_reflection_and_commit_perf.md` |
| [0049: オーディオ編集・トラック操作の機能拡充バッチ](0049_audio_editing_feature_batch.md) | `0049_audio_editing_feature_batch.md` |
| [0050: 実機バグ: 分割後の右クリップ非表示 / クリップ移動が音に反映されない](0050_split_right_clip_missing_and_move_audio.md) | `0050_split_right_clip_missing_and_move_audio.md` |
| [0051: 編集言語拡充バッチ — Duplicate/マーカー/MIDI関数/クリップ属性](0051_command_vocabulary_expansion.md) | `0051_command_vocabulary_expansion.md` |
| [0051b: 編集言語コマンドの回帰テスト](0051b_closeout.md) | `0051b_closeout.md` |
| [0052: ユーザー向けオーディオ書き出し(ミックスダウン/ステム)+メトロノーム](0052_audio_export_and_metronome.md) | `0052_audio_export_and_metronome.md` |
| [0053: テンポマップとタイムストレッチ](0053_tempo_map_and_time_stretch.md) | `0053_tempo_map_and_time_stretch.md` |
| [0054: 録音機能 — オーディオ/MIDI 入力キャプチャ](0054_recording.md) | `0054_recording.md` |
| [0055: 設定画面 — 言語(i18n)とオーディオ設定](0055_settings_and_i18n.md) | `0055_settings_and_i18n.md` |
| [0056: i18n 完全化 + 韓国語/ドイツ語対応](0056_i18n_multilanguage.md) | `0056_i18n_multilanguage.md` |
| [0057: オーディオ編集ギャップ解消第2弾(ピッチシフト / コンソリデート / クリップループ)](0057_audio_editing_gap2.md) | `0057_audio_editing_gap2.md` |
| [0058: 内蔵インストゥルメント(ポリシンセ)とインストゥルメントトラック拡充](0058_builtin_instrument.md) | `0058_builtin_instrument.md` |
| [0059: 内蔵オーディオエフェクト拡充(Delay / Reverb / Limiter / Saturator / Chorus / Gate)](0059_builtin_effects.md) | `0059_builtin_effects.md` |
| [0060: UX 改善バッチ(ショートカット / スナップ / ナビゲーション / トラック操作)](0060_ux_batch.md) | `0060_ux_batch.md` |
| [0061: エンジン監査で発見した問題の修正(センド二重レンダリング / Bus・Master チェーン / デノーマル)](0061_engine_audit_fixes.md) | `0061_engine_audit_fixes.md` |
| [0062 オートメーションレーンUI](0062_automation_lane_ui.md) | `0062_automation_lane_ui.md` |
| [0063 ピアノロール刷新](0063_pianoroll_overhaul.md) | `0063_pianoroll_overhaul.md` |
| [0064 サイクル再生 (ループ範囲) + ノートチェイス](0064_cycle_playback_note_chase.md) | `0064_cycle_playback_note_chase.md` |
| [0065 ルーティング一般化 (Bus→Bus 多段センド + pre/post fader)](0065_routing_generalization.md) | `0065_routing_generalization.md` |
| [0066 Phase 6 UI配線 (サイクル再生UI + pre/post センドUI)](0066_phase6_ui_wiring.md) | `0066_phase6_ui_wiring.md` |
| [0067 トラック gain/pan オートメーション + カーブ形状 (core/engine/persist/schema/MCP)](0067_gain_pan_automation_curve.md) | `0067_gain_pan_automation_curve.md` |
| [0068a MIDI CC / ピッチベンド — core/engine/synth/plugin (UI除く)](0068a_midi_cc_pitchbend_core.md) | `0068a_midi_cc_pitchbend_core.md` |
| [0068b ピアノロール CC/ピッチベンド レーン (UI)](0068b_pianoroll_cc_pitchbend_lane.md) | `0068b_pianoroll_cc_pitchbend_lane.md` |
| [0069 クリップ重なり自動クロスフェード (core/engine)](0069_clip_crossfade.md) | `0069_clip_crossfade.md` |
| [0070 拍子記号の変更 (メーターマップ) — core/engine (+最小UI)](0070_time_signature_meter_map.md) | `0070_time_signature_meter_map.md` |
| [0071a メータリング拡張 — LUFS / トゥルーピーク / GR / スペクトラム (engine + facade)](0071a_metering_engine.md) | `0071a_metering_engine.md` |
| [0071b メーター UI — LUFS / トゥルーピーク / GR / スペクトラム表示 (UI)](0071b_metering_ui.md) | `0071b_metering_ui.md` |
| [0072 オーディオ D&D インポート + ブラウザ試聴 (UI / tauri)](0072_audio_dnd_import_browser_preview.md) | `0072_audio_dnd_import_browser_preview.md` |
| [タスク0073: macOS UI再同期・WebContent停止耐性の統合クローズアウト](0073_ui_resync_closeout.md) | `0073_ui_resync_closeout.md` |
| [0074: 左右サイドパネルのリサイズとブラウザ表示崩れ修正](0074_resizable_side_panels.md) | `0074_resizable_side_panels.md` |
| [0075: DAW UI 基本ワークフロー監査・修正](0075_daw_ui_workflow_foundation.md) | `0075_daw_ui_workflow_foundation.md` |
| [0077: MIDI ピアノロール入力・スクロール修正](0077_midi_piano_roll_editing.md) | `0077_midi_piano_roll_editing.md` |
| [0078 デスクトップのレイアウトとプロジェクトを開く動作の安定化](0078_desktop_layout_and_project_open_reliability.md) | `0078_desktop_layout_and_project_open_reliability.md` |
| [0079 音声の読み込みと波形表示の遅延](0079_audio_import_and_waveform_latency.md) | `0079_audio_import_and_waveform_latency.md` |
| [0080 AI Partnerのプロバイダー連携と外部MCPの利用性](0080_ai_partner_provider_and_external_mcp.md) | `0080_ai_partner_provider_and_external_mcp.md` |
| [0081 Automation RPC（floatctl / HTTP shim）](0081_automation_rpc.md) | `0081_automation_rpc.md` |
| [0089: multibus graph契約](0089-multibus-contract.md) | `0089-multibus-contract.md` |
| [0089: プロジェクトホーム、設定画面、AU/VST3ホスティング](0089-project-hub-and-plugin-hosting.md) | `0089-project-hub-and-plugin-hosting.md` |
| [0093 MLサブシステムの着手順と受け入れ条件](0093_ml_subsystem_kickoff.md) | `0093_ml_subsystem_kickoff.md` |
| [受け入れ条件のテンプレート](_acceptance_template.md) | `_acceptance_template.md` |
| [画面を使わない音声検証](headless_audio_lab.md) | `headless_audio_lab.md` |
