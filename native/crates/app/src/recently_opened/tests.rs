use std::path::Path;

use serde_json::json;
use storage::Storage;

use super::*;

fn stored(shared: &Storage) -> Value {
    serde_json::from_str(shared.get(STORAGE_KEY).unwrap()).unwrap()
}

#[test]
fn added_entries_come_first_and_replace_stored_ones_ignoring_case() {
    let mut shared = Storage::in_memory();
    add(&mut shared, vec![entry(Kind::Folder, Path::new("/One"), None), entry(Kind::File, Path::new("/One/a.txt"), Some("~/a.txt".into()))]);
    add(&mut shared, vec![entry(Kind::Folder, Path::new("/Two"), None), entry(Kind::Folder, Path::new("/one"), None)]);
    let recent = load(&mut shared);
    let folders: Vec<&str> = recent.workspaces.iter().map(location).collect();
    assert_eq!(folders, ["file:///Two", "file:///one"]);
    assert_eq!(recent.files, [json!({ "fileUri": "file:///One/a.txt", "label": "~/a.txt" })]);
}

/// The settings import keeps the port's own entries first and drops the imported ones it already has.
#[test]
fn appended_entries_come_after_the_stored_ones() {
    let mut shared = Storage::in_memory();
    add(&mut shared, vec![entry(Kind::Folder, Path::new("/Mine"), None)]);
    append(&mut shared, vec![entry(Kind::Folder, Path::new("/Theirs"), None), entry(Kind::Folder, Path::new("/mine"), None), entry(Kind::File, Path::new("/Theirs/a.txt"), None)]);
    let recent = load(&mut shared);
    assert_eq!(recent.workspaces.iter().map(location).collect::<Vec<_>>(), ["file:///Mine", "file:///Theirs"]);
    assert_eq!(recent.files.iter().map(location).collect::<Vec<_>>(), ["file:///Theirs/a.txt"]);
}

#[test]
fn a_new_entry_without_label_keeps_the_stored_label() {
    let mut shared = Storage::in_memory();
    add(&mut shared, vec![entry(Kind::File, Path::new("/a.txt"), Some("A".into()))]);
    add(&mut shared, vec![entry(Kind::File, Path::new("/a.txt"), None)]);
    assert_eq!(load(&mut shared).files, [json!({ "fileUri": "file:///a.txt", "label": "A" })]);
}

#[test]
fn labels_equal_to_the_path_and_git_files_are_not_stored() {
    let mut shared = Storage::in_memory();
    add(&mut shared, vec![entry(Kind::File, Path::new("/r/.git/COMMIT_EDITMSG"), None), entry(Kind::File, Path::new("/b c.txt"), Some("/b c.txt".into()))]);
    assert_eq!(stored(&shared), json!({ "entries": [{ "fileUri": "file:///b%20c.txt" }] }));
}

#[test]
fn remove_and_clear_keep_entries_of_other_schemes_until_cleared() {
    let mut shared = Storage::in_memory();
    let remote = json!({ "folderUri": "vscode-remote://ssh-remote%2Bhost/home", "remoteAuthority": "ssh-remote+host" });
    shared.set(STORAGE_KEY, json!({ "entries": [remote, { "folderUri": "file:///One" }, { "bogus": 1 }] }).to_string());
    remove(&mut shared, &["file:///ONE"]);
    assert_eq!(stored(&shared), json!({ "entries": [remote] }));
    clear(&mut shared);
    assert_eq!(stored(&shared), json!({ "entries": [] }));
}

#[test]
fn at_most_500_entries_of_each_kind() {
    let mut shared = Storage::in_memory();
    let folders = (0..501).map(|index| entry(Kind::Folder, Path::new(&format!("/f{index}")), None)).collect();
    add(&mut shared, folders);
    let recent = load(&mut shared);
    assert_eq!(recent.workspaces.len(), 500);
    assert_eq!(location(&recent.workspaces[0]), "file:///f0");
}

#[test]
fn workspace_entries_carry_the_workspace_id() {
    let workspace = entry(Kind::Workspace, Path::new("/w/project.code-workspace"), None);
    assert_eq!(kind(&workspace), Some(Kind::Workspace));
    assert_eq!(location(&workspace), "file:///w/project.code-workspace");
    assert_eq!(workspace["workspace"]["id"].as_str().map(str::len), Some(32));
}

/// `updateMacOSRecentDocuments`: up to 7 existing `file` folders and workspaces, files up to 10 entries in all
/// without git files or a workspace's own file, added files first, then folders, each oldest first. Posix paths: on
/// Windows `file:///f1` is `\f1`.
#[cfg(unix)]
#[test]
fn the_dock_gets_existing_folders_after_files_most_recent_last() {
    let folders = (0..9).map(|index| entry(Kind::Folder, Path::new(&format!("/f{index}")), None));
    let remote = json!({ "folderUri": "vscode-remote://ssh-remote%2Bhost/home" });
    let workspace = entry(Kind::Workspace, Path::new("/w.code-workspace"), None);
    let workspaces = [remote, workspace].into_iter().chain(folders).collect();
    let files = ["/w.code-workspace", "/a", "/gone", "/repo/COMMIT_EDITMSG", "/b", "/c", "/d"];
    let files = files.iter().map(|file| entry(Kind::File, Path::new(file), None)).collect();
    let recent = RecentlyOpened { workspaces, files };
    let is_dir = |path: &Path| match path.to_str().unwrap() {
        "/f1" | "/gone" => None,
        name => Some(name.starts_with("/f")),
    };
    let documents: Vec<(String, bool)> = dock_documents(&recent, is_dir).into_iter().map(|(path, dir)| (path.to_string_lossy().into_owned(), dir)).collect();
    let expected = [("/c", false), ("/b", false), ("/a", false), ("/f6", true), ("/f5", true), ("/f4", true), ("/f3", true), ("/f2", true), ("/f0", true), ("/w.code-workspace", false)];
    assert_eq!(documents, expected.map(|(path, dir)| (path.to_string(), dir)));
}

/// `updateWindowsJumpList`: folders and workspaces, then up to 3 files, most recent first and as many as Explorer has
/// slots for; entries the port cannot open and git's files stay out.
#[cfg(windows)]
#[test]
fn the_jump_list_has_folders_then_files_up_to_its_slots() {
    let folders = (0..9).map(|index| entry(Kind::Folder, Path::new(&format!("C:\\f{index}")), None));
    let remote = json!({ "folderUri": "vscode-remote://ssh-remote%2Bhost/home" });
    let first = [remote, entry(Kind::Workspace, Path::new("C:\\w.code-workspace"), None), entry(Kind::Folder, Path::new("D:\\"), None)];
    let files = ["C:\\repo\\COMMIT_EDITMSG", "C:\\a b.txt", "C:\\b", "C:\\c", "C:\\d"].iter().map(|file| entry(Kind::File, Path::new(file), None)).collect();
    let recent = RecentlyOpened { workspaces: first.into_iter().chain(folders).collect(), files };
    let categories = jump_list_categories(&recent, 6, "rscode.exe");
    let shown: Vec<_> = categories.iter().map(|category| (category.name.as_str(), category.items.iter().map(|item| (item.title.as_str(), item.arguments.as_str())).collect::<Vec<_>>())).collect();
    // `fsPath` has a lower case drive letter.
    assert_eq!(shown, [
        ("Recent Folders & Workspaces", vec![("w (Workspace)", r#""c:\w.code-workspace""#), ("D:\\", r#""d:\\""#), ("f0", r#""c:\f0""#)]),
        ("Recent Files", vec![("a b.txt", r#""c:\a b.txt""#), ("b", r#""c:\b""#), ("c", r#""c:\c""#)]),
    ]);
    for path in ["D:\\", "C:\\a b.txt"] {
        assert_eq!(jump_list::unquoted(&jump_list::quoted(path)), Some(path));
    }
}

/// `getWindowsJumpListLabel`: a stored label gives the title and the description, else the path does.
#[cfg(windows)]
#[test]
fn a_stored_label_names_the_jump_list_entry() {
    let labelled = entry(Kind::Folder, Path::new("C:\\a"), Some("D:\\work\\Mine".into()));
    let recent = RecentlyOpened { workspaces: vec![labelled, entry(Kind::Folder, Path::new("C:\\b"), None)], files: Vec::new() };
    let categories = jump_list_categories(&recent, 6, "rscode.exe");
    let shown: Vec<_> = categories[0].items.iter().map(|item| (item.title.as_str(), item.description.as_str(), item.arguments.as_str())).collect();
    assert_eq!(shown, [("Mine", "D:\\work\\Mine", r#""c:\a""#), ("b", "C:\\b", r#""c:\b""#)]);
}

/// `updateWindowsJumpList`: what the user removed from the jump list leaves the recently opened, New Window aside.
#[cfg(windows)]
#[test]
fn entries_removed_from_the_jump_list_leave_the_recently_opened() {
    let mut shared = Storage::in_memory();
    add(&mut shared, vec![entry(Kind::Folder, Path::new("D:\\"), None), entry(Kind::Folder, Path::new("C:\\a b"), None), entry(Kind::File, Path::new("C:\\c.txt"), None)]);
    let items: Vec<_> = jump_list_categories(&load(&mut shared), 6, "rscode.exe").into_iter().flat_map(|category| category.items).collect();
    let recent = without_removed(&mut shared, &["-n".into(), items[0].arguments.clone(), items[2].arguments.clone()]);
    assert_eq!(recent.workspaces.iter().filter_map(path).collect::<Vec<_>>(), [Path::new("c:\\a b")]);
    assert_eq!(recent.files, Vec::<Value>::new());
    assert_eq!(load(&mut shared), recent);
}

/// `URI.file` throws for four leading slashes: such an entry is skipped, and the others still leave.
#[cfg(windows)]
#[test]
fn a_removed_entry_that_is_no_file_uri_is_skipped() {
    let mut shared = Storage::in_memory();
    add(&mut shared, vec![entry(Kind::Folder, Path::new("C:\\a"), None)]);
    let recent = without_removed(&mut shared, &[r#""\\\\a""#.into(), r#""c:\a""#.into()]);
    assert_eq!(recent, RecentlyOpened::default());
}

/// Windows counts UTF-16 units: an emoji is two, and is never cut in half.
#[cfg(windows)]
#[test]
fn jump_list_text_is_clipped_by_utf16_units() {
    assert_eq!(jump_list::clipped(&"a".repeat(300)), "a".repeat(255));
    assert_eq!(jump_list::clipped(&"\u{1F600}".repeat(200)), "\u{1F600}".repeat(127));
}
