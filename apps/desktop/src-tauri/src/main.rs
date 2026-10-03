//! Float DAW desktop executable entry point.

// Release builds use the Windows GUI subsystem so launching the DAW does not open an extra
// console window. Piped stdio (floatctl headless, MCP stdio clients) is still inherited.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    float_desktop::run();
}
