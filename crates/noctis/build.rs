fn main() {
    println!("cargo:rerun-if-changed=../../assets/noctis.ico");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("../../assets/noctis.ico")
        .set("ProductName", "Noctis")
        .set("FileDescription", "Noctis")
        .set_manifest(include_str!("../../assets/app.manifest"));
    r.compile().expect("Windows resources");
}
