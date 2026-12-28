//! Export the filtered and sorted Data Viewer table directly from borrowed R storage
//! to RFC 4180 UTF-8 CSV or ECMA-376 OpenXML Excel (.xlsx). No R data is copied.
use crate::CHAR_BATCH;
use crate::share::{ByteText, Column, Decimal, Display, Values, borrow_columns};
use crate::table::is_na;
use std::ffi::{CStr, CString, c_char};
use std::io::{self, BufWriter, Seek, Write};
use std::slice;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[path = "publish.rs"]
mod publish;

// ECMA-376 SpreadsheetML worksheet limits (including header row and Row column).
const XLSX_MAX_ROWS: usize = 1_048_576;
const XLSX_MAX_COLS: usize = 16_384;

fn value_index(row: usize, order: Option<&[i32]>) -> usize {
    order.map_or(row, |indices| indices[row] as usize - 1)
}

// Slot zero is the row label. Only text needs a batch of pointers from R.
fn write_rows(
    names: &Values<'_>,
    columns: &[Column<'_>],
    rows: usize,
    mut write: impl FnMut(usize, usize, &[Box<[*const c_char]>]) -> io::Result<()>,
) -> io::Result<()> {
    let fields = || std::iter::once(names).chain(columns.iter().map(|col| &col.cells));
    let mut batches: Vec<Box<[*const c_char]>> = fields()
        .map(|values| match values {
            Values::Text { .. } => vec![std::ptr::null(); CHAR_BATCH].into_boxed_slice(),
            _ => Box::default(),
        })
        .collect();
    for start in (0..rows).step_by(CHAR_BATCH) {
        let count = (rows - start).min(CHAR_BATCH);
        for (values, batch) in fields().zip(&mut batches) {
            if let Values::Text {
                items, order, read, ..
            } = values
            {
                let order = order.map_or(std::ptr::null(), <[i32]>::as_ptr);
                // SAFETY: view.c roots the column and validates order[0..rows]. Each
                // text slot has CHAR_BATCH entries and count never exceeds that.
                unsafe { read(*items, order, start, count, batch.as_mut_ptr()) };
            }
        }
        for offset in 0..count {
            write(start + offset, offset, &batches)?;
        }
    }
    Ok(())
}

fn write_csv_quoted(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    out.write_all(b"\"")?;
    for chunk in bytes.utf8_chunks() {
        let valid = chunk.valid().as_bytes();
        let mut start = 0;
        for i in memchr::memchr_iter(b'"', valid) {
            out.write_all(&valid[start..=i])?;
            out.write_all(b"\"")?;
            start = i + 1;
        }
        out.write_all(&valid[start..])?;
        for byte in chunk.invalid() {
            write!(out, "<{byte:02x}>")?;
        }
    }
    out.write_all(b"\"")
}

fn write_csv_value<W: Write>(
    out: &mut W,
    values: &Values<'_>,
    row: usize,
    offset: usize,
    text_batch: &[*const c_char],
    quote_row_number: bool,
) -> io::Result<()> {
    match values {
        Values::Sequential(_) => {
            if quote_row_number {
                write!(out, "\"{}\"", row + 1)
            } else {
                write!(out, "{}", row + 1)
            }
        }
        Values::Integers(items, order) => {
            let v = items[value_index(row, *order)];
            if v == i32::MIN {
                out.write_all(b"NA")
            } else if quote_row_number {
                write!(out, "\"{v}\"")
            } else {
                write!(out, "{v}")
            }
        }
        Values::Logical(items, order) => match items[value_index(row, *order)] {
            i32::MIN => out.write_all(b"NA"),
            0 => out.write_all(b"FALSE"),
            _ => out.write_all(b"TRUE"),
        },
        Values::Raw(items, order) => {
            let v = items[value_index(row, *order)];
            write!(out, "\"{v:02x}\"")
        }
        Values::Real(items, order) => {
            let v = items[value_index(row, *order)];
            if is_na(v) {
                out.write_all(b"NA")
            } else {
                write!(out, "{}", Decimal(v))
            }
        }
        Values::Complex(items, order) => {
            let [re, im] = items[value_index(row, *order)];
            if re.is_nan() || im.is_nan() {
                out.write_all(b"NA")
            } else {
                let sign = if im.is_sign_negative() { '-' } else { '+' };
                write!(out, "\"{}{sign}{}i\"", Decimal(re), Decimal(im.abs()))
            }
        }
        Values::Text { .. } => {
            let ptr = text_batch[offset];
            if ptr.is_null() {
                return out.write_all(b"NA");
            }
            // SAFETY: view.c keeps the CHARSXP rooted for this batch.
            let text = unsafe { CStr::from_ptr(ptr) };
            write_csv_quoted(out, text.to_bytes())
        }
    }
}

fn write_csv<W: Write + Seek>(
    mut writer: W,
    names: &Values<'_>,
    columns: &[Column<'_>],
    rows: usize,
) -> io::Result<u64> {
    write_csv_quoted(&mut writer, b"Row")?;
    for col in columns {
        writer.write_all(b",")?;
        write_csv_quoted(&mut writer, col.name.unwrap_or("").as_bytes())?;
    }
    writer.write_all(b"\r\n")?;

    write_rows(names, columns, rows, |row, offset, batches| {
        write_csv_value(&mut writer, names, row, offset, &batches[0], true)?;
        for (col, batch) in columns.iter().zip(&batches[1..]) {
            writer.write_all(b",")?;
            write_csv_value(&mut writer, &col.cells, row, offset, batch, false)?;
        }
        writer.write_all(b"\r\n")
    })?;
    writer.flush()?;
    writer.stream_position()
}

// Convert a 0-based Excel column index to letters (0 -> "A", 26 -> "AA", 16383 -> "XFD").
fn col_letters(mut index: usize, buf: &mut [u8; 4]) -> &str {
    let mut len = 0;
    loop {
        buf[len] = b'A' + (index % 26) as u8;
        len += 1;
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    buf[..len].reverse();
    std::str::from_utf8(&buf[..len]).expect("ASCII column letters")
}

// Excel worksheet tab names: max 31 UTF-16 code units, forbidding []:*?/\ and edge single quotes.
fn sanitize_sheet_name(title: &str) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in title.chars() {
        if ch.is_control() || matches!(ch, '[' | ']' | '*' | '?' | '/' | '\\' | ':') {
            continue;
        }
        let need = ch.len_utf16();
        if units + need > 31 {
            break;
        }
        out.push(ch);
        units += need;
    }
    let trimmed = out.trim_matches(|c: char| c.is_whitespace() || c == '\'');
    if trimmed.is_empty() {
        "Data".to_owned()
    } else {
        trimmed.to_owned()
    }
}

// ECMA-376 ST_Xstring. Keep literal escapes distinct from encoded characters.
// rust_xlsxwriter's escaper is private and its writer drops empty string cells.
fn write_xml_text<W: Write>(out: &mut W, text: &str) -> io::Result<()> {
    let bytes = text.as_bytes();
    let mut start = 0;
    for (i, ch) in text.char_indices() {
        let replacement = match ch {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&apos;",
            '_' if bytes.get(i + 1) == Some(&b'x')
                && bytes.get(i + 6) == Some(&b'_')
                && bytes[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit) =>
            {
                "_x005F_"
            }
            // XML parsers normalize a literal carriage return to a newline.
            '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                out.write_all(&bytes[start..i])?;
                write!(out, "_x{:04X}_", ch as u32)?;
                start = i + ch.len_utf8();
                continue;
            }
            _ => continue,
        };
        out.write_all(&bytes[start..i])?;
        out.write_all(replacement.as_bytes())?;
        start = i + ch.len_utf8();
    }
    out.write_all(&bytes[start..])
}

fn write_xml_cstr<W: Write>(out: &mut W, ptr: *const c_char) -> io::Result<()> {
    // SAFETY: view.c holds the original CHARSXP live through this call.
    let raw = unsafe { CStr::from_ptr(ptr) };
    match raw.to_str() {
        Ok(text) => write_xml_text(out, text),
        Err(_) => {
            let formatted = format!("{}", ByteText(raw.to_bytes()));
            write_xml_text(out, &formatted)
        }
    }
}

fn write_xlsx_inline_str<W: Write>(
    out: &mut W,
    col_ref: &str,
    row_num: usize,
    style: Option<u8>,
    write_inner: impl FnOnce(&mut W) -> io::Result<()>,
) -> io::Result<()> {
    if let Some(s) = style {
        write!(
            out,
            "<c r=\"{col_ref}{row_num}\" s=\"{s}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">"
        )?;
    } else {
        write!(
            out,
            "<c r=\"{col_ref}{row_num}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">"
        )?;
    }
    write_inner(out)?;
    out.write_all(b"</t></is></c>")
}

fn write_xlsx_value<W: Write>(
    out: &mut W,
    col_ref: &str,
    row_num: usize,
    values: &Values<'_>,
    row: usize,
    offset: usize,
    text_batch: &[*const c_char],
) -> io::Result<()> {
    match values {
        Values::Sequential(_) => write!(out, "<c r=\"{col_ref}{row_num}\"><v>{}</v></c>", row + 1),
        Values::Integers(items, order) => {
            let v = items[value_index(row, *order)];
            if v == i32::MIN {
                Ok(())
            } else {
                write!(out, "<c r=\"{col_ref}{row_num}\"><v>{v}</v></c>")
            }
        }
        Values::Logical(items, order) => match items[value_index(row, *order)] {
            i32::MIN => Ok(()),
            0 => write!(out, "<c r=\"{col_ref}{row_num}\" t=\"b\"><v>0</v></c>"),
            _ => write!(out, "<c r=\"{col_ref}{row_num}\" t=\"b\"><v>1</v></c>"),
        },
        Values::Raw(items, order) => {
            let v = items[value_index(row, *order)];
            write_xlsx_inline_str(out, col_ref, row_num, None, |w| write!(w, "{v:02x}"))
        }
        Values::Real(items, order) => {
            let v = items[value_index(row, *order)];
            if is_na(v) {
                Ok(())
            } else if v.is_finite() {
                write!(out, "<c r=\"{col_ref}{row_num}\"><v>{}</v></c>", Decimal(v))
            } else {
                // ECMA-376 forbids non-finite numbers inside numeric <v> elements.
                write_xlsx_inline_str(out, col_ref, row_num, None, |w| write!(w, "{}", Decimal(v)))
            }
        }
        Values::Complex(items, order) => {
            let [re, im] = items[value_index(row, *order)];
            if re.is_nan() || im.is_nan() {
                Ok(())
            } else {
                let sign = if im.is_sign_negative() { '-' } else { '+' };
                write_xlsx_inline_str(out, col_ref, row_num, None, |w| {
                    write!(w, "{}{sign}{}i", Decimal(re), Decimal(im.abs()))
                })
            }
        }
        Values::Text { .. } => {
            let ptr = text_batch[offset];
            if ptr.is_null() {
                Ok(())
            } else {
                write_xlsx_inline_str(out, col_ref, row_num, None, |w| write_xml_cstr(w, ptr))
            }
        }
    }
}

const CONTENT_TYPES_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
    "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
    "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
    "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    "<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>",
    "<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>",
    "<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
    "</Types>"
);

const ROOT_RELS_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>",
    "</Relationships>"
);

const WORKBOOK_RELS_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>",
    "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>",
    "</Relationships>"
);

const STYLES_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
    "<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">",
    "<fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font>",
    "<font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>",
    "<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill>",
    "<fill><patternFill patternType=\"gray125\"/></fill></fills>",
    "<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>",
    "<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>",
    "<cellXfs count=\"2\">",
    "<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>",
    "<xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/>",
    "</cellXfs>",
    "</styleSheet>"
);

fn write_xlsx<W: Write + Seek>(
    out: W,
    title: &str,
    names: &Values<'_>,
    columns: &[Column<'_>],
    rows: usize,
) -> io::Result<u64> {
    if rows >= XLSX_MAX_ROWS || columns.len() >= XLSX_MAX_COLS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Excel (.xlsx) supports at most 1,048,575 data rows and 16,383 data columns. Export as CSV instead.",
        ));
    }
    let mut zip = ZipWriter::new(out);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, xml) in [
        ("[Content_Types].xml", CONTENT_TYPES_XML),
        ("_rels/.rels", ROOT_RELS_XML),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS_XML),
        ("xl/styles.xml", STYLES_XML),
    ] {
        zip.start_file(name, options)?;
        zip.write_all(xml.as_bytes())?;
    }
    zip.start_file("xl/workbook.xml", options)?;
    zip.write_all(
        b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
          <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
          xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
          <sheets><sheet name=\"",
    )?;
    write_xml_text(&mut zip, &sanitize_sheet_name(title))?;
    zip.write_all(b"\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>")?;

    // Only the worksheet has unbounded byte length. Reserve its ZIP64 sizes
    // up front and feed the archive in blocks so CRC work is batched.
    zip.start_file("xl/worksheets/sheet1.xml", options.large_file(true))?;
    let mut sheet = BufWriter::with_capacity(64 * 1024, &mut zip);
    write_worksheet(&mut sheet, names, columns, rows)?;
    sheet.flush()?;
    drop(sheet);
    let mut out = zip.finish()?;
    out.flush()?;
    out.stream_position()
}

fn write_worksheet(
    w: &mut impl Write,
    names: &Values<'_>,
    columns: &[Column<'_>],
    rows: usize,
) -> io::Result<()> {
    let total_cols = columns.len() + 1;
    let mut last_col_buf = [0u8; 4];
    let last_col = col_letters(total_cols - 1, &mut last_col_buf);
    let last_row = rows + 1;
    write!(
        w,
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
         <dimension ref=\"A1:{last_col}{last_row}\"/>\
         <sheetViews><sheetView tabSelected=\"1\" workbookViewId=\"0\">\
         <pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/>\
         </sheetView></sheetViews>\
         <sheetData>"
    )?;

    // Precompute column letters once for all columns.
    let mut col_refs: Vec<String> = Vec::with_capacity(total_cols);
    for c in 0..total_cols {
        let mut b = [0u8; 4];
        col_refs.push(col_letters(c, &mut b).to_owned());
    }

    // Row 1: bold headers.
    w.write_all(b"<row r=\"1\">")?;
    write_xlsx_inline_str(w, &col_refs[0], 1, Some(1), |inner| inner.write_all(b"Row"))?;
    for (i, col) in columns.iter().enumerate() {
        let label = col.name.unwrap_or("");
        write_xlsx_inline_str(w, &col_refs[i + 1], 1, Some(1), |inner| {
            write_xml_text(inner, label)
        })?;
    }
    w.write_all(b"</row>")?;

    write_rows(names, columns, rows, |row, offset, batches| {
        let row_num = row + 2;
        write!(w, "<row r=\"{row_num}\">")?;
        write_xlsx_value(w, &col_refs[0], row_num, names, row, offset, &batches[0])?;
        for (i, col) in columns.iter().enumerate() {
            write_xlsx_value(
                w,
                &col_refs[i + 1],
                row_num,
                &col.cells,
                row,
                offset,
                &batches[i + 1],
            )?;
        }
        w.write_all(b"</row>")
    })?;

    w.write_all(b"</sheetData>")?;
    if rows > 0 {
        write!(w, "<autoFilter ref=\"A1:{last_col}{last_row}\"/>")?;
    }
    w.write_all(b"</worksheet>")
}

fn export_error(message: &str, err_out: *mut *mut c_char) {
    if err_out.is_null() {
        return;
    }
    let clean = message.replace('\0', " ");
    if let Ok(c) = CString::new(clean) {
        // SAFETY: caller frees via r4vs_free_error.
        unsafe { *err_out = c.into_raw() };
    }
}

// SAFETY: pointer must have been allocated by export_error via CString::into_raw.
#[unsafe(no_mangle)]
unsafe extern "C" fn r4vs_free_error(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}

// format: 0 = CSV, 1 = XLSX.
// SAFETY: view.c holds the roots, validates sizes and raises errors only after
// this function returns. No R calls or R pointers cross the process boundary.
#[unsafe(no_mangle)]
unsafe extern "C" fn r4vs_export_table(
    path: *const c_char,
    format: i32,
    title: *const c_char,
    rows: usize,
    display: *const Display,
    len: usize,
    bytes_out: *mut u64,
    err_out: *mut *mut c_char,
) -> i32 {
    if !err_out.is_null() {
        unsafe { *err_out = std::ptr::null_mut() };
    }
    if !bytes_out.is_null() {
        unsafe { *bytes_out = 0 };
    }
    let outcome = std::panic::catch_unwind(|| {
        if path.is_null()
            || title.is_null()
            || display.is_null()
            || !display.is_aligned()
            || len == 0
        {
            return Err("Invalid export arguments.".to_owned());
        }
        if format != 0 && format != 1 {
            return Err("Unsupported export format. Use csv or xlsx.".to_owned());
        }
        let path_str = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|_| "Export path must be valid UTF-8.".to_owned())?;
        let title_str = unsafe { CStr::from_ptr(title) }.to_str().unwrap_or("Data");
        let (names, columns) = unsafe { borrow_columns(rows, slice::from_raw_parts(display, len)) }
            .map_err(|e| format!("Invalid table data: {e}"))?;

        publish::write(path_str.as_ref(), |file| {
            let writer = BufWriter::with_capacity(64 * 1024, file);
            match format {
                0 => write_csv(writer, &names, &columns, rows),
                _ => write_xlsx(writer, title_str, &names, &columns, rows),
            }
        })
        .map_err(|e| format!("Could not write export file: {e}"))
    });
    match outcome {
        Ok(Ok(bytes)) => {
            if !bytes_out.is_null() {
                unsafe { *bytes_out = bytes };
            }
            1
        }
        Ok(Err(msg)) => {
            export_error(&msg, err_out);
            0
        }
        Err(_) => {
            export_error("Unexpected panic while exporting table.", err_out);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    fn read_entry(bytes: &[u8], name: &str) -> String {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(zip.len(), 6);
        let mut entry = zip.by_name(name).unwrap();
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        assert_eq!(text.len() as u64, entry.size());
        text
    }

    #[test]
    fn spreadsheet_text_preserves_line_endings_and_literal_escapes() {
        let mut xml = Vec::new();
        write_xml_text(
            &mut xml,
            "ø\r\n\r_x000D_ _xa0b1_ _x005F_x0007_ _x00fG_ _x🌊_ \u{fffe}\u{ffff}",
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(xml).unwrap(),
            "ø_x000D_\n_x000D__x005F_x000D_ _x005F_xa0b1_ _x005F_x005F_x005F_x0007_ _x00fG_ _x🌊_ _xFFFE__xFFFF_"
        );
    }

    #[test]
    fn column_letters_and_sheet_names_follow_excel_rules() {
        let mut buf = [0u8; 4];
        assert_eq!(col_letters(0, &mut buf), "A");
        assert_eq!(col_letters(25, &mut buf), "Z");
        assert_eq!(col_letters(26, &mut buf), "AA");
        assert_eq!(col_letters(701, &mut buf), "ZZ");
        assert_eq!(col_letters(702, &mut buf), "AAA");
        assert_eq!(col_letters(16_383, &mut buf), "XFD");

        assert_eq!(sanitize_sheet_name("mtcars"), "mtcars");
        assert_eq!(sanitize_sheet_name("a/b:c*d?e[f]g\\h"), "abcdefgh");
        assert_eq!(sanitize_sheet_name("'quoted'"), "quoted");
        assert_eq!(sanitize_sheet_name("' 'a' "), "a");
        assert_eq!(sanitize_sheet_name("///"), "Data");
        assert_eq!(sanitize_sheet_name(&"x".repeat(40)).len(), 31);
        // Astral emoji counts as 2 UTF-16 code units; never split a code point.
        let astral = format!("{}🌊end", "a".repeat(30));
        assert_eq!(sanitize_sheet_name(&astral), "a".repeat(30));
    }

    #[test]
    fn csv_and_xlsx_borrow_storage_and_format_all_types() {
        let r_na_real = f64::from_bits(f64::NAN.to_bits() | 1954);
        let ints = [-7, 42, i32::MIN];
        let flags = [0, 1, i32::MIN];
        let reals = [f64::INFINITY, -0.0, r_na_real];
        let nans = [f64::NAN, f64::NEG_INFINITY, 1.25];
        let raw_bytes = [0x0a, 0xff, 0x00];
        let pairs = [[1.5, -2.0], [0.0, f64::NAN], [3.0, 4.0]];
        let bad_utf8 = b"a\xffb\0";
        let ctrl_text = b"hi\x07&<\"'>\nline\0";
        let strings: [*const c_char; 3] = [
            ctrl_text.as_ptr().cast(),
            bad_utf8.as_ptr().cast(),
            std::ptr::null(),
        ];
        let order = [3, 1, 2];

        let cols = vec![
            Column {
                name: Some("int_col"),
                kind: "integer",
                shape: "number",
                cells: Values::Integers(&ints, Some(&order)),
            },
            Column {
                name: Some("flag"),
                kind: "logical",
                shape: "text",
                cells: Values::Logical(&flags, Some(&order)),
            },
            Column {
                name: Some("num"),
                kind: "numeric",
                shape: "number",
                cells: Values::Real(&reals, Some(&order)),
            },
            Column {
                name: Some("nan_col"),
                kind: "numeric",
                shape: "number",
                cells: Values::Real(&nans, Some(&order)),
            },
            Column {
                name: Some("raw"),
                kind: "raw",
                shape: "text",
                cells: Values::Raw(&raw_bytes, Some(&order)),
            },
            Column {
                name: Some("cplx"),
                kind: "complex",
                shape: "text",
                cells: Values::Complex(&pairs, Some(&order)),
            },
            Column {
                name: Some("txt, \"ø\""),
                kind: "character",
                shape: "text",
                cells: Values::Text {
                    items: strings.as_ptr().cast(),
                    order: Some(&order),
                    rows: 3,
                    read: crate::test_read_chars,
                },
            },
        ];

        let mut quoted = Vec::new();
        write_csv_quoted(&mut quoted, b"a\"\xff\"\xc3\xb8\r\n").unwrap();
        assert_eq!(quoted, "\"a\"\"<ff>\"\"ø\r\n\"".as_bytes());

        let mut csv_buf = Vec::new();
        write_rows(&Values::Sequential(3), &cols, 3, |_, _, batches| {
            assert!(batches[..cols.len()].iter().all(|slot| slot.is_empty()));
            assert_eq!(batches[cols.len()].len(), CHAR_BATCH);
            Ok(())
        })
        .unwrap();
        let written =
            write_csv(Cursor::new(&mut csv_buf), &Values::Sequential(3), &cols, 3).unwrap();
        assert_eq!(written as usize, csv_buf.len());
        let csv = String::from_utf8(csv_buf).unwrap();
        assert_eq!(
            csv,
            concat!(
                "\"Row\",\"int_col\",\"flag\",\"num\",\"nan_col\",\"raw\",\"cplx\",\"txt, \"\"ø\"\"\"\r\n",
                "\"1\",NA,NA,NA,1.25,\"00\",\"3+4i\",NA\r\n",
                "\"2\",-7,FALSE,Inf,NaN,\"0a\",\"1.5-2i\",\"hi\x07&<\"\"'>\nline\"\r\n",
                "\"3\",42,TRUE,-0,-Inf,\"ff\",NA,\"a<ff>b\"\r\n"
            )
        );

        let mut xlsx_cursor = Cursor::new(Vec::new());
        let xbytes = write_xlsx(
            &mut xlsx_cursor,
            "my/data:ø",
            &Values::Sequential(3),
            &cols,
            3,
        )
        .unwrap();
        let archive = xlsx_cursor.into_inner();
        assert_eq!(xbytes as usize, archive.len());
        let wb = read_entry(&archive, "xl/workbook.xml");
        assert!(wb.contains("name=\"mydataø\""));
        let sheet = read_entry(&archive, "xl/worksheets/sheet1.xml");
        assert!(sheet.contains("<dimension ref=\"A1:H4\"/>"));
        assert!(sheet.contains("<autoFilter ref=\"A1:H4\"/>"));
        // Row 2 has order[0] = 3 -> int/flag/num NA (omitted), nan_col=1.25, raw="00", cplx="3+4i", txt=NA (omitted)
        assert!(sheet.contains("<row r=\"2\"><c r=\"A2\"><v>1</v></c><c r=\"E2\"><v>1.25</v></c><c r=\"F2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">00</t></is></c><c r=\"G2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">3+4i</t></is></c></row>"));
        // Row 3 has order[1] = 1 -> int=-7, flag=0, num=Inf (inlineStr), nan_col=NaN (inlineStr), txt escaped & control char _x0007_
        assert!(sheet.contains("<c r=\"B3\"><v>-7</v></c>"));
        assert!(sheet.contains("<c r=\"C3\" t=\"b\"><v>0</v></c>"));
        assert!(sheet.contains(
            "<c r=\"D3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">Inf</t></is></c>"
        ));
        assert!(sheet.contains(
            "<c r=\"E3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">NaN</t></is></c>"
        ));
        assert!(sheet.contains("hi_x0007_&amp;&lt;&quot;&apos;&gt;\nline"));
        // Row 4 has order[2] = 2 -> nan_col=-Inf (inlineStr), invalid UTF-8 rendered as a<ff>b (escaped)
        assert!(sheet.contains(
            "<c r=\"E4\" t=\"inlineStr\"><is><t xml:space=\"preserve\">-Inf</t></is></c>"
        ));
        assert!(sheet.contains("a&lt;ff&gt;b"));
    }

    #[test]
    fn multi_batch_ordered_export_and_xlsx_limits() {
        let total = CHAR_BATCH + 7;
        let mut ptrs = vec![c"ok".as_ptr(); total];
        ptrs[total - 1] = c"last_row".as_ptr();
        ptrs[total - 2] = c"".as_ptr();
        ptrs[total - 3] = std::ptr::null();
        let rev: Vec<i32> = (1..=total as i32).rev().collect();
        let cols = vec![Column {
            name: Some("s"),
            kind: "character",
            shape: "text",
            cells: Values::Text {
                items: ptrs.as_ptr().cast(),
                order: Some(&rev),
                rows: total,
                read: crate::test_read_chars,
            },
        }];
        let mut csv_buf = Vec::new();
        write_csv(
            Cursor::new(&mut csv_buf),
            &Values::Sequential(total),
            &cols,
            total,
        )
        .unwrap();
        let lines: Vec<&str> = std::str::from_utf8(&csv_buf).unwrap().lines().collect();
        assert_eq!(lines.len(), total + 1);
        assert_eq!(lines[1], "\"1\",\"last_row\"");
        assert_eq!(lines[2], "\"2\",\"\"");
        assert_eq!(lines[3], "\"3\",NA");
        assert_eq!(lines[total], format!("\"{total}\",\"ok\""));

        let mut xlsx_cursor = Cursor::new(Vec::new());
        write_xlsx(
            &mut xlsx_cursor,
            "big",
            &Values::Sequential(total),
            &cols,
            total,
        )
        .unwrap();
        let sheet = read_entry(&xlsx_cursor.into_inner(), "xl/worksheets/sheet1.xml");
        assert!(sheet.contains(
            "<c r=\"B2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">last_row</t></is></c>"
        ));
        assert!(sheet.contains("<c r=\"B3\" t=\"inlineStr\"><is><t xml:space=\"preserve\"></t>"));
        assert!(!sheet.contains("<c r=\"B4\""));

        // Refuse tables exceeding Excel's 1,048,576-row or 16,384-column limit instead of truncating.
        let mut err_cursor = Cursor::new(Vec::new());
        let err = write_xlsx(
            &mut err_cursor,
            "too_big",
            &Values::Sequential(XLSX_MAX_ROWS),
            &[],
            XLSX_MAX_ROWS,
        )
        .unwrap_err();
        assert!(err.to_string().contains("1,048,575"));
        let many_cols: Vec<Column<'_>> = (0..XLSX_MAX_COLS)
            .map(|_| Column {
                name: Some("c"),
                kind: "integer",
                shape: "number",
                cells: Values::Sequential(0),
            })
            .collect();
        let col_err = write_xlsx(
            &mut Cursor::new(Vec::new()),
            "too_wide",
            &Values::Sequential(0),
            &many_cols,
            0,
        )
        .unwrap_err();
        assert!(col_err.to_string().contains("16,383"));

        // 0-row and 0-column exports produce valid CSV and valid XLSX without <autoFilter>.
        let mut empty_csv = Vec::new();
        write_csv(Cursor::new(&mut empty_csv), &Values::Sequential(0), &[], 0).unwrap();
        assert_eq!(String::from_utf8(empty_csv).unwrap(), "\"Row\"\r\n");
        let mut empty_xlsx = Cursor::new(Vec::new());
        write_xlsx(&mut empty_xlsx, "empty", &Values::Sequential(0), &[], 0).unwrap();
        let empty_sheet = read_entry(&empty_xlsx.into_inner(), "xl/worksheets/sheet1.xml");
        assert!(empty_sheet.contains("<dimension ref=\"A1:A1\"/>"));
        assert!(!empty_sheet.contains("<autoFilter"));

        // Invalid format never creates a file on disk.
        let dir = publish::TestDir::new();
        let tmp = dir.0.join("badfmt.csv");
        let cpath = CString::new(tmp.to_string_lossy().as_ref()).unwrap();
        let ctitle = CString::new("t").unwrap();
        let names_disp = Display {
            name: std::ptr::null(),
            kind: std::ptr::null(),
            shape: std::ptr::null(),
            text: std::ptr::null(),
            read_chars: None,
            integers: std::ptr::null(),
            logical: std::ptr::null(),
            order: std::ptr::null(),
            raw: std::ptr::null(),
            real: std::ptr::null(),
            pairs: std::ptr::null(),
            size: 0,
        };
        let mut bytes_out = 0u64;
        let mut err_out = std::ptr::null_mut();
        let ok = unsafe {
            r4vs_export_table(
                cpath.as_ptr(),
                99,
                ctitle.as_ptr(),
                0,
                &names_disp,
                1,
                &mut bytes_out,
                &mut err_out,
            )
        };
        assert_eq!(ok, 0);
        assert!(!err_out.is_null());
        unsafe { r4vs_free_error(err_out) };
        assert!(
            !tmp.exists(),
            "invalid format must not create a partial file"
        );
    }

    #[test]
    fn export_preserves_a_file_created_or_edited_while_writing() {
        let dir = publish::TestDir::new();
        let dest = dir.0.join("data.csv");
        for content in ["new", "edited by the user"] {
            let result = publish::write(&dest, |mut out| {
                out.write_all(b"export")?;
                std::fs::write(&dest, content)?;
                Ok(6)
            });
            assert!(result.is_err());
            assert_eq!(std::fs::read_to_string(&dest).unwrap(), content);
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
        }
        let replacement = dir.0.join("replacement.csv");
        let modified = dest.metadata().unwrap().modified().unwrap();
        let result = publish::write(&dest, |_| {
            std::fs::write(&replacement, b"edited by a person")?;
            let file = std::fs::File::options().write(true).open(&replacement)?;
            file.set_modified(modified)?;
            drop(file);
            assert_eq!(replacement.metadata()?.len(), dest.metadata()?.len());
            std::fs::rename(&replacement, &dest)?;
            Ok(0)
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"edited by a person");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn failed_export_keeps_original_and_cleans_up_before_retry() {
        let dir = publish::TestDir::new();
        let dest = dir.0.join("år.csv");
        std::fs::write(&dest, b"original").unwrap();
        let failed = publish::write(&dest, |mut out| {
            out.write_all(b"partial")?;
            Err(io::Error::other("injected write failure"))
        });
        assert!(failed.is_err());
        let panic = std::panic::catch_unwind(|| {
            publish::write(&dest, |mut out| {
                out.write_all(b"partial")?;
                panic!("injected writer panic")
            })
        });
        assert!(panic.is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
        let bytes =
            publish::write(&dest, |out| write_csv(out, &Values::Sequential(1), &[], 1)).unwrap();
        let exported = std::fs::read(&dest).unwrap();
        assert_eq!(exported, b"\"Row\"\r\n\"1\"\r\n");
        assert_eq!(bytes, exported.len() as u64);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }
}
