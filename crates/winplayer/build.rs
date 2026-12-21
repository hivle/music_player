//! Embeds `res/winplayer.rc` (icon, manifest, version info) into the
//! Windows binaries.
//!
//! * gnu target: MinGW `windres` (`$WINDRES`, else `<arch>-w64-mingw32-windres`
//!   when cross-compiling, else `windres`) makes a COFF object;
//! * msvc target: `rc.exe` (`$RC`, else on `PATH`, else the newest Windows
//!   SDK) makes a `.res`.
//!
//! The result is passed to the linker for the binary and the examples only
//! (one manifest per image; test harnesses do not need it). Other targets:
//! nothing to do. No third-party crates.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let res =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR")).join("res");
    for f in ["winplayer.rc", "app.manifest", "app.ico"] {
        println!("cargo:rerun-if-changed={}", res.join(f).display());
    }
    // The screens on Linux (`src/main.rs`): not ready yet, see there.
    println!("cargo:rustc-check-cfg=cfg(wp_screens)");
    println!("cargo:rerun-if-env-changed=WINDRES");
    println!("cargo:rerun-if-env-changed=RC");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let built = if env == "msvc" {
        compile_msvc(&res, &out)
    } else {
        compile_gnu(&res, &out)
    };
    match built {
        Ok(file) => {
            println!("cargo:rustc-link-arg-bins={}", file.display());
            println!("cargo:rustc-link-arg-examples={}", file.display());
        }
        Err(e) => println!("cargo:warning=WinPlayer resources (icon, manifest) not embedded: {e}"),
    }
}

fn run(mut cmd: Command, what: &str) -> Result<(), String> {
    match cmd.output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!(
            "{what} failed: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )),
        Err(e) => Err(format!("cannot run {what}: {e}")),
    }
}

fn compile_gnu(res: &Path, out: &Path) -> Result<PathBuf, String> {
    let windres = std::env::var("WINDRES").unwrap_or_else(|_| {
        let host = std::env::var("HOST").unwrap_or_default();
        let target = std::env::var("TARGET").unwrap_or_default();
        if host != target && !host.contains("windows") {
            let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "x86_64".into());
            format!("{arch}-w64-mingw32-windres")
        } else {
            "windres".into()
        }
    });
    let obj = out.join("winplayer-res.o");
    let mut cmd = Command::new(&windres);
    cmd.current_dir(res)
        .args([
            "-O",
            "coff",
            "--input-format=rc",
            "-c",
            "65001",
            "-i",
            "winplayer.rc",
            "-o",
        ])
        .arg(&obj)
        .arg("--include-dir")
        .arg(res);
    run(cmd, &windres)?;
    Ok(obj)
}

fn find_rc() -> Option<PathBuf> {
    if let Ok(rc) = std::env::var("RC") {
        return Some(PathBuf::from(rc));
    }
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };
    let roots = [
        std::env::var("WindowsSdkDir").ok().map(PathBuf::from),
        Some(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10")),
    ];
    for root in roots.into_iter().flatten() {
        let Ok(dirs) = std::fs::read_dir(root.join("bin")) else {
            continue;
        };
        let mut versions: Vec<PathBuf> = dirs
            .flatten()
            .map(|d| d.path().join(arch).join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        if let Some(rc) = versions.pop() {
            return Some(rc);
        }
    }
    None
}

fn compile_msvc(res: &Path, out: &Path) -> Result<PathBuf, String> {
    let rc = find_rc().ok_or("rc.exe not found (set RC)")?;
    let file = out.join("winplayer.res");
    let mut cmd = Command::new(&rc);
    cmd.current_dir(res)
        .args(["/nologo", "/c65001", "/fo"])
        .arg(&file)
        .arg("winplayer.rc");
    run(cmd, "rc.exe")?;
    Ok(file)
}
