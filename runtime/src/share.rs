//! Write the final approved table directly from the selected R process.
use crate::table::is_na;
use crate::{CHAR_BATCH, ReadChars, deliver_frame, single_line_object, valid_marker};
use serde::{Serialize, Serializer, ser::SerializeSeq};
use std::ffi::{CStr, c_char, c_void};
use std::fmt;
use std::io::{self, Write};
use std::slice;

#[repr(C)]
pub(crate) struct Display {
    pub(crate) name: *const c_char,
    pub(crate) kind: *const c_char,
    pub(crate) shape: *const c_char,
    pub(crate) text: *const c_void,
    pub(crate) read_chars: Option<ReadChars>,
    pub(crate) integers: *const i32,
    pub(crate) logical: *const i32,
    pub(crate) order: *const i32,
    pub(crate) raw: *const u8,
    pub(crate) real: *const f64,
    pub(crate) pairs: *const [f64; 2],
    pub(crate) size: usize,
}

// Shortest round-trip digits, including signed zero. Keep extreme exponents
// compact and use R spelling for infinities.
pub(crate) struct Decimal(pub(crate) f64);

impl fmt::Display for Decimal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let x = self.0;
        if x.is_infinite() {
            out.write_str(if x.is_sign_negative() { "-Inf" } else { "Inf" })
        } else if x != 0.0 && !(1e-4..1e15).contains(&x.abs()) {
            write!(out, "{x:e}")
        } else {
            write!(out, "{x}")
        }
    }
}

// Match R's iconv(sub = "byte") for malformed cells without allocating
// a replacement vector or losing the valid text between bad bytes.
pub(crate) struct ByteText<'a>(pub(crate) &'a [u8]);

impl fmt::Display for ByteText<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            out.write_str(chunk.valid())?;
            for byte in chunk.invalid() {
                write!(out, "<{byte:02x}>")?;
            }
        }
        Ok(())
    }
}

pub(crate) enum Values<'a> {
    Sequential(usize),
    Integers(&'a [i32], Option<&'a [i32]>),
    Logical(&'a [i32], Option<&'a [i32]>),
    Raw(&'a [u8], Option<&'a [i32]>),
    Real(&'a [f64], Option<&'a [i32]>),
    Complex(&'a [[f64; 2]], Option<&'a [i32]>),
    Text {
        items: *const c_void,
        order: Option<&'a [i32]>,
        rows: usize,
        read: ReadChars,
    },
}

impl Values<'_> {
    // SAFETY: view.c roots every vector, verifies Rcomplex layout and checks
    // every selected index. The inputs stay immutable until this call returns.
    pub(crate) unsafe fn borrow(d: &Display, rows: usize, names: bool) -> io::Result<Values<'_>> {
        if rows == 0 {
            return Ok(Values::Sequential(0));
        }
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let order = if d.order.is_null() {
            None
        } else {
            if !d.order.is_aligned() {
                return Err(invalid());
            }
            Some(unsafe { slice::from_raw_parts(d.order, rows) })
        };
        let len = if order.is_some() { d.size } else { rows };
        if !d.integers.is_null() {
            if !d.integers.is_aligned() {
                return Err(invalid());
            }
            return Ok(Values::Integers(
                unsafe { slice::from_raw_parts(d.integers, len) },
                order,
            ));
        }
        if !d.logical.is_null() {
            if !d.logical.is_aligned() {
                return Err(invalid());
            }
            return Ok(Values::Logical(
                unsafe { slice::from_raw_parts(d.logical, len) },
                order,
            ));
        }
        if !d.raw.is_null() {
            return Ok(Values::Raw(
                unsafe { slice::from_raw_parts(d.raw, len) },
                order,
            ));
        }
        if !d.real.is_null() {
            if !d.real.is_aligned() {
                return Err(invalid());
            }
            return Ok(Values::Real(
                unsafe { slice::from_raw_parts(d.real, len) },
                order,
            ));
        }
        if !d.pairs.is_null() {
            if !d.pairs.is_aligned() {
                return Err(invalid());
            }
            return Ok(Values::Complex(
                unsafe { slice::from_raw_parts(d.pairs, len) },
                order,
            ));
        }
        if d.text.is_null() {
            if names {
                return Ok(Values::Sequential(rows));
            }
            return Err(invalid());
        }
        let read = d.read_chars.ok_or_else(invalid)?;
        Ok(Values::Text {
            items: d.text,
            order,
            rows,
            read,
        })
    }
}

fn selected<'a, T>(values: &'a [T], order: Option<&'a [i32]>) -> impl Iterator<Item = &'a T> {
    (0..order.map_or(values.len(), <[i32]>::len))
        .map(move |i| &values[order.map_or(i, |indices| indices[i] as usize - 1)])
}

impl Serialize for Values<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        match self {
            Self::Sequential(n) => {
                for i in 1..=*n {
                    seq.serialize_element(&format_args!("{i}"))?;
                }
            }
            Self::Integers(values, order) => {
                for &value in selected(values, *order) {
                    if value == i32::MIN {
                        seq.serialize_element(&())?;
                    } else {
                        seq.serialize_element(&format_args!("{value}"))?;
                    }
                }
            }
            Self::Logical(values, order) => {
                for &value in selected(values, *order) {
                    seq.serialize_element(&match value {
                        i32::MIN => None,
                        0 => Some("FALSE"),
                        _ => Some("TRUE"),
                    })?;
                }
            }
            Self::Raw(values, order) => {
                for value in selected(values, *order) {
                    seq.serialize_element(&format_args!("{value:02x}"))?;
                }
            }
            Self::Real(values, order) => {
                for &value in selected(values, *order) {
                    if is_na(value) {
                        seq.serialize_element(&())?;
                    } else {
                        seq.serialize_element(&format_args!("{}", Decimal(value)))?;
                    }
                }
            }
            Self::Complex(values, order) => {
                for &[re, im] in selected(values, *order) {
                    if re.is_nan() || im.is_nan() {
                        seq.serialize_element(&())?;
                    } else {
                        let sign = if im.is_sign_negative() { '-' } else { '+' };
                        seq.serialize_element(&format_args!(
                            "{}{sign}{}i",
                            Decimal(re),
                            Decimal(im.abs())
                        ))?;
                    }
                }
            }
            Self::Text {
                items,
                order,
                rows,
                read,
            } => {
                let mut batch = [std::ptr::null::<c_char>(); CHAR_BATCH];
                let order_ptr = order.map_or(std::ptr::null(), <[i32]>::as_ptr);
                let mut start = 0;
                while start < *rows {
                    let count = (*rows - start).min(CHAR_BATCH);
                    // SAFETY: view.c roots the STRSXP and validated order[0..rows] within 1..=size.
                    unsafe { read(*items, order_ptr, start, count, batch.as_mut_ptr()) };
                    for &ptr in &batch[..count] {
                        if ptr.is_null() {
                            seq.serialize_element(&())?;
                        } else {
                            // SAFETY: view.c holds the original string through this write.
                            let value = unsafe { CStr::from_ptr(ptr) };
                            match value.to_str() {
                                Ok(text) => seq.serialize_element(text)?,
                                Err(_) => seq.serialize_element(&format_args!(
                                    "{}",
                                    ByteText(value.to_bytes())
                                ))?,
                            }
                        }
                    }
                    start += count;
                }
            }
        }
        seq.end()
    }
}

#[derive(Serialize)]
pub(crate) struct Column<'a> {
    pub(crate) name: Option<&'a str>,
    pub(crate) kind: &'a str,
    pub(crate) shape: &'a str,
    pub(crate) cells: Values<'a>,
}

struct Table<'a> {
    marker: &'a str,
    count: i32,
    prefix: &'a str,
    names: Values<'a>,
    columns: Vec<Column<'a>>,
}

// SAFETY: view.c supplies rooted, terminated metadata and one descriptor
// per column after the row names. Nothing borrowed can outlive the call.
pub(crate) unsafe fn borrow_columns<'a>(
    rows: usize,
    display: &'a [Display],
) -> io::Result<(Values<'a>, Vec<Column<'a>>)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let (names, data) = display.split_first().ok_or_else(invalid)?;
    let names = unsafe { Values::borrow(names, rows, true) }?;
    let mut columns = Vec::with_capacity(data.len());
    for d in data {
        let label = |ptr| {
            unsafe { CStr::from_ptr(ptr) }
                .to_str()
                .map_err(|_| invalid())
        };
        let name = (!d.name.is_null()).then(|| label(d.name)).transpose()?;
        columns.push(Column {
            name,
            kind: label(d.kind)?,
            shape: label(d.shape)?,
            cells: unsafe { Values::borrow(d, rows, false)? },
        });
    }
    Ok((names, columns))
}

// SAFETY: the C caller supplies rooted, terminated metadata and one descriptor
// per column after the row names. Nothing borrowed can outlive the call.
unsafe fn prepare<'a>(
    marker: &'a CStr,
    count: i32,
    header: &'a CStr,
    rows: usize,
    display: &'a [Display],
) -> io::Result<Table<'a>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let marker = marker.to_str().map_err(|_| invalid())?;
    let header = header.to_str().map_err(|_| invalid())?;
    if !valid_marker(marker) || !single_line_object(header) {
        return Err(invalid());
    }
    let prefix = header.strip_suffix('}').ok_or_else(invalid)?;
    let (names, columns) = unsafe { borrow_columns(rows, display) }?;
    Ok(Table {
        marker,
        count,
        prefix,
        names,
        columns,
    })
}

fn send(out: &mut impl Write, table: Table<'_>) -> io::Result<()> {
    let Table {
        marker,
        count,
        prefix,
        names,
        columns,
    } = table;
    write!(
        out,
        "\n{marker}{{\"count\":{count},\"table\":{prefix},\"names\":"
    )?;
    serde_json::to_writer(&mut *out, &names)?;
    out.write_all(b",\"columns\":")?;
    serde_json::to_writer(&mut *out, &columns)?;
    out.write_all(b"}}\n")?;
    out.flush()
}

// SAFETY: view.c holds the roots, validates sizes and raises errors only after
// this function returns. No R calls or R pointers cross the process boundary.
#[unsafe(no_mangle)]
unsafe extern "C" fn r4vs_share(
    marker: *const c_char,
    count: i32,
    header: *const c_char,
    rows: usize,
    display: *const Display,
    len: usize,
) -> i32 {
    let prepared = std::panic::catch_unwind(|| unsafe {
        prepare(
            CStr::from_ptr(marker),
            count,
            CStr::from_ptr(header),
            rows,
            slice::from_raw_parts(display, len),
        )
    });
    let Ok(Ok(table)) = prepared else {
        return 0;
    };
    deliver_frame(io::stdout().lock(), |pipe| send(pipe, table))
}

#[test]
fn direct_write_borrows_order_and_data_and_fails_closed_on_a_short_pipe() {
    let source = [-7, 42, i32::MIN];
    let order = [3, 1, 0];
    let column = Display {
        name: c"x".as_ptr(),
        kind: c"integer".as_ptr(),
        shape: c"number".as_ptr(),
        text: std::ptr::null(),
        read_chars: None,
        integers: source.as_ptr(),
        logical: std::ptr::null(),
        order: order.as_ptr(),
        raw: std::ptr::null(),
        real: std::ptr::null(),
        pairs: std::ptr::null(),
        size: source.len(),
    };
    // SAFETY: the two selected row numbers are valid and both arrays outlive the write.
    let cells = unsafe { Values::borrow(&column, 2, false) }.unwrap();
    let Values::Integers(data, Some(indices)) = cells else {
        panic!()
    };
    assert_eq!(data.as_ptr(), source.as_ptr());
    assert_eq!(indices.as_ptr(), order.as_ptr());
    assert_eq!(serde_json::to_string(&cells).unwrap(), r#"[null,"-7"]"#);
    let flags = [0, 1, i32::MIN];
    let logical = Display {
        integers: std::ptr::null(),
        logical: flags.as_ptr(),
        ..column
    };
    // SAFETY: the same two indices select entries in both three-element vectors.
    let Values::Logical(data, Some(indices)) =
        (unsafe { Values::borrow(&logical, 2, false) }).unwrap()
    else {
        panic!()
    };
    assert_eq!(data.as_ptr(), flags.as_ptr());
    assert_eq!(indices.as_ptr(), order.as_ptr());
    let bytes = [0, 10, 255];
    let raw = Display {
        integers: std::ptr::null(),
        raw: bytes.as_ptr(),
        ..column
    };
    // SAFETY: bytes and the validated order are live through the borrow.
    let Values::Raw(data, Some(indices)) = (unsafe { Values::borrow(&raw, 2, false) }).unwrap()
    else {
        panic!()
    };
    assert_eq!(data.as_ptr(), bytes.as_ptr());
    assert_eq!(indices.as_ptr(), order.as_ptr());
    let doubles = [f64::MAX, 42.0, -0.0];
    let column = Display {
        integers: std::ptr::null(),
        real: doubles.as_ptr(),
        ..column
    };
    // SAFETY: the three doubles share the validated order and live through serialization.
    let real = unsafe { Values::borrow(&column, 2, false) }.unwrap();
    let Values::Real(data, Some(indices)) = real else {
        panic!()
    };
    assert_eq!(data.as_ptr(), doubles.as_ptr());
    assert_eq!(indices.as_ptr(), order.as_ptr());
    assert_eq!(
        serde_json::to_string(&real).unwrap(),
        r#"["-0","1.7976931348623157e308"]"#
    );
    let pairs = [[1.0, -0.0], [42.0, 3.0], [0.0, f64::NAN]];
    let column = Display {
        real: std::ptr::null(),
        pairs: pairs.as_ptr(),
        ..column
    };
    // SAFETY: the three pairs and their order remain live throughout this call.
    let complex = unsafe { Values::borrow(&column, 2, false) }.unwrap();
    let Values::Complex(data, Some(indices)) = complex else {
        panic!()
    };
    assert_eq!(data.as_ptr(), pairs.as_ptr());
    assert_eq!(indices.as_ptr(), order.as_ptr());
    assert_eq!(serde_json::to_string(&complex).unwrap(), r#"[null,"1-0i"]"#);
    let bad_utf8 = b"a\xffb\0";
    let strings = [
        c"first".as_ptr(),
        bad_utf8.as_ptr().cast(),
        std::ptr::null(),
    ];
    let text_col = Display {
        integers: std::ptr::null(),
        pairs: std::ptr::null(),
        text: strings.as_ptr().cast(),
        read_chars: Some(crate::test_read_chars),
        ..column
    };
    // SAFETY: strings and order live through serialization.
    let text_values = unsafe { Values::borrow(&text_col, 2, false) }.unwrap();
    let Values::Text {
        items,
        order: Some(indices),
        rows: 2,
        ..
    } = text_values
    else {
        panic!()
    };
    assert_eq!(items, strings.as_ptr().cast());
    assert_eq!(indices.as_ptr(), order.as_ptr());
    assert_eq!(
        serde_json::to_string(&text_values).unwrap(),
        r#"[null,"first"]"#
    );
    let unordered = Display {
        order: std::ptr::null(),
        ..text_col
    };
    let all_text = unsafe { Values::borrow(&unordered, 3, false) }.unwrap();
    assert_eq!(
        serde_json::to_string(&all_text).unwrap(),
        r#"["first","a<ff>b",null]"#
    );
    let missing_reader = Display {
        read_chars: None,
        ..unordered
    };
    assert!(unsafe { Values::borrow(&missing_reader, 3, false) }.is_err());

    // Multi-batch (> CHAR_BATCH) ordered text serialization.
    let many_len = CHAR_BATCH + 5;
    let many_strings: Vec<*const c_char> = (0..many_len)
        .map(|i| {
            if i == many_len - 1 {
                c"last".as_ptr()
            } else {
                c"ok".as_ptr()
            }
        })
        .collect();
    let rev_order: Vec<i32> = (1..=many_len as i32).rev().collect();
    let many_col = Display {
        integers: std::ptr::null(),
        pairs: std::ptr::null(),
        text: many_strings.as_ptr().cast(),
        read_chars: Some(crate::test_read_chars),
        order: rev_order.as_ptr(),
        size: many_len,
        ..column
    };
    let many_values = unsafe { Values::borrow(&many_col, many_len, false) }.unwrap();
    let encoded: Vec<String> =
        serde_json::from_str(&serde_json::to_string(&many_values).unwrap()).unwrap();
    assert_eq!(encoded.len(), many_len);
    assert_eq!(encoded[0], "last");
    assert_eq!(encoded[many_len - 1], "ok");

    let mut buffer = [0; 8];
    let table = Table {
        marker: "abc",
        count: 1,
        prefix: r#"{"rows":2"#,
        names: Values::Sequential(2),
        columns: vec![Column {
            name: Some("x"),
            kind: "integer",
            shape: "number",
            cells,
        }],
    };
    assert_eq!(deliver_frame(&mut buffer[..], |pipe| send(pipe, table)), -1);
    assert_eq!(&buffer[..4], b"\nabc");
}
