use macdaddy_defaultapps::catalog::*;

fn row(ext: &str, category: Category, opened: u32, last: Option<f64>) -> FileType {
    FileType {
        exts: vec![ext.into()],
        name: format!("{ext} name"),
        category,
        types: vec![format!("test.{ext}")],
        app: None,
        opened,
        last_used: last,
        rank: catalog_rank(ext),
        typed: false,
    }
}

fn shown(rows: &[FileType], filter: &Filter) -> Vec<String> {
    visible(rows, filter)
        .into_iter()
        .map(|i| rows[i].exts[0].clone())
        .collect()
}

#[test]
fn extensions_are_normalized() {
    assert_eq!(normalize_ext(" *.MKV ").as_deref(), Some("mkv"));
    assert_eq!(normalize_ext(".7z").as_deref(), Some("7z"));
    for bad in [
        "",
        ".",
        "001",
        "a b",
        "tar.gz",
        "waytoolongextension",
        "x/y",
    ] {
        assert_eq!(normalize_ext(bad), None, "{bad:?}");
    }
}

#[test]
fn extension_comes_from_the_last_dot_and_not_from_dotfiles() {
    assert_eq!(ext_of("Movie.Night.MKV").as_deref(), Some("mkv"));
    assert_eq!(ext_of(".zshrc"), None);
    assert_eq!(ext_of("README"), None);
}

#[test]
fn usage_counts_files_and_keeps_the_newest_date() {
    let usage = tally([
        ("a.mkv".to_string(), 10.0),
        ("b.MKV".to_string(), 30.0),
        ("c.mkv".to_string(), 20.0),
        ("notes".to_string(), 99.0),
    ]);
    assert_eq!(usage.len(), 1);
    assert_eq!(
        usage["mkv"],
        Usage {
            opened: 3,
            last_used: 30.0
        }
    );
}

#[test]
fn popular_sorts_by_files_opened_then_general_popularity() {
    let rows = [
        row("mkv", Category::Video, 0, None),
        row("pdf", Category::Documents, 0, None),
        row("log", Category::Documents, 5, Some(1.0)),
    ];
    let filter = Filter::default();
    assert_eq!(shown(&rows, &filter), ["log", "pdf", "mkv"]);
}

#[test]
fn recent_sorts_newest_first_and_never_opened_last() {
    let rows = [
        row("pdf", Category::Documents, 0, None),
        row("log", Category::Documents, 9, Some(1.0)),
        row("mkv", Category::Video, 1, Some(2.0)),
    ];
    let filter = Filter {
        sort: Sort::Recent,
        ..Filter::default()
    };
    assert_eq!(shown(&rows, &filter), ["mkv", "log", "pdf"]);
}

#[test]
fn category_and_search_narrow_the_list() {
    let mut rows = vec![
        row("mkv", Category::Video, 0, None),
        row("mp4", Category::Video, 0, None),
        row("mp3", Category::Audio, 0, None),
    ];
    rows[2].app = Some(App {
        name: "Music".into(),
        path: "/System/Applications/Music.app".into(),
        bundle_id: "com.apple.Music".into(),
    });
    let video = Filter {
        category: Some(Category::Video),
        ..Filter::default()
    };
    assert_eq!(shown(&rows, &video), ["mp4", "mkv"]);
    let search = |q: &str| Filter {
        query: q.into(),
        ..Filter::default()
    };
    assert_eq!(shown(&rows, &search(".MKV")), ["mkv"]);
    assert_eq!(
        shown(&rows, &search("music")),
        ["mp3"],
        "matches the app name"
    );
    assert_eq!(shown(&rows, &search("mp4 name")), ["mp4"]);
}

#[test]
fn an_exact_extension_match_comes_first() {
    let rows = [
        row("json", Category::Code, 50, None),
        row("js", Category::Code, 0, None),
    ];
    let filter = Filter {
        query: "js".into(),
        ..Filter::default()
    };
    assert_eq!(shown(&rows, &filter), ["js", "json"]);
}

#[test]
fn a_typed_in_extension_shows_only_for_its_exact_search() {
    let mut rows = [row("zzq", Category::Other, 0, None)];
    rows[0].typed = true;
    let search = |q: &str| Filter {
        query: q.into(),
        ..Filter::default()
    };
    assert_eq!(shown(&rows, &search("zz")), [""; 0]);
    assert_eq!(shown(&rows, &search(".zzq")), ["zzq"]);
}

#[test]
fn extensions_sharing_a_type_become_one_row() {
    let mut jpeg = row("jpeg", Category::Images, 1, Some(50.0));
    let mut jpg = row("jpg", Category::Images, 4, Some(20.0));
    jpeg.types = vec!["public.jpeg".into(), "vendor.jpeg".into()];
    jpg.types = vec!["public.jpeg".into(), "vendor.jpg".into()];
    let rows = merge_shared(vec![jpeg, jpg, row("png", Category::Images, 0, None)]);
    assert_eq!(rows.len(), 2);
    let r = &rows[0];
    assert_eq!(r.exts, ["jpg", "jpeg"], "most popular spelling leads");
    assert_eq!((r.opened, r.last_used), (5, Some(50.0)));
    assert_eq!(r.types, ["public.jpeg", "vendor.jpg", "vendor.jpeg"]);
    assert_eq!(r.label(), ".jpg, .jpeg");
}

#[test]
fn a_heading_separates_types_never_opened() {
    let rows = [
        row("pdf", Category::Documents, 0, None),
        row("log", Category::Documents, 5, Some(1.0)),
        row("mkv", Category::Video, 0, None),
    ];
    let all = Filter::default();
    assert_eq!(
        lines(&rows, &all),
        [Line::Type(1), Line::Unopened, Line::Type(0), Line::Type(2)]
    );
    let video = Filter {
        category: Some(Category::Video),
        ..Filter::default()
    };
    assert_eq!(lines(&rows, &video), [Line::Unopened, Line::Type(2)]);
    assert_eq!(lines(&rows[1..2], &all), [Line::Type(0)]);
    assert_eq!(lines(&[], &all), []);
}

#[test]
fn search_results_have_no_heading() {
    let rows = [
        row("json", Category::Code, 50, Some(1.0)),
        row("js", Category::Code, 0, None),
    ];
    let filter = Filter {
        query: "js".into(),
        ..Filter::default()
    };
    assert_eq!(lines(&rows, &filter), [Line::Type(1), Line::Type(0)]);
}

#[test]
fn a_search_in_one_category_knows_of_matches_in_all() {
    let rows = [
        row("pdf", Category::Documents, 3, Some(1.0)),
        row("png", Category::Images, 0, None),
    ];
    let search = |category, q: &str| Filter {
        category,
        query: q.into(),
        ..Filter::default()
    };
    let images = Some(Category::Images);
    assert_eq!(matches_in_all(&rows, &search(images, "pdf")), 1);
    assert_eq!(matches_in_all(&rows, &search(images, "photo editor")), 0);
}

#[test]
fn catalog_is_well_formed() {
    let mut seen = std::collections::HashSet::new();
    for k in CATALOG {
        assert_eq!(normalize_ext(k.0).as_deref(), Some(k.0));
        assert!(seen.insert(k.0), "duplicate {}", k.0);
    }
    assert!(seen.contains("mkv"));
}
