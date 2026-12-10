fn main() {
    // The UI is written in Japanese; translations/<lang>/LC_MESSAGES/k-tune.po are bundled.
    println!("cargo:rerun-if-changed=translations");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_bundled_translations("translations")
        // Plain msgids (no per-component msgctxt), so one entry serves every component.
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint build failed");

    // Executable icon (Explorer, taskbar before the window sets its own).
    // (`cfg(windows)` is the build machine here; the target decides whether there is an exe.)
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "K-tune");
        res.set("FileDescription", "K-tune");
        res.compile().expect("failed to embed the Windows icon");
    }
}
