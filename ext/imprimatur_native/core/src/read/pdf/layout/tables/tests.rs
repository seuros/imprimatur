use crate::doc::{Document, Table};
use crate::read::content::{Block, Content};
use crate::read::pdf::content::{Glyph, PageText, Rule};
use crate::read::pdf::layout::{lines, pages};
use crate::read::{Limits, content, markdown};
use crate::test_support::page_pdf;

fn draw_words(words: &[(&str, f64, f64, f64)], rules: Vec<Rule>) -> PageText {
    let mut page = PageText { size: (612.0, 792.0), rules, ..PageText::default() };
    for &(text, mut x, y, size) in words {
        let advance = size * 0.55;
        for ch in text.chars() {
            if ch != ' ' {
                let start = u32::try_from(page.text.len()).unwrap_or(u32::MAX);
                page.text.push(ch);
                let end = u32::try_from(page.text.len()).unwrap_or(u32::MAX);
                page.glyphs.push(Glyph {
                    x,
                    y,
                    width: advance * 0.9,
                    size,
                    turns: 0,
                    bold: false,
                    text: start..end,
                });
            }
            x += advance;
        }
    }
    page
}

fn table_rows(content: &Content) -> Vec<Vec<Vec<(u32, String)>>> {
    let Content::Pdf(pages) = content else { panic!("expected PDF") };
    pages
        .iter()
        .flat_map(|page| &page.blocks)
        .filter_map(|placed| match &placed.block {
            Block::Table(grid) => Some(
                grid.rows()
                    .map(|row| {
                        row.iter().map(|cell| (cell.column, grid.text(cell).to_owned())).collect()
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

#[test]
fn recovers_ruled_grid_including_imprimatur_writer_round_trip() {
    let mut doc = Document::new();
    doc.heading(1, "Shipment summary").unwrap();
    doc.table(
        Table::new([
            ["Item", "Qty", "Weight", "Total"],
            ["Organic Cotton Twill Fabric Roll Long Description", "12", "4.5 kg", "$1,200"],
            ["Raw Silk", "8", "", "$640"],
        ])
        .header(),
    )
    .unwrap();
    doc.paragraph("Approved for dispatch.").unwrap();
    let pdf = doc.to_pdf().unwrap();

    let read = content(&pdf, &Limits::default()).unwrap();
    let Content::Pdf(pdf_pages) = &read else { panic!("expected PDF") };
    assert_eq!(pdf_pages[0].blocks.len(), 3, "heading + table + paragraph");
    assert!(matches!(pdf_pages[0].blocks[0].block, Block::Heading { .. }));
    assert!(matches!(pdf_pages[0].blocks[1].block, Block::Table(_)));
    assert!(matches!(pdf_pages[0].blocks[2].block, Block::Paragraph { .. }));
    let bounds = pdf_pages[0].blocks[1].bounds.unwrap();
    assert!(bounds.left < bounds.right && bounds.top < bounds.bottom);

    let tables = table_rows(&read);
    assert_eq!(tables.len(), 1);
    assert_eq!(
        tables[0][0],
        [(0, "Item".into()), (1, "Qty".into()), (2, "Weight".into()), (3, "Total".into())]
    );
    assert_eq!(tables[0][1][0].1, "Organic Cotton Twill Fabric Roll Long Description");
    assert_eq!(
        tables[0][2],
        [(0, "Raw Silk".into()), (1, "8".into()), (3, "$640".into())],
        "blank Weight cell keeps Total at column 3"
    );

    let md = markdown(&pdf, &Limits::default()).unwrap();
    assert!(md.contains("| Item | Qty | Weight | Total |"), "{md}");
    assert!(md.contains("| Raw Silk | 8 |  | $640 |"), "{md}");
    assert!(md.ends_with("Approved for dispatch.\n"), "{md}");

    // A title + table document with no body paragraphs still derives body font
    // size from the table cells so the title stays a heading.
    let mut invoice = Document::new();
    invoice.heading(1, "Invoice").unwrap();
    invoice.table(Table::new([["Item", "Total"], ["Widget", "$20"]]).header()).unwrap();
    let inv_md = markdown(&invoice.to_pdf().unwrap(), &Limits::default()).unwrap();
    assert!(inv_md.starts_with("# Invoice\n\n| Item | Total |"), "{inv_md}");
}

#[test]
fn recovers_open_sided_ruled_table_with_colspan_header_and_unruled_body() {
    // Horizontal rules at top, below header, and bottom (no outer left/right
    // vertical borders); interior vertical divider stops below the header row
    // so the spanning header stays intact while 3 body rows sub-split cleanly.
    let rules = vec![
        Rule { horizontal: true, at: 700.0, start: 72.0, end: 420.0 },
        Rule { horizontal: true, at: 676.0, start: 72.0, end: 420.0 },
        Rule { horizontal: true, at: 600.0, start: 72.0, end: 420.0 },
        Rule { horizontal: false, at: 200.0, start: 600.0, end: 676.0 },
        Rule { horizontal: false, at: 320.0, start: 600.0, end: 700.0 },
    ];
    let words = [
        ("Quarterly Summary", 160.0, 684.0, 10.0),
        ("Notes", 340.0, 684.0, 10.0),
        ("North", 80.0, 658.0, 10.0),
        ("120", 220.0, 658.0, 10.0),
        ("OK", 340.0, 658.0, 10.0),
        ("South", 80.0, 636.0, 10.0),
        ("95", 220.0, 636.0, 10.0),
        ("Hold", 340.0, 636.0, 10.0),
        ("East", 80.0, 614.0, 10.0),
        ("140", 220.0, 614.0, 10.0),
        ("OK", 340.0, 614.0, 10.0),
    ];
    let out = Content::Pdf(pages(&[lines(&draw_words(&words, rules))], None, false));
    let tables = table_rows(&out);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].len(), 4);
    assert_eq!(tables[0][0], [(0, "Quarterly Summary".into()), (2, "Notes".into())]);
    assert_eq!(tables[0][1], [(0, "North".into()), (1, "120".into()), (2, "OK".into())]);
    assert_eq!(tables[0][3], [(0, "East".into()), (1, "140".into()), (2, "OK".into())]);
}

#[test]
fn recovers_stacked_booktabs_tables_separated_by_caption_prose() {
    // Two horizontal-rule tables drawn with thin filled `re f` rules (as LaTeX
    // booktabs and Chrome emit), separated by a two-line caption paragraph.
    let stream = "\
        72 700 380 0.8 re f 72 680 380 0.5 re f 72 636 380 0.8 re f \
        BT /F1 9 Tf \
        76 686 Td (Metric) Tj 120 0 Td (Q1) Tj 80 0 Td (Q2) Tj 80 0 Td (Q3) Tj \
        ET BT /F1 9 Tf \
        76 664 Td (Units) Tj 120 0 Td (120) Tj 80 0 Td (145) Tj 80 0 Td (160) Tj \
        ET BT /F1 9 Tf \
        76 646 Td (Margin) Tj 120 0 Td (41%) Tj 80 0 Td (43%) Tj 80 0 Td (45%) Tj \
        ET \
        BT /F1 9 Tf \
        72 612 Td (Table 2: Regional summary across the full reporting period for all plants.) Tj \
        0 -12 Td (Values reflect audited warehouse counts verified at quarter end by audit.) Tj \
        ET \
        72 584 380 0.8 re f 72 564 380 0.5 re f 72 520 380 0.8 re f \
        BT /F1 9 Tf \
        76 570 Td (Plant) Tj 120 0 Td (Pass) Tj 80 0 Td (Fail) Tj \
        ET BT /F1 9 Tf \
        76 548 Td (Alpha) Tj 120 0 Td (98%) Tj 80 0 Td (2%) Tj \
        ET BT /F1 9 Tf \
        76 530 Td (Beta) Tj 120 0 Td (95%) Tj 80 0 Td (5%) Tj \
        ET";
    let pdf = page_pdf(stream, "");
    let read = content(&pdf, &Limits::default()).unwrap();
    let Content::Pdf(pdf_pages) = &read else { panic!("expected PDF") };
    assert_eq!(pdf_pages[0].blocks.len(), 3, "table 1 + caption paragraph + table 2");
    assert!(matches!(pdf_pages[0].blocks[0].block, Block::Table(_)));
    assert!(matches!(pdf_pages[0].blocks[1].block, Block::Paragraph { .. }));
    assert!(matches!(pdf_pages[0].blocks[2].block, Block::Table(_)));

    let tables = table_rows(&read);
    assert_eq!(tables.len(), 2);
    assert_eq!(
        tables[0][1],
        [(0, "Units".into()), (1, "120".into()), (2, "145".into()), (3, "160".into())]
    );
    assert_eq!(tables[1][2], [(0, "Beta".into()), (1, "95%".into()), (2, "5%".into())]);
}

#[test]
fn recovers_borderless_table_with_empty_cells_right_aligned_numbers_and_wraps() {
    let words = [
        ("Item", 72.0, 680.0, 10.0),
        ("Qty", 260.0, 680.0, 10.0),
        ("Weight", 340.0, 680.0, 10.0),
        ("Total", 440.0, 680.0, 10.0),
        ("Organic Silk", 72.0, 658.0, 10.0),
        ("12", 268.0, 658.0, 10.0),
        ("4.5 kg", 340.0, 658.0, 10.0),
        ("$1,200", 435.0, 658.0, 10.0),
        ("Grade A twill", 72.0, 646.0, 10.0),
        ("Raw Cotton", 72.0, 624.0, 10.0),
        ("8", 272.0, 624.0, 10.0),
        ("$640", 446.0, 624.0, 10.0),
        ("Linen Yarn", 72.0, 602.0, 10.0),
        ("20", 268.0, 602.0, 10.0),
        ("7.2 kg", 340.0, 602.0, 10.0),
        ("$980", 446.0, 602.0, 10.0),
    ];
    let out = Content::Pdf(pages(&[lines(&draw_words(&words, Vec::new()))], None, false));
    let tables = table_rows(&out);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].len(), 4, "wrapped continuation stays in row 1");
    assert_eq!(tables[0][1][0], (0, "Organic Silk Grade A twill".into()));
    assert_eq!(
        tables[0][2],
        [(0, "Raw Cotton".into()), (1, "8".into()), (3, "$640".into())],
        "empty Weight cell does not shift Total"
    );
}

#[test]
fn orders_rtl_table_columns_right_to_left_and_handles_rotated_pages() {
    // RTL Arabic ruled table: rightmost cell is column 0.
    let rules = vec![
        Rule { horizontal: true, at: 700.0, start: 100.0, end: 400.0 },
        Rule { horizontal: true, at: 670.0, start: 100.0, end: 400.0 },
        Rule { horizontal: true, at: 640.0, start: 100.0, end: 400.0 },
        Rule { horizontal: false, at: 100.0, start: 640.0, end: 700.0 },
        Rule { horizontal: false, at: 250.0, start: 640.0, end: 700.0 },
        Rule { horizontal: false, at: 400.0, start: 640.0, end: 700.0 },
    ];
    let words = [
        ("ةكرش", 140.0, 680.0, 10.0),
        ("ةداهش", 300.0, 680.0, 10.0),
        ("200", 140.0, 650.0, 10.0),
        ("100", 300.0, 650.0, 10.0),
    ];
    let out = Content::Pdf(pages(&[lines(&draw_words(&words, rules))], None, false));
    let tables = table_rows(&out);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0][0], [(0, "شهادة".into()), (1, "شركة".into())]);
    assert_eq!(tables[0][1], [(0, "100".into()), (1, "200".into())]);

    // Rotated page (/Rotate 90): content drawn turned back reads upright and
    // stroked cell rectangles rotate into the displayed frame too.
    let rotated_stream = "\
        0 1 -1 0 500 100 cm \
        0 20 80 20 re S 80 20 80 20 re S \
        0 0 80 20 re S 80 0 80 20 re S \
        BT /F1 10 Tf 10 26 Td (ColA) Tj 80 0 Td (ColB) Tj ET \
        BT /F1 10 Tf 10 6 Td (Val1) Tj 80 0 Td (Val2) Tj ET";
    let rotated = content(&page_pdf(rotated_stream, "/Rotate 90"), &Limits::default()).unwrap();
    let rotated_tables = table_rows(&rotated);
    assert_eq!(rotated_tables.len(), 1);
    assert_eq!(rotated_tables[0][0], [(0, "ColA".into()), (1, "ColB".into())]);
    assert_eq!(rotated_tables[0][1], [(0, "Val1".into()), (1, "Val2".into())]);
}

#[test]
fn rejects_clipping_paths_charts_dot_leaders_algorithms_and_subplot_labels() {
    // 1. Clipping paths (`re W n`) + underline (`re f`) + 1x1 callout box must emit 0 tables.
    let safe_stream = "\
        72 600 400 120 re W n \
        72 640 400 60 re S \
        72 680 120 0.6 re f \
        BT /F1 10 Tf 80 682 Td (Underlined callout sentence.) Tj 0 -14 Td (Second line.) Tj ET";
    assert_eq!(
        table_rows(&content(&page_pdf(safe_stream, ""), &Limits::default()).unwrap()).len(),
        0
    );

    // 2. Vector bar-chart gridlines slicing mid-word through text must be rejected.
    let chart_rules = vec![
        Rule { horizontal: true, at: 700.0, start: 100.0, end: 300.0 },
        Rule { horizontal: true, at: 670.0, start: 100.0, end: 300.0 },
        Rule { horizontal: true, at: 640.0, start: 100.0, end: 300.0 },
        Rule { horizontal: false, at: 100.0, start: 640.0, end: 700.0 },
        Rule { horizontal: false, at: 122.0, start: 640.0, end: 700.0 },
        Rule { horizontal: false, at: 300.0, start: 640.0, end: 700.0 },
    ];
    let chart_words = [("SeriesA", 108.0, 680.0, 10.0), ("SeriesB", 108.0, 650.0, 10.0)];
    let chart_out =
        Content::Pdf(pages(&[lines(&draw_words(&chart_words, chart_rules))], None, false));
    assert!(
        table_rows(&chart_out).is_empty(),
        "mid-word vertical chart lines must not form a table"
    );

    // 3. Dot-leader TOC rows must never become a table.
    let toc_words = [
        ("1. Intro", 72.0, 680.0, 10.0),
        ("................", 180.0, 680.0, 10.0),
        ("4", 460.0, 680.0, 10.0),
        ("2. Setup", 72.0, 664.0, 10.0),
        ("................", 180.0, 664.0, 10.0),
        ("9", 460.0, 664.0, 10.0),
        ("3. Tests", 72.0, 648.0, 10.0),
        ("................", 180.0, 648.0, 10.0),
        ("15", 460.0, 648.0, 10.0),
    ];
    let toc_out = Content::Pdf(pages(&[lines(&draw_words(&toc_words, Vec::new()))], None, false));
    assert!(table_rows(&toc_out).is_empty(), "dot-leader TOC is not a table");

    // 4. Repeated identical subplot captions under side-by-side figures must be rejected.
    let subplot_words = [
        ("Context", 80.0, 680.0, 10.0),
        ("Context", 240.0, 680.0, 10.0),
        ("Context", 400.0, 680.0, 10.0),
        ("(a) Left", 80.0, 662.0, 10.0),
        ("(b) Mid", 240.0, 662.0, 10.0),
        ("(c) Right", 400.0, 662.0, 10.0),
        ("plot one", 80.0, 644.0, 10.0),
        ("plot two", 240.0, 644.0, 10.0),
        ("plot three", 400.0, 644.0, 10.0),
    ];
    let subplot_out =
        Content::Pdf(pages(&[lines(&draw_words(&subplot_words, Vec::new()))], None, false));
    assert!(table_rows(&subplot_out).is_empty(), "identical subplot headers must not form a table");

    // 5. Algorithm pseudocode inside horizontal rules must be rejected.
    let algo_rules = vec![
        Rule { horizontal: true, at: 700.0, start: 72.0, end: 480.0 },
        Rule { horizontal: true, at: 682.0, start: 72.0, end: 480.0 },
        Rule { horizontal: true, at: 610.0, start: 72.0, end: 480.0 },
    ];
    let algo_words = [
        ("Algorithm 1", 76.0, 688.0, 10.0),
        ("Sorting", 180.0, 688.0, 10.0),
        ("Require: input matrix of size N by M", 76.0, 668.0, 10.0),
        ("1: for each tile in the batch do", 76.0, 652.0, 10.0),
        ("2: compute row norms and rescale every value", 76.0, 636.0, 10.0),
        ("3: return scaled tiles and factors", 76.0, 620.0, 10.0),
    ];
    let algo_out = Content::Pdf(pages(&[lines(&draw_words(&algo_words, algo_rules))], None, false));
    assert!(table_rows(&algo_out).is_empty(), "algorithm box must not form a table");

    // 6. Staggered flowchart boxes where a row shares zero columns with other rows.
    let flow_words = [
        ("INPUT", 80.0, 680.0, 9.0),
        ("ENGINE", 220.0, 680.0, 9.0),
        ("OUTPUT", 360.0, 680.0, 9.0),
        ("STEP A", 150.0, 666.0, 9.0),
        ("STEP B", 290.0, 666.0, 9.0),
        ("SOURCE", 80.0, 652.0, 9.0),
        ("MODEL", 220.0, 652.0, 9.0),
        ("SINK", 360.0, 652.0, 9.0),
    ];
    let flow_out = Content::Pdf(pages(&[lines(&draw_words(&flow_words, Vec::new()))], None, false));
    assert!(table_rows(&flow_out).is_empty(), "staggered flowchart is not a table");
}
