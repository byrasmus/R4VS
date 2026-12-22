//! Write the final approved table directly from the selected R process.
use crate::table::is_na;
use serde::{Serialize, Serializer, ser::SerializeSeq};
use std::ffi::{CStr, c_char};
use std::fmt;
use std::io::{self, BufWriter, Write};
use std::slice;

#[repr(C)]
struct Display {
    name: *const c_char,
    kind: *const c_char,
    shape: *const c_char,
    text: *const *const c_char,
    integers: *const i32,
    logical: *const i32,
    order: *const i32,
    raw: *const u8,
    real: *const f64,
    pairs: *const [f64; 2],
    size: usize,
}

// Shortest round-trip digits, including signed zero. Keep extreme exponents
// compact and use R spelling for infinities.
struct Decimal(f64);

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
struct ByteText<'a>(&'a [u8]);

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

enum Values<'a> {
    Sequential(usize),
    Integers(&'a [i32], Option<&'a [i32]>),
    Logical(&'a [i32], Option<&'a [i32]>),
    Raw(&'a [u8], Option<&'a [i32]>),
    Real(&'a [f64], Option<&'a [i32]>),
    Complex(&'a [[f64; 2]], Option<&'a [i32]>),
    Text(&'a [*const c_char]),
}

impl Values<'_> {
    // SAFETY: view.c roots every vector, verifies Rcomplex layout and checks
    // every selected index. The inputs stay immutable until this call returns.
    unsafe fn borrow(d: &Display, rows: usize, names: bool) -> io::Result<Values<'_>> {
        if rows == 0 {
            return Ok(Values::Sequential(0));
        }
        let order = (!d.order.is_null()).then(|| unsafe { slice::from_raw_parts(d.order, rows) });
        let len = if order.is_some() { d.size } else { rows };
        if !d.integers.is_null() {
            return Ok(Values::Integers(
                unsafe { slice::from_raw_parts(d.integers, len) },
                order,
            ));
        }
        if !d.logical.is_null() {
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
            return Ok(Values::Real(
                unsafe { slice::from_raw_parts(d.real, len) },
                order,
            ));
        }
        if !d.pairs.is_null() {
            return Ok(Values::Complex(
                unsafe { slice::from_raw_parts(d.pairs, len) },
                order,
            ));
        }
        if d.text.is_null() {
            if names {
                return Ok(Values::Sequential(rows));
            }
            return Err(io::ErrorKind::InvalidData.into());
        }
        let strings = unsafe { slice::from_raw_parts(d.text, rows) };
        Ok(Values::Text(strings))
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
            Self::Text(strings) => {
                for &ptr in *strings {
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
            }
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct Column<'a> {
    name: Option<&'a str>,
    kind: &'a str,
    shape: &'a str,
    cells: Values<'a>,
}

struct Table<'a> {
    marker: &'a str,
    count: i32,
    prefix: &'a str,
    names: Values<'a>,
    columns: Vec<Column<'a>>,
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
    let prefix = header.strip_suffix('}').ok_or_else(invalid)?;
    if marker.len() != 32
        || !marker.bytes().all(|b| b.is_ascii_hexdigit())
        || !prefix.starts_with('{')
        || prefix.contains(['\n', '\r'])
    {
        return Err(invalid());
    }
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
    deliver(io::stdout().lock(), table)
}

fn deliver(out: impl Write, table: Table<'_>) -> i32 {
    // Once output starts only a complete frame can keep the channel usable.
    // Disarm BufWriter's drop flush even on a failed write.
    let mut pipe = BufWriter::new(out);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| send(&mut pipe, table)));
    let _ = pipe.into_parts();
    if matches!(result, Ok(Ok(()))) { 1 } else { -1 }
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
    assert_eq!(deliver(&mut buffer[..], table), -1);
    assert_eq!(&buffer[..4], b"\nabc");
}
