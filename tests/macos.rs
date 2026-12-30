//! Checks against the real macOS services. Read-only unless marked ignored.
#![cfg(target_os = "macos")]

use macdaddy_defaultapps::system;

#[test]
fn a_text_file_has_a_default_app_and_candidates() {
    let row = system::row("txt", None).unwrap();
    assert_eq!(row.types[0], "public.plain-text");
    let app = row.app.expect("macOS ships with TextEdit");
    assert!(!app.bundle_id.is_empty());
    let candidates = system::candidates(&row.types);
    assert!(
        candidates
            .iter()
            .any(|a| a.bundle_id == "com.apple.TextEdit")
    );
    assert!(candidates.iter().any(|a| a.bundle_id == app.bundle_id));
}

#[test]
fn jpg_and_jpeg_are_one_row() {
    let rows = system::load();
    let jpg = rows
        .iter()
        .find(|r| r.exts.iter().any(|e| e == "jpg"))
        .unwrap();
    assert!(jpg.exts.iter().any(|e| e == "jpeg"));
    assert!(
        rows.iter()
            .all(|r| !r.exts.is_empty() && !r.types.is_empty())
    );
}

#[test]
fn applications_and_folders_are_not_file_types() {
    assert_eq!(system::row("app", None), None);
}

/// Documents that are really folders, such as RTFD, must use their own type and
/// not a made-up one for plain files.
#[test]
fn package_documents_use_their_declared_type() {
    let row = system::row("rtfd", None).unwrap();
    assert_eq!(row.types[0], "com.apple.rtfd");
    assert!(row.app.is_some());
}

/// Each type can mean another question from macOS, so no more than needed.
#[test]
fn ordinary_extensions_have_a_single_type() {
    assert_eq!(system::row("txt", None).unwrap().types.len(), 1);
    for ext in ["rtfd", "mddtest"] {
        assert_eq!(system::row(ext, None).unwrap().types.len(), 1, "{ext}");
    }
}

#[test]
fn per_file_overrides_are_found_and_cleared() {
    let file = std::env::temp_dir().join(format!("macdaddy-test-{}.txt", std::process::id()));
    std::fs::write(&file, "x").unwrap();
    let path = file.to_str().unwrap().to_string();
    assert_eq!(system::override_of(&path), None);
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
        <key>bundleidentifier</key><string>com.example.pinned</string></dict></plist>"#;
    let ok = std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.LaunchServices.OpenWith", plist, &path])
        .status()
        .unwrap();
    assert!(ok.success());
    assert_eq!(
        system::override_of(&path).as_deref(),
        Some("com.example.pinned")
    );
    assert_eq!(system::clear_overrides(std::slice::from_ref(&path)), 0);
    assert_eq!(system::override_of(&path), None);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_locked_folder_is_noticed_and_a_missing_one_is_not() {
    use std::os::unix::fs::PermissionsExt;
    let folder = std::env::temp_dir().join(format!("macdaddy-locked-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let lock = |mode| std::fs::set_permissions(&folder, PermissionsExt::from_mode(mode)).unwrap();
    assert!(system::all_readable(&[
        folder.clone(),
        folder.join("missing")
    ]));
    lock(0o000);
    assert!(!system::all_readable(std::slice::from_ref(&folder)));
    lock(0o700);
    std::fs::remove_dir(&folder).unwrap();
}

/// Second half of `scripts/ui-test.sh`.
#[test]
#[ignore = "only true after scripts/ui-test.sh"]
fn txt_opens_in_xcode() {
    assert_eq!(
        system::current_app("txt").unwrap().bundle_id,
        "com.apple.dt.Xcode"
    );
}

/// Compares against Apple's own Spotlight tool. Both see nothing if it's off.
#[test]
fn opened_files_are_all_counted() {
    let query = r#"kMDItemLastUsedDate == "*" && kMDItemFSName == "*.pdf"c"#;
    let output = std::process::Command::new("/usr/bin/mdfind")
        .args(["-count", query])
        .output()
        .unwrap();
    let expected: u32 = String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap_or(0);
    let rows = system::load();
    let pdf = rows.iter().find(|r| r.exts[0] == "pdf").unwrap();
    // Files may be opened between the two lookups.
    assert!(
        pdf.opened.abs_diff(expected) <= 2,
        "{} != {expected}",
        pdf.opened
    );
}
