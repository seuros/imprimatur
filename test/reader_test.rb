# frozen_string_literal: true

require_relative 'test_helper'
require 'timeout'

class ReaderTest < Minitest::Test
  def workbook
    Imprimatur.xlsx do |book|
      book.sheet('Sales') do |sheet|
        sheet.row 'Region', 'Amount', style: Imprimatur.style(bold: true)
        sheet.row 'North | West', 12.5
        sheet.comment 'A1', 'Where it sold', author: 'Finance'
        sheet.validate 'A2:A9', list: %w[North South]
      end
    end
  end

  # A page drawing a 2 by 2 gray image at (72, 600), 100 by 50 points.
  def figure
    PdfFixture.of [
      '<< /Type /Catalog /Pages 2 0 R >>',
      '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
      '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R ' \
      '/Resources << /XObject << /A 5 0 R >> >> >>',
      stream('', 'q 100 0 0 50 72 600 cm /A Do Q'),
      stream('/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray ' \
             '/BitsPerComponent 8', "\x00\x55\xAA\xFF".b)
    ]
  end

  def stream(...) = PdfFixture.stream(...)

  # 3 pages, a "WATERMARK" drawn at the same spot in the middle of each
  # (not a header or footer), and body text that tells them apart.
  def stamped
    pages = %w[A B C]
    contents = pages.map do |letter|
      stream('', "BT /F1 12 Tf 72 700 Td (Body #{letter}) Tj ET " \
                  'BT /F1 36 Tf 150 400 Td (WATERMARK) Tj ET')
    end
    PdfFixture.of [
      '<< /Type /Catalog /Pages 2 0 R >>',
      "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 612 792] " \
      '/Resources << /Font << /F1 9 0 R >> >> >>',
      '<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>',
      '<< /Type /Page /Parent 2 0 R /Contents 7 0 R >>',
      '<< /Type /Page /Parent 2 0 R /Contents 8 0 R >>',
      *contents,
      '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'
    ]
  end

  def test_reads_workbooks_documents_and_pdfs
    assert_equal <<~MARKDOWN, Imprimatur.markdown(workbook)
      ## Sales

      | Region | Amount |
      | --- | --- |
      | North \\| West | 12.5 |

      Comments:

      - A1 (Finance): Where it sold
    MARKDOWN

    docx = Imprimatur.docx { it.heading('Report') && it.paragraph('Body text.') }
    pdf = Imprimatur.pdf { it.heading('Report') && it.paragraph('Body text.') }

    assert_equal "# Report\n\nBody text.\n", Imprimatur.markdown(docx)
    assert_equal "# Report\n\nBody text.\n", Imprimatur.markdown(pdf)
    assert_equal Encoding::UTF_8, Imprimatur.markdown(pdf).encoding
  end

  def test_drop_repeated_removes_a_watermark_anywhere_on_the_page
    pdf = stamped

    off = Imprimatur.markdown(pdf)
    assert_includes off, 'WATERMARK', 'off by default'

    on = Imprimatur.markdown(pdf, drop_repeated: true)
    refute_includes on, 'WATERMARK'
    assert_includes on, 'Body C'

    assert_includes Imprimatur.content(pdf, drop_repeated: true)[:pages].flat_map { |page| page[:blocks] }
                               .map { it[:text] }.join, 'Body C'
  end

  def test_reads_the_structure
    sheet = Imprimatur.content(workbook)[:sheets].first

    assert_equal 'Sales', sheet[:name]
    assert_equal({ cell: 'B2', type: 'number', value: 12.5, text: '12.5' }, sheet[:rows][1][:cells][1])
    assert_equal [{ cell: 'A1', author: 'Finance', text: 'Where it sold' }], sheet[:comments]
    assert_equal '"North,South"', sheet[:validations].first[:formula1]
    refute sheet.key?(:styles), 'styles are asked for'
    assert_equal %w[A1 B1], Imprimatur.content(workbook, styles: true)[:sheets].first[:styles].map { it[:cell] }

    docx = Imprimatur.content(Imprimatur.docx { it.heading('Report') && it.paragraph('Body text.') })

    assert_equal 'docx', docx[:format]
    assert_equal [{ type: 'heading', level: 1, text: 'Report' }, { type: 'paragraph', text: 'Body text.' }],
                 docx[:blocks]

    page = Imprimatur.content(Imprimatur.pdf { it.paragraph('Body text.') })[:pages].first

    assert_equal 'Body text.', page[:blocks].first[:text]
    assert_operator page[:blocks].first[:bounds][:left], :<, page[:blocks].first[:bounds][:right]
    assert_equal [{ page: 1, blocks: [], images: 1, label: nil }], Imprimatur.content(figure)[:pages]
  end

  def test_extracts_images
    images = Imprimatur.images(figure)

    assert_equal 1, images.size
    image = images.first

    assert_equal ['png', 2, 2, 1, nil], [image.format, image.width, image.height, image.page, image.sheet]
    assert_equal({ left: 72.0, top: 142.0, right: 172.0, bottom: 192.0 }, image.bounds)
    assert_equal Encoding::BINARY, image.data.encoding
    assert image.data.start_with?("\x89PNG".b)
    assert_empty Imprimatur.images(workbook)

    yielded = []
    Imprimatur.images(figure) { yielded << it }

    assert_equal images, yielded
    assert_raises(Imprimatur::UnsupportedDocument) { Imprimatur.images("\0\0 not a document".b) }
  end

  def test_reads_right_to_left_scripts_back
    book = Imprimatur.xlsx do |workbook|
      workbook.sheet('מכירות') do |sheet|
        sheet.right_to_left!
        sheet.row 'אזור', 'منطقه', 'ܐܬܪܐ', style: Imprimatur.style(direction: :rtl)
      end
    end

    expected = "## מכירות\n\n| אזור | منطقه | ܐܬܪܐ |\n| --- | --- | --- |\n"

    assert_equal expected, Imprimatur.markdown(book)

    docx = Imprimatur.docx { it.paragraph('שלום עולם', direction: :rtl) }

    assert_equal [{ type: 'paragraph', text: 'שלום עולם' }], Imprimatur.content(docx)[:blocks]
  end

  def test_reads_paths_and_io
    Dir.mktmpdir do |dir|
      path = File.join(dir, 'sales.xlsx')
      File.binwrite(path, workbook)

      assert_includes Imprimatur.markdown(path), '## Sales'
      assert_includes Imprimatur.markdown(Pathname(path)), '## Sales'
      File.open(path, 'rb') { assert_includes Imprimatur.markdown(it), '## Sales' }
    end
  end

  def test_bytes_never_name_a_file
    Dir.mktmpdir do |dir|
      path = File.join(dir, 'sales.xlsx')
      File.binwrite(path, workbook)

      # An upload holding a server path, binary as File.binread or a download gives it.
      assert_raises(Imprimatur::UnsupportedDocument) { Imprimatur.markdown(path.b) }
      assert_raises(Imprimatur::UnsupportedDocument) { Imprimatur.spreadsheet(path.b) }
      assert_includes Imprimatur.markdown(path), '## Sales', 'a UTF-8 String is still a path'

      fifo = File.join(dir, 'pipe')
      File.mkfifo(fifo)
      [File::NULL, dir, fifo, Pathname(File::NULL)].each do |special|
        error = assert_raises(Imprimatur::UnsupportedDocument) { Timeout.timeout(5) { Imprimatur.markdown(special) } }

        assert_match(/is not a regular file/, error.message)
      end
    end
  end

  def test_reads_no_further_than_max_bytes
    endless = Class.new do
      attr_reader :asked

      def read(length = nil)
        raise 'read without a length: an endless stream never ends' unless length

        @asked = length
        'x' * length
      end
    end.new

    assert_raises(Imprimatur::LimitExceeded) { Imprimatur.markdown(endless, max_bytes: 10) }
    assert_equal 11, endless.asked
    assert_raises(Imprimatur::LimitExceeded) { Imprimatur.spreadsheet(endless, max_bytes: 10) }

    Dir.mktmpdir do |dir|
      path = File.join(dir, 'sales.xlsx')
      File.binwrite(path, workbook)

      assert_raises(Imprimatur::LimitExceeded) { Imprimatur.markdown(path, max_bytes: 10) }
      assert_includes Imprimatur.markdown(Pathname(path), max_bytes: workbook.bytesize), '## Sales'
    end
  end

  def test_raises_what_callers_handle
    scanned = Imprimatur.pdf { it.paragraph(' ') }

    assert_raises(Imprimatur::NoTextLayer) { Imprimatur.markdown(scanned) }
    assert_equal [{ page: 1, blocks: [], images: 0, label: nil }], Imprimatur.content(scanned)[:pages]
    assert_raises(Imprimatur::UnsupportedDocument) { Imprimatur.markdown("\0\0 not a document".b) }
    damaged = assert_raises(Imprimatur::Error) { Imprimatur.markdown("PK\x03\x04 truncated".b) }
    legacy = assert_raises(Imprimatur::Error) { Imprimatur.markdown("\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1 cut".b) }

    assert_match(/compound file/, legacy.message, 'compound file bytes are a document, not a path')

    assert_match(/malformed zip/, damaged.message)
    assert_raises(Imprimatur::LimitExceeded) { Imprimatur.markdown(workbook, max_bytes: 10) }
    assert_raises(Imprimatur::LimitExceeded) { Imprimatur.markdown(workbook, max_inflated: 100) }
    assert_raises(Errno::ENOENT) { Imprimatur.markdown('/no/such/file.pdf') }
    assert_raises(TypeError) { Imprimatur.markdown(42) }
    assert_raises(ArgumentError) { Imprimatur.markdown(workbook, timeout: -1) }
    assert_kind_of Imprimatur::Error, Imprimatur::NoTextLayer.new
  end

  def test_a_timeout_cancels_the_read
    huge = Imprimatur.xlsx do |book|
      sheet = book.sheet('Huge')
      200_000.times { |row| sheet.row "row #{row}", row, 'text ' * 8 }
    end
    started = Process.clock_gettime(Process::CLOCK_MONOTONIC)
    assert_raises(Timeout::Error) { Timeout.timeout(0.02) { Imprimatur.markdown(huge) } }
    elapsed = Process.clock_gettime(Process::CLOCK_MONOTONIC) - started

    assert_operator elapsed, :<, 0.5, 'cancelled, not run to the end'
    assert_raises(Imprimatur::LimitExceeded) { Imprimatur.markdown(huge, timeout: 0.01) }
  end

  def test_releases_the_gvl
    # A large workbook keeps the reader busy while another thread counts.
    big = Imprimatur.xlsx do |book|
      sheet = book.sheet('Big')
      20_000.times { |row| sheet.row "row #{row}", row, row * 1.5, 'text ' * 5 }
    end
    ticks = 0
    started = Queue.new
    counter = Thread.new do
      started << true
      loop do
        ticks += 1
        sleep 0.001
      end
    end
    started.pop
    before = ticks
    elapsed = Process.clock_gettime(Process::CLOCK_MONOTONIC)
    Imprimatur.markdown(big)
    elapsed = Process.clock_gettime(Process::CLOCK_MONOTONIC) - elapsed
    during = ticks - before
    counter.kill

    # Held, the GVL would let the counter tick once at most during the read.
    assert_operator during, :>, 2, "the other thread ticked #{during} times during the #{elapsed}s read"
  end

  def test_opens_password_protected_pdf
    locked = File.binread(File.expand_path('../ext/imprimatur_native/core/src/read/pdf/tests/password-pypdf.pdf',
                                           __dir__))

    assert_raises(Imprimatur::PasswordRequired) { Imprimatur.markdown(locked) }
    assert_raises(Imprimatur::PasswordRequired) { Imprimatur.markdown(locked, password: 'wrong') }
    assert_includes Imprimatur.markdown(locked, password: 'secret'), 'A Simple PDF File'
    assert_equal({ page_count: 2, encrypted: true }, Imprimatur.pdf_info(locked, password: 'secret'))
  end

  def test_recovers_tables_from_pdf
    pdf = Imprimatur.pdf do |doc|
      doc.heading('Invoice')
      doc.table([['Item', 'Qty', 'Total'], ['Silk', '4', '$400'], ['Wool', '', '$120']], header: true)
    end

    assert_equal "# Invoice\n\n| Item | Qty | Total |\n| --- | --- | --- |\n| Silk | 4 | $400 |\n| Wool |  | $120 |\n",
                 Imprimatur.markdown(pdf)
    table = Imprimatur.content(pdf)[:pages].first[:blocks][1]
    assert_equal 'table', table[:type]
    assert_operator table[:bounds][:left], :<, table[:bounds][:right]
    assert_equal %w[Wool $120], table[:rows][2][:cells].map { it[:value] }
  end

  def test_ocr_validates_language_and_recognizes_scanned_pdf
    scan = two_page_scanned_pdf
    assert_raises(Imprimatur::NoTextLayer) { Imprimatur.markdown(scan) }
    assert_raises(ArgumentError) { Imprimatur.markdown(scan, ocr: '-bad') }
    assert_raises(ArgumentError) { Imprimatur.markdown(scan, ocr: 123) }

    Dir.mktmpdir do |dir|
      stub = File.join(dir, 'tesseract')
      counter = File.join(dir, 'count')
      File.write(stub, <<~SH)
        #!/bin/sh
        cat >/dev/null
        n=$(($(cat "#{counter}" 2>/dev/null || echo 0) + 1))
        printf '%s' "$n" >"#{counter}"
        printf 'level\\tpage_num\\tblock_num\\tpar_num\\tline_num\\tword_num\\t'
        printf 'left\\ttop\\twidth\\theight\\tconf\\ttext\\n'
        printf '1\\t1\\t0\\t0\\t0\\t0\\t0\\t0\\t612\\t792\\t-1\\t\\n'
        printf '4\\t1\\t1\\t1\\t1\\t0\\t72\\t100\\t200\\t20\\t-1\\t\\n'
        printf '5\\t1\\t1\\t1\\t1\\t1\\t72\\t100\\t140\\t20\\t95.0\\tRubyPage%s\\n' "$n"
      SH
      File.chmod(0o755, stub)
      previous = ENV.fetch('PATH', nil)
      ENV['PATH'] = "#{dir}:#{previous}"
      assert_equal "RubyPage1\n\n<!-- page 2 -->\n\nRubyPage2\n", Imprimatur.markdown(scan, ocr: true)
      content = Imprimatur.content(scan, ocr: 'eng')
      assert_equal %w[RubyPage3 RubyPage4], content[:pages].map { it[:blocks].first[:text] }
    ensure
      ENV['PATH'] = previous
    end
  end

  private

  def two_page_scanned_pdf
    page = '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R ' \
           '/Resources << /XObject << /Scan 6 0 R >> >> >>'
    PdfFixture.of [
      '<< /Type /Catalog /Pages 2 0 R >>',
      '<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>',
      page,
      page,
      PdfFixture.stream('', 'q 612 0 0 792 0 0 cm /Scan Do Q'),
      PdfFixture.stream(
        '/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8',
        "\xFF\xFF\xFF\xFF"
      )
    ]
  end
end
