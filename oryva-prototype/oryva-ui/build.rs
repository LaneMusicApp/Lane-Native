fn main() {
    // Worktrees have their own HEAD but usually share the branch refs.
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    println!("cargo:rerun-if-env-changed=ORYVA_BUILD_REVISION");
    if let Ok(revision) = std::env::var("ORYVA_BUILD_REVISION") {
        println!("cargo:rustc-env=ORYVA_REVISION={revision}");
    } else if let Some(revision) = git(&["describe", "--always", "--dirty", "--abbrev=12"]) {
        println!("cargo:rustc-env=ORYVA_REVISION={revision}");
        for name in [
            Some("HEAD".to_string()),
            git(&["symbolic-ref", "-q", "HEAD"]),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(path) = git(&["rev-parse", "--git-path", &name]) {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    slint_build::compile("ui/app.slint").expect("Slint build failed");
}
