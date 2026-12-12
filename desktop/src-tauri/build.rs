use std::process::Command;

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    println!("cargo:rerun-if-env-changed=TWINNY_BUILD_COMMIT");
    for reference in ["HEAD", "packed-refs"] {
        if let Some(path) = git_output(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            reference,
        ]) && std::path::Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git_output(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git_output(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            &reference,
        ])
        && std::path::Path::new(&path).exists()
    {
        println!("cargo:rerun-if-changed={path}");
    }
    if let Some(commit) = std::env::var("TWINNY_BUILD_COMMIT")
        .ok()
        .or_else(|| git_output(&["rev-parse", "HEAD"]))
        && commit.len() == 40
        && commit.bytes().all(|c| c.is_ascii_hexdigit())
    {
        println!("cargo:rustc-env=TWINNY_EMBEDDED_COMMIT={commit}");
    }
    let profile = std::env::var("PROFILE").unwrap_or_default();
    println!("cargo:rustc-env=TWINNY_BUILD_PROFILE={profile}");
    tauri_build::build()
}
