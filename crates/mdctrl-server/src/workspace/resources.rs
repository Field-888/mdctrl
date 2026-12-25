//! Files that links lead to and that are no documents.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use mdctrl_protocol::DocumentPath;

use super::path::WorkspaceHandle;

/// Looks for files, for each of them at most once.
pub(crate) struct Resources {
    workspace: Arc<WorkspaceHandle>,
    found: RefCell<BTreeMap<DocumentPath, bool>>,
}

impl Resources {
    pub(crate) fn new(workspace: Arc<WorkspaceHandle>) -> Self {
        Self {
            workspace,
            found: RefCell::default(),
        }
    }

    /// Returns whether a link can lead to this file.
    ///
    /// A Markdown file that is not in the list cannot be opened, so it does not count either.
    pub(crate) fn has(&self, path: &DocumentPath) -> bool {
        if is_markdown(path) {
            return false;
        }
        let mut found = self.found.borrow_mut();
        let look = || self.workspace.has_file(path);
        *found.entry(path.clone()).or_insert_with(look)
    }
}

fn is_markdown(path: &DocumentPath) -> bool {
    let extension = path.file_name().rsplit_once('.');
    extension.is_some_and(|(_, extension)| {
        ["md", "markdown"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_files_are_recognized_by_their_extension() {
        let is_markdown = |name: &str| is_markdown(&DocumentPath::new(name).unwrap());
        assert!(
            ["a.md", "docs/a.MD", "a.markdown"]
                .into_iter()
                .all(is_markdown)
        );
        let others = ["a.png", "md", "a.md/b", "a.mdx", "a.md.txt"];
        assert!(!others.into_iter().any(is_markdown));
    }
}
