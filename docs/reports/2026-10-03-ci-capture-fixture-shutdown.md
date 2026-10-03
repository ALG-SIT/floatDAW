# Linux CIのcapture fixture終了順序

PR #20のCI run 37093136422では、engineのlibテストが80 passed / 23 failed。
最初の失敗は`authoritative_capture_persists_blob_and_reload_does_not_apply_stale_overrides`
のsandbox作成で、`mlock`が`Cannot allocate memory (os error 12)`を返した。

このテストは2つのsandboxを持つ保存元runtimeとeditor参照を保持したまま、
同じ2つのsandboxを持つ再読み込みgraphを構築していた。各共有メモリーは約2.2 MiBで、
4個を同時にロックする際にLinuxランナーの8 MiB制限を超える。
panicすると保存元runtimeの明示的shutdownも飛ばされ、basedropで保留されたgraphが
後続テストの失敗を引き起こす。既存の終了順序レポートと同じ回収条件を持つ。

再読み込み前にeditor参照を解放し、保存元serviceをshutdownするように修正した。
元の2つのsandboxへのWeak参照がともに失効したことをassertしてから、再読み込みと
state blobの一致検証を続ける。製品コード、メモリーロック、上限、assertの緩和はない。

CIではClippy直後にengineのlibテストを実行し、同種の失敗をworkspace全テストの
ビルド前に検出する。ランナーの`ulimit -l`をログへ表示するが変更しない。
フルworkspaceテストは維持する。

Windowsローカルの対象テスト・engine全体・fmt/Clippyと、修正後のLinux CI結果は
PR #20の検証欄を参照。WSLはこのPCに導入されておらず、ローカルのLinux実行はできない。
