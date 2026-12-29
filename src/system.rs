//! Everything asked of macOS: Launch Services through `NSWorkspace`,
//! Spotlight for usage, and extended attributes for per-file overrides.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFArray, CFString};
use objc2_core_services::{MDQuery, MDQueryOptionFlags};
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSDate, NSDictionary, NSError, NSFileManager,
    NSPropertyListMutabilityOptions, NSPropertyListSerialization, NSString, NSURL, ns_string,
};
use objc2_uniform_type_identifiers::{UTTagClassFilenameExtension, UTType};

use crate::catalog::{
    App, CATALOG, Category, FileType, Usage, catalog_rank, merge_shared, tally, types_to_set,
};

/// Set by Finder's "Always Open With" on a single file.
const OPEN_WITH: &CStr = c"com.apple.LaunchServices.OpenWith";

/// Builds the whole list. Takes around a second, so call it off the main thread.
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
        types: types_for(ext, &preferred),
        app: default_app(&preferred),
        opened: usage.map_or(0, |u| u.opened),
        last_used: usage.map(|u| u.last_used),
        rank,
        typed: false,
    })
}

/// The type macOS gives files with this extension.
fn preferred_type(ext: &str) -> Option<Retained<UTType>> {
    let ext = NSString::from_str(ext);
    let plain = UTType::typeWithFilenameExtension(&ext)?;
    if plain.isDeclared() {
        return Some(plain);
    }
    // That lookup only considers plain files. Documents that are folders inside,
    // such as Xcode projects, are declared as packages instead.
    let package = UTType::typeWithIdentifier(ns_string!("com.apple.package"))?;
    UTType::typeWithFilenameExtension_conformingToType(&ext, &package)
        .filter(|t| t.isDeclared())
        .or(Some(plain))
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

fn types_for(ext: &str, preferred: &UTType) -> Vec<String> {
    // SAFETY: the tag class is a constant exported by the framework.
    let tag_class = unsafe { UTTagClassFilenameExtension };
    let claimed: Vec<_> =
        UTType::typesWithTag_tagClass_conformingToType(&NSString::from_str(ext), tag_class, None)
            .iter()
            .map(|t| {
                let exts = t.tags().objectForKey(tag_class);
                let exts = exts.map(|e| e.iter().map(|e| e.to_string().to_lowercase()).collect());
                (t.identifier().to_string(), exts.unwrap_or_default())
            })
            .collect();
    types_to_set(&preferred.identifier().to_string(), &claimed, |e| {
        preferred_type(e).map(|t| t.identifier().to_string())
    })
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

/// Makes `app` the system-wide default for every type listed. `done` gets the
/// first error, if any, and may be called on any thread.
pub fn set_default(
    app: &App,
    types: &[String],
    done: impl FnOnce(Option<String>) + Send + 'static,
) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&app.path));
    let types: Vec<_> = types
        .iter()
        .filter_map(|id| UTType::typeWithIdentifier(&NSString::from_str(id)))
        .collect();
    if types.is_empty() {
        return done(Some("macOS doesn't recognize this file type.".into()));
    }
    struct Progress<F> {
        left: usize,
        error: Option<String>,
        done: Option<F>,
    }
    let progress = Arc::new(Mutex::new(Progress {
        left: types.len(),
        error: None,
        done: Some(done),
    }));
    for t in types {
        let progress = progress.clone();
        let finished = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: the system passes nil or a valid error.
            let error = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            let mut p = progress.lock().unwrap();
            p.left -= 1;
            if p.error.is_none() {
                p.error = error;
            }
            if p.left == 0
                && let Some(done) = p.done.take()
            {
                let error = p.error.take();
                drop(p);
                done(error);
            }
        });
        NSWorkspace::sharedWorkspace()
            .setDefaultApplicationAtURL_toOpenContentType_completionHandler(
                &url,
                &t,
                Some(&finished),
            );
    }
}

/// Runs a Spotlight query to completion and visits the values of `attributes`
/// for each result. Visits nothing if Spotlight is off.
fn spotlight(
    query: &str,
    attributes: &[&'static str],
    mut visit: impl FnMut(&[Option<&AnyObject>]),
) {
    let names: Vec<_> = attributes
        .iter()
        .map(|a| CFString::from_static_str(a))
        .collect();
    let list = CFArray::from_retained_objects(&names);
    // SAFETY: the arrays hold strings, and a synchronous query without updates
    // doesn't change while its results are read. Values are borrowed from it.
    unsafe {
        let query = CFString::from_str(query);
        let Some(query) = MDQuery::new(None, Some(&query), Some(list.as_opaque()), None) else {
            return;
        };
        if !query.execute(MDQueryOptionFlags::Synchronous.0 as _) {
            return;
        }
        for i in 0..query.result_count() {
            autoreleasepool(|_| {
                let values: Vec<Option<&AnyObject>> = names
                    .iter()
                    .map(|n| {
                        let value = query.attribute_value_of_result_at_index(Some(n), i);
                        value.cast::<AnyObject>().as_ref()
                    })
                    .collect();
                visit(&values);
            });
        }
    }
}

fn usage() -> HashMap<String, Usage> {
    let mut opened = Vec::new();
    spotlight(
        "kMDItemLastUsedDate == \"*\" && kMDItemContentType != \"public.folder\"",
        &["kMDItemFSName", "kMDItemLastUsedDate"],
        |values| {
            let name = values[0].and_then(|v| v.downcast_ref::<NSString>());
            let date = values[1].and_then(|v| v.downcast_ref::<NSDate>());
            if let (Some(name), Some(date)) = (name, date) {
                opened.push((name.to_string(), date.timeIntervalSince1970()));
            }
        },
    );
    tally(opened)
}

/// Finds files whose own "Always Open With" setting names a different app, and
/// so ignore the system-wide default.
pub fn files_overriding(exts: &[String], app: &App) -> Vec<String> {
    let mut found = Vec::new();
    for ext in exts {
        // `normalize_ext` leaves nothing in `ext` that needs escaping here.
        let query = format!("kMDItemFSName == \"*.{ext}\"c");
        spotlight(&query, &["kMDItemPath"], |values| {
            let Some(path) = values[0].and_then(|v| v.downcast_ref::<NSString>()) else {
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
