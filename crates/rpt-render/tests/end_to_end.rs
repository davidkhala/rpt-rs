//! Exercises the full stack on a real report — decode → data → layout → Page IR.
//! Runs on a committed public-demo fixture, so the full render path is always exercised in CI.

use rpt_test_support::fixture;

#[test]
fn worrall_renders_end_to_end() {
    let path = fixture("tests/fixtures/reports/worrall/AlphaISOsByCountry.rpt");
    let rpt = rpt_reader::Rpt::open(&path).expect("open");
    let report = rpt.report();

    let doc = rpt_render::render(report);
    assert!(!doc.pages.is_empty(), "produced at least one page");
    assert_eq!(doc.pages.len(), doc.checkpoints.len());

    // The pages carry draw-ops (this report has detail fields + text).
    let total_ops: usize = doc.pages.iter().map(|p| p.ops.len()).sum();
    assert!(total_ops > 0, "pages have draw-ops");

    // The normalized IR JSON is valid for page 1.
    let json = doc.pages[0].to_normalized_json();
    assert!(json.contains("\"ops\""));
}

#[test]
fn pdf_hyperlink_annotations_match_crystal_fixtures() {
    use rpt_render::ReportDocument;
    use rpt_test_support::pdf::structure;

    let fonts = rpt_render::FontSource::from_dir(rpt_test_support::fixture_fonts_dir());
    let render_pdf = |rel: &str| {
        let doc = ReportDocument::load(fixture(rel)).expect("load fixture");
        doc.to_pdf(&fonts)
    };

    // synthetic/hyperlink.rpt -> 1 Website link to https://google.com.
    let simple = structure(&render_pdf(
        "tests/fixtures/reports/synthetic/hyperlink.rpt",
    ));
    assert_eq!(simple.pages[0].links.len(), 1);
    assert_eq!(simple.pages[0].links[0].uri, "https://google.com");

    // synthetic/text_rotation_hyperlink.rpt -> 3 Website links on page 1.
    let rotated = structure(&render_pdf(
        "tests/fixtures/reports/synthetic/text_rotation_hyperlink.rpt",
    ));
    let uris: Vec<&str> = rotated.pages[0]
        .links
        .iter()
        .map(|l| l.uri.as_str())
        .collect();
    assert_eq!(
        uris,
        vec![
            "https://a.example",
            "https://example.com/a/much/longer/target/path",
            "https://example.org/plain",
        ]
    );

    // benbrahim777/Bottom5USA.rpt -> 1 picture hyperlink matching Crystal SP40's rect.
    let bottom5 = structure(&render_pdf(
        "tests/fixtures/reports/benbrahim777/Bottom5USA.rpt",
    ));
    assert_eq!(bottom5.pages[0].links.len(), 1);
    let link = &bottom5.pages[0].links[0];
    assert_eq!(link.uri, "http://www.businessobjects.com");
    assert!((link.rect[0] - 465.75).abs() < 1.0, "{:?}", link.rect);
    assert!((link.rect[1] - 743.6).abs() < 1.0, "{:?}", link.rect);
    assert!((link.rect[2] - 578.25).abs() < 1.0, "{:?}", link.rect);
    assert!((link.rect[3] - 774.0).abs() < 1.0, "{:?}", link.rect);

    // Big Cells.rpt carries an Html link to a bare filename ("...Lesson 1.html") which Crystal
    // omits from PDF; SportsTeams.rpt has an empty Website link which is also skipped.
    let big_cells = structure(&render_pdf(
        "tests/fixtures/reports/benbrahim777/Big Cells.rpt",
    ));
    assert!(big_cells.pages.iter().all(|p| p.links.is_empty()));
    let sports = structure(&render_pdf(
        "tests/fixtures/reports/worrall/SportsTeams.rpt",
    ));
    assert!(sports.pages.iter().all(|p| p.links.is_empty()));
}
