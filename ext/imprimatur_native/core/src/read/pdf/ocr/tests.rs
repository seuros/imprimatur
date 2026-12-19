use std::assert_matches;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;

use super::*;
use crate::read::{Limits, markdown};
use crate::test_support::{pdf_of, stream_object};

fn scanned_pdf() -> Vec<u8> {
    pdf_of(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /XObject << /Scan 5 0 R >> >> >>"
            .to_vec(),
        stream_object("", b"q 612 0 0 792 0 0 cm /Scan Do Q"),
        stream_object(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 \
             /ColorSpace /DeviceGray /BitsPerComponent 8",
            &[255; 4],
        ),
    ])
}

fn write_script(dir: &TempDir, name: &str, body: &str) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn tsv_line(line_num: u32, top: u32, height: u32, words: &[(u32, u32, &str)]) -> String {
    let mut out = format!("4\t1\t1\t1\t{line_num}\t0\t0\t{top}\t1000\t{height}\t-1\t\n");
    for (idx, &(left, width, text)) in words.iter().enumerate() {
        let word_num = idx + 1;
        let _ = writeln!(
            out,
            "5\t1\t1\t1\t{line_num}\t{word_num}\t{left}\t{top}\t{width}\t{height}\t95.0\t{text}"
        );
    }
    out
}

const TSV_HEADER: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\t\
left\ttop\twidth\theight\tconf\ttext\n";

#[test]
fn parses_tsv_into_two_column_and_rtl_layout_with_scaled_bounds() {
    // 1224x1584 px is 2x a 612x792 pt Letter page.
    let mut tsv = format!("{TSV_HEADER}1\t1\t0\t0\t0\t0\t0\t0\t1224\t1584\t-1\t\n");
    tsv.push_str(&tsv_line(
        1,
        120,
        44,
        &[
            (144, 180, "Scanned"),
            (340, 220, "Two-Column"),
            (580, 180, "Report"),
            (780, 180, "Title"),
        ],
    ));
    tsv.push_str("3\t1\t1\t2\t0\t0\t108\t260\t1000\t160\t-1\t\n");
    let pairs = [
        ("Left", "first", "line", "prose", "Right", "first", "line", "prose"),
        ("Left", "second", "line", "prose", "Right", "second", "line", "prose"),
        ("Left", "third", "line", "prose", "Right", "third", "line", "prose"),
        ("Left", "fourth", "line", "prose", "Right", "fourth", "line", "prose"),
        ("Left", "fifth", "line", "prose", "Right", "fifth", "line", "prose"),
        ("Left", "sixth", "line", "prose", "Right", "sixth", "line", "prose"),
    ];
    for (idx, (l1, l2, l3, l4, r1, r2, r3, r4)) in pairs.iter().enumerate() {
        let top = 260 + u32::try_from(idx).unwrap() * 24;
        tsv.push_str(&tsv_line(
            u32::try_from(idx + 2).unwrap(),
            top,
            20,
            &[
                (108, 90, l1),
                (210, 120, l2),
                (342, 100, l3),
                (454, 110, l4),
                (640, 100, r1),
                (752, 120, r2),
                (884, 100, r3),
                (996, 110, r4),
            ],
        ));
    }

    let parsed = parse_tsv(&tsv, (612.0, 792.0), (1224.0, 1584.0), 1);
    let page_lines = super::super::layout::lines_logical(&parsed);
    let texts: Vec<&str> = page_lines.lines.iter().map(|line| page_lines.text(line)).collect();
    assert_eq!(texts[0], "Scanned Two-Column Report Title");
    assert_eq!(texts[1], "Left first line prose");
    assert_eq!(texts[6], "Left sixth line prose");
    assert_eq!(texts[7], "Right first line prose");
    assert_eq!(texts[12], "Right sixth line prose");

    let pages = super::super::layout::pages(&[page_lines], None, false);
    assert_eq!(pages[0].blocks.len(), 3, "heading + left column + right column");
    let title_bounds = pages[0].blocks[0].bounds.unwrap();
    assert!((title_bounds.left - 72.0).abs() < 0.5 && (title_bounds.top - 60.0).abs() < 0.5);

    // A skewed body line inflates its level-4 box (42 px) even though its words stay 20 px tall;
    // it must stay at body size instead of turning into a false heading.
    let skewed_tsv = format!(
        "{TSV_HEADER}1\t1\t0\t0\t0\t0\t0\t0\t1224\t1584\t-1\t\n\
         4\t1\t1\t1\t1\t0\t100\t200\t900\t42\t-1\t\n\
         5\t1\t1\t1\t1\t1\t100\t200\t120\t20\t95.0\tSkewed\n\
         5\t1\t1\t1\t1\t2\t240\t211\t120\t20\t95.0\tbody\n\
         5\t1\t1\t1\t1\t3\t380\t222\t120\t20\t95.0\tline\n{}",
        tsv_line(2, 238, 20, &[(100, 120, "Second"), (240, 120, "body"), (380, 120, "line")])
    );
    let skewed_lines = super::super::layout::lines_logical(&parse_tsv(
        &skewed_tsv,
        (612.0, 792.0),
        (1224.0, 1584.0),
        1,
    ));
    assert!((skewed_lines.lines[0].size - 10.0).abs() < 0.5, "got {}", skewed_lines.lines[0].size);
    let skewed_pages = super::super::layout::pages(&[skewed_lines], None, false);
    assert_eq!(skewed_pages[0].blocks.len(), 1, "skewed body line stays in body paragraph");

    // RTL logical words: right-most word sits at larger x and reads first without letter reversal.
    let rtl_tsv = format!(
        "{TSV_HEADER}1\t1\t0\t0\t0\t0\t0\t0\t1224\t1584\t-1\t\n{}",
        tsv_line(1, 200, 24, &[(200, 120, "شركة"), (360, 120, "شهادة")])
    );
    let rtl_lines = super::super::layout::lines_logical(&parse_tsv(
        &rtl_tsv,
        (612.0, 792.0),
        (1224.0, 1584.0),
        1,
    ));
    assert_eq!(rtl_lines.text(&rtl_lines.lines[0]), "شهادة شركة");
}

#[test]
fn supervises_tesseract_subprocess_errors_and_timeouts() {
    for bad in ["", "-eng", "eng;id", "eng/ara"] {
        assert_matches!(
            OcrOptions::default().language(bad).validate(),
            Err(Error::InvalidPdfOption(_)),
            "{bad:?}"
        );
    }

    let scan = scanned_pdf();
    assert_matches!(markdown(&scan, &Limits::default()), Err(Error::NoTextLayer));

    let missing =
        Limits::default().ocr(OcrOptions::default().command("/nonexistent/imprimatur-ocr"));
    let err = markdown(&scan, &missing).unwrap_err();
    assert!(err.to_string().contains("install tesseract"), "{err}");

    let dir = TempDir::new().unwrap();
    let ok_bin = write_script(
        &dir,
        "fake-tesseract",
        r#"if ! head -c 4 | od -An -tx1 | tr -d ' \n' | grep -q '89504e47'; then
  echo "expected PNG on stdin" >&2
  exit 2
fi
cat >/dev/null
printf 'level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\t'
printf 'left\ttop\twidth\theight\tconf\ttext\n'
printf '1\t1\t0\t0\t0\t0\t0\t0\t612\t792\t-1\t\n'
printf '4\t1\t1\t1\t1\t0\t72\t100\t200\t20\t-1\t\n'
printf '5\t1\t1\t1\t1\t1\t72\t100\t80\t20\t95.0\tScanned\n'
printf '5\t1\t1\t1\t1\t2\t162\t100\t80\t20\t95.0\tcertificate\n'"#,
    );
    let ok_limits = Limits::default().ocr(OcrOptions::default().command(&ok_bin));
    assert_eq!(markdown(&scan, &ok_limits).unwrap().trim(), "Scanned certificate");

    let fail_bin =
        write_script(&dir, "fail-tesseract", "echo 'Error opening data file ara' >&2; exit 1");
    let fail_limits =
        Limits::default().ocr(OcrOptions::default().command(&fail_bin).language("ara"));
    let err = markdown(&scan, &fail_limits).unwrap_err();
    assert!(err.to_string().contains("Error opening data file ara"), "{err}");

    let slow_bin = write_script(&dir, "slow-tesseract", "exec sleep 10");
    let slow_limits = Limits::default()
        .timeout(Some(Duration::from_millis(120)))
        .ocr(OcrOptions::default().command(&slow_bin));
    assert_matches!(markdown(&scan, &slow_limits), Err(Error::LimitExceeded("time")));
}
