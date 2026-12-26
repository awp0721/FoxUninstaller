fn main() {
    for file in ["assets/app.rc", "assets/fox.ico", "assets/app.manifest"] {
        println!("cargo:rerun-if-changed={file}");
    }
    embed_resource::compile("assets/app.rc", embed_resource::NONE)
        .manifest_required()
        .expect("Windows resources require a working Windows SDK");
}
