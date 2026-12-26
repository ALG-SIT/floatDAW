# ADR-0018: VST3 SDK bindingの選択

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

Steinberg VST 3 SDK 3.8がMIT licenseになり、以前のlicense上の障壁がなくなった。Phase 4では、unsafe codeとC++ ABIをFloat host processの外に保つbinding方針が必要である。

## 決定

Phase 3の実現可能性確認用代替実装をVST3対応として扱わず、sandbox process内の専用アダプター crateから公式Steinberg VST 3 SDK 3.8以降を使う。community版の`vst3-sys` bindingは実装補助として評価できるが、互換性の基準は公式SDKのABIとサンプル plug-inに置く。

Task 0016はSDK アダプターを完成させず、最初のVST3 バックエンド tenant名をsandbox グラフ経路へ接続する範囲に限る。

## 理由

公式SDKのABIとサンプル plug-inを互換性の基準にすれば、実際のVST3 componentとの適合を評価できる。SDK境界をsandbox内に置くことで、unsafe FFIをhost processへ持ち込まない。

## 影響

- MIT licenseの条件を守り、Steinbergの商標規則に従ってSDKを利用する。
- unsafe FFIは後続のアダプター crate内に隔離する。
- component/controller、プロセッサー setup、状態 stream、サンプル plug-in処理を実装するまで、SDK対応VST3として受け入れない。

## 追補: 入力音声バスのないVST3のノート識別子

ループの折り返しでは、親が古い音のオフと次のオンを同じサンプルに並べる。キー番号をそのまま `noteId` にすると、SDKのNoteExpressionSynthは解放中の声を同じ発音として扱い、次の周が無音になる。音声入力のない音源では、チャンネルとキーごとにオフを受理した後の次のオンで世代を進める。識別子の上位20ビットを世代、下位11ビットをチャンネルとキーに使う。キューへの追加に失敗したときは進めない。オフを挟まない同一チャンネル・同一キーの重なりは従来どおり区別しない。この場合、両方のオフが同じ識別子を使い、音源によっては最初のオフで両方の音が止まる。ライブ入力にも同じ規則を適用する。

音声入力バスを持つプラグインの識別子と、シーク時の制御スレッドでの再起動（ADR-0020）は変更しない。再起動中に共有リングが上書きされると、シーク先の発音を回復できないことがある。
