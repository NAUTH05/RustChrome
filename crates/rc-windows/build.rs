//! Embeds the application icon and version resource into the executable.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/rustchrome.ico");

    #[cfg(windows)]
    {
        let package_version = env!("CARGO_PKG_VERSION");
        let fields: Vec<&str> = package_version.split('.').collect();
        if fields.len() != 3 {
            panic!("CARGO_PKG_VERSION must be major.minor.patch");
        }
        let resource = std::fs::read_to_string("assets/app.rc").expect("read assets/app.rc");
        let numeric = format!("{},{},{},0", fields[0], fields[1], fields[2]);
        assert!(
            resource.contains(&format!("FILEVERSION {numeric}"))
                && resource.contains(&format!("VALUE \"FileVersion\", \"{package_version}.0\"")),
            "assets/app.rc version does not match Cargo package version {package_version}"
        );
        // Links the compiled .res into the binary. embed-resource reports
        // NotWindows/Ok/failure as a value; a missing rc.exe only skips the
        // resource rather than failing the build.
        let _ = embed_resource::compile("assets/app.rc", embed_resource::NONE);
    }
}
