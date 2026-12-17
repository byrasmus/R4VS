//! Write the final approved table directly from the selected R process.
use serde::{Serialize, Serializer, ser::SerializeSeq};
use std::ffi::{CStr, c_char};
use std::io::{self, BufWriter, Write};
use std::slice;

#[repr(C)]
struct Display {
    name: *const c_char,
    kind: *const c_char,
    shape: *const c_char,
    text: *const *const c_char,
    integers: *const i32,
    order: *const i32,
    size: usize,
}

enum Values<'a> {
    Sequential(usize),
    Integers(&'a [i32], Option<&'a [i32]>),
    Text(&'a [*const c_char]),
}

impl Values<'_> {
    // SAFETY: view.c roots every string and validates the vector length. The
    // references and pointer index are immutable until this call returns.
    unsafe fn borrow(d: &Display, rows: usize, names: bool) -> io::Result<Values<'_>> {
        if rows == 0 {
            return Ok(Values::Sequential(0));
        }
        if !d.integers.is_null() {
            let order =
                (!d.order.is_null()).then(|| unsafe { slice::from_raw_parts(d.order, rows) });
            let len = if order.is_some() { d.size } else { rows };
            return Ok(Values::Integers(
                unsafe { slice::from_raw_parts(d.integers, len) },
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
        // Validate before writing the marker. Never emit a prefix on bad input.
        for &ptr in strings {
            if !ptr.is_null() && unsafe { CStr::from_ptr(ptr) }.to_str().is_err() {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(Values::Text(strings))
    }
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
                for i in 0..order.unwrap_or(values).len() {
                    let row = order.map_or(i, |indices| indices[i] as usize - 1);
                    match values[row] {
                        i32::MIN => seq.serialize_element(&())?,
                        value => seq.serialize_element(&format_args!("{value}"))?,
                    }
                }
            }
            Self::Text(strings) => {
                for &ptr in *strings {
                    if ptr.is_null() {
                        seq.serialize_element(&())?;
                    } else {
                        // SAFETY: view.c holds the original string through this write.
                        let value = unsafe { CStr::from_ptr(ptr) }
                            .to_str()
                            .map_err(serde::ser::Error::custom)?;
                        seq.serialize_element(value)?;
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
        order: order.as_ptr(),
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
