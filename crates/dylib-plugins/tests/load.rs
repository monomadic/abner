//! Builds `tests/fixture` as a real dynamic library and loads it the way the
//! host does: registration, a call across the boundary, a panic that must not
//! cross it, a reload, and a built-in factory put back when its library goes.
use abner_dylib_plugins::{Loader, generation};
use abner_processor_api::*;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn build_fixture(id: &str) -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dylib-fixture");
    let status = std::process::Command::new(env!("CARGO"))
        .args(["build", "--quiet", "--manifest-path"])
        .arg(&manifest)
        .arg("--target-dir")
        .arg(&target)
        .env("FIXTURE_ID", id)
        .status()
        .expect("run cargo");
    assert!(status.success(), "fixture build failed");
    target.join("debug").join(format!(
        "{}abner_dylib_fixture.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    ))
}

struct Builtin;
impl Factory for Builtin {
    fn descriptor(&self) -> Descriptor {
        Descriptor { id: "fixture.echo".into(), name: "Built in".into(), settings_schema: serde_json::json!({}), presets: vec![] }
    }
    fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn Session>> {
        Err("built in".into())
    }
}

fn frame(pts: i64) -> Frame {
    Frame { width: 1, height: 1, pixels: vec![41, 0, 7], pts, duration: 1, time_base: [1, 24] }
}

#[test]
fn load_call_guard_reload_and_restore() {
    let plugins = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("plugins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&plugins);
    std::fs::create_dir_all(&plugins).unwrap();
    let installed = plugins.join(build_fixture("fixture.echo").file_name().unwrap());
    std::fs::copy(build_fixture("fixture.echo"), &installed).unwrap();

    let mut registry = Registry::default();
    registry.register(Box::new(Builtin)).unwrap();
    let mut loader = Loader::new(vec![plugins.clone()], true);
    assert_eq!(loader.load(&mut registry), 1);
    let factory = registry.get("fixture.echo").unwrap();
    assert_eq!(factory.description(), "adds one to every sample", "the library's factory displaced the built-in one");
    let mut session = factory.create(1, 1, &serde_json::json!({})).unwrap();
    let out = session.process(frame(0)).unwrap();
    assert_eq!(out[0].pixels, [42, 1, 8], "frames cross the boundary both ways");
    let err = session.process(frame(-1)).err().unwrap();
    assert!(err.contains("negative pts -1"), "a panic is an error on the host side: {err}");

    // Rebuilt under another ID: two looks at the new file, then it replaces the old one.
    let registry = Mutex::new(registry);
    let before = generation();
    std::fs::copy(build_fixture("fixture.echo2"), &installed).unwrap();
    assert!(!loader.poll(&registry), "a changed file waits for a second look");
    assert!(loader.poll(&registry));
    assert!(generation() > before);
    {
        let r = registry.lock().unwrap();
        assert!(r.get("fixture.echo2").is_ok());
        assert_eq!(r.get("fixture.echo").unwrap().descriptor().name, "Built in", "the built-in factory is back");
    }
    // The old session still runs on the old library's code.
    assert_eq!(session.output_dimensions(), [1, 1]);

    std::fs::remove_file(&installed).unwrap();
    assert!(loader.poll(&registry));
    assert!(registry.lock().unwrap().get("fixture.echo2").is_err());
    std::fs::remove_dir_all(&plugins).unwrap();
}
