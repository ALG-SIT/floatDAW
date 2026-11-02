# セクションループ後の再生停止: headless 調査

万華鏡キャラバンの複製を NullBackend で開き、Opening の範囲 606316..1148434 samples を `set_loop_region` で設定して開始位置へ seek し、play した。設定前は1秒で 0→55296 samples に進行したが、設定後は playing=true でも2秒後まで 606316 のままだった。stop/play を2回繰り返しても進まず、範囲外 1500000 への seek 後も進まなかった。loop を無効化しても同位置から進まなかった。元のプロジェクトは変更していない。

複製の元データは 48 kHz、loop_enabled=false、loop_start=loop_end=0。マーカーは musical ticks で保存され、UI の songMap はサンプルへ変換する。scan 後の複製では plugin health が available 11、unavailable 8。scan 前の全19件 unavailable の状態では同じ操作後も進行したため、前者の再現と後者の非再現は同じプラグイン条件ではない。

`runtime.rs` の shared sandbox graph activation は loop 変更や seek を検出すると `RecreateRequired` で無音と位置停止を維持する。既存 `state_lease_activation.rs` のテストは新規独立 graph の再 publish による復帰を示す。一方、この headless 再現では activation status 自体を取得できておらず、この経路は有力な仮説であって原因確定ではない。単純なガード除去は保持中の sandbox state の安全性を壊す。再現を維持した統合テストと、vendor state を保つ非RT側の復旧を実装・検証する必要がある。
