//! The window: a sidebar of categories, a list of file types, and a pop-up
//! menu on each row to choose the app that opens it. All standard AppKit
//! controls, so the look, accent color and dark mode follow the system.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_uniform_type_identifiers::UTType;

use crate::catalog::{
    App, Category, FileType, Filter, Line, Sort, lines, matches_in_all, normalize_ext,
};
use crate::system::{self, Access, SetError};
use crate::update::{self, Release};

const APP_NAME: &str = "MacDaddy Default Apps";
const SORT_ITEM: &str = "sort";
const SEARCH_ITEM: &str = "search";

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// Runs `work` on the main thread with the app's controller.
fn on_main(work: impl FnOnce(&Controller) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
        let delegate = NSApplication::sharedApplication(mtm).delegate();
        if let Some(c) = delegate.as_ref().and_then(|d| {
            let object: &AnyObject = d.as_ref();
            object.downcast_ref::<Controller>()
        }) {
            work(c);
        }
    });
}

struct AppMenuIvars {
    ext: String,
}

define_class!(
    /// A row's app menu. Knows its file type by extension rather than by row
    /// number, so a list refresh can't make a choice land on the wrong type.
    #[unsafe(super(NSMenu))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppMenuIvars]
    struct AppMenu;
);

impl AppMenu {
    fn new(mtm: MainThreadMarker, ext: &str) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(AppMenuIvars { ext: ext.into() });
        unsafe { msg_send![super(this), initWithTitle: ns_string!("")] }
    }
}

define_class!(
    /// The list of file types. Space or Return opens the selected row's app menu.
    #[unsafe(super(NSTableView))]
    #[thread_kind = MainThreadOnly]
    struct TypeTable;

    impl TypeTable {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            const RETURN: u16 = 36;
            const SPACE: u16 = 49;
            const ENTER: u16 = 76;
            let opens = matches!(event.keyCode(), RETURN | SPACE | ENTER);
            if let Some(popup) = opens.then(|| self.selected_popup()).flatten() {
                // SAFETY: no sender is needed.
                unsafe { popup.performClick(None) };
            } else {
                // SAFETY: the same call AppKit made, passed on.
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }
    }
);

impl TypeTable {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }

    fn selected_popup(&self) -> Option<Retained<NSPopUpButton>> {
        let row = self.selectedRow();
        if row < 0 {
            return None;
        }
        let column = self.columnWithIdentifier(ns_string!("app"));
        let cell = self.viewAtColumn_row_makeIfNecessary(column, row, true)?;
        cell.subviews().firstObject()?.downcast().ok()
    }
}

/// Shown in place of the list when a search finds nothing.
struct Empty {
    stack: Retained<NSStackView>,
    title: Retained<NSTextField>,
    detail: Retained<NSTextField>,
    search_all: Retained<NSButton>,
}

struct Views {
    window: Retained<NSWindow>,
    sidebar: Retained<NSTableView>,
    list: Retained<NSTableView>,
    search: Retained<NSSearchToolbarItem>,
    sort: Retained<NSToolbarItemGroup>,
    empty: Empty,
    spinner: Retained<NSProgressIndicator>,
}

#[derive(Default)]
struct Ivars {
    views: OnceCell<Views>,
    rows: RefCell<Vec<FileType>>,
    shown: RefCell<Vec<Line>>,
    /// Extension of the selected row, to find it again after a refresh.
    selected: RefCell<Option<String>>,
    filter: RefCell<Filter>,
    icons: RefCell<HashMap<String, Retained<NSImage>>>,
    loading: Cell<bool>,
    /// Folder access was granted during a load, which may have missed files.
    reload_again: Cell<bool>,
    access: Cell<Option<Access>>,
    menu_open: Cell<bool>,
    /// A refresh was due while a menu was open.
    stale: Cell<bool>,
    /// Counts choices, so results about an outdated one can be dropped.
    choice: Cell<u64>,
    checking_for_update: Cell<bool>,
    /// The person asked for the check, so they get an answer either way.
    update_asked: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            self.build();
        }

        #[unsafe(method(applicationDidBecomeActive:))]
        fn did_become_active(&self, _: &NSNotification) {
            // Defaults may have been changed in Finder in the meantime.
            self.reload();
            if update::should_check() {
                self.check_for_update();
            }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn quits_with_window(&self, _: &NSApplication) -> bool {
            true
        }

        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        fn secure_state(&self, _: &NSApplication) -> bool {
            true
        }
    }

    unsafe impl NSTableViewDataSource for Controller {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, table: &NSTableView) -> NSInteger {
            if self.is_sidebar(table) {
                Category::ALL.len() as NSInteger + 1
            } else {
                self.ivars().shown.borrow().len() as NSInteger
            }
        }
    }

    unsafe impl NSControlTextEditingDelegate for Controller {
        #[unsafe(method(controlTextDidChange:))]
        fn search_changed(&self, _: &NSNotification) {
            self.search();
        }

        /// Down Arrow moves from the search field to the results.
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn search_command(&self, _: &NSControl, _: &NSTextView, command: Sel) -> bool {
            let first = self.ivars().shown.borrow().iter().position(|l| matches!(l, Line::Type(_)));
            match first {
                Some(row) if command == sel!(moveDown:) => {
                    let views = self.views();
                    views.window.makeFirstResponder(Some(&views.list));
                    select(&views.list, row);
                    true
                }
                _ => false,
            }
        }
    }

    unsafe impl NSTextFieldDelegate for Controller {}
    unsafe impl NSSearchFieldDelegate for Controller {}

    unsafe impl NSTableViewDelegate for Controller {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for(
            &self,
            table: &NSTableView,
            column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<NSView>> {
            self.cell(table, column, row as usize)
        }

        #[unsafe(method(tableView:isGroupRow:))]
        fn is_group_row(&self, table: &NSTableView, row: NSInteger) -> bool {
            !self.is_sidebar(table) && self.is_heading(row)
        }

        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select(&self, table: &NSTableView, row: NSInteger) -> bool {
            self.is_sidebar(table) || !self.is_heading(row)
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, note: &NSNotification) {
            let Some(table) = note.object().and_then(|o| o.downcast::<NSTableView>().ok()) else {
                return;
            };
            let row = usize::try_from(table.selectedRow()).ok();
            if !self.is_sidebar(&table) {
                let ext = row.and_then(|r| self.type_at(r)).map(|t| t.exts[0].clone());
                self.ivars().selected.replace(ext);
            } else if let Some(row) = row {
                self.ivars().filter.borrow_mut().category =
                    row.checked_sub(1).map(|i| Category::ALL[i]);
                self.apply_filter();
            }
        }
    }

    unsafe impl NSMenuDelegate for Controller {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            if let Some(menu) = menu.downcast_ref::<AppMenu>() {
                self.fill_menu(menu, true);
            } else {
                self.fill_context_menu(menu);
            }
        }

        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _: &NSMenu) {
            self.ivars().menu_open.set(true);
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _: &NSMenu) {
            self.ivars().menu_open.set(false);
            if self.ivars().stale.take() {
                on_main(|c| c.reload());
            }
        }
    }

    unsafe impl NSToolbarDelegate for Controller {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn toolbar_item(
            &self,
            _: &NSToolbar,
            identifier: &NSToolbarItemIdentifier,
            _: bool,
        ) -> Option<Retained<NSToolbarItem>> {
            match identifier.to_string().as_str() {
                SORT_ITEM => Some(self.views().sort.clone().into_super()),
                SEARCH_ITEM => Some(self.views().search.clone().into_super()),
                _ => None,
            }
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, _: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            toolbar_items()
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, _: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            toolbar_items()
        }
    }

    impl Controller {
        #[unsafe(method(sortPicked:))]
        fn sort_picked(&self, group: &NSToolbarItemGroup) {
            self.sort_by(if group.selectedIndex() == 1 { Sort::Recent } else { Sort::Popular });
        }

        #[unsafe(method(sortByPopularity:))]
        fn sort_by_popularity(&self, _: Option<&AnyObject>) {
            self.sort_by(Sort::Popular);
        }

        #[unsafe(method(sortByRecentUse:))]
        fn sort_by_recent_use(&self, _: Option<&AnyObject>) {
            self.sort_by(Sort::Recent);
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool {
            if item.action() == Some(sel!(allowFolderAccess:)) {
                let limited = self.ivars().access.get().is_some_and(|a| a != Access::Full);
                return limited.into();
            }
            let sort = self.ivars().filter.borrow().sort;
            let on = match item.action() {
                Some(a) if a == sel!(toggleUpdateChecks:) => update::is_automatic(),
                Some(a) if a == sel!(sortByPopularity:) => sort == Sort::Popular,
                Some(a) if a == sel!(sortByRecentUse:) => sort == Sort::Recent,
                _ => false,
            };
            item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            true
        }

        #[unsafe(method(refresh:))]
        fn refresh(&self, _: Option<&AnyObject>) {
            self.reload();
        }

        #[unsafe(method(checkForUpdates:))]
        fn check_for_updates(&self, _: Option<&AnyObject>) {
            self.ivars().update_asked.set(true);
            self.check_for_update();
        }

        #[unsafe(method(toggleUpdateChecks:))]
        fn toggle_update_checks(&self, _: Option<&AnyObject>) {
            update::set_automatic(!update::is_automatic());
        }

        #[unsafe(method(allowFolderAccess:))]
        fn allow_folder_access(&self, _: Option<&AnyObject>) {
            self.request_access();
        }

        #[unsafe(method(find:))]
        fn find(&self, _: Option<&AnyObject>) {
            self.views().search.beginSearchInteraction();
        }

        #[unsafe(method(searchChanged:))]
        fn search_action(&self, _: Option<&AnyObject>) {
            self.search();
        }

        #[unsafe(method(searchAllTypes:))]
        fn search_all_types(&self, _: Option<&AnyObject>) {
            select(&self.views().sidebar, 0);
        }

        #[unsafe(method(openWithPicked:))]
        fn open_with_picked(&self, item: &NSMenuItem) {
            // SAFETY: the item is alive and so is the menu that holds it.
            let menu = unsafe { item.menu() };
            let ext = menu.and_then(|m| m.downcast_ref::<AppMenu>().map(|m| m.ivars().ext.clone()));
            let Some(ext) = ext else { return };
            match represented_string(item) {
                Some(path) => self.choose(&ext, &path),
                None => self.browse(ext),
            }
        }

        #[unsafe(method(copyExtension:))]
        fn copy_extension(&self, item: &NSMenuItem) {
            if let Some(label) = represented_string(item) {
                let board = NSPasteboard::generalPasteboard();
                board.clearContents();
                // SAFETY: a constant exported by AppKit.
                board.setString_forType(&ns(&label), unsafe { NSPasteboardTypeString });
            }
        }

        #[unsafe(method(showAppInFinder:))]
        fn show_app_in_finder(&self, item: &NSMenuItem) {
            if let Some(path) = represented_string(item) {
                let url = NSURL::fileURLWithPath(&ns(&path));
                NSWorkspace::sharedWorkspace()
                    .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
            }
        }

        #[unsafe(method(appPicked:))]
        fn app_picked(&self, popup: &NSPopUpButton) {
            let Some(menu) = popup.menu() else { return };
            let Some(ext) = menu.downcast_ref::<AppMenu>().map(|m| m.ivars().ext.clone()) else {
                return;
            };
            let path = popup.selectedItem().and_then(|i| represented_string(&i));
            match path {
                Some(path) => self.choose(&ext, &path),
                None => self.browse(ext),
            }
        }
    }
);

impl Controller {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars::default());
        unsafe { msg_send![super(this), init] }
    }

    fn views(&self) -> &Views {
        self.ivars()
            .views
            .get()
            .expect("the window is built at launch")
    }

    fn is_sidebar(&self, table: &NSTableView) -> bool {
        // AppKit may ask while the views are still being put together.
        self.ivars()
            .views
            .get()
            .is_some_and(|v| std::ptr::eq(&*v.sidebar, table))
    }

    fn is_heading(&self, row: NSInteger) -> bool {
        self.ivars().shown.borrow().get(row as usize) == Some(&Line::Unopened)
    }

    fn type_at(&self, row: usize) -> Option<FileType> {
        match *self.ivars().shown.borrow().get(row)? {
            Line::Type(i) => self.ivars().rows.borrow().get(i).cloned(),
            Line::Unopened => None,
        }
    }

    // MARK: Data

    fn reload(&self) {
        if self.ivars().menu_open.get() {
            self.ivars().stale.set(true);
            return;
        }
        if self.ivars().views.get().is_none() || self.ivars().loading.replace(true) {
            return;
        }
        let choice = self.ivars().choice.get();
        std::thread::spawn(move || {
            // First, because Spotlight's results depend on it.
            let access = system::access();
            let rows = system::load();
            on_main(move |c| c.loaded(rows, access, choice));
        });
    }

    fn loaded(&self, new: Vec<FileType>, access: Access, choice: u64) {
        self.ivars().loading.set(false);
        if self.ivars().reload_again.take() {
            return self.reload();
        }
        // Don't swap the list under an open menu or bring back an older choice.
        if self.ivars().menu_open.get() || choice != self.ivars().choice.get() {
            return self.reload();
        }
        // SAFETY: no sender is needed.
        unsafe { self.views().spinner.stopAnimation(None) };
        let first = self.ivars().rows.replace(new).is_empty();
        self.show_rows();
        // Later reloads happen on their own, so leave any message in place.
        if self.ivars().access.replace(Some(access)) != Some(access) || first {
            self.show_count();
        }
        if first && access == Access::NotAsked {
            self.offer_access();
        }
    }

    fn sort_by(&self, sort: Sort) {
        self.ivars().filter.borrow_mut().sort = sort;
        self.views()
            .sort
            .setSelectedIndex(if sort == Sort::Recent { 1 } else { 0 });
        self.apply_filter();
        self.views().list.scrollRowToVisible(0);
    }

    fn search(&self) {
        let query = self.views().search.searchField().stringValue().to_string();
        // Typing reports each change twice, as an edit and as an action.
        if self.ivars().filter.borrow().query != query {
            self.ivars().filter.borrow_mut().query = query;
            self.apply_filter();
        }
    }

    fn apply_filter(&self) {
        self.show_rows();
        self.show_count();
    }

    fn show_rows(&self) {
        let iv = self.ivars();
        let loaded = !iv.rows.borrow().is_empty();
        let mut shown = lines(&iv.rows.borrow(), &iv.filter.borrow());
        if shown.is_empty() && loaded {
            // Any extension can be typed into search, known or not.
            let typed = normalize_ext(&iv.filter.borrow().query)
                .filter(|e| !iv.rows.borrow().iter().any(|r| r.exts.contains(e)))
                .and_then(|e| system::row(&e, None));
            if let Some(mut row) = typed {
                row.typed = true;
                iv.rows.borrow_mut().push(row);
                shown = lines(&iv.rows.borrow(), &iv.filter.borrow());
            }
        }
        let found = !shown.is_empty();
        *iv.shown.borrow_mut() = shown;
        let views = self.views();
        self.refresh_list();
        views.empty.stack.setHidden(!loaded || found);
        if !found {
            self.explain_empty();
        }
        let category = iv.filter.borrow().category;
        views
            .window
            .setTitle(&ns(category.map_or("All File Types", Category::title)));
    }

    /// Redraws the list and keeps the same file type selected.
    fn refresh_list(&self) {
        let selected = self.ivars().selected.borrow().clone();
        let list = &self.views().list;
        list.reloadData();
        let Some(ext) = selected else { return };
        let count = self.ivars().shown.borrow().len();
        match (0..count).find(|&i| self.type_at(i).is_some_and(|t| t.exts[0] == ext)) {
            Some(row) if list.selectedRow() == row as NSInteger => {}
            Some(row) => select(list, row),
            // SAFETY: no sender is needed.
            None => unsafe { list.deselectAll(None) },
        }
        // Even if the row number stayed the same, it may be another type now.
        if list.selectedRow() >= 0 {
            self.ivars().selected.replace(Some(ext));
        }
    }

    fn explain_empty(&self) {
        let filter = self.ivars().filter.borrow();
        let elsewhere = match filter.category {
            Some(_) => matches_in_all(&self.ivars().rows.borrow(), &filter),
            None => 0,
        };
        let place = filter.category.map_or("All File Types", Category::title);
        let empty = &self.views().empty;
        let query = filter.query.trim();
        empty
            .title
            .setStringValue(&ns(&format!("No Results for “{query}” in {place}")));
        empty.detail.setStringValue(&ns(&match elsewhere {
            0 => "Try an extension, such as .psd, or the name of an app.".to_string(),
            1 => "1 file type matches in another category.".to_string(),
            n => format!("{n} file types match in other categories."),
        }));
        empty.search_all.setHidden(elsewhere == 0);
    }

    fn show_count(&self) {
        let loaded = !self.ivars().rows.borrow().is_empty();
        let shown = self.ivars().shown.borrow();
        let types = shown.iter().filter(|l| matches!(l, Line::Type(_)));
        let count = match types.count() {
            _ if !loaded => return self.status("Loading…"),
            1 => "1 file type".to_string(),
            n => format!("{n} file types"),
        };
        self.status(&match self.ivars().access.get() {
            Some(Access::Full) => count,
            _ => format!("{count}, some folders not counted"),
        });
    }

    fn status(&self, text: &str) {
        self.views().window.setSubtitle(&ns(text));
    }

    /// Shows how a change ended and has VoiceOver read it out.
    fn announce(&self, text: &str) {
        self.status(text);
        let priority = NSNumber::new_isize(NSAccessibilityPriorityLevel::High.0);
        // SAFETY: constants exported by AppKit, with the value types it expects.
        unsafe {
            let info = NSDictionary::<NSString, AnyObject>::from_slices(
                &[NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey],
                &[ns(text).as_ref(), priority.as_ref()],
            );
            NSAccessibilityPostNotificationWithUserInfo(
                &self.views().window,
                NSAccessibilityAnnouncementRequestedNotification,
                Some(&info),
            );
        }
    }

    fn row_named(&self, ext: &str) -> Option<FileType> {
        let rows = self.ivars().rows.borrow();
        rows.iter()
            .find(|r| r.exts.iter().any(|e| e == ext))
            .cloned()
    }

    // MARK: Folder access

    fn offer_access(&self) {
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(ns_string!(
            "Include files in Documents, Desktop and Downloads?"
        ));
        alert.setInformativeText(ns_string!(
            "Without access, the Popular and Recent order leaves those files out, and files \
             pinned to a different app can be missed.\n\nmacOS will ask you about each folder. \
             The app only looks at names, dates and “Always Open With” settings, and nothing \
             leaves your Mac."
        ));
        alert.addButtonWithTitle(ns_string!("Continue"));
        alert.addButtonWithTitle(ns_string!("Not Now"));
        let handler = RcBlock::new(|response: NSModalResponse| {
            on_main(move |c| {
                if response == NSAlertFirstButtonReturn {
                    c.request_access();
                } else {
                    system::remember_access(false);
                    c.ivars().access.set(Some(Access::Postponed));
                }
            });
        });
        alert.beginSheetModalForWindow_completionHandler(&self.views().window, Some(&handler));
    }

    fn request_access(&self) {
        if self.ivars().access.get() == Some(Access::Denied) {
            // macOS asks only once. After that it's a switch in System Settings.
            let settings = NSURL::URLWithString(ns_string!(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
            ));
            if let Some(settings) = settings {
                NSWorkspace::sharedWorkspace().openURL(&settings);
            }
            return;
        }
        system::remember_access(true);
        self.status("Waiting for folder access…");
        if self.ivars().loading.get() {
            self.ivars().reload_again.set(true);
        } else {
            self.reload();
        }
    }

    // MARK: Updates

    fn check_for_update(&self) {
        if !self.ivars().checking_for_update.replace(true) {
            update::fetch(|latest| on_main(move |c| c.checked_for_update(latest)));
        }
    }

    fn checked_for_update(&self, latest: Option<Release>) {
        self.ivars().checking_for_update.set(false);
        let asked = self.ivars().update_asked.take();
        let Some(latest) = latest else {
            if asked {
                self.alert(
                    "Couldn’t check for updates.",
                    "GitHub didn’t answer. Check your internet connection and try again.",
                );
            }
            return;
        };
        update::remember_check();
        if !update::is_newer(&latest.version, update::CURRENT) {
            if asked {
                let detail = format!("{APP_NAME} {} is the latest version.", update::CURRENT);
                self.alert("You’re up to date.", &detail);
            }
        } else if asked || !update::is_skipped(&latest.version) {
            self.offer_update(latest);
        }
    }

    fn offer_update(&self, latest: Release) {
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(&ns(&format!("Version {} is available.", latest.version)));
        alert.setInformativeText(&ns(&format!(
            "You have version {}. After the download, quit this app, open the disk image and \
             drag the new version to Applications.",
            update::CURRENT
        )));
        alert.addButtonWithTitle(ns_string!("Download"));
        alert.addButtonWithTitle(ns_string!("Not Now"));
        alert.addButtonWithTitle(ns_string!("Skip This Version"));
        let handler = RcBlock::new(move |response: NSModalResponse| {
            if response == NSAlertFirstButtonReturn {
                if let Some(url) = NSURL::URLWithString(&ns(&latest.url)) {
                    NSWorkspace::sharedWorkspace().openURL(&url);
                }
            } else if response == NSAlertThirdButtonReturn {
                update::skip(&latest.version);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&self.views().window, Some(&handler));
    }

    // MARK: Choosing an app

    fn browse(&self, ext: String) {
        let panel = NSOpenPanel::openPanel(self.mtm());
        panel.setMessage(Some(&ns(&format!("Choose an app to open .{ext} files."))));
        panel.setPrompt(Some(ns_string!("Choose")));
        panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(ns_string!("/Applications"))));
        if let Some(app) = UTType::typeWithIdentifier(ns_string!("com.apple.application-bundle")) {
            panel.setAllowedContentTypes(&NSArray::from_retained_slice(&[app]));
        }
        let chosen = panel.clone();
        let handler = RcBlock::new(move |response: NSModalResponse| {
            let path = (response == NSModalResponseOK)
                .then(|| chosen.URL().and_then(|u| u.path()))
                .flatten()
                .map(|p| p.to_string());
            let ext = ext.clone();
            on_main(move |c| match path {
                Some(path) => c.choose(&ext, &path),
                None => c.refresh_list(),
            });
        });
        panel.beginSheetModalForWindow_completionHandler(&self.views().window, &handler);
    }

    fn choose(&self, ext: &str, path: &str) {
        let Some(row) = self.row_named(ext) else {
            return;
        };
        let Some(app) = system::app_at_path(path) else {
            self.refresh_list();
            return self.alert(
                "That app can’t be used.",
                "It has no bundle identifier, which macOS needs.",
            );
        };
        let choice = self.ivars().choice.get() + 1;
        self.ivars().choice.set(choice);
        self.status(&format!("Waiting for macOS to use {}…", app.name));
        system::set_default(app.clone(), row.types.clone(), move |result| {
            // Ask macOS what it really did instead of trusting the call.
            let now = system::current_app(&row.exts[0]);
            on_main(move |c| c.chose(row, app, now, result, choice));
        });
    }

    fn chose(
        &self,
        row: FileType,
        app: App,
        now: Option<App>,
        result: Result<(), SetError>,
        choice: u64,
    ) {
        let worked = now.as_ref().is_some_and(|n| n.bundle_id == app.bundle_id);
        let label = row.label();
        for r in self.ivars().rows.borrow_mut().iter_mut() {
            if r.types[0] == row.types[0] {
                r.app = now.clone();
                r.typed &= !worked;
            }
        }
        if self.ivars().menu_open.get() {
            self.ivars().stale.set(true);
        } else {
            self.refresh_list();
        }
        match result {
            Ok(()) if worked => {}
            Err(SetError::Declined) => {
                return self.announce(&format!("{label} was not changed"));
            }
            other => {
                self.status(&format!("{label} was not changed"));
                let detail = match other {
                    Err(SetError::Failed(message)) => message,
                    _ => "macOS kept the previous default app.".into(),
                };
                let title = format!("{} wasn’t set for {label} files.", app.name);
                return self.alert(&title, &detail);
            }
        }
        // Pinned files may hide where the app can't look, so don't promise "all".
        let all = match self.ivars().access.get() {
            Some(Access::Full) => "all ",
            _ => "",
        };
        self.announce(&format!("{} now opens {all}{label} files", app.name));
        std::thread::spawn(move || {
            let files = system::files_overriding(&row.exts, &app);
            if !files.is_empty() {
                on_main(move |c| {
                    if c.ivars().choice.get() == choice {
                        c.offer_to_clear(label, app, files);
                    }
                });
            }
        });
    }

    /// Single files can be pinned to an app in Finder and then ignore the
    /// default. Offers to bring them in line.
    fn offer_to_clear(&self, label: String, app: App, files: Vec<String>) {
        let alert = NSAlert::new(self.mtm());
        let title = match files.len() {
            1 => format!("1 {label} file is set to open in a different app."),
            n => format!("{n} {label} files are set to open in a different app."),
        };
        let mut detail = format!(
            "Someone chose “Always Open With” for these in Finder, so they ignore the default. \
             Should they open in {} too?\n",
            app.name
        );
        for path in files.iter().take(3) {
            detail.push_str(&format!("\n{}", path.rsplit('/').next().unwrap_or(path)));
        }
        if files.len() > 3 {
            detail.push_str(&format!("\nand {} more", files.len() - 3));
        }
        alert.setMessageText(&ns(&title));
        alert.setInformativeText(&ns(&detail));
        alert.addButtonWithTitle(&ns(&format!("Open All in {}", app.name)));
        alert.addButtonWithTitle(ns_string!("Leave Them"));
        let handler = RcBlock::new(move |response: NSModalResponse| {
            if response != NSAlertFirstButtonReturn {
                return;
            }
            let (files, app, label) = (files.clone(), app.clone(), label.clone());
            std::thread::spawn(move || {
                let failed = system::clear_overrides(&files);
                on_main(move |c| match failed {
                    0 => c.announce(&format!("{} now opens those {label} files too", app.name)),
                    n => c.alert(
                        &format!("{n} of {} files couldn’t be changed.", files.len()),
                        "They may be locked, on a read-only disk, or owned by another user.",
                    ),
                });
            });
        });
        alert.beginSheetModalForWindow_completionHandler(&self.views().window, Some(&handler));
    }

    fn alert(&self, title: &str, detail: &str) {
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(&ns(title));
        alert.setInformativeText(&ns(detail));
        alert.beginSheetModalForWindow_completionHandler(&self.views().window, None);
    }

    // MARK: Cells

    fn cell(
        &self,
        table: &NSTableView,
        column: Option<&NSTableColumn>,
        row: usize,
    ) -> Option<Retained<NSView>> {
        if self.is_sidebar(table) {
            return Some(self.sidebar_cell(row));
        }
        let line = *self.ivars().shown.borrow().get(row)?;
        let Line::Type(index) = line else {
            // AppKit asks once without a column, for a view across the whole row.
            return column.is_none().then(|| self.heading_cell());
        };
        let rows = self.ivars().rows.borrow();
        let item = rows.get(index)?;
        Some(match column?.identifier().to_string().as_str() {
            "type" => self.type_cell(item),
            "used" => self.used_cell(item),
            _ => self.app_cell(item),
        })
    }

    fn sidebar_cell(&self, row: usize) -> Retained<NSView> {
        let category = row.checked_sub(1).map(|i| Category::ALL[i]);
        let (title, symbol) = match category {
            None => ("All File Types", "square.grid.2x2"),
            Some(c) => (c.title(), symbol_for(c)),
        };
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        let image = NSImageView::new(mtm);
        image.setImage(symbol_image(symbol).as_deref());
        let text = NSTextField::labelWithString(&ns(title), mtm);
        text.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        // SAFETY: both views are added to the cell below, which keeps them alive.
        unsafe {
            cell.setImageView(Some(&image));
            cell.setTextField(Some(&text));
        }
        place(&cell, &image);
        place(&cell, &text);
        activate(&[
            image
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 2.0),
            image
                .centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            image.widthAnchor().constraintEqualToConstant(20.0),
            text.leadingAnchor()
                .constraintEqualToAnchor_constant(&image.trailingAnchor(), 6.0),
            text.trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            text.centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
        ]);
        cell.into_super()
    }

    fn heading_cell(&self) -> Retained<NSView> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        // Without access some opened files are out of sight, so claim less.
        let title = match self.ivars().access.get() {
            Some(Access::Full) => "Not Opened on This Mac",
            _ => "No Opened Files Found",
        };
        let text = NSTextField::labelWithString(&ns(title), mtm);
        text.setFont(Some(&NSFont::boldSystemFontOfSize(
            NSFont::smallSystemFontSize(),
        )));
        text.setTextColor(Some(&NSColor::secondaryLabelColor()));
        place(&cell, &text);
        activate(&[
            text.leadingAnchor()
                .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 4.0),
            text.trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            text.bottomAnchor()
                .constraintEqualToAnchor_constant(&cell.bottomAnchor(), -8.0),
        ]);
        cell.into_super()
    }

    fn type_cell(&self, item: &FileType) -> Retained<NSView> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        let image = NSImageView::new(mtm);
        image.setImage(Some(&self.icon(&item.types[0], || {
            let t = UTType::typeWithIdentifier(&ns(&item.types[0]))
                .or_else(|| UTType::typeWithFilenameExtension(&ns(&item.exts[0])))
                .or_else(|| UTType::typeWithIdentifier(ns_string!("public.data")))
                .expect("public.data always exists");
            NSWorkspace::sharedWorkspace().iconForContentType(&t)
        })));
        let title = NSTextField::labelWithString(&ns(&item.label()), mtm);
        title.setFont(Some(&NSFont::systemFontOfSize_weight(
            NSFont::systemFontSize(),
            // SAFETY: a constant exported by AppKit.
            unsafe { NSFontWeightSemibold },
        )));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let detail = secondary_label(&item.name, mtm);
        // SAFETY: the field is added to the cell below, which keeps it alive.
        unsafe { cell.setTextField(Some(&title)) };
        for view in [&**image, &***title, &***detail] {
            place(&cell, view);
        }
        activate(&[
            image
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 4.0),
            image
                .centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            image.widthAnchor().constraintEqualToConstant(32.0),
            image.heightAnchor().constraintEqualToConstant(32.0),
            title
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&image.trailingAnchor(), 10.0),
            title
                .trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            title
                .bottomAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            detail
                .leadingAnchor()
                .constraintEqualToAnchor(&title.leadingAnchor()),
            detail
                .trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            detail
                .topAnchor()
                .constraintEqualToAnchor_constant(&cell.centerYAnchor(), 2.0),
        ]);
        cell.into_super()
    }

    fn used_cell(&self, item: &FileType) -> Retained<NSView> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        let Some(last) = item.last_used else {
            return cell.into_super();
        };
        let formatter = NSRelativeDateTimeFormatter::new();
        formatter.setDateTimeStyle(NSRelativeDateTimeFormatterStyle::Named);
        // A date a moment ahead of the clock would read as "in 0 seconds".
        let date = NSDate::dateWithTimeIntervalSince1970(last).earlierDate(&NSDate::now());
        let when = formatter.localizedStringForDate_relativeToDate(&date, &NSDate::now());
        let files = match item.opened {
            1 => "1 file opened".to_string(),
            n => format!("{n} files opened"),
        };
        let when = format!("Used {when}");
        // What the list is sorted by comes first and stands out.
        let (first, second) = match self.ivars().filter.borrow().sort {
            Sort::Popular => (files, when),
            Sort::Recent => (when, files),
        };
        let first = secondary_label(&first, mtm);
        first.setTextColor(Some(&NSColor::labelColor()));
        let second = secondary_label(&second, mtm);
        place(&cell, &first);
        place(&cell, &second);
        activate(&[
            first
                .leadingAnchor()
                .constraintEqualToAnchor(&cell.leadingAnchor()),
            first
                .trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            first
                .bottomAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            second
                .leadingAnchor()
                .constraintEqualToAnchor(&cell.leadingAnchor()),
            second
                .trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            second
                .topAnchor()
                .constraintEqualToAnchor_constant(&cell.centerYAnchor(), 2.0),
        ]);
        cell.into_super()
    }

    fn app_cell(&self, item: &FileType) -> Retained<NSView> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        let popup =
            NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), NSRect::ZERO, false);
        let menu = AppMenu::new(mtm, &item.exts[0]);
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        self.fill_menu_for(&menu, item, false);
        popup.setMenu(Some(&menu));
        popup.selectItemAtIndex(0);
        // SAFETY: the action takes the pop-up button as its sender.
        unsafe {
            popup.setTarget(Some(self));
            popup.setAction(Some(sel!(appPicked:)));
        }
        let label = format!("App that opens {} files", item.label());
        popup.setAccessibilityLabel(Some(&ns(&label)));
        place(&cell, &popup);
        activate(&[
            popup
                .leadingAnchor()
                .constraintEqualToAnchor(&cell.leadingAnchor()),
            popup
                .trailingAnchor()
                .constraintEqualToAnchor_constant(&cell.trailingAnchor(), -4.0),
            popup
                .centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
        ]);
        cell.into_super()
    }

    fn fill_menu(&self, menu: &AppMenu, all: bool) {
        if let Some(item) = self.row_named(&menu.ivars().ext) {
            self.fill_menu_for(menu, &item, all);
        }
    }

    /// The current app always comes first. The rest of the list costs a Launch
    /// Services lookup, so it is only filled in when the menu opens.
    fn fill_menu_for(&self, menu: &AppMenu, item: &FileType, all: bool) {
        let mtm = self.mtm();
        menu.removeAllItems();
        match &item.app {
            Some(app) => menu.addItem(&self.app_item(app)),
            None => {
                let none = NSMenuItem::new(mtm);
                none.setTitle(ns_string!("No Default App"));
                none.setEnabled(false);
                menu.addItem(&none);
            }
        }
        if let Some(first) = menu.itemAtIndex(0) {
            first.setState(NSControlStateValueOn);
        }
        if !all {
            return;
        }
        let current = item.app.as_ref().map(|a| a.bundle_id.as_str());
        let others: Vec<_> = system::candidates(&item.types)
            .into_iter()
            .filter(|a| Some(a.bundle_id.as_str()) != current)
            .collect();
        if !others.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        for app in &others {
            menu.addItem(&self.app_item(app));
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let other = NSMenuItem::new(mtm);
        other.setTitle(ns_string!("Other…"));
        menu.addItem(&other);
    }

    /// The menu for the row that was right-clicked.
    fn fill_context_menu(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        menu.removeAllItems();
        let row = usize::try_from(self.views().list.clickedRow()).ok();
        let Some(item) = row.and_then(|r| self.type_at(r)) else {
            return;
        };
        let apps = AppMenu::new(mtm, &item.exts[0]);
        apps.setAutoenablesItems(false);
        self.fill_menu_for(&apps, &item, true);
        for app in apps.itemArray() {
            // SAFETY: the controller lives as long as the app, and the action
            // takes the menu item as its sender.
            unsafe {
                app.setTarget(Some(self));
                app.setAction(Some(sel!(openWithPicked:)));
            }
        }
        let open_with = NSMenuItem::new(mtm);
        open_with.setTitle(ns_string!("Open With"));
        open_with.setSubmenu(Some(&apps));
        menu.addItem(&open_with);
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let add = |title: &str, action: Sel, value: Option<&str>| {
            let entry = NSMenuItem::new(mtm);
            entry.setTitle(&ns(title));
            entry.setEnabled(value.is_some());
            // SAFETY: the actions take the menu item and read its string back.
            unsafe {
                entry.setTarget(Some(self));
                entry.setAction(Some(action));
                entry.setRepresentedObject(value.map(ns).as_deref().map(AsRef::as_ref));
            }
            menu.addItem(&entry);
        };
        let copy = match item.exts.len() {
            1 => "Copy Extension",
            _ => "Copy Extensions",
        };
        add(copy, sel!(copyExtension:), Some(&item.label()));
        let path = item.app.as_ref().map(|a| a.path.as_str());
        add("Show App in Finder", sel!(showAppInFinder:), path);
    }

    fn app_item(&self, app: &App) -> Retained<NSMenuItem> {
        let item = NSMenuItem::new(self.mtm());
        item.setTitle(&ns(&app.name));
        item.setToolTip(Some(&ns(&app.path)));
        // SAFETY: `appPicked:` reads this back as a string.
        unsafe { item.setRepresentedObject(Some(&ns(&app.path))) };
        let icon = self.icon(&app.path, || {
            let icon = NSWorkspace::sharedWorkspace()
                .iconForFile(&ns(&app.path))
                .copy();
            icon.setSize(NSSize::new(18.0, 18.0));
            icon
        });
        item.setImage(Some(&icon));
        // macOS 27 hides menu images unless asked. The bindings lack this property.
        if item.respondsToSelector(sel!(setPreferredImageVisibility:)) {
            const VISIBLE: NSInteger = 1;
            // SAFETY: the property exists and takes an NSInteger enum.
            let _: () = unsafe { msg_send![&item, setPreferredImageVisibility: VISIBLE] };
        }
        item
    }

    fn icon(&self, key: &str, make: impl FnOnce() -> Retained<NSImage>) -> Retained<NSImage> {
        self.ivars()
            .icons
            .borrow_mut()
            .entry(key.into())
            .or_insert_with(make)
            .clone()
    }

    // MARK: Window

    fn empty_view(&self) -> Empty {
        let mtm = self.mtm();
        let image = NSImageView::new(mtm);
        let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(
            40.0,
            // SAFETY: a constant exported by AppKit.
            unsafe { NSFontWeightRegular },
        );
        image.setImage(
            symbol_image("magnifyingglass")
                .and_then(|i| i.imageWithSymbolConfiguration(&size))
                .as_deref(),
        );
        image.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        image.setAccessibilityElement(false);
        let title = NSTextField::labelWithString(ns_string!(""), mtm);
        title.setFont(Some(&NSFont::boldSystemFontOfSize(17.0)));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        title.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let detail = NSTextField::labelWithString(ns_string!(""), mtm);
        detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
        // SAFETY: the controller is the app delegate and outlives the button.
        let search_all = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Search All File Types"),
                Some(self),
                Some(sel!(searchAllTypes:)),
                mtm,
            )
        };
        let views: [&NSView; 4] = [&image, &title, &detail, &search_all];
        let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(&views), mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setCustomSpacing_afterView(14.0, &detail);
        stack.setHidden(true);
        Empty {
            stack,
            title,
            detail,
            search_all,
        }
    }

    fn build(&self) {
        let mtm = self.mtm();
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(920.0, 640.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: `Views` owns the window, so AppKit must not release it on close.
        unsafe { window.setReleasedWhenClosed(false) };

        let sidebar = NSTableView::new(mtm);
        // Narrower than the sidebar, so it grows to fit and is never cut off.
        set_up(&sidebar, &[("category", 100.0, 100.0)]);
        sidebar.setStyle(NSTableViewStyle::SourceList);
        sidebar.setRowSizeStyle(NSTableViewRowSizeStyle::Default);
        sidebar.setAllowsEmptySelection(false);

        let list = TypeTable::new(mtm).into_super();
        set_up(
            &list,
            &[
                // Narrow at first, and grows to fill what the others leave.
                ("type", 180.0, 180.0),
                ("used", 150.0, 110.0),
                ("app", 230.0, 180.0),
            ],
        );
        list.setStyle(NSTableViewStyle::Inset);
        list.setRowHeight(52.0);
        list.setFloatsGroupRows(false);
        list.setAccessibilityLabel(Some(ns_string!("File types")));
        let context = NSMenu::new(mtm);
        context.setAutoenablesItems(false);
        context.setDelegate(Some(ProtocolObject::from_ref(self)));
        // SAFETY: the menu's delegate is the controller, which outlives it.
        unsafe { list.setMenu(Some(&context)) };
        list.setColumnAutoresizingStyle(
            NSTableViewColumnAutoresizingStyle::FirstColumnOnlyAutoresizingStyle,
        );
        list.setGridStyleMask(NSTableViewGridLineStyle::SolidHorizontalGridLineMask);

        let search = NSSearchToolbarItem::initWithItemIdentifier(
            NSSearchToolbarItem::alloc(mtm),
            &ns(SEARCH_ITEM),
        );
        let field = search.searchField();
        field.setPlaceholderString(Some(ns_string!("Extension, type or app")));
        // SAFETY: the controller is the app delegate and outlives the field.
        unsafe {
            field.setDelegate(Some(ProtocolObject::from_ref(self)));
            // The clear button sends only this when the field isn't being edited.
            field.setTarget(Some(self));
            field.setAction(Some(sel!(searchChanged:)));
        }

        // SAFETY: the action takes the group as its sender.
        let sort = unsafe {
            NSToolbarItemGroup::groupWithItemIdentifier_titles_selectionMode_labels_target_action(
                &ns(SORT_ITEM),
                &system::strings(&["Popular", "Recent"]),
                NSToolbarItemGroupSelectionMode::SelectOne,
                Some(&system::strings(&["Popular", "Recent"])),
                Some(self),
                Some(sel!(sortPicked:)),
                mtm,
            )
        };
        sort.setLabel(ns_string!("Sort"));
        sort.setToolTip(Some(ns_string!(
            "Sort by how many files you’ve opened, or by last use"
        )));
        sort.setSelectedIndex(0);

        let empty = self.empty_view();
        let spinner = NSProgressIndicator::new(mtm);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setDisplayedWhenStopped(false);
        // SAFETY: no sender is needed.
        unsafe { spinner.startAnimation(None) };

        let content = NSView::new(mtm);
        let scroll = scroll_around(&list, mtm);
        for view in [&**scroll, &**empty.stack, &**spinner] {
            place(&content, view);
        }
        let mut constraints = vec![
            scroll
                .topAnchor()
                .constraintEqualToAnchor(&content.topAnchor()),
            scroll
                .bottomAnchor()
                .constraintEqualToAnchor(&content.bottomAnchor()),
            scroll
                .leadingAnchor()
                .constraintEqualToAnchor(&content.leadingAnchor()),
            scroll
                .trailingAnchor()
                .constraintEqualToAnchor(&content.trailingAnchor()),
        ];
        for view in [&**empty.stack, &**spinner] {
            constraints.push(
                view.centerXAnchor()
                    .constraintEqualToAnchor(&content.centerXAnchor()),
            );
            constraints.push(
                view.centerYAnchor()
                    .constraintEqualToAnchor(&content.centerYAnchor()),
            );
        }
        // Long searches are cut short instead of widening the window.
        constraints.push(
            empty
                .stack
                .widthAnchor()
                .constraintLessThanOrEqualToAnchor_constant(&content.widthAnchor(), -40.0),
        );
        activate(&constraints);

        let split = NSSplitViewController::new(mtm);
        let sidebar_scroll = scroll_around(&sidebar, mtm);
        let side =
            NSSplitViewItem::sidebarWithViewController(&controller_for(&sidebar_scroll, mtm));
        side.setMinimumThickness(180.0);
        side.setMaximumThickness(260.0);
        let main = NSSplitViewItem::splitViewItemWithViewController(&controller_for(&content, mtm));
        main.setMinimumThickness(560.0);
        split.addSplitViewItem(&side);
        split.addSplitViewItem(&main);

        let views = Views {
            window: window.clone(),
            sidebar,
            list,
            search,
            sort,
            empty,
            spinner,
        };
        let views = self.ivars().views.get_or_init(|| views);
        for table in [&views.sidebar, &views.list] {
            // SAFETY: the controller is the app delegate and outlives the tables.
            unsafe {
                table.setDataSource(Some(ProtocolObject::from_ref(self)));
                table.setDelegate(Some(ProtocolObject::from_ref(self)));
            }
        }
        views.sidebar.reloadData();
        select(&views.sidebar, 0);

        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), ns_string!("main"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(self)));
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setContentViewController(Some(&split));
        window.setToolbar(Some(&toolbar));
        window.setContentMinSize(NSSize::new(780.0, 400.0));
        window.setContentSize(NSSize::new(920.0, 640.0));
        window.center();
        window.setFrameAutosaveName(ns_string!("main"));
        self.apply_filter();
        window.makeKeyAndOrderFront(None);
        window.makeFirstResponder(Some(&views.list));
        self.reload();
    }
}

fn toolbar_items() -> Retained<NSArray<NSToolbarItemIdentifier>> {
    // SAFETY: constants exported by AppKit.
    let (toggle, tracking, space) = unsafe {
        (
            NSToolbarToggleSidebarItemIdentifier,
            NSToolbarSidebarTrackingSeparatorItemIdentifier,
            NSToolbarFlexibleSpaceItemIdentifier,
        )
    };
    NSArray::from_slice(&[
        space,
        toggle,
        tracking,
        space,
        &ns(SORT_ITEM),
        &ns(SEARCH_ITEM),
    ])
}

fn symbol_for(category: Category) -> &'static str {
    match category {
        Category::Documents => "doc.text",
        Category::Images => "photo",
        Category::Video => "film",
        Category::Audio => "waveform",
        Category::Archives => "archivebox",
        Category::Code => "chevron.left.forwardslash.chevron.right",
        Category::Other => "ellipsis.circle",
    }
}

fn symbol_image(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None)
}

fn secondary_label(text: &str, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&ns(text), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize(
        NSFont::smallSystemFontSize(),
    )));
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label
}

/// Adds a view that is laid out with constraints and may shrink to fit.
fn place(parent: &NSView, view: &NSView) {
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    view.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityDefaultLow,
        NSLayoutConstraintOrientation::Horizontal,
    );
    parent.addSubview(view);
}

fn activate(constraints: &[Retained<NSLayoutConstraint>]) {
    NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(constraints));
}

fn select(table: &NSTableView, row: usize) {
    table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
    table.scrollRowToVisible(row as NSInteger);
}

fn represented_string(item: &NSMenuItem) -> Option<String> {
    let object = item.representedObject()?;
    object.downcast_ref::<NSString>().map(|s| s.to_string())
}

fn set_up(table: &NSTableView, columns: &[(&str, f64, f64)]) {
    for &(id, width, min) in columns {
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(table.mtm()), &ns(id));
        column.setMinWidth(min);
        column.setWidth(width);
        table.addTableColumn(&column);
    }
    table.setHeaderView(None);
}

fn scroll_around(table: &NSTableView, mtm: MainThreadMarker) -> Retained<NSScrollView> {
    let scroll = NSScrollView::new(mtm);
    scroll.setDocumentView(Some(table));
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    scroll
}

fn controller_for(view: &NSView, mtm: MainThreadMarker) -> Retained<NSViewController> {
    let controller = NSViewController::new(mtm);
    controller.setView(view);
    controller
}

fn main_menu(controller: &Controller, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let bar = NSMenu::new(mtm);
    let add = |title: &str, items: &[Option<(&str, Sel, &str, bool)>]| {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(title));
        for entry in items {
            let Some((title, action, key, ours)) = *entry else {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            };
            // SAFETY: every action takes one optional sender.
            let item = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(&ns(title), Some(action), &ns(key))
            };
            if ours {
                // SAFETY: the controller is the app delegate and lives as long as the app.
                unsafe { item.setTarget(Some(controller)) };
            }
            if action == sel!(hideOtherApplications:) || action == sel!(toggleSidebar:) {
                let extra = if action == sel!(toggleSidebar:) {
                    NSEventModifierFlags::Control
                } else {
                    NSEventModifierFlags::Option
                };
                item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | extra);
            }
        }
        let holder = NSMenuItem::new(mtm);
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
        menu
    };
    let about = format!("About {APP_NAME}");
    let hide = format!("Hide {APP_NAME}");
    let quit = format!("Quit {APP_NAME}");
    add(
        "",
        &[
            Some((&about, sel!(orderFrontStandardAboutPanel:), "", false)),
            Some(("Check for Updates…", sel!(checkForUpdates:), "", true)),
            Some((
                "Check for Updates Automatically",
                sel!(toggleUpdateChecks:),
                "",
                true,
            )),
            None,
            Some((&hide, sel!(hide:), "h", false)),
            Some(("Hide Others", sel!(hideOtherApplications:), "h", false)),
            Some(("Show All", sel!(unhideAllApplications:), "", false)),
            None,
            Some((&quit, sel!(terminate:), "q", false)),
        ],
    );
    add(
        "Edit",
        &[
            Some(("Undo", sel!(undo:), "z", false)),
            Some(("Redo", sel!(redo:), "Z", false)),
            None,
            Some(("Cut", sel!(cut:), "x", false)),
            Some(("Copy", sel!(copy:), "c", false)),
            Some(("Paste", sel!(paste:), "v", false)),
            Some(("Select All", sel!(selectAll:), "a", false)),
            None,
            Some(("Find", sel!(find:), "f", true)),
        ],
    );
    add(
        "View",
        &[
            Some(("Sort by Popularity", sel!(sortByPopularity:), "1", true)),
            Some(("Sort by Recent Use", sel!(sortByRecentUse:), "2", true)),
            None,
            Some(("Refresh", sel!(refresh:), "r", true)),
            Some(("Allow Folder Access…", sel!(allowFolderAccess:), "", true)),
            None,
            Some(("Toggle Sidebar", sel!(toggleSidebar:), "s", false)),
        ],
    );
    let window = add(
        "Window",
        &[
            Some(("Close", sel!(performClose:), "w", false)),
            Some(("Minimize", sel!(performMiniaturize:), "m", false)),
            Some(("Zoom", sel!(performZoom:), "", false)),
        ],
    );
    NSApplication::sharedApplication(mtm).setWindowsMenu(Some(&window));
    bar
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("must start on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let controller = Controller::new(mtm);
    app.setMainMenu(Some(&main_menu(&controller, mtm)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    app.run();
}
