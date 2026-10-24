//! Child process for the assembled native Space test (feature `native-test-support`, macOS).
fn main() {
    #[cfg(all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")))]
    {
        let path = std::env::args().nth(1).expect("shared mapping path");
        float_plugin_sandbox::native_space_child_main(&path);
    }
}
