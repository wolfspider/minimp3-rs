// build.rs
extern crate cc;

fn main() {
    let target = std::env::var("TARGET").unwrap();
    // Set SANITIZE=address (or undefined, leak, etc.) when you want C compiled with
    // a sanitizer
    let sanitize = std::env::var("SANITIZE").ok();

    let mut b = cc::Build::new();
    b.include("minimp3/")
        .file("minimp3.c")
        .define("MINIMP3_IMPLEMENTATION", None);

    // Only add sanitizer flags when requested and when not on MSVC
    if let Some(kind) = sanitize {
        if !target.contains("msvc") {
            // Primary sanitizer flag
            b.flag(&format!("-fsanitize={}", kind));
            // Quality-of-life flags for better stacks & catches
            b.flag("-fno-omit-frame-pointer")
                .flag("-g")
                .flag_if_supported("-fno-sanitize-recover=all")
                .flag_if_supported("-fsanitize-address-use-after-scope");
        } else {
            // ASan on MSVC needs clang-cl; otherwise, skip here.
            println!(
                "cargo:warning=SANITIZE requested but MSVC target detected; skipping C sanitizer flags"
            );
        }
    }

    b.compile("minimp3");
}
