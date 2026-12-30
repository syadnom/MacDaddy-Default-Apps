//! Everything asked of macOS: Launch Services through `NSWorkspace`,
//! Spotlight for usage, and extended attributes for per-file overrides.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DowncastTarget, Message};
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::CFString;
use objc2_core_services::{MDItem, MDQuery, MDQueryOptionFlags};
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSDate, NSDictionary, NSError, NSFileManager, NSHomeDirectory,
    NSPropertyListMutabilityOptions, NSPropertyListSerialization, NSString, NSURL, NSUserDefaults,
    ns_string,
};
use objc2_uniform_type_identifiers::UTType;

use crate::catalog::{App, CATALOG, Category, FileType, Usage, catalog_rank, merge_shared, tally};

/// Set by Finder's "Always Open With" on a single file.
const OPEN_WITH: &CStr = c"com.apple.LaunchServices.OpenWith";

/// Whether the person has been asked about folder access, and what they chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    NotAsked,
    /// They chose "Not Now" in this app, so macOS hasn't asked them yet.
    Postponed,
    /// macOS keeps some folders from the app. Only System Settings can change it.
    Denied,
    Full,
}

const ACCESS_KEY: &str = "folderAccess";

/// Remembers the answer to the app's own question about folder access.
pub fn remember_access(wanted: bool) {
    let value = NSString::from_str(if wanted { "wanted" } else { "later" });
    // SAFETY: strings are valid preference values.
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&value), &NSString::from_str(ACCESS_KEY));
    }
}

/// Checks access to the folders macOS protects. Spotlight leaves files in them
/// out of its results without it. If the person agreed, but macOS hasn't asked
/// them yet, it asks now and this waits for the answers.
pub fn access() -> Access {
    let answer =
        NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str(ACCESS_KEY));
    match answer.map(|a| a.to_string()).as_deref() {
        Some("wanted") => {}
        Some(_) => return Access::Postponed,
        None => return Access::NotAsked,
    }
    let home = PathBuf::from(NSHomeDirectory().to_string());
    let folders = ["Documents", "Desktop", "Downloads"].map(|f| home.join(f));
    if all_readable(&folders) {
        Access::Full
    } else {
        Access::Denied
    }
}

/// Tries every folder, so that macOS asks about each. Missing ones don't count.
pub fn all_readable(folders: &[PathBuf]) -> bool {
    let denied = folders.iter().filter(|folder| {
        std::fs::read_dir(folder).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied)
    });
    denied.count() == 0
}

/// Builds the whole list. Takes a couple of seconds, so call it off the main thread.
pub fn load() -> Vec<FileType> {
    let usage = usage();
    let mut exts: Vec<String> = CATALOG.iter().map(|k| k.0.to_string()).collect();
    exts.extend(
        usage
            .keys()
            .filter(|e| catalog_rank(e) == CATALOG.len())
            .cloned(),
    );
    let rows = exts.iter().filter_map(|ext| {
        autoreleasepool(|_| {
            let used = usage.get(ext);
            let known = catalog_rank(ext) < CATALOG.len();
            // One stray file with an odd suffix isn't a file type.
            if !known && !is_declared(ext) && used.is_none_or(|u| u.opened < 2) {
                return None;
            }
            row(ext, used)
        })
    });
    merge_shared(rows.collect())
}

/// Describes a single extension. `None` for things that aren't documents.
pub fn row(ext: &str, usage: Option<&Usage>) -> Option<FileType> {
    let preferred = preferred_type(ext)?;
    if conforms(&preferred, "com.apple.application") {
        return None;
    }
    if ["com.apple.bundle", "public.folder"]
        .iter()
        .any(|t| conforms(&preferred, t))
        && !conforms(&preferred, "public.composite-content")
        && !conforms(&preferred, "public.content")
    {
        return None;
    }
    let rank = catalog_rank(ext);
    let (name, category) = match CATALOG.get(rank) {
        Some(known) => (known.1.to_string(), known.2),
        None => (describe(&preferred, ext), categorize(&preferred)),
    };
    Some(FileType {
        exts: vec![ext.to_string()],
        name,
        category,
        types: types_of(ext)
            .iter()
            .map(|t| t.identifier().to_string())
            .collect(),
        app: default_app(&preferred),
        opened: usage.map_or(0, |u| u.opened),
        last_used: usage.map(|u| u.last_used),
        rank,
        typed: false,
    })
}

/// The types macOS gives files with this extension: usually one, or two for
/// documents such as .pages that can be a plain file or a folder in disguise.
/// Types that apps merely claim for the extension don't affect any file.
fn types_of(ext: &str) -> Vec<Retained<UTType>> {
    let ext = NSString::from_str(ext);
    let plain = UTType::typeWithFilenameExtension(&ext);
    let package = UTType::typeWithIdentifier(ns_string!("com.apple.package"))
        .and_then(|p| UTType::typeWithFilenameExtension_conformingToType(&ext, &p));
    let mut types: Vec<_> = [plain.clone(), package]
        .into_iter()
        .flatten()
        .filter(|t| t.isDeclared())
        .collect();
    if types.is_empty() {
        // Nothing declares it. macOS makes up a stable type for the extension.
        types.extend(plain);
    }
    types
}

fn preferred_type(ext: &str) -> Option<Retained<UTType>> {
    types_of(ext).into_iter().next()
}

fn is_declared(ext: &str) -> bool {
    preferred_type(ext).is_some_and(|t| t.isDeclared())
}

fn conforms(t: &UTType, identifier: &str) -> bool {
    UTType::typeWithIdentifier(&NSString::from_str(identifier))
        .is_some_and(|parent| t.conformsToType(&parent))
}

fn describe(t: &UTType, ext: &str) -> String {
    match t.localizedDescription() {
        Some(d) if !d.is_empty() => d.to_string(),
        _ => format!("{} File", ext.to_uppercase()),
    }
}

fn categorize(t: &UTType) -> Category {
    let order = [
        ("public.source-code", Category::Code),
        ("public.script", Category::Code),
        ("public.image", Category::Images),
        ("public.movie", Category::Video),
        ("public.audio", Category::Audio),
        ("public.archive", Category::Archives),
        ("public.disk-image", Category::Archives),
        ("public.text", Category::Documents),
        ("public.composite-content", Category::Documents),
        ("public.spreadsheet", Category::Documents),
        ("public.presentation", Category::Documents),
    ];
    order
        .iter()
        .find(|(id, _)| conforms(t, id))
        .map_or(Category::Other, |(_, category)| *category)
}

fn app_at(url: &NSURL) -> Option<App> {
    let path = url.path()?;
    let bundle_id = NSBundle::bundleWithURL(url)?
        .bundleIdentifier()?
        .to_string();
    let name = NSFileManager::defaultManager()
        .displayNameAtPath(&path)
        .to_string();
    let name = name.strip_suffix(".app").unwrap_or(&name).to_string();
    Some(App {
        name,
        path: path.to_string(),
        bundle_id,
    })
}

pub fn app_at_path(path: &str) -> Option<App> {
    app_at(&NSURL::fileURLWithPath(&NSString::from_str(path)))
}

fn default_app(t: &UTType) -> Option<App> {
    app_at(&*NSWorkspace::sharedWorkspace().URLForApplicationToOpenContentType(t)?)
}

/// The app that opens this extension right now.
pub fn current_app(ext: &str) -> Option<App> {
    default_app(&*preferred_type(ext)?)
}

/// Installed apps that say they can open any of these types, by name.
pub fn candidates(types: &[String]) -> Vec<App> {
    let workspace = NSWorkspace::sharedWorkspace();
    let mut apps: Vec<App> = Vec::new();
    for id in types {
        let Some(t) = UTType::typeWithIdentifier(&NSString::from_str(id)) else {
            continue;
        };
        for url in workspace.URLsForApplicationsToOpenContentType(&t) {
            // Launch Services lists the best copy of an app first.
            if let Some(app) = app_at(&url)
                && !apps.iter().any(|a| a.bundle_id == app.bundle_id)
            {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

pub enum SetError {
    /// The person said no when macOS asked them to confirm.
    Declined,
    Failed(String),
}

/// Makes `app` the system-wide default for the types listed. Recent versions of
/// macOS ask the person to confirm each type, so this goes one at a time and
/// stops at the first refusal. `done` may be called on any thread.
pub fn set_default(
    app: App,
    mut types: Vec<String>,
    done: impl FnOnce(Result<(), SetError>) + Send + 'static,
) {
    let workspace = NSWorkspace::sharedWorkspace();
    let next = loop {
        if types.is_empty() {
            return done(Ok(()));
        }
        let id = types.remove(0);
        let Some(t) = UTType::typeWithIdentifier(&NSString::from_str(&id)) else {
            continue;
        };
        // Setting what is already set would only bring up a needless question.
        if default_app(&t).is_none_or(|now| now.bundle_id != app.bundle_id) {
            break t;
        }
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&app.path));
    let rest = Mutex::new(Some((app, types, done)));
    let finished = RcBlock::new(move |error: *mut NSError| {
        let Some((app, types, done)) = rest.lock().unwrap().take() else {
            return;
        };
        // SAFETY: the system passes nil or a valid error.
        match unsafe { error.as_ref() } {
            None => set_default(app, types, done),
            Some(e) if is_refusal(e) => done(Err(SetError::Declined)),
            Some(e) => done(Err(SetError::Failed(e.localizedDescription().to_string()))),
        }
    });
    workspace.setDefaultApplicationAtURL_toOpenContentType_completionHandler(
        &url,
        &next,
        Some(&finished),
    );
}

fn is_refusal(error: &NSError) -> bool {
    const USER_CANCELLED: [isize; 2] = [3072, -128];
    USER_CANCELLED.contains(&error.code())
        || error
            .userInfo()
            .objectForKey(ns_string!("NSUnderlyingError"))
            .and_then(|e| e.downcast::<NSError>().ok())
            .is_some_and(|e| is_refusal(&e))
}

/// Runs a Spotlight query to completion and visits each file found. Visits
/// nothing if Spotlight is off.
fn spotlight(query: &str, mut visit: impl FnMut(&MDItem)) {
    // SAFETY: a synchronous query without updates doesn't change while its
    // results are read, and without a custom factory the results are MDItems.
    unsafe {
        let query = CFString::from_str(query);
        let Some(query) = MDQuery::new(None, Some(&query), None, None) else {
            return;
        };
        if !query.execute(MDQueryOptionFlags::Synchronous.0 as _) {
            return;
        }
        for i in 0..query.result_count() {
            autoreleasepool(|_| {
                if let Some(item) = query.result_at_index(i).cast::<MDItem>().as_ref() {
                    visit(item);
                }
            });
        }
    }
}

/// Reads one attribute. Asking the query for these in bulk is faster, but it
/// leaves most of them empty.
fn attribute<T: DowncastTarget>(item: &MDItem, name: &'static str) -> Option<Retained<T>> {
    // SAFETY: attribute values are property list types, which are all objects.
    let value = unsafe { item.attribute(Some(&CFString::from_static_str(name))) }?;
    let value: &AnyObject = (*value).as_ref();
    value.downcast_ref::<T>().map(Message::retain)
}

fn usage() -> HashMap<String, Usage> {
    let mut opened = Vec::new();
    let query = "kMDItemLastUsedDate == \"*\" && kMDItemContentType != \"public.folder\"";
    spotlight(query, |item| {
        let name = attribute::<NSString>(item, "kMDItemFSName");
        let date = attribute::<NSDate>(item, "kMDItemLastUsedDate");
        if let (Some(name), Some(date)) = (name, date) {
            opened.push((name.to_string(), date.timeIntervalSince1970()));
        }
    });
    tally(opened)
}

/// Finds files whose own "Always Open With" setting names a different app, and
/// so ignore the system-wide default.
pub fn files_overriding(exts: &[String], app: &App) -> Vec<String> {
    let mut found = Vec::new();
    for ext in exts {
        // `normalize_ext` leaves nothing in `ext` that needs escaping here.
        spotlight(&format!("kMDItemFSName == \"*.{ext}\"c"), |item| {
            let Some(path) = attribute::<NSString>(item, "kMDItemPath") else {
                return;
            };
            let path = path.to_string();
            if override_of(&path).is_some_and(|id| !id.eq_ignore_ascii_case(&app.bundle_id)) {
                found.push(path);
            }
        });
    }
    found
}

/// Bundle identifier of the app a single file is pinned to, if it is.
pub fn override_of(path: &str) -> Option<String> {
    let c_path = CString::new(path).ok()?;
    let mut buffer = vec![0u8; 4096];
    // SAFETY: both strings are NUL-terminated and the buffer's length is passed.
    let size = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            OPEN_WITH.as_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            0,
            0,
        )
    };
    buffer.truncate(usize::try_from(size).ok()?);
    // SAFETY: a null format pointer is allowed.
    let plist = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &NSData::with_bytes(&buffer),
            NSPropertyListMutabilityOptions::empty(),
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    let id = plist
        .downcast_ref::<NSDictionary>()?
        .objectForKey(ns_string!("bundleidentifier"))?;
    Some(id.downcast_ref::<NSString>()?.to_string())
}

/// Removes per-file overrides. Returns how many files couldn't be changed.
pub fn clear_overrides(paths: &[String]) -> usize {
    let cleared = |path: &String| {
        let Ok(path) = CString::new(path.as_str()) else {
            return false;
        };
        // SAFETY: both strings are NUL-terminated.
        unsafe { libc::removexattr(path.as_ptr(), OPEN_WITH.as_ptr(), 0) == 0 }
    };
    paths.iter().filter(|p| !cleared(p)).count()
}

/// Used where an array of strings is needed.
pub fn strings(items: &[&str]) -> Retained<NSArray<NSString>> {
    NSArray::from_retained_slice(
        &items
            .iter()
            .map(|s| NSString::from_str(s))
            .collect::<Vec<_>>(),
    )
}
