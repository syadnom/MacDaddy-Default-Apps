//! Looks for a newer version among the releases on GitHub. It only tells the
//! person about one. Downloading and installing stay in their hands.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{
    NSArray, NSData, NSDate, NSDictionary, NSError, NSJSONReadingOptions, NSJSONSerialization,
    NSString, NSURL, NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSUserDefaults, ns_string,
};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

const LATEST: &str = "https://api.github.com/repos/syadnom/MacDaddy-Default-Apps/releases/latest";
/// Links that lead anywhere else are never opened.
const RELEASES: &str = "https://github.com/syadnom/MacDaddy-Default-Apps/releases/";
const DAY: f64 = 24.0 * 60.0 * 60.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Without the leading "v" of the tag.
    pub version: String,
    /// The disk image, or the release's page if it has none.
    pub url: String,
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut parts: Vec<u32> = version
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    // 1.0 and 1.0.0 are the same version.
    while parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts)
}

pub fn is_newer(version: &str, than: &str) -> bool {
    match (numbers(version), numbers(than)) {
        (Some(version), Some(than)) => version > than,
        _ => false,
    }
}

/// Whether a day has passed since the last check. Times are Unix times.
pub fn is_due(last: Option<f64>, now: f64) -> bool {
    last.is_none_or(|last| last > now || now - last >= DAY)
}

/// Reads GitHub's description of a release.
pub fn parse(json: &[u8]) -> Option<Release> {
    let data = NSData::with_bytes(json);
    let options = NSJSONReadingOptions::empty();
    let json = NSJSONSerialization::JSONObjectWithData_options_error(&data, options).ok()?;
    let release = json.downcast_ref::<NSDictionary>()?;
    let tag = text(release, "tag_name")?;
    let page = text(release, "html_url").filter(|url| url.starts_with(RELEASES))?;
    let assets = release.objectForKey(ns_string!("assets"));
    let image = assets
        .as_ref()
        .and_then(|assets| assets.downcast_ref::<NSArray>())
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            text(
                asset.downcast_ref::<NSDictionary>()?,
                "browser_download_url",
            )
        })
        .find(|url| url.starts_with(RELEASES) && url.ends_with(".dmg"));
    Some(Release {
        version: tag.strip_prefix('v').unwrap_or(&tag).to_string(),
        url: image.unwrap_or(page),
    })
}

fn text(object: &NSDictionary, key: &str) -> Option<String> {
    let value: Retained<AnyObject> = object.objectForKey(&NSString::from_str(key))?;
    Some(value.downcast_ref::<NSString>()?.to_string())
}

/// Asks GitHub for the latest release. `done` gets `None` if that fails, and is
/// called on another thread.
pub fn fetch(done: impl Fn(Option<Release>) + Send + 'static) {
    let Some(url) = NSURL::URLWithString(&NSString::from_str(LATEST)) else {
        return done(None);
    };
    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        15.0,
    );
    let finished = RcBlock::new(
        move |data: *mut NSData, _: *mut NSURLResponse, _: *mut NSError| {
            // SAFETY: the system passes nil or valid data.
            let data = unsafe { data.as_ref() };
            done(data.and_then(|data| parse(&data.to_vec())));
        },
    );
    // Keeps no cookies or cache.
    let session = NSURLSession::sessionWithConfiguration(
        &NSURLSessionConfiguration::ephemeralSessionConfiguration(),
    );
    // SAFETY: the block owns everything it uses and may run on any thread.
    unsafe { session.dataTaskWithRequest_completionHandler(&request, &finished) }.resume();
    session.finishTasksAndInvalidate();
}

// MARK: Preferences

const AUTOMATIC: &str = "updateChecks";
const LAST_CHECK: &str = "lastUpdateCheck";
const SKIPPED: &str = "skippedVersion";

fn saved(key: &str) -> Option<String> {
    let value = NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str(key))?;
    Some(value.to_string())
}

fn save(key: &str, value: &str) {
    // SAFETY: strings are valid preference values.
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&NSString::from_str(value)), &NSString::from_str(key));
    }
}

fn now() -> f64 {
    NSDate::now().timeIntervalSince1970()
}

/// On unless the person turned it off.
pub fn is_automatic() -> bool {
    saved(AUTOMATIC).as_deref() != Some("off")
}

pub fn set_automatic(on: bool) {
    save(AUTOMATIC, if on { "on" } else { "off" });
}

/// Whether to check now without being asked.
pub fn should_check() -> bool {
    is_automatic() && is_due(saved(LAST_CHECK).and_then(|s| s.parse().ok()), now())
}

pub fn remember_check() {
    save(LAST_CHECK, &now().to_string());
}

pub fn is_skipped(version: &str) -> bool {
    saved(SKIPPED).as_deref() == Some(version)
}

pub fn skip(version: &str) {
    save(SKIPPED, version);
}
