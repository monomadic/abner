//! `cargo app [build-app.sh flags]` builds `Abner.app`; `cargo app-with-plugins`
//! adds `--with-plugin-libraries`, bundling the plugin libraries Abner would
//! load at runtime (`~/.config/abner/plugins` unless `ABNER_PLUGIN_PATH` says
//! otherwise) into `Contents/PlugIns`. Cargo aliases can only name cargo
//! subcommands, so this runs the packaging script, which stays the one recipe.
use std::path::Path;
use std::process::{Command, exit};

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).expect("tools/app sits two levels under the repository root");
    let script = root.join("packaging/build-app.sh");
    let status = Command::new("bash").arg(&script).args(std::env::args_os().skip(1)).current_dir(root).status();
    match status {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("cargo app: running {}: {error}", script.display());
            exit(1);
        }
    }
}
