//! The Windows jump list, the menu of the app's taskbar button and Start entry: what `app.setJumpList` does for
//! workspacesHistoryMainService.ts `updateWindowsJumpList`, through `ICustomDestinationList`.

use std::sync::Mutex;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink};
use windows::core::{GUID, HSTRING, Interface, Result};

/// `PKEY_Title`: the text of an entry.
const TITLE: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9), pid: 2 };
/// Windows refuses titles and descriptions of more UTF-16 units (microsoft/vscode#111177).
const MAX_TEXT: usize = 255;
/// Windows' longest command line, the room for the arguments of a removed entry.
const MAX_ARGUMENTS: usize = 32768;

/// A `JumpListItem` of type `task`: starts `program` with `arguments`.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub title: String,
    pub description: String,
    pub arguments: String,
    /// The file whose first icon the entry shows.
    pub icon: String,
}

/// A `JumpListCategory` of type `custom`.
#[derive(Clone, Debug, PartialEq)]
pub struct Category {
    pub name: String,
    pub items: Vec<Item>,
}

/// One list is written at a time, so the last one written has the newest history.
static PUBLISHING: Mutex<()> = Mutex::new(());

/// Replaces this process's jump list by `tasks` and the categories `categories` returns for the slots Explorer asks
/// for and the arguments of the entries the user removed. Windows refuses a category with a removed entry
/// (microsoft/vscode#15052). Blocks on the shell, so never call it on the main thread.
pub fn publish(program: &str, tasks: &[Item], categories: impl FnOnce(usize, Vec<String>) -> Vec<Category> + Send) -> Result<()> {
    #[cfg(test)]
    if fake::is_set() {
        return fake::publish(categories);
    }
    let _publishing = PUBLISHING.lock().unwrap();
    // A thread of its own: the executor's threads belong to a multithreaded apartment.
    std::thread::scope(|scope| {
        let publish = scope.spawn(|| {
            // SAFETY: COM starts on this new thread and ends on it after `write` released every interface.
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let written = write(program, tasks, categories);
                CoUninitialize();
                written
            }
        });
        publish.join().expect("the jump list thread does not panic")
    })
}

/// A test's stand-in for the shell, on the test's own thread.
#[cfg(test)]
pub mod fake {
    use super::Category;
    use std::cell::RefCell;
    use windows::Win32::Foundation::E_FAIL;
    use windows::core::Result;

    #[derive(Default)]
    struct Shell {
        removed: Vec<String>,
        lists: Vec<Vec<Category>>,
        failing: bool,
    }

    thread_local!(static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) });

    /// Starts a shell from which the user removed the entries with these arguments.
    pub fn set(removed: Vec<String>) {
        SHELL.set(Some(Shell { removed, ..Shell::default() }));
    }

    /// From now on the shell refuses to commit a list.
    pub fn fail() {
        SHELL.with_borrow_mut(|shell| shell.as_mut().unwrap().failing = true);
    }

    pub fn is_set() -> bool {
        SHELL.with_borrow(Option::is_some)
    }

    /// The categories of every list written so far.
    pub fn lists() -> Vec<Vec<Category>> {
        SHELL.with_borrow(|shell| shell.as_ref().map(|shell| shell.lists.clone()).unwrap_or_default())
    }

    /// As `BeginList`, tells of the removed entries once.
    pub(super) fn publish(categories: impl FnOnce(usize, Vec<String>) -> Vec<Category>) -> Result<()> {
        let removed = SHELL.with_borrow_mut(|shell| std::mem::take(&mut shell.as_mut().unwrap().removed));
        let list = categories(10, removed);
        SHELL.with_borrow_mut(|shell| {
            let shell = shell.as_mut().unwrap();
            if shell.failing {
                return Err(E_FAIL.into());
            }
            shell.lists.push(list);
            Ok(())
        })
    }
}

/// # Safety
/// COM is initialized on this thread.
unsafe fn write(program: &str, tasks: &[Item], categories: impl FnOnce(usize, Vec<String>) -> Vec<Category>) -> Result<()> {
    // SAFETY: COM is initialized (the caller); the strings and arrays outlive the calls that borrow them.
    unsafe {
        let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        let mut slots = 0;
        let removed: IObjectArray = list.BeginList(&mut slots)?;
        let mut removed_arguments = Vec::new();
        for index in 0..removed.GetCount()? {
            let Ok(link) = removed.GetAt::<IShellLinkW>(index) else { continue };
            let mut buffer = vec![0u16; MAX_ARGUMENTS];
            link.GetArguments(&mut buffer)?;
            let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
            removed_arguments.push(String::from_utf16_lossy(&buffer[..length]));
        }
        for category in categories(slots as usize, removed_arguments).iter().filter(|category| !category.items.is_empty()) {
            // One refused category (the user turned recent items off) leaves the others and the tasks.
            if let Err(error) = list.AppendCategory(&HSTRING::from(category.name.as_str()), &links(program, &category.items)?) {
                eprintln!("[jump list] {}: {error}", category.name);
            }
        }
        list.AddUserTasks(&links(program, tasks)?)?;
        list.CommitList()
    }
}

/// # Safety
/// COM is initialized on this thread.
unsafe fn links(program: &str, items: &[Item]) -> Result<IObjectCollection> {
    // SAFETY: COM is initialized (the caller); the strings outlive the calls that borrow them.
    unsafe {
        let links: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
        for item in items {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(program))?;
            link.SetArguments(&HSTRING::from(item.arguments.as_str()))?;
            link.SetDescription(&HSTRING::from(clipped(&item.description)))?;
            link.SetIconLocation(&HSTRING::from(item.icon.as_str()), 0)?;
            let store: IPropertyStore = link.cast()?;
            store.SetValue(&TITLE, &PROPVARIANT::from(clipped(&item.title).as_str()))?;
            store.Commit()?;
            links.AddObject(&link)?;
        }
        Ok(links)
    }
}

pub(super) fn clipped(text: &str) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|char| {
            units += char.len_utf16();
            units <= MAX_TEXT
        })
        .collect()
}

/// `path` as one argument: a trailing `\` (a drive's root) would escape the closing quote.
pub fn quoted(path: &str) -> String {
    match path.ends_with('\\') {
        true => format!("\"{path}\\\""),
        false => format!("\"{path}\""),
    }
}

/// The path `quoted` made the argument of.
pub fn unquoted(argument: &str) -> Option<&str> {
    let path = argument.strip_prefix('"')?.strip_suffix('"')?;
    Some(path.strip_suffix("\\\\").map_or(path, |root| &path[..root.len() + 1]))
}
