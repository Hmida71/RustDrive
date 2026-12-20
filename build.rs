use std::env;
use std::path::PathBuf;
use std::process::Command;

fn find_tool(name: &str) -> Option<PathBuf> {
    let exe = format!("{name}.exe");
    if let Ok(path) = env::var("PATH") {
        for dir in env::split_paths(&path) {
            let p = dir.join(&exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Ok(home) = env::var("USERPROFILE") {
        let p = PathBuf::from(home)
            .join(".cargo")
            .join("tools")
            .join("mingw64")
            .join("bin")
            .join(&exe);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=c/wd_native.c");
    println!("cargo:rerun-if-changed=c/wd_fuse.c");
    println!("cargo:rerun-if-changed=c/winfsp_fuse/fuse.h");
    println!("cargo:rerun-if-changed=c/winfsp_fuse/fuse_common.h");
    println!("cargo:rerun-if-changed=c/winfsp_fuse/fuse_opt.h");
    println!("cargo:rerun-if-changed=c/winfsp_fuse/winfsp_fuse.h");
    println!("cargo:rerun-if-changed=assets/logo.ico");
    println!("cargo:rerun-if-changed=assets/rustdrive.rc");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let obj = out_dir.join("wd_native.o");
    let fuse_obj = out_dir.join("wd_fuse.o");
    let lib = out_dir.join("libwd_native.a");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());

    let gcc = find_tool("gcc");
    let ar = find_tool("ar");
    let windres = find_tool("windres");
    match (gcc, ar) {
        (Some(gcc), Some(ar)) => {
            let status = Command::new(&gcc)
                .env("TMP", &out_dir)
                .env("TEMP", &out_dir)
                .env("TMPDIR", &out_dir)
                .args(["-O2", "-c", "c/wd_native.c", "-o"])
                .arg(&obj)
                .status()
                .expect("failed to run gcc");
            if !status.success() {
                panic!("gcc failed to compile c/wd_native.c");
            }
            let fuse_inc = manifest.join("c").join("winfsp_fuse");
            let status = Command::new(&gcc)
                .env("TMP", &out_dir)
                .env("TEMP", &out_dir)
                .env("TMPDIR", &out_dir)
                .args(["-O2", "-c", "c/wd_fuse.c", "-o"])
                .arg(&fuse_obj)
                .arg(format!("-I{}", fuse_inc.display()))
                .status()
                .expect("failed to run gcc");
            if !status.success() {
                panic!("gcc failed to compile c/wd_fuse.c");
            }
            let status = Command::new(&ar)
                .env("TMP", &out_dir)
                .env("TEMP", &out_dir)
                .env("TMPDIR", &out_dir)
                .arg("rcs")
                .arg(&lib)
                .arg(&obj)
                .arg(&fuse_obj)
                .status()
                .expect("failed to run ar");
            if !status.success() {
                panic!("ar failed to create libwd_native.a");
            }
            if let Some(wr) = windres {
                if PathBuf::from("assets/logo.ico").is_file() && PathBuf::from("assets/rustdrive.rc").is_file() {
                    let res_obj = out_dir.join("rustdrive_res.o");
                    let st = Command::new(&wr)
                        .env("TMP", &out_dir)
                        .env("TEMP", &out_dir)
                        .env("TMPDIR", &out_dir)
                        .args(["assets/rustdrive.rc", "-O", "coff", "-o"])
                        .arg(&res_obj)
                        .status();
                    if matches!(st, Ok(s) if s.success()) {
                        println!("cargo:rustc-link-arg={}", res_obj.display());
                    } else {
                        panic!("windres failed to compile assets/rustdrive.rc");
                    }
                }
            }
            println!("cargo:rustc-link-search=native={}", out_dir.display());
            println!("cargo:rustc-link-lib=static=wd_native");
            println!("cargo:rustc-link-lib=dylib=crypt32");
            println!("cargo:rustc-link-lib=dylib=advapi32");
            println!("cargo:rustc-link-lib=dylib=shell32");
            println!("cargo:rustc-link-lib=dylib=gdi32");
            println!("cargo:rustc-link-lib=dylib=user32");
            println!("cargo:rustc-link-lib=dylib=ole32");
            println!("cargo:rustc-link-lib=dylib=ws2_32");
        }
        _ => {
            panic!("A C compiler (gcc + ar) is required to build the pure-C native component");
        }
    }
}
