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

use crate::catalog::{App, Category, FileType, Filter, Sort, normalize_ext, visible};
use crate::system::{self, Access, SetError};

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

struct Views {
    window: Retained<NSWindow>,
    sidebar: Retained<NSTableView>,
    list: Retained<NSTableView>,
    search: Retained<NSSearchToolbarItem>,
    sort: Retained<NSToolbarItemGroup>,
    empty: Retained<NSTextField>,
    spinner: Retained<NSProgressIndicator>,
}

#[derive(Default)]
struct Ivars {
    views: OnceCell<Views>,
    rows: RefCell<Vec<FileType>>,
    shown: RefCell<Vec<usize>>,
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
            let query = self.views().search.searchField().stringValue().to_string();
            self.ivars().filter.borrow_mut().query = query;
            self.apply_filter();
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

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, note: &NSNotification) {
            let sidebar = &self.views().sidebar;
            let source = note.object().and_then(|o| o.downcast::<NSTableView>().ok());
            let from_sidebar = source.is_some_and(|t| self.is_sidebar(&t));
            let Ok(row) = usize::try_from(sidebar.selectedRow()) else { return };
            if from_sidebar {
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

        #[unsafe(method(allowFolderAccess:))]
        fn allow_folder_access(&self, _: Option<&AnyObject>) {
            self.request_access();
        }

        #[unsafe(method(find:))]
        fn find(&self, _: Option<&AnyObject>) {
            self.views().search.beginSearchInteraction();
        }

        #[unsafe(method(appPicked:))]
        fn app_picked(&self, popup: &NSPopUpButton) {
            let Some(menu) = popup.menu() else { return };
            let Some(ext) = menu.downcast_ref::<AppMenu>().map(|m| m.ivars().ext.clone()) else {
                return;
            };
            let path = popup
                .selectedItem()
                .and_then(|i| i.representedObject())
                .and_then(|o| o.downcast_ref::<NSString>().map(|s| s.to_string()));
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

    fn apply_filter(&self) {
        self.show_rows();
        self.show_count();
    }

    fn show_rows(&self) {
        let iv = self.ivars();
        let loaded = !iv.rows.borrow().is_empty();
        let mut shown = visible(&iv.rows.borrow(), &iv.filter.borrow());
        if shown.is_empty() && loaded {
            // Any extension can be typed into search, known or not.
            let typed = normalize_ext(&iv.filter.borrow().query)
                .filter(|e| !iv.rows.borrow().iter().any(|r| r.exts.contains(e)))
                .and_then(|e| system::row(&e, None));
            if let Some(mut row) = typed {
                row.typed = true;
                iv.rows.borrow_mut().push(row);
                shown = visible(&iv.rows.borrow(), &iv.filter.borrow());
            }
        }
        let count = shown.len();
        *iv.shown.borrow_mut() = shown;
        let views = self.views();
        views.list.reloadData();
        views.empty.setHidden(!loaded || count > 0);
        let category = iv.filter.borrow().category;
        views
            .window
            .setTitle(&ns(category.map_or("All File Types", Category::title)));
    }

    fn show_count(&self) {
        let loaded = !self.ivars().rows.borrow().is_empty();
        let count = match self.ivars().shown.borrow().len() {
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
                None => c.views().list.reloadData(),
            });
        });
        panel.beginSheetModalForWindow_completionHandler(&self.views().window, &handler);
    }

    fn choose(&self, ext: &str, path: &str) {
        let Some(row) = self.row_named(ext) else {
            return;
        };
        let Some(app) = system::app_at_path(path) else {
            self.views().list.reloadData();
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
            self.views().list.reloadData();
        }
        match result {
            Ok(()) if worked => {}
            Err(SetError::Declined) => {
                return self.status(&format!("{label} was not changed"));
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
        self.status(&format!("{} now opens {all}{label} files", app.name));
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
                    0 => c.status(&format!("{} now opens those {label} files too", app.name)),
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
        let rows = self.ivars().rows.borrow();
        let item = rows.get(*self.ivars().shown.borrow().get(row)?)?;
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
        let when = secondary_label(&format!("Used {when}"), mtm);
        let files = secondary_label(&files, mtm);
        files.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        place(&cell, &when);
        place(&cell, &files);
        activate(&[
            when.leadingAnchor()
                .constraintEqualToAnchor(&cell.leadingAnchor()),
            when.trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            when.bottomAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            files
                .leadingAnchor()
                .constraintEqualToAnchor(&cell.leadingAnchor()),
            files
                .trailingAnchor()
                .constraintLessThanOrEqualToAnchor(&cell.trailingAnchor()),
            files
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

        let sidebar = table(mtm, &[("category", 180.0, 120.0)]);
        sidebar.setStyle(NSTableViewStyle::SourceList);
        sidebar.setRowSizeStyle(NSTableViewRowSizeStyle::Default);
        sidebar.setAllowsEmptySelection(false);

        let list = table(
            mtm,
            &[
                ("type", 300.0, 180.0),
                ("used", 150.0, 110.0),
                ("app", 230.0, 180.0),
            ],
        );
        list.setStyle(NSTableViewStyle::Inset);
        list.setRowHeight(52.0);
        list.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::None);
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
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };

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

        let empty = NSTextField::labelWithString(ns_string!("No Matching File Types"), mtm);
        empty.setFont(Some(&NSFont::systemFontOfSize(17.0)));
        empty.setTextColor(Some(&NSColor::secondaryLabelColor()));
        empty.setHidden(true);
        let spinner = NSProgressIndicator::new(mtm);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setDisplayedWhenStopped(false);
        // SAFETY: no sender is needed.
        unsafe { spinner.startAnimation(None) };

        let content = NSView::new(mtm);
        let scroll = scroll_around(&list, mtm);
        for view in [&**scroll, &***empty, &**spinner] {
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
        for view in [&***empty, &**spinner] {
            constraints.push(
                view.centerXAnchor()
                    .constraintEqualToAnchor(&content.centerXAnchor()),
            );
            constraints.push(
                view.centerYAnchor()
                    .constraintEqualToAnchor(&content.centerYAnchor()),
            );
        }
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
        views
            .sidebar
            .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(0), false);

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

fn table(mtm: MainThreadMarker, columns: &[(&str, f64, f64)]) -> Retained<NSTableView> {
    let table = NSTableView::new(mtm);
    for &(id, width, min) in columns {
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &ns(id));
        column.setMinWidth(min);
        column.setWidth(width);
        table.addTableColumn(&column);
    }
    table.setHeaderView(None);
    table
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
