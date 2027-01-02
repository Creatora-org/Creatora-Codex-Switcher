use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=packaging/icons/app.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    fs::copy(root.join("packaging/icons/app.ico"), out.join("app.ico")).unwrap();
    fs::write(out.join("app.rc"), "1 ICON \"app.ico\"\n").unwrap();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let rc = env::var_os("RC").map(PathBuf::from).unwrap_or_else(find_rc);
        let status = Command::new(rc).current_dir(&out)
            .args(["/nologo", "/fo", "app.res", "app.rc"]).status()
            .expect("Windows SDK resource compiler (rc.exe) is required");
        assert!(status.success(), "Windows icon resource compilation failed");
        println!("cargo:rustc-link-arg-bin=creatora-codex-switch={}", out.join("app.res").display());
    } else {
        let compiler = env::var_os("WINDRES").unwrap_or_else(|| "windres".into());
        let status = Command::new(compiler).current_dir(&out)
            .args(["app.rc", "-O", "coff", "-o", "app.o"]).status()
            .expect("windres is required for Windows GNU builds");
        assert!(status.success(), "Windows icon resource compilation failed");
        println!("cargo:rustc-link-arg-bin=creatora-codex-switch={}", out.join("app.o").display());
    }
}

fn find_rc() -> PathBuf {
    if let Some(paths) = env::var_os("PATH") {
        for path in env::split_paths(&paths) {
            let candidate = path.join("rc.exe");
            if candidate.is_file() { return candidate; }
        }
    }
    let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
        env::var_os("ProgramFiles(x86)").map(|p| PathBuf::from(p).join("Windows Kits/10"))
    });
    if let Some(sdk) = sdk {
        if let Ok(entries) = fs::read_dir(sdk.join("bin")) {
            let mut candidates: Vec<_> = entries.flatten()
                .map(|entry| entry.path().join("x64/rc.exe"))
                .filter(|path| path.is_file()).collect();
            candidates.sort();
            if let Some(candidate) = candidates.pop() { return candidate; }
        }
    }
    PathBuf::from("rc.exe")
}
