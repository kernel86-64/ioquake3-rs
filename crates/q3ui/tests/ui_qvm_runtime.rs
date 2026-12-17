use std::path::Path;

use ioq3_q3ui::ui_vm::UiVmRuntime;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

#[expect(
    clippy::expect_used,
    clippy::missing_assert_message,
    reason = "shared asset-backed test setup helper"
)]
fn open_main_menu(paks: &PakSet) -> UiVmRuntime<'_> {
    let qvm = paks
        .read_file("vm/ui.qvm")
        .expect("read ui.qvm")
        .expect("ui.qvm missing");
    let mut runtime = UiVmRuntime::new(&qvm, paks).expect("load ui.qvm");
    runtime.set_vid_size(1280, 720);
    assert_eq!(runtime.init(0), Ok(0));
    assert_eq!(runtime.set_active_menu(1), Ok(0));
    assert_eq!(runtime.refresh(1000), Ok(0));
    runtime
}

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
    let mut runtime = UiVmRuntime::new(&qvm, &paks).expect("load ui.qvm");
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
    assert_eq!(runtime.is_fullscreen(), Ok(1));
    assert!(
        runtime
            .host
            .models
            .iter()
            .any(|m| m.contains("banner5.md3")),
        "models: {:?}",
        runtime.host.models
    );
    assert_eq!(runtime.refresh(0), Ok(0));
    assert!(runtime.host.render_scenes >= 1);
    assert!(
        runtime.host.entity_model.is_some(),
        "main menu should submit its banner model entity"
    );
    assert!(
        runtime.host.draws.len() > 100,
        "draws={}",
        runtime.host.draws.len()
    );
    assert!(
        runtime
            .host
            .shaders
            .iter()
            .any(|s| s == "menuback" || s == "menubacknologo"),
        "shaders: {:?}",
        runtime.host.shaders
    );
    assert!(
        runtime.host.draws.iter().any(|d| d
            .color
            .iter()
            .zip([1.0_f32; 4])
            .any(|(channel, white)| (channel - white).abs() > 1e-6)),
        "expected colored UI draws"
    );
    eprintln!(
        "draws={} scenes={} prints={:?} shaders={} sounds={} unhandled={:?}",
        runtime.host.draws.len(),
        runtime.host.render_scenes,
        runtime.host.prints,
        runtime.host.shaders.len(),
        runtime.host.sounds.len(),
        runtime.host.unhandled
    );
    assert!(
        runtime.host.unhandled.is_empty(),
        "unhandled={:?}",
        runtime.host.unhandled
    );
    // Basic navigation key (down arrow) should be accepted without errors.
    assert_eq!(runtime.key_event(133, 1), Ok(0));
    assert_eq!(runtime.refresh(16), Ok(0));
    assert!(runtime.host.draws.len() > 100);
    assert_eq!(runtime.key_event(133, 0), Ok(0));
    assert!(runtime.host.keys_down.is_empty());
}

#[test]
fn main_menu_submenus_draw_without_unhandled_syscalls() {
    if !Path::new(DEFAULT_BASEDIR).exists() {
        eprintln!("skipping real UI QVM test: assets directory missing");
        return;
    }
    let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open paks");
    for downs in 0..7 {
        let mut runtime = open_main_menu(&paks);
        for step in 0..downs {
            assert_eq!(runtime.key_event(133, 1), Ok(0));
            assert_eq!(runtime.key_event(133, 0), Ok(0));
            assert_eq!(runtime.refresh(1016 + step * 16), Ok(0));
        }
        runtime.host.unhandled.clear();
        assert_eq!(runtime.key_event(13, 1), Ok(0));
        assert_eq!(runtime.key_event(13, 0), Ok(0));
        assert_eq!(runtime.refresh(2000), Ok(0));
        assert!(
            !runtime.host.draws.is_empty(),
            "submenu downs={downs} emitted no draws"
        );
        assert!(
            runtime.host.unhandled.is_empty(),
            "submenu downs={downs} unhandled={:?}",
            runtime.host.unhandled
        );
    }
}
