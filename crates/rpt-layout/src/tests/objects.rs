use super::*;

#[test]
fn running_total_global_accumulates_across_printed_rows() {
    use rpt_model::{FieldDef, FieldKindData, FieldObject, FieldRefKind, Formula, FormulaField};

    // A detail band with a field bound to `{@RunTotal}`, where the formula is a Global running sum:
    //   Global NumberVar t; t := t + {t.amt}; t
    // Across three printed rows (amounts 10, 20, 5) the field must show 10, 30, 35 — proving the
    // Global variable persists across the print pass.
    let mut field = FieldObject::default();
    field.data_source = "@RunTotal".into();
    field.ref_kind = FieldRefKind::Formula;
    field.value_type = FieldValueType::Number;
    let mut obj = ReportObject::default();
    obj.name = "Total".into();
    obj.bounds = Rect {
        left: Twips(100),
        top: Twips(0),
        width: Twips(3000),
        height: Twips(240),
    };
    obj.kind = ReportObjectKind::Field(Box::new(field));

    let mut report = Report::default();
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(
        AreaSectionKind::Detail,
        vec![section(AreaSectionKind::Detail, "Details", 300, vec![obj])],
    )];
    let mut run_total = FieldDef::default();
    run_total.name = "RunTotal".into();
    run_total.kind = FieldKindData::Formula(FormulaField {
        text: Formula("Global NumberVar t; t := t + {t.amt}; t".into()),
        ..FormulaField::default()
    });
    report.data_definition.field_definitions = vec![run_total];

    let saved = saved_data(
        &[("t.amt", FieldValueType::Number)],
        &[&["10"], &["20"], &["5"]],
    );
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let totals: Vec<&str> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        totals,
        vec![" 10.00", " 30.00", " 35.00"],
        "Global running total accumulates in print order"
    );
}

/// A formula field object leaves its own `value_type` as `Unknown` (the type lives on the formula
/// *definition*, not the placed object). The layout engine must resolve that effective value type
/// before picking the display format, so the field honours its stored **currency** format leaf
/// (symbol + 2 decimals) rather than falling through to bare number formatting.
#[test]
fn formula_field_honours_stored_currency_format() {
    use rpt_model::{
        CommonFieldFormat, CurrencySymbolFormat, FieldDef, FieldFormat, FieldKindData, FieldObject,
        FieldRefKind, Formula, FormulaField, NumericFieldFormat,
    };

    // Field object bound to `{@Amt}`; its own `value_type` stays `Unknown`, as `rpt-reader` decodes it
    // for formula objects — the effective type comes from the formula definition. The `data_source` is
    // brace-wrapped exactly as `rpt-reader` decodes it (the sigil resolution keys off the leading `{`).
    let mut field = FieldObject::default();
    field.data_source = "{@Amt}".into();
    field.ref_kind = FieldRefKind::Formula;
    field.value_type = FieldValueType::Unknown;
    // An explicit (non-system-default) currency leaf: a `$` symbol and 2 decimal places. A field
    // stores two numeric slots and a Currency-valued field is formatted by the currency one.
    field.format = Some(FieldFormat {
        common: CommonFieldFormat {
            use_system_defaults: false,
            ..Default::default()
        },
        currency_numeric: NumericFieldFormat {
            decimal_places: 2,
            currency_symbol: CurrencySymbolFormat::FixedSymbol,
            currency_symbol_text: "$".into(),
            ..Default::default()
        },
        ..Default::default()
    });
    let mut obj = ReportObject::default();
    obj.name = "Amt".into();
    obj.bounds = Rect {
        left: Twips(100),
        top: Twips(0),
        width: Twips(3000),
        height: Twips(240),
    };
    obj.kind = ReportObjectKind::Field(Box::new(field));

    let mut report = Report::default();
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(
        AreaSectionKind::Detail,
        vec![section(AreaSectionKind::Detail, "Details", 300, vec![obj])],
    )];
    // The formula definition carries the value type (Currency); the object above does not.
    let mut amt = FieldDef::default();
    amt.name = "Amt".into();
    amt.value_type = FieldValueType::Currency;
    amt.kind = FieldKindData::Formula(FormulaField {
        text: Formula("100.5".into()),
        ..FormulaField::default()
    });
    report.data_definition.field_definitions = vec![amt];

    let saved = saved_data(&[("t.x", FieldValueType::Number)], &[&["1"]]);
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let texts: Vec<&str> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    // With the effective type resolved to Currency, the stored `$`/2-decimal leaf applies; without
    // it the field would render as a bare "100.50".
    assert_eq!(texts, vec!["$100.50"]);
}

/// A `{#name}` field in a detail band shows the running total accumulated up to and including the
/// current record, resetting on each group change. Grouped by region, a Sum running
/// total that resets on group change shows each group's partial sums in print order.
#[test]
fn per_record_running_total_accumulates_and_resets_on_group() {
    use rpt_model::{
        FieldDef, FieldKindData, FieldObject, FieldRefKind, Group, ResetConditionType,
        RunningTotalField, SortDirection, SummaryOperation,
    };

    // Detail band with a field bound to the running total {#RT}.
    let mut field = FieldObject::default();
    field.data_source = "#RT".into();
    field.ref_kind = FieldRefKind::RunningTotal;
    field.value_type = FieldValueType::Number;
    let mut obj = ReportObject::default();
    obj.name = "RT".into();
    obj.bounds = Rect {
        left: Twips(100),
        top: Twips(0),
        width: Twips(3000),
        height: Twips(240),
    };
    obj.kind = ReportObjectKind::Field(Box::new(field));

    let mut report = Report::default();
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(
        AreaSectionKind::Detail,
        vec![section(AreaSectionKind::Detail, "Details", 300, vec![obj])],
    )];
    // Group by region; running total RT = Sum(amt), reset on each group change.
    let mut g = Group::default();
    g.condition_field = "t.region".into();
    g.sort.direction = SortDirection::AscendingOrder;
    report.data_definition.groups = vec![g];
    let rt = RunningTotalField {
        operation: SummaryOperation::Sum,
        summarized_field: "t.amt".into(),
        reset: ResetConditionType::OnChangeOfGroup,
        ..Default::default()
    };
    let mut rt_def = FieldDef::default();
    rt_def.name = "RT".into();
    rt_def.kind = FieldKindData::RunningTotal(rt);
    report.data_definition.field_definitions = vec![rt_def];

    let saved = saved_data(
        &[
            ("t.region", FieldValueType::String),
            ("t.amt", FieldValueType::Number),
        ],
        &[
            &["West", "10"],
            &["East", "5"],
            &["West", "20"],
            &["East", "15"],
        ],
    );
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let totals: Vec<&str> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    // Groups ascending: East [5,15] then West [10,20]. The running sum resets on each group change:
    // East → 5, 20; West → 10, 30.
    assert_eq!(totals, vec![" 5.00", " 20.00", " 10.00", " 30.00"]);
}

/// A `WhileReadingRecords` Global accumulator fires in **read order**, not print order:
/// with a record sort that reorders the rows, the value each printed record shows is the one it got
/// when read, so the printed sequence follows the source order, not the sorted order.
#[test]
fn while_reading_formula_accumulates_in_read_order_not_print_order() {
    use rpt_model::{
        FieldDef, FieldKindData, FieldObject, FieldRefKind, Formula, FormulaField, Sort,
        SortDirection,
    };

    // Detail field bound to {@Accum}, a Global running sum over {t.n} (references a field only →
    // classified WhileReadingRecords, so it is pre-evaluated in read order).
    let mut field = FieldObject::default();
    field.data_source = "@Accum".into();
    field.ref_kind = FieldRefKind::Formula;
    field.value_type = FieldValueType::Number;
    let mut obj = ReportObject::default();
    obj.name = "A".into();
    obj.bounds = Rect {
        left: Twips(100),
        top: Twips(0),
        width: Twips(3000),
        height: Twips(240),
    };
    obj.kind = ReportObjectKind::Field(Box::new(field));

    let mut report = Report::default();
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(
        AreaSectionKind::Detail,
        vec![section(AreaSectionKind::Detail, "Details", 300, vec![obj])],
    )];
    // Sort records ascending on t.n so read order (3,1,2) differs from print order (1,2,3).
    let mut s = Sort::default();
    s.field = "t.n".into();
    s.direction = SortDirection::AscendingOrder;
    report.data_definition.record_sorts = vec![s];
    let mut accum = FieldDef::default();
    accum.name = "Accum".into();
    accum.kind = FieldKindData::Formula(FormulaField {
        text: Formula("Global NumberVar n; n := n + {t.n}; n".into()),
        ..FormulaField::default()
    });
    report.data_definition.field_definitions = vec![accum];

    let saved = saved_data(
        &[("t.n", FieldValueType::Number)],
        &[&["3"], &["1"], &["2"]],
    );
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let vals: Vec<&str> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    // Read order 3,1,2 → running sums 3,4,6 recorded per record. Printed in sorted order 1,2,3, each
    // record shows its read-order value: n=1→4, n=2→6, n=3→3.
    assert_eq!(vals, vec![" 4.00", " 6.00", " 3.00"]);
}

#[test]
fn conditional_suppress_and_font_color() {
    use rpt_model::Color;

    // A field suppressed by a per-row formula, and one whose font color is set by a formula.
    let mut hide = text_object("Hide", "SECRET", 0);
    // The suppress condition is stored under its reserved Crystal name, `Object_Visibility`.
    hide.format.condition_formulas = vec![("Object_Visibility".into(), "{t.x} > 5".into())];
    let mut red = text_object("Red", "SHOWN", 0);
    red.bounds.top = Twips(300);
    if let ReportObjectKind::Text(t) = &mut red.kind {
        // The font-color condition is stored under its reserved Crystal name, `Font_Color`.
        t.font_color.condition_formulas = vec![("Font_Color".into(), "Color(255, 0, 0)".into())];
    }

    let mut report = Report::default();
    report.report_definition.areas = vec![area(
        AreaSectionKind::Detail,
        vec![section(
            AreaSectionKind::Detail,
            "Details",
            600,
            vec![hide, red],
        )],
    )];
    let saved = saved_data(&[("t.x", FieldValueType::Number)], &[&["10"]]);
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let texts: Vec<(String, Color)> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some((t.text.clone(), t.color)),
            _ => None,
        })
        .collect();
    // {t.x}=10 > 5 → the field is conditionally suppressed.
    assert!(
        !texts.iter().any(|(s, _)| s == "SECRET"),
        "conditionally suppressed object must be hidden: {texts:?}"
    );
    // The other field's color comes from Color(255,0,0) = red.
    let shown = texts
        .iter()
        .find(|(s, _)| s == "SHOWN")
        .expect("SHOWN present");
    assert_eq!(
        shown.1,
        Color {
            a: 255,
            r: 255,
            g: 0,
            b: 0
        },
        "conditional font Color applied"
    );
}

#[test]
fn conditional_font_color_varies_per_record() {
    use rpt_model::Color;

    const RED: Color = Color {
        a: 255,
        r: 255,
        g: 0,
        b: 0,
    };
    const BLACK: Color = Color {
        a: 255,
        r: 0,
        g: 0,
        b: 0,
    };
    // The static color is a third color neither branch returns, so an implementation that ignored
    // the condition and drew the stored color would fail as loudly as one that pinned a branch.
    const BLUE: Color = Color {
        a: 255,
        r: 0,
        g: 0,
        b: 255,
    };

    // One field, one condition, three rows straddling the threshold: the condition is per-record,
    // so the SAME object must draw red, black and red again down the band.
    let mut amount = db_field_object("Amount", "{t.amt}", 0);
    if let ReportObjectKind::Field(f) = &mut amount.kind {
        f.value_type = FieldValueType::Number;
        f.font_color.color = BLUE;
        f.font_color.condition_formulas = vec![(
            "Font_Color".into(),
            "If {t.amt} < 1000 Then crRed Else crBlack".into(),
        )];
    }

    let mut report = Report::default();
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(
        AreaSectionKind::Detail,
        vec![section(
            AreaSectionKind::Detail,
            "Details",
            300,
            vec![amount],
        )],
    )];

    let saved = saved_data(
        &[("t.amt", FieldValueType::Number)],
        &[&["500"], &["5000"], &["12"]],
    );
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let drawn: Vec<(String, Color)> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some((t.text.trim().to_string(), t.color)),
            _ => None,
        })
        .collect();

    let colors: Vec<Color> = drawn.iter().map(|(_, c)| *c).collect();
    assert_eq!(
        colors,
        vec![RED, BLACK, RED],
        "per-record colors: {drawn:?}"
    );
    assert!(
        !colors.contains(&BLUE),
        "the condition replaces the stored color, it does not fall back to it: {drawn:?}"
    );
    // The row values themselves, so a color sequence that happened to line up with the wrong rows
    // still fails.
    let values: Vec<&str> = drawn.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(values, vec!["500.00", "5,000.00", "12.00"], "{drawn:?}");
}

#[test]
fn conditional_section_background_color() {
    use rpt_model::Color;

    // Two detail rows; the section's own BackgroundColor condition tints the row whose field is 1
    // (RGB(255,220,220)) and leaves the other white — the section-level conditional-format path.
    let mut detail = section(
        AreaSectionKind::Detail,
        "Details",
        300,
        vec![db_field_object("Cell", "t.x", 0)],
    );
    detail.condition_formulas = vec![(
        "Section_Back_Color".into(),
        "if {t.x} = 1 then RGB(255, 220, 220) else crWhite".into(),
    )];

    let mut report = Report::default();
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(AreaSectionKind::Detail, vec![detail])];

    let saved = saved_data(&[("t.x", FieldValueType::Number)], &[&["1"], &["2"]]);
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let fills: Vec<Color> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Rect(r) => r.fill.as_ref().map(rpt_pages::Fill::representative_color),
            _ => None,
        })
        .collect();
    let tint = Color {
        a: 255,
        r: 255,
        g: 220,
        b: 220,
    };
    let white = Color {
        a: 255,
        r: 255,
        g: 255,
        b: 255,
    };
    // The first row resolves to the tint, the second to white (crWhite).
    assert!(
        fills.contains(&tint),
        "under-performer section tint must be emitted: {fills:?}"
    );
    assert!(
        fills.contains(&white),
        "non-tinted section resolves to crWhite: {fills:?}"
    );
}

/// A raw SQL Command table emits a "bound to <DB>" diagnostic naming the driver.
#[test]
fn command_table_emits_bound_diagnostic() {
    use rpt_model::Table;
    use rpt_pages::DiagnosticKind;

    let mut report = tiny_report(15840);
    let mut t = Table::default();
    t.alias = "Cmd".into();
    t.command_text = Some("SELECT 1 FROM dual".into());
    t.connection
        .attributes
        .push(("Database_DLL".into(), "crdb_odbc.dll".into()));
    report.database.tables.push(t);

    let saved = saved_data(&[("t.x", FieldValueType::Number)], &[]);
    let src = SavedDataSource::new(&saved);
    let ds = build_dataset(&src, &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let d = doc
        .diagnostics
        .iter()
        .find(|d| d.kind == DiagnosticKind::Other)
        .expect("command-bound diagnostic present");
    // One aggregated diagnostic (no per-table source): it names the table and the driver, and
    // makes clear the report renders with live data only against that specific database.
    assert!(d.message.contains("Cmd"), "names the table: {}", d.message);
    assert!(
        d.message.contains("crdb_odbc.dll"),
        "names driver: {}",
        d.message
    );
    assert!(
        d.message.contains("only against that database"),
        "{}",
        d.message
    );
}

/// A line object stores its stroke style and color in the border record (the `0xec` leaf); only the
/// thickness lives on the shape. The renderer must read the border to emit a visible stroke.
#[test]
fn line_stroke_read_from_border() {
    let mut o = ReportObject::default();
    o.name = "Divider".into();
    o.bounds = Rect {
        left: Twips(0),
        top: Twips(50),
        width: Twips(3000),
        height: Twips(0),
    };
    let mut ls = LineShape::default();
    ls.shape.line_thickness = Twips(10); // thin hairline; style/color come from the border
    o.kind = ReportObjectKind::Line(ls);
    o.border.top = LineStyle::SingleLine;
    let color = Color {
        a: 255,
        r: 0x6b,
        g: 0x76,
        b: 0x83,
    };
    o.border.border_color = Some(color);

    let mut report = tiny_report(15840);
    report.report_definition.areas[1].sections[0]
        .objects
        .push(o);
    let doc = rendered(&report, &numeric_rows(1));
    let lines: Vec<&rpt_pages::LineOp> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Line(l) => Some(l),
            _ => None,
        })
        .collect();
    assert_eq!(lines.len(), 1, "the line must emit one stroke: {lines:?}");
    assert_eq!(lines[0].stroke.color, color, "color comes from the border");
    assert_eq!(lines[0].stroke.width, Twips(10), "thickness from the shape");
}

/// A picture's raster is drawn into its object box, letterboxed to the image's own aspect ratio.
/// The box *is* the authored scaled size: the engine derives a picture's scale factors at load from
/// the placed box against the image's natural extent, so there is no second size to honour.
#[test]
fn picture_drawn_into_its_object_box() {
    let mut o = ReportObject::default();
    o.name = "Logo".into();
    o.bounds = Rect {
        left: Twips(120),
        top: Twips(60),
        width: Twips(2000),
        height: Twips(1000),
    };
    let mut p = rpt_model::PictureObject::default();
    // A PNG signature so the format sniffs as a browser-renderable raster.
    p.data = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    o.kind = ReportObjectKind::Picture(p);

    let mut report = tiny_report(15840);
    report.report_definition.areas[1].sections[0].objects = vec![o];
    let doc = rendered(&report, &numeric_rows(1));
    let img = doc.pages[0]
        .ops
        .iter()
        .find_map(|op| match op {
            DrawOp::Image(i) => Some(i),
            _ => None,
        })
        .expect("the picture image op");
    assert_eq!(img.bounds.width, Twips(2000), "width = the object box's");
    assert_eq!(img.bounds.height, Twips(1000), "height = the object box's");
    // Placed at the box top-left (the printable-relative box left/top, below the page header).
    assert_eq!(img.bounds.left, Twips(120), "placed at the box left");
    assert_eq!(
        img.bounds.top,
        Twips(360),
        "placed at the box top (300 header + 60)"
    );
}

#[test]
fn extended_object_conditional_formulas_override_display_font_and_alignment() {
    let mut o = ReportObject::default();
    o.name = "DynField".into();
    o.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(3000),
        height: Twips(300),
    };
    o.format.condition_formulas = vec![
        ("Display_String".into(), r#""OVERRIDDEN""#.into()),
        ("Horizontal_Alignment".into(), "3".into()), // RightAlign
    ];
    o.kind = ReportObjectKind::Field(Box::new(FieldObject {
        data_source: "{t.n}".into(),
        ref_kind: FieldRefKind::DatabaseField,
        font_color: rpt_model::FontColor {
            font: rpt_model::Font {
                name: "Arial".into(),
                size_pt: 9.0,
                weight: 400,
                ..Default::default()
            },
            condition_formulas: vec![
                ("Font_Name".into(), r#""Georgia""#.into()),
                ("Font_Size".into(), "14".into()),
                ("Font_Style".into(), "3".into()), // Bold + Italic
            ],
            ..Default::default()
        },
        ..Default::default()
    }));

    let mut report = tiny_report(15840);
    report.report_definition.areas[1].sections[0].objects = vec![o];
    let doc = rendered(&report, &numeric_rows(1));
    let run = doc.pages[0]
        .ops
        .iter()
        .find_map(|op| match op {
            DrawOp::Text(t) if t.text == "OVERRIDDEN" => Some(t),
            _ => None,
        })
        .expect("Display_String override run");
    assert_eq!(run.font.family, "Georgia");
    assert!((run.font.size_pt - 14.0).abs() < 0.01);
    assert!(run.font.bold && run.font.italic);
    assert_eq!(run.align, rpt_pages::TextAlign::Right);
}

#[test]
fn conditional_enable_can_grow_grows_band_height() {
    let mut o = ReportObject::default();
    o.name = "GrowField".into();
    o.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(1200),
        height: Twips(240),
    };
    o.format.can_grow = false;
    o.format.condition_formulas = vec![("Enable_Can_Grow".into(), "true".into())];
    o.kind = ReportObjectKind::Text(rpt_model::TextObject {
        display:
            "This long sentence should wrap across multiple lines when Enable_Can_Grow is true"
                .into(),
        font_color: rpt_model::FontColor {
            font: rpt_model::Font {
                name: "Arial".into(),
                size_pt: 10.0,
                weight: 400,
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    });

    let mut report = tiny_report(15840);
    let mut second = ReportObject::default();
    second.name = "Follower".into();
    second.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(2000),
        height: Twips(240),
    };
    second.kind = ReportObjectKind::Text(rpt_model::TextObject {
        display: "AFTER".into(),
        ..Default::default()
    });
    report.report_definition.areas[1].sections = vec![
        section(AreaSectionKind::Detail, "Detail1", 300, vec![o]),
        section(AreaSectionKind::Detail, "Detail2", 300, vec![second]),
    ];

    let doc = rendered(&report, &numeric_rows(1));
    let wrapped_count = doc.pages[0]
        .ops
        .iter()
        .filter(|op| matches!(op, DrawOp::Text(t) if t.text != "AFTER"))
        .count();
    assert!(
        wrapped_count > 1,
        "expected wrapped lines, got {wrapped_count}"
    );
    let follower_y = doc.pages[0]
        .ops
        .iter()
        .find_map(|op| match op {
            DrawOp::Text(t) if t.text == "AFTER" => Some(t.bounds.top.0),
            _ => None,
        })
        .expect("follower text");
    // Detail1 starts at y=300 (below the 300-twip PageHeader) with base height 300, so without
    // band growth Detail2's AFTER would sit at y=600.
    assert!(
        follower_y > 600,
        "expected Detail1 to grow beyond 300 twips, follower_y={follower_y}"
    );
}

#[test]
fn html_and_rtf_text_interpretation_render_styled_paragraphs() {
    let make_field = |name: &str, col: &str, tf: rpt_model::TextFormat| {
        let mut o = ReportObject::default();
        o.name = name.into();
        o.bounds = Rect {
            left: Twips(0),
            top: Twips(0),
            width: Twips(5000),
            height: Twips(300),
        };
        o.format.can_grow = true;
        o.kind = ReportObjectKind::Field(Box::new(FieldObject {
            data_source: format!("{{{col}}}"),
            ref_kind: FieldRefKind::DatabaseField,
            font_color: rpt_model::FontColor {
                font: rpt_model::Font {
                    name: "Arial".into(),
                    size_pt: 10.0,
                    weight: 400,
                    ..Default::default()
                },
                ..Default::default()
            },
            format: Some(rpt_model::FieldFormat {
                string: rpt_model::StringFieldFormat {
                    text_format: tf,
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        }));
        o
    };

    let mut report = tiny_report(15840);
    report.report_definition.areas[1].sections[0].objects = vec![
        make_field("HtmlField", "t.html", rpt_model::TextFormat::HTMLText),
        make_field("RtfField", "t.rtf", rpt_model::TextFormat::RTFText),
    ];
    let saved = rpt_model::SavedData {
        columns: vec![
            rpt_model::SavedColumn {
                name: "t.html".into(),
                value_type: FieldValueType::String,
            },
            rpt_model::SavedColumn {
                name: "t.rtf".into(),
                value_type: FieldValueType::String,
            },
        ],
        rows: vec![vec![
            Some(r#"<p align="center"><b>Bold &amp; Clean</b></p><p>Line 2</p>"#.into()),
            Some(r#"{\rtf1\ansi\qc\i\fs24 Italic RTF\par\pard\ql Second}"#.into()),
        ]],
        ..Default::default()
    };
    let doc = rendered(&report, &saved);
    let runs: Vec<(&str, bool, bool, f32, rpt_pages::TextAlign)> = doc.pages[0]
        .ops
        .iter()
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some((
                t.text.as_str(),
                t.font.bold,
                t.font.italic,
                t.font.size_pt,
                t.align,
            )),
            _ => None,
        })
        .collect();
    assert!(
        runs.iter()
            .any(|&(s, b, _, _, a)| s == "Bold & Clean" && b && a == rpt_pages::TextAlign::Center),
        "HTML centered bold run missing: {runs:?}"
    );
    assert!(
        runs.iter().any(|&(s, _, _, _, _)| s == "Line 2"),
        "HTML second paragraph missing: {runs:?}"
    );
    assert!(
        runs.iter().any(|&(s, _, it, sz, a)| {
            s == "Italic RTF" && it && (sz - 12.0).abs() < 0.01 && a == rpt_pages::TextAlign::Center
        }),
        "RTF centered italic 12pt run missing: {runs:?}"
    );
    assert!(
        runs.iter().any(|&(s, _, _, _, _)| s == "Second"),
        "RTF second paragraph missing: {runs:?}"
    );
}

#[test]
fn group_footers_pair_to_header_levels_by_name_not_position() {
    // Header levels (outermost first): region → level 0, order_date → level 1.
    let header_keys = ["nameHeader".to_string(), "orderdateHeader".to_string()]
        .iter()
        .map(|n| crate::group_area_key(n, "Header"))
        .collect::<Vec<_>>();

    // Footers are stored OUTERMOST-first.
    let secs = [
        footer_section("nameFooter"),
        footer_section("orderdateFooter"),
    ];
    let footer_entries = vec![
        (
            crate::group_area_key("nameFooter", "Footer"),
            vec![&secs[0]],
        ),
        (
            crate::group_area_key("orderdateFooter", "Footer"),
            vec![&secs[1]],
        ),
    ];
    let ordered = crate::order_group_footers(&header_keys, footer_entries);
    assert_eq!(ordered[0][0].name, "nameFooter", "level 0 = region footer");
    assert_eq!(
        ordered[1][0].name, "orderdateFooter",
        "level 1 = month footer"
    );
}

#[test]
fn group_footers_pair_across_digit_suffixes_regardless_of_order() {
    // Header levels 0..2 sharing a prefix, disambiguated only by digit suffix.
    let header_keys = ["nameHeader", "nameHeader1", "nameHeader2"]
        .iter()
        .map(|n| crate::group_area_key(n, "Header"))
        .collect::<Vec<_>>();

    // Footers stored INNERMOST-first (the canonical designer order).
    let secs = [
        footer_section("nameFooter2"),
        footer_section("nameFooter1"),
        footer_section("nameFooter"),
    ];
    let footer_entries = vec![
        (
            crate::group_area_key("nameFooter2", "Footer"),
            vec![&secs[0]],
        ),
        (
            crate::group_area_key("nameFooter1", "Footer"),
            vec![&secs[1]],
        ),
        (
            crate::group_area_key("nameFooter", "Footer"),
            vec![&secs[2]],
        ),
    ];
    let ordered = crate::order_group_footers(&header_keys, footer_entries);
    assert_eq!(ordered[0][0].name, "nameFooter");
    assert_eq!(ordered[1][0].name, "nameFooter1");
    assert_eq!(ordered[2][0].name, "nameFooter2");
}

#[test]
fn group_footers_fall_back_to_reverse_when_names_do_not_pair() {
    // Two headers but a footer whose key matches neither: fall back to innermost-first reverse.
    let header_keys = ["aHeader", "bHeader"]
        .iter()
        .map(|n| crate::group_area_key(n, "Header"))
        .collect::<Vec<_>>();
    let secs = [footer_section("xFooter"), footer_section("yFooter")];
    let footer_entries = vec![
        (crate::group_area_key("xFooter", "Footer"), vec![&secs[0]]),
        (crate::group_area_key("yFooter", "Footer"), vec![&secs[1]]),
    ];
    let ordered = crate::order_group_footers(&header_keys, footer_entries);
    // Reversed input order.
    assert_eq!(ordered[0][0].name, "yFooter");
    assert_eq!(ordered[1][0].name, "xFooter");
}

#[test]
fn hyperlinks_resolve_external_uris_across_kinds_and_skip_non_external() {
    use rpt_model::{Hyperlink, HyperlinkType, PictureObject};

    fn link_obj(name: &str, top: i32, kind: HyperlinkType, text: &str) -> ReportObject {
        let mut o = text_object(name, name, top);
        o.format.hyperlink = Some(Hyperlink {
            text: text.into(),
            kind,
        });
        o
    }

    let mut pic = ReportObject::default();
    pic.name = "Logo".into();
    pic.bounds = Rect {
        left: Twips(120),
        top: Twips(2000),
        width: Twips(1800),
        height: Twips(600),
    };
    let mut p = PictureObject::default();
    p.data = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    pic.kind = ReportObjectKind::Picture(p);
    pic.format.hyperlink = Some(Hyperlink {
        text: " https://corp.example ".into(),
        kind: HyperlinkType::Website,
    });
    pic.format.tooltip_text = Some("Corp logo".into());

    let mut email_prefixed = link_obj(
        "MailPre",
        200,
        HyperlinkType::AnEMailAddress,
        "MAILTO:ops@example.com",
    );
    email_prefixed.format.tooltip_text = Some("  ".into());
    let email_bare = link_obj(
        "MailBare",
        400,
        HyperlinkType::AnEMailAddress,
        "help@example.com",
    );
    let html_url = link_obj("HtmlUrl", 600, HyperlinkType::Html, "https://docs.example");
    let html_file = link_obj(
        "HtmlFile",
        800,
        HyperlinkType::Html,
        "Introduction to Crystal Reports  Lesson 1.html",
    );
    let empty_web = link_obj("EmptyWeb", 1000, HyperlinkType::Website, "   ");
    let drill = link_obj("Drill", 1200, HyperlinkType::ReportPartDrilldown, "Part1");
    let mut suppressed = link_obj(
        "Hidden",
        1400,
        HyperlinkType::Website,
        "https://hidden.example",
    );
    suppressed.format.suppress.value = true;

    let mut field_url = db_field_object("UrlField", "t.url", 1600);
    field_url.format.hyperlink = Some(Hyperlink {
        text: String::new(),
        kind: HyperlinkType::CurrentWebsiteField,
    });
    let mut field_mail = db_field_object("MailField", "t.mail", 1800);
    field_mail.format.hyperlink = Some(Hyperlink {
        text: String::new(),
        kind: HyperlinkType::CurrentWebsiteField,
    });

    let mut report = tiny_report(15840);
    report.report_definition.areas[1].sections[0].height = Twips(3000);
    report.report_definition.areas[1].sections[0].objects = vec![
        pic,
        email_prefixed,
        email_bare,
        html_url,
        html_file,
        empty_web,
        drill,
        suppressed,
        field_url,
        field_mail,
    ];
    let saved = saved_data(
        &[
            ("t.url", FieldValueType::String),
            ("t.mail", FieldValueType::String),
        ],
        &[&["https://field.example/path", "user@field.example"]],
    );
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let links = &doc.pages[0].links;
    let uris: Vec<&str> = links.iter().map(|l| l.uri.as_str()).collect();
    assert_eq!(
        uris,
        vec![
            "https://corp.example",
            "MAILTO:ops@example.com",
            "mailto:help@example.com",
            "https://docs.example",
            "https://field.example/path",
            "mailto:user@field.example",
        ]
    );
    assert_eq!(links[0].alt_text.as_deref(), Some("Corp logo"));
    assert_eq!(
        links[0].source.as_ref().map(|s| s.kind),
        Some(rpt_pages::ObjectKind::Image)
    );
    assert_eq!(
        links[1].alt_text, None,
        "whitespace tooltip normalized to None"
    );
    assert_eq!(links[0].bounds.top, Twips(2300), "300 header + 2000 top");
}

#[test]
fn can_grow_hyperlink_text_and_subreport_links_use_expected_bounds() {
    use rpt_model::{Hyperlink, HyperlinkType, Subreport, SubreportObject};

    // Subreport carrying a can-grow multiline hyperlink text object.
    let mut link_txt = text_object("Multi", "WordOne WordTwo WordThree WordFour", 50);
    link_txt.bounds.width = Twips(900);
    link_txt.bounds.height = Twips(200);
    link_txt.format.can_grow = true;
    link_txt.format.hyperlink = Some(Hyperlink {
        text: "https://sub.example".into(),
        kind: HyperlinkType::Website,
    });

    let mut nested = Report::default();
    nested.report_definition.areas = vec![area(
        AreaSectionKind::ReportHeader,
        vec![section(
            AreaSectionKind::ReportHeader,
            "SubRH",
            400,
            vec![link_txt],
        )],
    )];

    let mut sub_obj = ReportObject::default();
    sub_obj.name = "SubObj".into();
    sub_obj.bounds = Rect {
        left: Twips(1000),
        top: Twips(500),
        width: Twips(3000),
        height: Twips(1200),
    };
    sub_obj.kind = ReportObjectKind::Subreport(SubreportObject {
        subreport_name: "Sub".into(),
        ..Default::default()
    });

    let mut main = Report::default();
    main.report_definition.areas = vec![area(
        AreaSectionKind::ReportHeader,
        vec![section(
            AreaSectionKind::ReportHeader,
            "MainRH",
            2000,
            vec![sub_obj],
        )],
    )];
    main.subreports = vec![Subreport {
        name: "Sub".into(),
        report: Box::new(nested),
        ..Default::default()
    }];

    let empty = SavedData::default();
    let ds = build_dataset(&SavedDataSource::new(&empty), &main.data_definition);
    let formulas = rpt_data::compile_formulas(&main.data_definition);
    let doc = layout(&main, &ds, &formulas);

    assert_eq!(doc.pages[0].links.len(), 1);
    let link = &doc.pages[0].links[0];
    assert_eq!(link.uri, "https://sub.example");
    assert_eq!(link.bounds.left, Twips(1100));
    assert_eq!(link.bounds.top, Twips(550));
    assert!(
        link.bounds.height.0 > 200,
        "can-grow wrapped lines expand clickable height: {:?}",
        link.bounds
    );
}

#[test]
fn convert_null_field_to_default_applies_in_conditional_formulas() {
    let mut amt = rpt_model::FieldDef::default();
    amt.name = "t.n".into();
    amt.value_type = FieldValueType::Number;

    let mut o = ReportObject::default();
    o.name = "NullCond".into();
    o.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(2000),
        height: Twips(240),
    };
    o.format.condition_formulas = vec![(
        "Display_String".into(),
        r#"If {t.n} = 0 Then "ZERO" Else "OTHER""#.into(),
    )];
    o.kind = ReportObjectKind::Text(rpt_model::TextObject {
        text: "FALLBACK".into(),
        ..Default::default()
    });

    let mut report = tiny_report(15840);
    report.data_definition.field_definitions = vec![amt];
    report.report_definition.areas[1].sections[0].objects = vec![o];

    let saved = saved_data(&[("t.n", FieldValueType::Number)], &[&[""]]);
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);

    // Without convert_null_fields, `{t.n} = 0` yields Bool(false), so `Display_String` takes the Else branch ("OTHER").
    let off_formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc_off = layout(&report, &ds, &off_formulas);
    assert!(doc_off.pages[0]
        .ops
        .iter()
        .any(|op| matches!(op, DrawOp::Text(t) if t.text == "OTHER")));

    // With convert_null_fields = true, `{t.n}` defaults to 0, so `Display_String` yields "ZERO".
    let on_formulas =
        rpt_data::compile_formulas(&report.data_definition).with_convert_null_fields(true);
    let doc_on = layout(&report, &ds, &on_formulas);
    assert!(doc_on.pages[0]
        .ops
        .iter()
        .any(|op| matches!(op, DrawOp::Text(t) if t.text == "ZERO")));
}

#[test]
fn suppress_if_duplicated_suppresses_consecutive_detail_repeats_until_group_or_page_break() {
    use rpt_model::{FieldFormat, Group, SortDirection};

    let mut f = FieldObject::default();
    f.data_source = "{t.cat}".into();
    f.ref_kind = FieldRefKind::DatabaseField;
    f.value_type = FieldValueType::String;
    let mut ff = FieldFormat::default();
    ff.common.suppress_if_duplicated = true;
    f.format = Some(ff);

    let mut cat_obj = ReportObject::default();
    cat_obj.name = "CatField".into();
    cat_obj.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(2000),
        height: Twips(240),
    };
    cat_obj.kind = ReportObjectKind::Field(Box::new(f));

    let item_obj = db_field_object("ItemField", "t.item", 2200);

    let mut report = Report::default();
    report.print_options.content_width = Twips(12240);
    // Body height 900 fits 3 detail bands (300 each): 4th row lands on page 2.
    report.print_options.content_height = Twips(900);
    report.data_definition.groups = vec![Group {
        condition_field: "t.grp".into(),
        sort: rpt_model::Sort {
            direction: SortDirection::AscendingOrder,
            ..Default::default()
        },
        ..Default::default()
    }];
    report.report_definition.areas = vec![
        area(
            AreaSectionKind::GroupHeader,
            vec![section(AreaSectionKind::GroupHeader, "GH", 0, vec![])],
        ),
        area(
            AreaSectionKind::Detail,
            vec![section(
                AreaSectionKind::Detail,
                "Details",
                300,
                vec![cat_obj, item_obj],
            )],
        ),
    ];

    let saved = saved_data(
        &[
            ("t.grp", FieldValueType::String),
            ("t.cat", FieldValueType::String),
            ("t.item", FieldValueType::String),
        ],
        &[
            &["G1", "Fruit", "Apple"],
            &["G1", "Fruit", "Banana"], // duplicate on same page & group -> suppressed
            &["G1", "Veg", "Carrot"],
            &["G1", "Veg", "Daikon"],   // page break -> re-emitted on page 2
            &["G2", "Veg", "Eggplant"], // group boundary -> re-emitted in G2
            &["G2", "Veg", "Fennel"],   // duplicate in G2 -> suppressed
        ],
    );
    let doc = rendered(&report, &saved);

    let texts_on = |p: usize| -> Vec<String> {
        doc.pages[p]
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        texts_on(0),
        vec!["Fruit", "Apple", "Banana", "Veg", "Carrot"]
    );
    assert_eq!(
        texts_on(1),
        vec!["Veg", "Daikon", "Veg", "Eggplant", "Fennel"]
    );
}
