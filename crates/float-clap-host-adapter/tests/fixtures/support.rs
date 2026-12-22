use std::{
    alloc::{GlobalAlloc, Layout as AllocLayout, System},
    cell::Cell,
    path::{Path, PathBuf},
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
#[path = "build_fixture.rs"]
pub(crate) mod build_fixture;
pub(crate) fn fixture() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let deps = exe.parent().unwrap();
        let dir = deps.join(format!("child-fixture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        build_fixture::build(&dir, false)
    })
}
