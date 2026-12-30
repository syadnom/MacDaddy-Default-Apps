//! Deciding when to look for a new version and when to mention one.
#![cfg(target_os = "macos")]

use macdaddy_defaultapps::update::*;

#[test]
fn versions_compare_by_number() {
    assert!(is_newer("v0.1.10", "0.1.9"));
    assert!(is_newer("1.0", "0.9.9"));
    assert!(!is_newer("v0.1.2", "0.1.2"));
    assert!(!is_newer("v0.1", "0.1.0"));
    assert!(!is_newer("v0.1.1", "0.1.2"));
}

#[test]
fn a_tag_that_is_not_a_version_is_never_newer() {
    for tag in ["", "v", "nightly", "v2.x", "v1..2", "v9.9.9-beta"] {
        assert!(!is_newer(tag, "0.1.0"), "{tag:?}");
    }
}

#[test]
fn automatic_checks_run_once_a_day() {
    const HOUR: f64 = 3600.0;
    let now = 1_000.0 * HOUR;
    assert!(is_due(None, now));
    assert!(!is_due(Some(now - 23.0 * HOUR), now));
    assert!(is_due(Some(now - 24.0 * HOUR), now));
    assert!(is_due(Some(now + HOUR), now), "the clock was set back");
}

mod github {
    use super::*;

    const PAGE: &str = "https://github.com/syadnom/MacDaddy-Default-Apps/releases/tag/v0.2.0";
    const DMG: &str =
        "https://github.com/syadnom/MacDaddy-Default-Apps/releases/download/v0.2.0/App.dmg";

    fn answer(asset: &str) -> String {
        format!(
            r#"{{"tag_name":"v0.2.0","html_url":"{PAGE}","assets":[
                {{"name":"notes.txt","browser_download_url":"{PAGE}/notes.txt"}},
                {{"name":"App.dmg","browser_download_url":"{asset}"}}]}}"#
        )
    }

    #[test]
    fn the_disk_image_is_what_gets_downloaded() {
        let release = parse(answer(DMG).as_bytes()).unwrap();
        assert_eq!(release.version, "0.2.0");
        assert_eq!(release.url, DMG);
    }

    #[test]
    fn only_this_projects_downloads_are_opened() {
        let release = parse(answer("https://example.com/App.dmg").as_bytes()).unwrap();
        assert_eq!(release.url, PAGE, "falls back to the release page");
        let other = answer(DMG).replace("syadnom", "someone");
        assert_eq!(parse(other.as_bytes()), None);
    }

    #[test]
    fn an_answer_that_makes_no_sense_is_ignored() {
        for bad in ["", "[]", "{}", r#"{"message":"rate limited"}"#] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad:?}");
        }
    }
}
