#[must_use]
pub fn comparable_path(path: &str) -> String {
    let unprefixed = path.strip_prefix(r"\\?\UNC\").map_or_else(
        || path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
        |share| format!(r"\\{share}"),
    );
    let mut text = unprefixed.replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') && !text.ends_with(":/") {
        text.pop();
    }
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

#[must_use]
pub fn path_within(root: &str, path: &str) -> bool {
    let (root, path) = (comparable_path(root), comparable_path(path));
    path == root
        || path
            .strip_prefix(&root)
            .is_some_and(|rest| root.ends_with('/') || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::{comparable_path, path_within};

    #[test]
    fn paths_compare_by_component_whatever_the_prefix_and_separator_spelling() {
        assert_eq!(
            comparable_path(r"\\?\C:\Repo\Tree\"),
            comparable_path("C:/Repo/Tree")
        );
        assert_eq!(
            comparable_path(r"\\?\UNC\server\share\x"),
            comparable_path(r"\\server\share\x")
        );
        assert!(comparable_path(r"C:\").ends_with(":/"));
        assert!(path_within("C:/Repo/Tree", r"\\?\C:\Repo\Tree\src"));
        assert!(path_within("C:/Repo/Tree/", "C:/Repo/Tree"));
        assert!(!path_within("C:/Repo/Tree", "C:/Repo/Tree-2"));
        assert!(!path_within("C:/Repo/Tree/src", "C:/Repo/Tree"));
        assert!(path_within("/", "/anything"));
        assert_eq!(path_within("C:/Repo", "c:/repo/x"), cfg!(windows));
    }
}
