//! File type rows: what they are, how they group, sort and filter.

use std::cmp::Reverse;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Documents,
    Images,
    Video,
    Audio,
    Archives,
    Code,
    Other,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::Documents,
        Category::Images,
        Category::Video,
        Category::Audio,
        Category::Archives,
        Category::Code,
        Category::Other,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::Documents => "Documents",
            Category::Images => "Images",
            Category::Video => "Video",
            Category::Audio => "Audio",
            Category::Archives => "Archives",
            Category::Code => "Code",
            Category::Other => "Other",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub path: String,
    pub bundle_id: String,
}

/// One row of the list: every extension that macOS treats as the same type.
#[derive(Clone, Debug, PartialEq)]
pub struct FileType {
    /// Lowercase, no dot, most popular first. Never empty.
    pub exts: Vec<String>,
    pub name: String,
    pub category: Category,
    /// Uniform type identifiers. The first is the one macOS uses for these files.
    pub types: Vec<String>,
    pub app: Option<App>,
    /// How many files of this type on this Mac have been opened.
    pub opened: u32,
    /// Unix time of the last open.
    pub last_used: Option<f64>,
    /// Position in `CATALOG`; lower is more popular in general.
    pub rank: usize,
    /// Came from typing an unknown extension into search.
    pub typed: bool,
}

impl FileType {
    pub fn label(&self) -> String {
        let dotted: Vec<_> = self.exts.iter().map(|e| format!(".{e}")).collect();
        dotted.join(", ")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Popular,
    Recent,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub category: Option<Category>,
    pub query: String,
    pub sort: Sort,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Usage {
    pub opened: u32,
    pub last_used: f64,
}

/// Turns user input such as `*.MKV` into `mkv`. `None` if it can't be an extension.
pub fn normalize_ext(input: &str) -> Option<String> {
    let ext = input.trim().trim_start_matches('*');
    let ext = ext.strip_prefix('.').unwrap_or(ext).to_lowercase();
    let valid = !ext.is_empty()
        && ext.len() <= 14
        && ext.chars().any(char::is_alphabetic)
        && ext
            .chars()
            .all(|c| c.is_alphanumeric() || "-_+".contains(c));
    valid.then_some(ext)
}

pub fn ext_of(file_name: &str) -> Option<String> {
    let (stem, ext) = file_name.rsplit_once('.')?;
    if stem.is_empty() {
        None
    } else {
        normalize_ext(ext)
    }
}

/// Adds up opened files, given as (file name, Unix time last opened), per extension.
pub fn tally(files: impl IntoIterator<Item = (String, f64)>) -> HashMap<String, Usage> {
    let mut usage = HashMap::new();
    for (name, date) in files {
        let Some(ext) = ext_of(&name) else { continue };
        let entry = usage.entry(ext).or_insert(Usage {
            opened: 0,
            last_used: date,
        });
        entry.opened += 1;
        entry.last_used = entry.last_used.max(date);
    }
    usage
}

pub fn catalog_rank(ext: &str) -> usize {
    CATALOG
        .iter()
        .position(|k| k.0 == ext)
        .unwrap_or(CATALOG.len())
}

/// Joins rows whose files macOS cannot tell apart, such as .jpg and .jpeg.
/// They always share a default app, so showing them separately would mislead.
pub fn merge_shared(mut rows: Vec<FileType>) -> Vec<FileType> {
    rows.sort_by(|a, b| (a.rank, &a.exts).cmp(&(b.rank, &b.exts)));
    let mut merged: Vec<FileType> = Vec::new();
    let mut by_type: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let Some(key) = row.types.first().cloned() else {
            continue;
        };
        let Some(&at) = by_type.get(&key) else {
            by_type.insert(key, merged.len());
            merged.push(row);
            continue;
        };
        let into = &mut merged[at];
        into.exts.extend(row.exts);
        for t in row.types {
            if !into.types.contains(&t) {
                into.types.push(t);
            }
        }
        into.opened += row.opened;
        into.last_used = match (into.last_used, row.last_used) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
    merged
}

/// Indexes of the rows to show, in display order.
pub fn visible(rows: &[FileType], filter: &Filter) -> Vec<usize> {
    let query = filter.query.trim().to_lowercase();
    let exact = normalize_ext(&query);
    let is_exact = |r: &FileType| exact.as_ref().is_some_and(|e| r.exts.contains(e));
    let matches = |r: &FileType| {
        if r.typed {
            return is_exact(r);
        }
        filter.category.is_none_or(|c| c == r.category)
            && (query.is_empty()
                || r.label().contains(&query)
                || r.name.to_lowercase().contains(&query)
                || r.app
                    .as_ref()
                    .is_some_and(|a| a.name.to_lowercase().contains(&query)))
    };
    let mut order: Vec<usize> = (0..rows.len()).filter(|&i| matches(&rows[i])).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&rows[a], &rows[b]);
        let popular = |r: &FileType| (Reverse(r.opened), r.rank);
        let recent = match filter.sort {
            Sort::Popular => std::cmp::Ordering::Equal,
            Sort::Recent => {
                let date = |r: &FileType| r.last_used.unwrap_or(f64::NEG_INFINITY);
                date(b).total_cmp(&date(a))
            }
        };
        is_exact(b)
            .cmp(&is_exact(a))
            .then(recent)
            .then_with(|| popular(a).cmp(&popular(b)))
            .then_with(|| a.exts.cmp(&b.exts))
    });
    order
}

/// What one line of the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// The heading above the types that were never opened.
    Unopened,
    /// Index of a file type.
    Type(usize),
}

/// The list to show, with a heading where the types never opened begin. Search
/// results have none, because there the best match comes first either way.
pub fn lines(rows: &[FileType], filter: &Filter) -> Vec<Line> {
    let order = visible(rows, filter);
    let opened = order.iter().take_while(|&&i| rows[i].opened > 0).count();
    let mut lines: Vec<Line> = order.into_iter().map(Line::Type).collect();
    if filter.query.trim().is_empty() && opened < lines.len() {
        lines.insert(opened, Line::Unopened);
    }
    lines
}

/// How many types the same search finds when it isn't limited to a category.
pub fn matches_in_all(rows: &[FileType], filter: &Filter) -> usize {
    let all = Filter {
        category: None,
        ..filter.clone()
    };
    visible(rows, &all).len()
}

use Category::*;

/// Common extensions, most popular first. The order breaks ties between types
/// that have been opened equally often on this Mac.
pub const CATALOG: &[(&str, &str, Category)] = &[
    ("pdf", "PDF Document", Documents),
    ("jpg", "JPEG Image", Images),
    ("jpeg", "JPEG Image", Images),
    ("png", "PNG Image", Images),
    ("mp4", "MPEG-4 Video", Video),
    ("mp3", "MP3 Audio", Audio),
    ("docx", "Word Document", Documents),
    ("xlsx", "Excel Workbook", Documents),
    ("txt", "Plain Text", Documents),
    ("zip", "ZIP Archive", Archives),
    ("heic", "HEIC Image", Images),
    ("mov", "QuickTime Movie", Video),
    ("csv", "Comma-Separated Values", Documents),
    ("html", "HTML Document", Code),
    ("htm", "HTML Document", Code),
    ("pptx", "PowerPoint Presentation", Documents),
    ("gif", "GIF Image", Images),
    ("md", "Markdown Document", Documents),
    ("mkv", "Matroska Video", Video),
    ("json", "JSON File", Code),
    ("webp", "WebP Image", Images),
    ("svg", "SVG Image", Images),
    ("dmg", "Disk Image", Archives),
    ("epub", "EPUB Book", Documents),
    ("m4a", "MPEG-4 Audio", Audio),
    ("wav", "WAVE Audio", Audio),
    ("avi", "AVI Video", Video),
    ("rtf", "Rich Text Document", Documents),
    ("doc", "Word 97–2004 Document", Documents),
    ("xls", "Excel 97–2004 Workbook", Documents),
    ("ppt", "PowerPoint 97–2004 Presentation", Documents),
    ("pages", "Pages Document", Documents),
    ("numbers", "Numbers Spreadsheet", Documents),
    ("key", "Keynote Presentation", Documents),
    ("rar", "RAR Archive", Archives),
    ("7z", "7-Zip Archive", Archives),
    ("xml", "XML Document", Code),
    ("webm", "WebM Video", Video),
    ("m4v", "Apple MPEG-4 Video", Video),
    ("flac", "FLAC Audio", Audio),
    ("psd", "Photoshop Document", Images),
    ("ai", "Illustrator Artwork", Images),
    ("tiff", "TIFF Image", Images),
    ("tif", "TIFF Image", Images),
    ("bmp", "Windows Bitmap Image", Images),
    ("ics", "Calendar Event", Documents),
    ("vcf", "Contact Card", Documents),
    ("eml", "Email Message", Documents),
    ("log", "Log File", Documents),
    ("js", "JavaScript Source", Code),
    ("ts", "MPEG Transport Stream or TypeScript", Video),
    ("css", "CSS Style Sheet", Code),
    ("py", "Python Script", Code),
    ("sh", "Shell Script", Code),
    ("yaml", "YAML File", Code),
    ("yml", "YAML File", Code),
    ("toml", "TOML File", Code),
    ("torrent", "BitTorrent File", Other),
    ("srt", "SubRip Subtitles", Other),
    ("tar", "Tape Archive", Archives),
    ("gz", "Gzip Archive", Archives),
    ("tgz", "Compressed Tape Archive", Archives),
    ("bz2", "Bzip2 Archive", Archives),
    ("xz", "XZ Archive", Archives),
    ("zst", "Zstandard Archive", Archives),
    ("iso", "ISO Disk Image", Archives),
    ("pkg", "Installer Package", Archives),
    ("aac", "AAC Audio", Audio),
    ("aiff", "AIFF Audio", Audio),
    ("aif", "AIFF Audio", Audio),
    ("ogg", "Ogg Audio", Audio),
    ("opus", "Opus Audio", Audio),
    ("wma", "Windows Media Audio", Audio),
    ("m4b", "Audiobook", Audio),
    ("mid", "MIDI Audio", Audio),
    ("m3u", "Playlist", Audio),
    ("m3u8", "Streaming Playlist", Audio),
    ("wmv", "Windows Media Video", Video),
    ("flv", "Flash Video", Video),
    ("mpg", "MPEG Video", Video),
    ("mpeg", "MPEG Video", Video),
    ("m2ts", "Blu-ray Video", Video),
    ("mts", "AVCHD Video", Video),
    ("vob", "DVD Video", Video),
    ("ogv", "Ogg Video", Video),
    ("3gp", "3GPP Video", Video),
    ("heif", "HEIF Image", Images),
    ("avif", "AVIF Image", Images),
    ("jxl", "JPEG XL Image", Images),
    ("ico", "Windows Icon", Images),
    ("icns", "Mac Icon", Images),
    ("eps", "Encapsulated PostScript", Images),
    ("dng", "Digital Negative", Images),
    ("cr2", "Canon Raw Image", Images),
    ("cr3", "Canon Raw Image", Images),
    ("nef", "Nikon Raw Image", Images),
    ("arw", "Sony Raw Image", Images),
    ("raf", "Fujifilm Raw Image", Images),
    ("exr", "OpenEXR Image", Images),
    ("odt", "OpenDocument Text", Documents),
    ("ods", "OpenDocument Spreadsheet", Documents),
    ("odp", "OpenDocument Presentation", Documents),
    ("tsv", "Tab-Separated Values", Documents),
    ("mobi", "Mobipocket Book", Documents),
    ("djvu", "DjVu Document", Documents),
    ("cbz", "Comic Book Archive", Documents),
    ("cbr", "Comic Book Archive", Documents),
    ("tex", "LaTeX Document", Documents),
    ("jsx", "React Source", Code),
    ("tsx", "TypeScript React Source", Code),
    ("rs", "Rust Source", Code),
    ("go", "Go Source", Code),
    ("swift", "Swift Source", Code),
    ("java", "Java Source", Code),
    ("kt", "Kotlin Source", Code),
    ("c", "C Source", Code),
    ("h", "C Header", Code),
    ("cpp", "C++ Source", Code),
    ("cs", "C# Source", Code),
    ("rb", "Ruby Script", Code),
    ("php", "PHP Script", Code),
    ("lua", "Lua Script", Code),
    ("sql", "SQL File", Code),
    ("scss", "Sass Style Sheet", Code),
    ("vue", "Vue Component", Code),
    ("ipynb", "Jupyter Notebook", Code),
    ("plist", "Property List", Code),
    ("conf", "Configuration File", Code),
    ("ini", "Configuration File", Code),
    ("diff", "Diff File", Code),
    ("patch", "Patch File", Code),
    ("ttf", "TrueType Font", Other),
    ("otf", "OpenType Font", Other),
    ("woff2", "Web Font", Other),
    ("stl", "3D Model", Other),
    ("obj", "3D Model", Other),
    ("3mf", "3D Manufacturing Model", Other),
    ("step", "STEP 3D Model", Other),
    ("gcode", "G-code", Other),
    ("usdz", "USDZ 3D Model", Other),
    ("dxf", "AutoCAD Drawing Exchange", Other),
    ("dwg", "AutoCAD Drawing", Other),
    ("sqlite", "SQLite Database", Other),
    ("db", "Database", Other),
    ("ovpn", "OpenVPN Profile", Other),
    ("rdp", "Remote Desktop Connection", Other),
    ("pcap", "Packet Capture", Other),
    ("ass", "SubStation Alpha Subtitles", Other),
    ("vtt", "WebVTT Subtitles", Other),
];
