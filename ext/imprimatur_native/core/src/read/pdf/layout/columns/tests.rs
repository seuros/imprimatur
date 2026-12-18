use super::super::super::content::{Glyph, PageText};
use super::super::{lines, pages};

fn draw_words(words: &[(&str, f64, f64, f64)]) -> PageText {
    let mut page = PageText { size: (612.0, 792.0), ..PageText::default() };
    for &(text, mut x, y, size) in words {
        let advance = size * 0.6;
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

#[test]
fn reads_two_column_page_with_spanning_title_and_footer_in_column_order() {
    let mut words: Vec<(&str, f64, f64, f64)> =
        vec![("Full Width Technical Report Spanning Across Both Columns", 72.0, 700.0, 14.0)];
    let left_lines = [
        "Left column first line of body prose here.",
        "Left column second line continues cleanly.",
        "Left column third line without any break.",
        "Left column fourth line stays on the left.",
        "Left column fifth line reads before right.",
        "Left column sixth line finishes left side.",
    ];
    let right_lines = [
        "Right column first line begins after left.",
        "Right column second line follows in order.",
        "Right column third line stays on the right.",
        "Right column fourth line keeps right text.",
        "Right column fifth line never interleaves.",
        "Right column sixth line ends right column.",
    ];
    for (index, (left, right)) in left_lines.iter().zip(&right_lines).enumerate() {
        let y = f64::from(u32::try_from(index).unwrap()).mul_add(-12.0, 640.0);
        words.push((left, 54.0, y, 9.0));
        words.push((right, 316.0, y, 9.0));
    }
    words.push(("Figure 1: Full-width caption spanning below both columns.", 72.0, 500.0, 9.0));

    let page_lines = lines(&draw_words(&words));
    let texts: Vec<&str> = page_lines.lines.iter().map(|line| page_lines.text(line)).collect();
    assert_eq!(texts[0], "Full Width Technical Report Spanning Across Both Columns");
    assert_eq!(&texts[1..7], &left_lines);
    assert_eq!(&texts[7..13], &right_lines);
    assert_eq!(texts[13], "Figure 1: Full-width caption spanning below both columns.");

    let blocks = &pages(&[page_lines], None, false)[0].blocks;
    assert_eq!(blocks.len(), 4);
    assert!(blocks[1].bounds.unwrap().right < 306.0, "left block bounds must stay left of gutter");
    assert!(blocks[2].bounds.unwrap().left > 306.0, "right block bounds must stay right of gutter");
}

#[test]
fn does_not_split_key_value_tables_into_columns() {
    let rows = [
        ("Subtotal", "$120.00"),
        ("Shipping", "$15.00"),
        ("Handling", "$5.00"),
        ("Discount", "-$10.00"),
        ("Sales tax", "$8.40"),
        ("Duty fee", "$4.20"),
        ("Total due", "$142.60"),
    ];
    let mut words = Vec::new();
    for (index, &(label, amount)) in rows.iter().enumerate() {
        let y = f64::from(u32::try_from(index).unwrap()).mul_add(-16.0, 660.0);
        words.push((label, 72.0, y, 10.0));
        words.push((amount, 480.0, y, 10.0));
    }

    let page_lines = lines(&draw_words(&words));
    let texts: Vec<&str> = page_lines.lines.iter().map(|line| page_lines.text(line)).collect();
    assert_eq!(
        texts,
        [
            "Subtotal $120.00",
            "Shipping $15.00",
            "Handling $5.00",
            "Discount -$10.00",
            "Sales tax $8.40",
            "Duty fee $4.20",
            "Total due $142.60",
        ]
    );
}

#[test]
fn reads_rtl_two_column_page_right_column_first() {
    let left_rows = [
        "100 101 102 103 104 105 106 107 108 109",
        "200 201 202 203 204 205 206 207 208 209",
        "300 301 302 303 304 305 306 307 308 309",
        "400 401 402 403 404 405 406 407 408 409",
        "500 501 502 503 504 505 506 507 508 509",
        "600 601 602 603 604 605 606 607 608 609",
    ];
    // Visual Arabic strings (reversed as stored in PDF streams).
    let right_rows = [
        "ىلوألا ةرقفلا نتم يف نيميلا دومعلا",
        "ةيناثلا ةرقفلا نتم يف نيميلا دومعلا",
        "ةثلاثلا ةرقفلا نتم يف نيميلا دومعلا",
        "ةعبارلا ةرقفلا نتم يف نيميلا دومعلا",
        "ةسماخلا ةرقفلا نتم يف نيميلا دومعلا",
        "ةسداسلا ةرقفلا نتم يف نيميلا دومعلا",
    ];
    let mut words = Vec::new();
    for (index, (&left, &right)) in left_rows.iter().zip(&right_rows).enumerate() {
        let y = f64::from(u32::try_from(index).unwrap()).mul_add(-14.0, 640.0);
        words.push((left, 54.0, y, 9.0));
        words.push((right, 316.0, y, 9.0));
    }

    let page_lines = lines(&draw_words(&words));
    let texts: Vec<&str> = page_lines.lines.iter().map(|line| page_lines.text(line)).collect();
    assert_eq!(texts.len(), 12);
    assert!(
        texts[0].chars().any(|ch| ('\u{0600}'..='\u{06FF}').contains(&ch)),
        "RTL page must emit right Arabic column before left column: {texts:?}"
    );
    assert!(
        texts[6].contains("109"),
        "left column must follow the right column on an RTL page: {texts:?}"
    );
}
