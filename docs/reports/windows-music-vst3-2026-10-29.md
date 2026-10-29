# Windows Musicエンジンでの外部VST3制作経路

## 対応する操作

`FLOAT_MUSIC_MAKING_ENGINE=1`で起動したWindows版は、MusicプロファイルのMIDIトラックに外部VST3音源とエフェクトを挿せる。音源・エフェクトの役割をグラフへ渡し、sandboxが報告するステレオバス構成を検査する。対応しないバス構成と外部VST3を含むループ再生は拒否する。

GUIではMIDIトラックを選び、設定の「Plugins」から音源の「Insert to Track」を押す。既存の内蔵音源から一回の操作で置き換える。内蔵音源を先に削除する操作は、Musicのsemantic graphが途中状態を拒否する。

## Windows実機で確認した範囲

- Steinberg SDKのNote Expression Synth、Yamaha EQ、AGainを使うMIDI曲を、Native 48 kHz出力のGUIで再生した。ノートとミキサーの編集、停止中の保存、別プロセスでの再起動、WAV書き出しを確認した。保存後の状態参照は3プラグインとも存在し、dirty・capture incomplete・capture deferredはいずれもfalseだった。
- GUIで新しいMIDIトラックとクリップを作り、Note Expression Synthを選び、ピアノロールへC4を1音描いた。他のトラックをミュートして新トラックの音声だけを取り込むと、4秒のNative captureは48 kHz stereo・192,480 frames、peak 0.140435874、非ゼロ23,998 samplesだった。保存・別プロセス再起動後も音符とプラグイン状態参照が残った。
- SDK音源とAGainのfocused Musicテスト、Windows候補ビルド、デスクトップビルド、Rustfmtが通った。AGainの寄与は同じ曲で有無を切り替えた出力比較でも確認した。Yamaha EQ単体の音声差、任意の市販VST3、スピーカーでの聴取はこの結果に含めない。

## 起動時の制約

保存済みの内蔵Float Synth＋VST3エフェクト曲を開き、最初のシーク前に外部VST3音源へ差し替えると、旧グラフから新グラフへの切り替えが止まるケースがある。Windowsの回帰試験でも、published generation 2に対してcallback generation 1が残り、`RecreateRequired`となる状態を再現した。これは解消していない。

制作時は**先頭へのシークを一度行ってから**、設定のPlugins一覧で音源を直接置き換える。この順序で新グラフの音声、保存、再起動後の再生を確認した。`InputGap`のreceiptを正常な回復証明とみなしたり、live plugin stateを捨てて復旧扱いにしたりしない。起動時の連続性と状態を保った回復は別の修正として扱う。

既存Windowsインストールと利用者の曲を保護するため、実機確認は分離したデバッグプレビューと私有プロジェクトで行った。プレビューの結果を既存インストール版の動作保証に読み替えない。
