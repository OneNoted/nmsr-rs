use std::{error::Error, process};

fn main() -> Result<(), Box<dyn Error>> {
    // Emit the instructions to the cargo build script (currently, just the current git sha hash)
    println!("cargo:rerun-if-changed=build.rs");

    println!("cargo:rerun-if-env-changed=NMSR_REVISION");
    let git_hash = std::env::var("NMSR_REVISION").unwrap_or_else(|_| {
        process::Command::new("git")
            .args(["rev-parse", "--short=12", "HEAD"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map_or_else(
                || "unknown".to_owned(),
                |output| String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            )
    });

    println!("cargo:rustc-env=VERGEN_IS_LITERALLY_TRASH__IT_DOES_NOT_WORK_AND_IT_ACTUALLY_BREAKS_EVERY_TIME_I_UPDATE_IT__LIKE_SERIOUSLY_HOW_IS_THAT_POSSIBLE___STOP_CHANGING_THE_DAMN_IMPLEMENTATION___I_JUST_WANT_A_STUPID_GIT_HASH={}", git_hash);

    Ok(())
}
