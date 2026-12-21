//! The Windows jump list, the menu of the app's taskbar button and Start entry: what `app.setJumpList` does for
//! workspacesHistoryMainService.ts `updateWindowsJumpList`, through `ICustomDestinationList`.

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink};
use windows::core::{GUID, HSTRING, Interface, Result};

/// `PKEY_Title`: the text of an entry.
const TITLE: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9), pid: 2 };
/// Windows refuses longer titles and descriptions (microsoft/vscode#111177).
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

/// Replaces the jump list of `app_id` (`None`: this process) by `tasks` and the categories `categories` returns for
/// the slots Explorer asks for and the arguments of the entries the user removed. Windows refuses a category with a
/// removed entry (microsoft/vscode#15052). Blocks on the shell, so never call it on the main thread.
pub fn publish(app_id: Option<&str>, program: &str, tasks: &[Item], categories: impl FnOnce(usize, Vec<String>) -> Vec<Category> + Send) -> Result<()> {
    // A thread of its own: the executor's threads belong to a multithreaded apartment.
    std::thread::scope(|scope| {
        let publish = scope.spawn(|| {
            // SAFETY: COM starts on this new thread and ends on it after `write` released every interface.
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let written = write(app_id, program, tasks, categories);
                CoUninitialize();
                written
            }
        });
        publish.join().expect("the jump list thread does not panic")
    })
}

/// # Safety
/// COM is initialized on this thread.
unsafe fn write(app_id: Option<&str>, program: &str, tasks: &[Item], categories: impl FnOnce(usize, Vec<String>) -> Vec<Category>) -> Result<()> {
    // SAFETY: COM is initialized (the caller); the strings and arrays outlive the calls that borrow them.
    unsafe {
        let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        if let Some(app_id) = app_id {
            list.SetAppID(&HSTRING::from(app_id))?;
        }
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

fn clipped(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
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
