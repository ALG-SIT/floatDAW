//! Check the standalone runtime, independently of the desktop feature graph.

/// The Tauri and GTK stacks. They must not reach the runtime on any OS.
const GUI_PREFIXES: [&str; 10] = [
    "tauri",
    "tao",
    "gtk",
    "gdk",
    "glib",
    "gio",
    "gobject",
    "webkit2gtk",
    "javascriptcore",
    "soup",
];

/// Runs `cargo tree` over `float-runtime`'s normal and build dependencies.
fn cargo_tree(extra: &[&str]) -> String {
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
        .args(extra)
        .output()
        .unwrap();
    assert!(
        tree.status.success(),
        "{}",
        String::from_utf8_lossy(&tree.stderr)
    );
    String::from_utf8(tree.stdout).unwrap()
}

/// Lists the packages `float-runtime` depends on, one per line.
fn runtime_tree(extra: &[&str]) -> String {
    let packages = cargo_tree(extra);
    assert!(
        packages
            .lines()
            .any(|line| line.starts_with("float-runtime "))
    );
    packages
}

fn assert_absent(packages: &str, prefixes: &[&str], graph: &str) {
    for line in packages.lines() {
        assert!(
            !prefixes.iter().any(|prefix| line.starts_with(prefix)),
            "GUI dependency in the {graph} graph: {line}"
        );
    }
}

#[test]
fn headless_dependencies_exclude_gui_libraries() {
    // Linux is where a missing GTK stops the loader before `main`, so its graph
    // is checked from every host. `cargo tree` only resolves metadata; the
    // target does not have to be installed. `--all-features` also covers the
    // test-only features.
    for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
        let packages = runtime_tree(&["--target", target, "--all-features"]);
        assert_absent(&packages, &GUI_PREFIXES, target);
        assert_absent(&packages, &["wry"], target);
    }
    assert_absent(&runtime_tree(&[]), &GUI_PREFIXES, "host");
}

#[test]
fn only_the_plugin_child_brings_the_editor_webview() {
    // On macOS and Windows `float-plugin-sandbox` hosts VST3/AU editors with
    // `wry` (ADR-0144). That edge predates this crate and is the only one
    // allowed: the runtime and every other crate must stay free of it. Both
    // graphs are named explicitly because CI runs on Linux, where the host
    // graph has no `wry` at all.
    for target in ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"] {
        let packages = runtime_tree(&["--target", target]);
        assert_absent(&packages, &GUI_PREFIXES, target);
        if !packages.lines().any(|line| line.starts_with("wry ")) {
            continue;
        }
        let owners = cargo_tree(&["--target", target, "-i", "wry", "--depth", "1"]);
        let owners: Vec<_> = owners
            .lines()
            .filter(|line| !line.starts_with("wry ") && !line.trim().is_empty())
            .collect();
        assert!(!owners.is_empty(), "{target}");
        for owner in owners {
            assert!(
                owner.starts_with("float-plugin-sandbox "),
                "unexpected owner of wry on {target}: {owner}"
            );
        }
    }
}
