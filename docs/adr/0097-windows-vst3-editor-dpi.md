# ADR-0097: Windows上のVST3エディタでview単位のDPIを扱う

- Status: Accepted
- Date: 2026-10-02

## 背景

従来のsandbox processはvendor DLLのロード前にPer-Monitor v2を有効化していた。iZotope Ozone 10とEqualizer viewは`IPlugViewContentScaleSupport`を実装せず、1130x553および1130x470のviewを100%表示した。旧ブリッジはinterfaceの不在を成功として返すため、scaleを受理するYamaha/Kontakt/Massive Xと区別できなかった。VST3 SDK契約では、scale対応viewは`setFrame`前に`getSize`で新寸法を返し、その後`resizeView`を要求して、ホストが`WM_SIZE`経由で同期的に`onSize`を呼ぶ。Yamahaではattach後に寸法が確定する挙動も観測した。

## 決定

各viewのscaleをchild GUI スレッド上でattach前に交渉する。非表示のPMv2 parentから初期monitor DPIを得る。明示的な`kResultTrue`だけをPMv2 content scalingの承認とし、interface不在、`kResultFalse`、`kNotImplemented`などの拒否ではDPI-unaware parentを使い、content scaleを1.0へ戻してWindowsのbitmap scalingに任せる。vendor名やclass IDによる例外を設けない。寸法だけでは、現在DPIをすでに使うviewやattach時に寸法を確定するviewの拒否を判定できないためである。

parent生成、attach/removal、window操作では`SetThreadDpiAwarenessContext`を使い、parent生成中は`DPI_HOSTING_BEHAVIOR_MIXED`を設定する。RAII guardはスレッド設定を復元し、別スレッドへ移動できないようにする。process既定値はDPI-unaware、childのmain GUI スレッドはvendor DLLロード前にPMv2とする。これはOzone/NVIDIA OpenGL描画経路で測定した組み合わせである。PMv2 process内にunaware HWNDを置いた場合、黒いclient area内の左下に未拡大描画が生じた。unaware process既定値とview単位のスレッド contextではOzone全体が拡大され、Yamaha/Kontakt/Massive XはPMv2描画を維持した。特定vendor/driver ワーカーのDPI問い合わせ経路は未追跡であり、driver注入やcompatibility registry設定は使わない。system-aware 代替処理ではsystem DPIが144または192のmonitor上で100% viewが拡大されないため採用しない。

VST3の`getSize`、`resizeView`、`onSize`、`checkSizeConstraint`は同じwindow座標系を使う。PMv2では物理pixel、bitmap 代替処理では96-DPI logical pixelである。Windows API呼び出しは対象HWNDのcontextで行う。sandboxのWindows エディター open/status/resize protocolは両modeとも物理pixelなので境界で一度だけ、丸めとoverflow対策を含め変換する。frame コールバックはVST3 view単位を維持し、protocol変換を通さない。bitmap倍率は呼び出し側/process awarenessに依存しない`LogicalToPhysicalPointForPerMonitorDPI`で測る。process既定値がunawareのため96を返してしまう`GetDpiForMonitor`は使わない。

PMv2では`WM_DPICHANGED`時のcontent-scale通知と推奨物理位置を維持する。同通知中の同期`resizeView`が推奨寸法より優先される。unaware modeではmonitor scalingをWindowsに任せ、logical座標へ物理boundsを適用しないよう同通知を無視する。これはGUI hostingに限る変更で、CommandBus、権限、プロジェクト スキーマ、状態 blob、processing/RT codeは変更しない。既存のoptional-scale no-op APIを維持し、不在と承認を区別する交渉APIを追加する。

## 理由と影響

scaleを明示的に承認しないlegacy viewもWindows標準のbitmap拡大で読める大きさになるが、画像はぼやける。承認したviewのネイティブscaleは維持する。SDK契約に反して誤承認するviewの文字サイズを推測したり、vendor blacklistを設けたりしない。attach前にscaleを拒否したviewは、そのエディターが開いている間bitmap 代替処理を使う。

## 検証

Windowsテストはmode選択、96/120/144/192/288 DPI変換、丸めとoverflow、実HWNDの座標仮想化、context/hosting復元、logical frame resize、physical protocol resize、hidden/reopen lifecycle、代替処理 windowでのPMv2 bounds無視を扱う。C++ ABI probeはinterface不在、承認、false/not-implemented/error、無効factor、interface参照の均衡を検査する。実プラグインの画像と測定DPIはTask C verification レポートに記録する。単一displayのテストは複数monitor間移動や設定変更時の挙動を保証しない。

参考: [Steinberg scaling 契約](https://steinbergmedia.github.io/vst3_doc/base/classSteinberg_1_1IPlugViewContentScaleSupport.html)、[Microsoft mixed-mode DPI](https://learn.microsoft.com/en-us/windows/win32/hidpi/high-dpi-improvements-for-desktop-applications)、[mixed hosting behavior](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setthreaddpihostingbehavior)。
