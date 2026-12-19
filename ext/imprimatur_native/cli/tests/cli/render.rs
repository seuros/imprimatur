//! Integration tests for `imprimatur render`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

use imprimatur::xlsx::Workbook;
use serde_json::{Value, json};
use tempfile::TempDir;

fn multi_page_pdf(pages: usize) -> Vec<u8> {
    let first_page = 4_usize;
    let first_content = first_page + pages;
    let kids: Vec<String> = (0..pages).map(|index| format!("{} 0 R", first_page + index)).collect();
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" ")).into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    ];
    for index in 0..pages {
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] \
                 /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
                first_content + index
            )
            .into_bytes(),
        );
    }
    for index in 0..pages {
        let content = format!("BT /F1 14 Tf 20 260 Td (Page {}) Tj ET", index + 1);
        let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        stream.extend_from_slice(content.as_bytes());
        stream.extend_from_slice(b"\nendstream");
        objects.push(stream);
    }
    let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in (1..).zip(&objects) {
        offsets.push(out.len());
        writeln!(out, "{number} 0 obj").unwrap();
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    write!(out, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).unwrap();
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    out
}

fn workbook() -> Vec<u8> {
    let mut book = Workbook::new();
    let sheet = book.add_sheet("Sales").unwrap();
    sheet.append_row(["Region", "Q1"]).unwrap();
    book.to_bytes().unwrap()
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_imprimatur")).args(args).output().unwrap()
}

fn png_ihdr(bytes: &[u8]) -> (u32, u32, u8) {
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    let color_type = bytes[25];
    (width, height, color_type)
}

#[test]
fn renders_selected_pages_as_grayscale_or_color_pngs() {
    let dir = TempDir::new().unwrap();
    let doc = dir.path().join("deck.pdf");
    std::fs::write(&doc, multi_page_pdf(4)).unwrap();
    let doc_arg = doc.to_string_lossy().into_owned();

    let gray_dir = dir.path().join("gray");
    let gray_arg = gray_dir.to_string_lossy().into_owned();
    let output =
        run(&["render", "-o", &gray_arg, "--pages", "1,3-6", "--max-side", "300", &doc_arg]);
    assert!(output.status.success(), "{output:?}");
    let expected = ["deck-p1.png", "deck-p3.png", "deck-p4.png"]
        .map(|name| format!("{gray_arg}/{name}\n"))
        .concat();
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    for name in ["deck-p1.png", "deck-p3.png", "deck-p4.png"] {
        let bytes = std::fs::read(gray_dir.join(name)).unwrap();
        assert_eq!(png_ihdr(&bytes), (200, 300, 0), "{name} must be 200x300 grayscale PNG");
    }

    let color_dir = dir.path().join("color");
    let color_arg = color_dir.to_string_lossy().into_owned();
    let output = run(&[
        "--json",
        "render",
        "-o",
        &color_arg,
        "--pages",
        "2",
        "--max-side",
        "300",
        "--color",
        &doc_arg,
    ]);
    assert!(output.status.success(), "{output:?}");
    let written = color_dir.join("deck-p2.png");
    let bytes = std::fs::read(&written).unwrap();
    assert_eq!(png_ihdr(&bytes), (200, 300, 6), "color mode must write RGBA PNG");
    let lines: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        lines,
        [json!({
            "file": doc_arg,
            "image": written.to_string_lossy(),
            "format": "png",
            "width": 200,
            "height": 300,
            "bytes": bytes.len(),
            "page": 2,
        })]
    );
}

#[test]
fn reports_bad_pages_non_pdfs_and_out_of_range_pages() {
    let dir = TempDir::new().unwrap();
    let pdf = dir.path().join("two.pdf");
    let xlsx = dir.path().join("sales.xlsx");
    std::fs::write(&pdf, multi_page_pdf(2)).unwrap();
    std::fs::write(&xlsx, workbook()).unwrap();
    let (pdf_arg, xlsx_arg) =
        (pdf.to_string_lossy().into_owned(), xlsx.to_string_lossy().into_owned());
    let out_dir = dir.path().join("out");
    let out_arg = out_dir.to_string_lossy().into_owned();

    for bad in [["--pages", "0"], ["--pages", "3-1"], ["--max-side", "0"]] {
        let output = run(&["render", "-o", &out_arg, bad[0], bad[1], &pdf_arg]);
        assert_eq!(output.status.code(), Some(2), "{bad:?}: {output:?}");
    }
    assert!(!Path::new(&out_arg).exists(), "invalid CLI flags must fail before creating -o");

    let output = run(&["render", "-o", &out_arg, "--pages", "9", &pdf_arg]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");

    let output = run(&["render", "-o", &out_arg, "--max-side", "300", &xlsx_arg, &pdf_arg]);
    assert_eq!(output.status.code(), Some(5), "non-PDF must report unsupported (5): {output:?}");
    assert!(out_dir.join("two-p1.png").exists(), "remaining PDFs must still render");
    assert!(out_dir.join("two-p2.png").exists(), "remaining PDFs must still render");
}

fn pdf_from_objects(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in (1..).zip(objects) {
        offsets.push(out.len());
        writeln!(out, "{number} 0 obj").unwrap();
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    write!(out, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).unwrap();
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    out
}

fn scanned_pdf() -> Vec<u8> {
    let mut img = b"<< /Type /XObject /Subtype /Image /Width 2 /Height 2 \
        /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 4 >>\nstream\n"
        .to_vec();
    img.extend_from_slice(&[255; 4]);
    img.extend_from_slice(b"\nendstream");
    pdf_from_objects(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /XObject << /Scan 5 0 R >> >> >>"
            .to_vec(),
        b"<< /Length 31 >>\nstream\nq 612 0 0 792 0 0 cm /Scan Do Q\nendstream".to_vec(),
        img,
    ])
}

#[test]
fn ocr_flag_reads_and_greps_scanned_pdfs_via_tesseract_on_path() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let scan = dir.path().join("scan.pdf");
    std::fs::write(&scan, scanned_pdf()).unwrap();
    let scan_arg = scan.to_string_lossy().into_owned();

    assert_eq!(run(&["md", &scan_arg]).status.code(), Some(3));
    assert_eq!(run(&["md", "--ocr-lang", "-bad", &scan_arg]).status.code(), Some(2));

    let fake_bin = dir.path().join("bin");
    std::fs::create_dir(&fake_bin).unwrap();
    let tesseract = fake_bin.join("tesseract");
    std::fs::write(
        &tesseract,
        "#!/bin/sh\ncat >/dev/null\n\
         printf 'level\\tpage_num\\tblock_num\\tpar_num\\tline_num\\tword_num\\t'\n\
         printf 'left\\ttop\\twidth\\theight\\tconf\\ttext\\n'\n\
         printf '1\\t1\\t0\\t0\\t0\\t0\\t0\\t0\\t612\\t792\\t-1\\t\\n'\n\
         printf '4\\t1\\t1\\t1\\t1\\t0\\t72\\t100\\t200\\t20\\t-1\\t\\n'\n\
         printf '5\\t1\\t1\\t1\\t1\\t1\\t72\\t100\\t90\\t20\\t95.0\\tOrganic\\n'\n\
         printf '5\\t1\\t1\\t1\\t1\\t2\\t172\\t100\\t90\\t20\\t95.0\\taudit\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&tesseract, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap_or_default());

    let md = Command::new(env!("CARGO_BIN_EXE_imprimatur"))
        .args(["md", "--ocr", &scan_arg])
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert!(md.status.success(), "{md:?}");
    assert_eq!(String::from_utf8(md.stdout).unwrap().trim(), "Organic audit");

    let grep = Command::new(env!("CARGO_BIN_EXE_imprimatur"))
        .args(["grep", "--ocr", "Organic", &scan_arg])
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert!(grep.status.success(), "{grep:?}");
    assert_eq!(String::from_utf8(grep.stdout).unwrap().trim(), "p1: Organic audit");
}
