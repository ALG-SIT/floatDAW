//! Check the standalone runtime, independently of the desktop feature graph.
#[test]
fn headless_dependencies_exclude_gui_libraries() {
    let tree = std::process::Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "-p",
            "float-runtime",
            "-e",
            "normal,build",
            "--prefix",
            "none",
            "-f",
            "{p}",
        ])
        .output()
        .unwrap();
    assert!(
        tree.status.success(),
        "{}",
        String::from_utf8_lossy(&tree.stderr)
    );
    let packages = String::from_utf8(tree.stdout).unwrap();
    assert!(
        packages
            .lines()
            .any(|line| line.starts_with("float-runtime "))
    );
    for line in packages.lines() {
        assert!(
            ![
                "tauri",
                "wry",
                "tao",
                "gtk",
                "gdk",
                "webkit2gtk",
                "javascriptcore",
                "soup"
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix)),
            "GUI dependency: {line}"
        );
    }
}
