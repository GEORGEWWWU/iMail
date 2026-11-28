use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/imail.rc");
    println!("cargo:rerun-if-changed=assets/imail.ico");
    println!("cargo:rerun-if-changed=assets/imail-icon-64.png");
    println!("cargo:rerun-if-changed=assets/imail-tray-32.rgba");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
        let res_path = out_dir.join("imail.res");
        let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
        let rc_file = manifest_dir.join("assets").join("imail.rc");

        let status = Command::new("rc.exe")
            .args([
                "/nologo",
                "/fo",
                res_path.to_str().unwrap(),
                rc_file.to_str().unwrap(),
            ])
            .status()
            .expect("Failed to invoke Windows SDK rc.exe to embed iMail.ico");

        assert!(status.success(), "rc.exe failed while compiling assets/imail.rc");
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}
