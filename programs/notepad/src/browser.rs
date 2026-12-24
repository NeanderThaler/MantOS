//! Folders and names of the open and save dialogs.

use mantos_gui::TextBuffer;

use crate::document::PATH_CAPACITY;

pub type Path = TextBuffer<PATH_CAPACITY>;

/// The names of a directory listing, folders first; each with whether it is a
/// folder. Folders end with `/` in the listing. The folder itself and the one
/// above are left out; **Up** leads there.
pub fn entries(listing: &str) -> impl Iterator<Item = (&str, bool)> {
    let folders = listing
        .lines()
        .filter_map(|line| Some((line.strip_suffix('/')?, true)))
        .filter(|&(name, _)| name != "." && name != "..");
    let files = listing
        .lines()
        .filter(|line| !line.ends_with('/') && !line.is_empty())
        .map(|line| (line, false));
    folders.chain(files)
}

/// The folder of a path, ending with `/`, and the name in it.
pub fn split(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(slash) => path.split_at(slash + 1),
        None => ("/", path),
    }
}

/// The folder above, for a folder ending with `/`.
pub fn parent(folder: &str) -> &str {
    split(folder.strip_suffix('/').unwrap_or(folder)).0
}

/// `name` in `folder`, or `name` itself if it is a whole path. Returns `None`
/// if that is too long.
pub fn join(folder: &str, name: &str) -> Option<Path> {
    let mut path = Path::with_capacity();
    if !name.starts_with('/') && !path.insert(folder) {
        return None;
    }
    path.insert(name).then_some(path)
}

/// Whether a new name gets `.txt`, as it has no extension.
pub fn needs_extension(name: &str) -> bool {
    !split(name).1.contains('.')
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    #[test]
    fn folders_come_first_in_the_list() {
        let list: Vec<_> = entries("./\n../\na.txt\nbin/\nb\ntmp/\n").collect();
        assert_eq!(list, [("bin", true), ("tmp", true), ("a.txt", false), ("b", false)]);
    }

    #[test]
    fn paths_are_split_and_joined() {
        assert_eq!(split("/tmp/demo.txt"), ("/tmp/", "demo.txt"));
        assert_eq!(split("demo"), ("/", "demo"));
        assert_eq!(parent("/tmp/a/"), "/tmp/");
        assert_eq!(parent("/"), "/");
        assert_eq!(join("/tmp/", "demo").unwrap().as_str(), "/tmp/demo");
        assert_eq!(join("/tmp/", "/x").unwrap().as_str(), "/x");
        assert!(needs_extension("/tmp.d/demo") && !needs_extension("a.md"));
    }
}
