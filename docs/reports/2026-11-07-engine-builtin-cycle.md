# Music: BuiltIn MIDI-only / own-pan cycle

## 受付範囲

Music の project loop に限り、Audio 存在必須条件を **Audio または MIDI の source が1本以上**へ変更した。MIDI-only + 明示 Master の内蔵音源曲で、公開 `SetLoopRegion` を使える。Audio/MIDI/Bus の active own-pan は、既存の active own-fader と共存できる。

以下の条件は残る。

- mixer が指す唯一の Master、Audio/MIDI/Bus/Master の既存 semantic lowering 条件。
- 全 processor が BuiltIn。MIDI の先頭音源、正確な compiled instance、既存 latency/capacity 検証は通常どおり必須。
- Audio clip の `looped` は false。project cycle と Audio source の反復は別機能。
- active lane は non-Master の own-fader / own-pan のみ。既存の重複 lane、pan domain、owner 検証は引き続き適用される。
- foreign processor、Master automation、processor parameter automation を含む cycle は未受付。loop OFF で認める compressor makeup automation も、この cycle の受付対象には含めない。
- 旧 strict profile の loop 拒否は変更しない。Bus/send/MIDI は serial renderer で処理し、worker 対応とは呼ばない。

## validator 変更前の executor 確認

`runtime.rs::process_untapped` は project loop の end で物理 callback を分割し、wrap で timeline epoch を進める。seek / stop は transport epoch も進める。serial segment に渡す event base は callback 内の通算 offset であり、`finish_callback` は物理 callback 全体の完了時に一度だけ呼ぶ。

`graph.rs::record_render_time` は retained transport map に連続 render frame と transport identity を記録する。serial source の MIDI dispatch は、その map から得た source sample を使う。`render_source_sample_pre_fader` が連続性を判定し、`dispatch_builtin_midi` が discontinuity 時の reset、controller/note chase、現在 sample の note-off / note-on を処理する。loop の途中で始まる note と、end をまたぐ note の ownership を timeline の単純な再利用に任せてはいない。

own-pan は `apply_mix` の per-frame path にある。呼び出し元は input lag + chain latency を使って map から mix content sample を得る。Bus の経路も同じ retained map と PDC に従う。このため current timeline の pan を遅れた音へ誤適用する新しい実装は不要だった。新しい time primitive は追加していない。

最初に Legacy の公開 service を通して既存 serial executor の repeated-cycle PCM を確認した後、Music の受付条件だけを限定的に広げた。Legacy 比較だけを独立 DSP 証明とは数えず、次の stereo arithmetic oracle と note/chase discriminator を併用する。

## 保持した public acceptance

新規 module は `service/m1_semantic_service_tests/music_builtin_cycle_tests.rs`。

- MIDI-only と Audio/MIDI/Bus/send + own-pan の2本を、それぞれ公開 `SetLoopRegion` の `UnsupportedProfile { feature: "loop" }` で RED として保持した。compile error は RED に数えていない。
- 180-frame と37-frame cycle、最大1024-frame callback、不規則な callback 分割、Synth 後段37-frame delay + Bus13 + Master7、fader/pan 共存を、異なる callback 分割の Legacy serial reference と bit-exact 比較する。37-frame cycle は44-frame total PDC より短い。
- MIDI / Audio / Bus ごとに own-pan を分離し、center PCM に対する独立 stereo gain 式を各 sample で検査する。content sample は `(render_frame - 44)` の cycle projection から求め、current timeline との取り違えを弁別する。Bus は direct + return の既知の2経路を使う。
- loop start=460 は最初の note の途中。note-off=550、次の note-on=600、次の note-off=700 は loop end=640 の外。chase OFF、note-off 延長の control が実 PCM を変えること、wrap 後の既知の cycle が繰り返されることを確認する。初回の envelope は seek/loop-out、2周目以降は loop-in もあるため、反復比較は同じ envelope の周回同士で行う。
- live ring の NoteOn(offset230) / NoteOff(offset350) を512-frame callback 内の複数 wrap にまたがらせ、別 callback の offset0 で各 event を発行する参照と比較する。
- 再生中の seek、stop/restart、loop Undo/Redo と adoption を serial reference と比較する。
- MIDI-only は save → service shutdown → disk load → 新規 PlaybackMedia で reopen し、project/loop/PCM を照合する。音源に Audio media は必要ない。混合曲の disk audio 再 hydration の認定ではない。
- rename + loop enable に foreign / looped Audio / Master pan / processor automation を混ぜた各 Batch は全体拒否となり、project、revision、history/cursor、redo、published graph identity/generation、transport、継続 PCM を保持する。
- callback は `assert_no_alloc` と violation counter=0 の両方を検査する。MIDI graph の actual worker-rendered-track counter=0 を明示する。

既存 `playback_phase0` の「own-pan は loop 非対応」という期待は今回の機能と衝突したため、その1 case を受付確認に更新した。looped Audio の atomic 拒否確認は維持した。

## 検証と証拠

専有 target、jobs=2、incremental=0、dev/test debug=0、RUSTFLAGS 未設定。helper は同じ worktree の `float-plugin-sandbox --bin float-plugin-host` と `float-self-clap` を build し、`FLOAT_PLUGIN_HOST` / `FLOAT_SELF_CLAP_PATH` を明示した。`float-plugin-host` は package 名ではなく binary 名である。

- focused public/PCM/history suite: 10 passed。
- engine lib suite: 518 passed、40 ignored。
- `playback_phase0`: 90 passed、3 ignored。
- `cargo clippy -p float-engine --all-targets -- -D warnings`、`cargo fmt --all -- --check`。

raw command exit、失敗途中のログ、最終 source hash は campaign の `engine/builtin-cycle/` に保持する。初期の fixture 改稿では serde の `ClipContent` の `value` を落としたため notes が無視されたことを、decoded note count/length の assert で検出し修正した。この途中結果を2-note qualificationの根拠にはしていない。最終試験は修正後の fixture を使用する。

これは BuiltIn cycle の有限な実装単位であり、Music の全面互換、実 device deadline、foreign cycle、全 engine の並列化を認定しない。同一 campaign で verified Music default まで進める所有者判断は維持する。アプリ default 切替と残る互換性 blocker の統合は Coordinator の所有範囲であり、この worker は boot/default/config を変更していない。
