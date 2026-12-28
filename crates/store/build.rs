fn main() {
    // SQLx tracks existing files, but a newly added migration must also
    // invalidate the embedded migrator in an incremental build.
    println!("cargo:rerun-if-changed=migrations");
}
