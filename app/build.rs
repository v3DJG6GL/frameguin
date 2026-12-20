//! Compiles the icons the app carries for itself, which no icon theme is
//! sure to have, into the binary.

fn main() {
    glib_build_tools::compile_resources(
        &["resources"],
        "resources/resources.gresource.xml",
        "frameguin.gresource",
    );
}
