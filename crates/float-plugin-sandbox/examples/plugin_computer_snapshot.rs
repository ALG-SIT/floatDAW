//! Capture one real AU/VST3 editor without capturing the desktop.
use float_plugin_sandbox::SandboxGainChain;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 3 {
        return Err(
            "usage: plugin_computer_snapshot HOST AU_COMPONENT_OR_VST3_BUNDLE OUT.png".into(),
        );
    }
    let chain = if args[1].ends_with(".vst3") {
        SandboxGainChain::spawn_vst3(&args[0], &args[1], None)?
    } else {
        SandboxGainChain::spawn_au(&args[0], &args[1])?
    };
    chain.open_editor("Float computer-use screenshot probe")?;
    // Allow the vendor's first asynchronous draw to reach its own content view.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let (png, width, height) = chain.editor_snapshot()?;
    std::fs::write(&args[2], png)?;
    println!("captured {width}x{height}");
    chain.close_editor()?;
    Ok(())
}
