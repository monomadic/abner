//! `abner-process`: the headless processing CLI (`abner_processing::cli`).
//!
//! Processors come from plugin libraries, found the way Abner finds them
//! (`ABNER_PLUGIN_PATH`, else `plugins/` beside this binary, then
//! `~/.config/abner/plugins`; docs/DYLIB-PLUGINS.md). `cargo build-plugins`
//! builds them; `cargo process-cli` builds this binary beside Abner's.
fn main() {
    let mut registry = abner_processor_api::Registry::default();
    abner_dylib_plugins::Loader::from_env(false).load(&mut registry);
    if let Err(error) = abner_processing::cli::run(&registry) {
        eprintln!("abner-process: {error}");
        std::process::exit(1);
    }
}
