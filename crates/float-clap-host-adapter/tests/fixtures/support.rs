use std::{
    alloc::{GlobalAlloc, Layout as AllocLayout, System},
    cell::Cell,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

// Count only this test thread, so parallel fixture loading cannot interfere.
thread_local! {pub(crate) static COUNTS:Cell<Option<(usize,usize)>>=const{Cell::new(None)};}
struct Audit;
// SAFETY: forward unmodified requests to System; TLS contains only counters.
unsafe impl GlobalAlloc for Audit {
    unsafe fn alloc(&self, l: AllocLayout) -> *mut u8 {
        COUNTS.with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a + 1, d)))
            }
        });
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: AllocLayout) {
        COUNTS.with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a, d + 1)))
            }
        });
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static AUDIT: Audit = Audit;
pub(crate) fn fixture() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let deps = exe.parent().unwrap();
        let dir = deps.join(format!("child-fixture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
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
            let out = Command::new("rustc")
                .current_dir(&dir)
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
    })
}
