fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=assets/plumo.rc");
        println!("cargo:rerun-if-changed=assets/plumo.ico");
        embed_resource::compile("assets/plumo.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }

    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/video_macos.m");
        cc::Build::new()
            .file("src/video_macos.m")
            .flag("-fobjc-arc")
            .compile("plumo_video_macos");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
