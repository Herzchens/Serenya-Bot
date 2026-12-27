//! Notes the commit the bot is built from and orders its functions.

use std::process::Command;

fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_owned())
}

/// Puts the functions that run while music plays side by side. Linux brings
/// code into memory 64 KiB at a time, so scattered ones take four times their
/// size. `benchmarks/servers/hot.py` writes the list. A name that is no longer
/// there matches nothing, and its function goes with all the others.
fn place_hot_functions() -> std::io::Result<()> {
    println!("cargo::rerun-if-changed=hot-functions.txt");
    let is = |name, value| std::env::var(name).is_ok_and(|found| found == value);
    if !is("PROFILE", "release")
        || !is("CARGO_CFG_TARGET_OS", "linux")
        || !is("CARGO_CFG_TARGET_ENV", "gnu")
    {
        return Ok(());
    }
    let mut script = String::from("SECTIONS {\n  .text.used : {\n");
    for name in std::fs::read_to_string("hot-functions.txt")?.lines() {
        script.push_str(&format!("    *(.text.{name} .text.unlikely.{name})\n"));
    }
    script.push_str("  }\n}\nINSERT BEFORE .text;\n");
    let directory = std::env::var("OUT_DIR").map_err(std::io::Error::other)?;
    let path = std::path::Path::new(&directory).join("hot-functions.ld");
    std::fs::write(&path, script)?;
    println!("cargo::rustc-link-arg-bins=-Wl,-T,{}", path.display());
    Ok(())
}

fn main() -> std::io::Result<()> {
    place_hot_functions()?;
    // What is compiled in, so that the mark for local changes is current...
    for path in [
        "src",
        "crates",
        "vendor",
        "language",
        "Cargo.toml",
        "Cargo.lock",
    ] {
        println!("cargo::rerun-if-changed={path}");
    }
    // ...and what changes when another commit is checked out.
    let head = git(&["symbolic-ref", "--quiet", "HEAD"]);
    for name in ["HEAD", "packed-refs"].into_iter().chain(head.as_deref()) {
        if let Some(path) = git(&["rev-parse", "--git-path", name])
            && std::path::Path::new(&path).exists()
        {
            println!("cargo::rerun-if-changed={path}");
        }
    }
    // Source without its repository has no commit to name.
    let commit = git(&[
        "describe",
        "--always",
        "--exclude=*",
        "--abbrev=12",
        "--dirty",
    ]);
    println!(
        "cargo::rustc-env=SERENYA_COMMIT={}",
        commit.as_deref().unwrap_or("unknown")
    );
    Ok(())
}
