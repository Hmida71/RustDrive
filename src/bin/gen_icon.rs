//! Build-time helper: generates assets/logo.png and assets/logo.ico
//! from the same procedural logo used at runtime.
#[path = "../logo.rs"]
mod logo;

fn main() {
    let out = std::path::Path::new("assets");
    match logo::ensure_logo(out) {
        Some(p) => println!("generated {}", p.display()),
        None => {
            eprintln!("failed to generate logo assets");
            std::process::exit(1);
        }
    }
}
