use std::path::Path;

use ioq3_q3ui::ui_vm::UiVmRuntime;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

#[test]
fn runs_real_ui_qvm_main_menu() {
    if !Path::new(DEFAULT_BASEDIR).exists() {
        eprintln!("skipping real UI QVM test: assets directory missing");
        return;
    }
    let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open paks");
    let qvm = paks
        .read_file("vm/ui.qvm")
        .expect("read ui.qvm")
        .expect("ui.qvm missing");
    let mut runtime = UiVmRuntime::new(&qvm, paks).expect("load ui.qvm");
    assert_eq!(runtime.api_version(), Ok(4));
    assert_eq!(runtime.init(0), Ok(0));
    assert!(
        runtime
            .host
            .prints
            .iter()
            .any(|p| p.contains("arenas parsed")),
        "prints: {:?}",
        runtime.host.prints
    );
    assert!(runtime.host.shaders.iter().any(|s| s == "gfx/2d/bigchars"));
    assert!(runtime.host.sounds.iter().any(|s| s.contains("menu1.wav")));
    assert_eq!(runtime.set_active_menu(1), Ok(0));
    assert_eq!(runtime.host.catcher & 0x2, 0x2);
    assert_eq!(runtime.refresh(0), Ok(0));
    eprintln!(
        "draws={} scenes={} fonts={} prints={:?} shaders={} sounds={} unhandled={:?}",
        runtime.host.draws.len(),
        runtime.host.render_scenes,
        runtime.host.fonts.len(),
        runtime.host.prints,
        runtime.host.shaders.len(),
        runtime.host.sounds.len(),
        runtime.host.unhandled
    );
    assert_ne!(runtime.host.draws.len(), 0);
    assert!(
        runtime.host.unhandled.is_empty(),
        "unhandled={:?}",
        runtime.host.unhandled
    );
    // Basic navigation key (down arrow) should be accepted without errors.
    assert_eq!(runtime.key_event(133, 1), Ok(0));
    assert_eq!(runtime.refresh(16), Ok(0));
}
