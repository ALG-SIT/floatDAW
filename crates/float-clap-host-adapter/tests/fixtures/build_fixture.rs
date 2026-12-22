use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Compile the isolated plugin with the ABI library of this test target.
pub(crate) fn build(dir: &Path, engine: bool) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let deps = exe.parent().unwrap();
    let path = dir.join("fixture.clap");
    // Use the adapter's already compiled ABI types rather than duplicating
    // layouts in test code. A target can contain older toolchain builds too.
    let mut libs: Vec<_> = std::fs::read_dir(deps)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("libclap_sys-")
                && p.extension().is_some_and(|e| e == "rlib")
        })
        .collect();
    libs.sort_by_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
    let mut errors = String::new();
    for lib in libs {
        let mut compiler = Command::new("rustc");
        compiler.env_remove("FLOAT_TEST_CLAP_LOG");
        if engine {
            compiler.env("FLOAT_TEST_CLAP_LOG", dir);
        }
        let out = compiler
            .current_dir(dir)
            .args(["--edition=2021", "--crate-type=cdylib", "--extern"])
            .arg(format!("clap_sys={}", lib.display()))
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../float-clap-host-adapter/tests/fixtures/child.rs"
            ))
            .arg("-o")
            .arg(&path)
            .output()
            .unwrap();
        if out.status.success() {
            return path;
        }
        errors.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    panic!("no usable clap_sys rlib in {}: {errors}", deps.display())
}
