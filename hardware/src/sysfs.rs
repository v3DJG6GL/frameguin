//! A sysfs directory: its name, and one attribute of it.

use std::path::Path;

/// Trimmed of the newline sysfs ends an attribute with, and None where the
/// attribute does not read.
pub(crate) fn attribute(dir: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name))
        .ok()
        .map(|value| value.trim().to_owned())
}

/// Empty where the path ends in no name.
pub(crate) fn name(dir: &Path) -> String {
    dir.file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned())
}
