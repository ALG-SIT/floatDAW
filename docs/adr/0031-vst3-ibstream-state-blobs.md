# ADR-0031: VST3 IBStream 状態をblobとして保存する

- 状態: 採用

## 背景

Phase 3のCLAP 状態は`blobs/plugin_state`以下のcontent-addressed blobとして保存する。VST3 状態は`IBStream`で受け渡す。

## 決定

`IComponent::getState`が返す内容を、追加envelopeなしで既存の`float-persist::store_plugin_state` BLAKE3 blobへ保存する。復元時は検証済みblobのbyte列を読み込み、`IComponent::setState`へ渡す。controllerがある場合は同じstreamを巻き戻し、`IEditController::setComponentState`も呼ぶ。

### 復元時にcontrollerが拒否する場合（2026-09-28）

VST3ではcomponentとedit controllerを一つのobjectで実装できる。hostはまずcomponent上で`IEditController`を問い合わせし、combined objectを一度だけ初期化する。該当しない場合は別controller class IDを使う。検証したMac上のRaumはcombined形式であり、これを認識することでパラメーターとネイティブ エディターへアクセスでき、状態全体を復元できた。

別controllerを持つプラグインがプロセッサー 状態を復元しても、`IEditController::setComponentState`を拒否する場合がある。その場合sandboxは`ControllerStateRejected`を別状態として報告する。グラフ compileは再生可能なaudioと利用可能health 状態を維持し、`plugin_controller_state_restore_failed` 警告を出す。プロセッサーの`setState`が失敗した場合はプラグインをunavailableにする。この警告はcontroller/UI 状態がプロセッサーと異なる可能性を示す。同期が取れるまでは完全な復元を主張しない。

## 理由

CLAPと同じcontent-addressed保存方式を使うことで、プラグイン 状態 blobの保存、Undo、読み込みの規則を共通化する。controllerの拒否をプロセッサーの復元失敗と区別すれば、再生可能な状態を保ちながらUI同期の問題を表示できる。

## 影響

- VST3 状態 blobはCLAPと同じcontent-addressed storageとUndo/load意味論を使う。
- ブリッジのテストでは、AGainのゲインを設定して状態を保存し、BLAKE3 blobを読み込んで新しいインスタンスへ復元する。復元後の出力が一致することを確認する。
