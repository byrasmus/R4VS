//! Synchronous entry points for the registered R routines in view.c.
mod collation;
mod export;
mod image;
mod share;
mod table;
mod window;

use serde::Deserialize;
use std::ffi::{CStr, c_char, c_void};
use std::io::{self, BufWriter, Write};
use std::slice;
use std::sync::OnceLock;
use table::{Bin, Choice, Codes, Column, Data, Facet, Layout, Numbers, View};

pub(crate) type ReadChars =
    unsafe extern "C" fn(*const c_void, *const i32, usize, usize, *mut *const c_char);
pub(crate) const CHAR_BATCH: usize = 256;

// Process-lifetime Rayon pool. r4vsview is never unloaded (view.c), so this static
// intentionally never drops (avoiding Windows DllMain thread-join deadlock). r4vs_query
// is called only from the parent R session loop, never from a Unix fork() child.
fn query_pool() -> Result<&'static rayon::ThreadPool, String> {
    static POOL: OnceLock<Result<rayon::ThreadPool, String>> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub(crate) fn valid_marker(marker: &str) -> bool {
    marker.len() == 32 && marker.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn single_line_object(header: &str) -> bool {
    header.starts_with('{') && header.ends_with('}') && !header.contains(['\n', '\r'])
}

pub(crate) fn deliver_frame<W: Write>(
    out: W,
    write: impl FnOnce(&mut BufWriter<W>) -> io::Result<()>,
) -> i32 {
    // Once output starts only a complete frame keeps the channel usable.
    // Disarm BufWriter's drop flush even on a failed write or panic.
    let mut pipe = BufWriter::with_capacity(64 * 1024, out);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write(&mut pipe)));
    let _ = pipe.into_parts();
    if matches!(result, Ok(Ok(()))) { 1 } else { -1 }
}

#[repr(C)]
struct Input {
    col: u32,
    kind: i32,
    name: *const c_char,
    real: *const f64,
    integer: *const i32,
    clock: *const f64,
    strings: *const c_void,
    read_chars: Option<ReadChars>,
    size: usize,
}

#[derive(Deserialize)]
struct Request {
    table: window::Window,
}

// SAFETY: view.c constructs descriptors only for stabilized, rooted R vectors
// of the checked lengths. The descriptor and every referenced buffer live
// through this call. `column()` runs synchronously on the R main thread before
// Rayon work starts; `read_chars` invokes only non-allocating `CHAR()` on those
// rooted `STRSXP` elements. No borrow enters the cache or escapes the call.
unsafe fn column(input: &Input, rows: usize, listed: bool) -> Result<Column<'_>, String> {
    if input.kind == 4 && input.size != rows {
        return Err("Invalid column descriptor".into());
    }
    let name = (!input.name.is_null())
        .then(|| unsafe { CStr::from_ptr(input.name) }.to_str())
        .transpose()
        .map_err(|e| e.to_string())?;
    let layout = match input.kind {
        1 => Layout::Number,
        2 => Layout::Date,
        3 => Layout::Time,
        4 => Layout::Text,
        5 | 6 => Layout::Factor,
        _ => return Err("Invalid column type".into()),
    };
    if rows > 0 {
        let valid = match layout {
            Layout::Text => true,
            Layout::Factor => !input.integer.is_null() && input.integer.is_aligned(),
            _ if input.real.is_null() => !input.integer.is_null() && input.integer.is_aligned(),
            _ => input.real.is_aligned(),
        };
        if !valid
            || (layout == Layout::Time && (input.clock.is_null() || !input.clock.is_aligned()))
        {
            return Err("Invalid column buffer".into());
        }
    }
    if input.size > 0 && (input.strings.is_null() || input.read_chars.is_none()) {
        return Err("Invalid text buffer".into());
    }
    let integers = || {
        if rows == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(input.integer, rows) }
        }
    };
    let data = if matches!(layout, Layout::Text | Layout::Factor) {
        let mut labels = Vec::with_capacity(if layout == Layout::Factor || !listed {
            input.size
        } else {
            0
        });
        let mut codes = Vec::with_capacity(if layout == Layout::Text { rows } else { 0 });
        let mut positions = Vec::new();
        let mut missing_level = None;
        // foldhash avoids SipHash overhead on 1M-row string dictionaries (1.37–1.63x faster than std).
        let mut dictionary = hashbrown::HashMap::new();
        if let Some(read) = input.read_chars.filter(|_| input.size > 0) {
            let mut batch = [std::ptr::null::<c_char>(); CHAR_BATCH];
            let mut start = 0;
            while start < input.size {
                let count = (input.size - start).min(CHAR_BATCH);
                // SAFETY: view.c roots the STRSXP of length input.size for the whole query.
                unsafe {
                    read(
                        input.strings,
                        std::ptr::null(),
                        start,
                        count,
                        batch.as_mut_ptr(),
                    )
                };
                for (offset, &ptr) in batch[..count].iter().enumerate() {
                    let position = start + offset;
                    if ptr.is_null() {
                        if layout == Layout::Factor {
                            if missing_level.replace(labels.len() as u32).is_some() {
                                return Err("Duplicate missing factor level".into());
                            }
                            labels.push("");
                        } else {
                            codes.push(u32::MAX);
                        }
                        continue;
                    }
                    // SAFETY: CHAR(SEXP) points into rooted R string storage valid for 'a.
                    let text = unsafe { CStr::from_ptr(ptr) }
                        .to_str()
                        .map_err(|e| e.to_string())?;
                    if layout == Layout::Factor {
                        labels.push(text);
                    } else if !listed {
                        // Only a summary needs distinct labels. Sorting groups equal keys itself.
                        codes.push(labels.len() as u32);
                        labels.push(text);
                    } else {
                        codes.push(*dictionary.entry(text).or_insert_with(|| {
                            positions.push(position as u32);
                            labels.push(text);
                            labels.len() as u32 - 1
                        }));
                    }
                }
                start += count;
            }
        }
        let codes = if input.kind == 6 {
            let values = integers();
            if labels.len() != 2
                || missing_level.is_some()
                || values.iter().any(|&v| !matches!(v, 0 | 1 | i32::MIN))
            {
                return Err("Invalid logical column".into());
            }
            Codes::Logical(values)
        } else if layout == Layout::Factor {
            let values = integers();
            if values
                .iter()
                .any(|&code| code != i32::MIN && !(1..=labels.len() as i32).contains(&code))
            {
                return Err(format!(
                    "Invalid factor code in {}",
                    name.unwrap_or("unnamed column")
                ));
            }
            Codes::Factor(values, missing_level)
        } else {
            Codes::Dictionary {
                rows: codes,
                positions,
            }
        };
        Data::Text { labels, codes }
    } else {
        let real = |ptr| {
            if rows == 0 {
                &[][..]
            } else {
                unsafe { slice::from_raw_parts(ptr, rows) }
            }
        };
        let values = if input.real.is_null() {
            Numbers::Integer(integers())
        } else {
            Numbers::Real(real(input.real))
        };
        let clock = (layout == Layout::Time).then(|| real(input.clock));
        Data::Number { values, clock }
    };
    Ok(Column::new(name, layout, data))
}

#[cfg(test)]
pub(crate) unsafe extern "C" fn test_read_chars(
    items: *const c_void,
    order: *const i32,
    start: usize,
    count: usize,
    out: *mut *const c_char,
) {
    let values = items.cast::<*const c_char>();
    for j in 0..count {
        let index = if order.is_null() {
            start + j
        } else {
            (unsafe { *order.add(start + j) } - 1) as usize
        };
        unsafe { *out.add(j) = *values.add(index) };
    }
}

#[test]
fn factor_and_text_queries_borrow_labels_across_batches() {
    let codes = [1, i32::MIN, 1];
    let labels = [c"abc".as_ptr()];
    let mut input = Input {
        col: 0,
        kind: 5,
        name: c"x".as_ptr(),
        real: std::ptr::null(),
        integer: codes.as_ptr(),
        clock: std::ptr::null(),
        strings: labels.as_ptr().cast(),
        read_chars: Some(test_read_chars),
        size: labels.len(),
    };
    // SAFETY: local buffers and static labels outlive the column.
    let borrowed = unsafe { column(&input, codes.len(), false) }.unwrap();
    let Data::Text {
        codes: Codes::Factor(slice, None),
        labels: names,
    } = borrowed.data
    else {
        panic!()
    };
    assert_eq!(slice.as_ptr(), codes.as_ptr());
    assert_eq!(names[0].as_ptr(), labels[0].cast());

    let logical = [0, 1, i32::MIN];
    let names = [c"FALSE".as_ptr(), c"TRUE".as_ptr()];
    let flags = Input {
        kind: 6,
        integer: logical.as_ptr(),
        strings: names.as_ptr().cast(),
        size: names.len(),
        ..input
    };
    // SAFETY: the stabilized logical vector and both R labels outlive this query.
    let borrowed = unsafe { column(&flags, logical.len(), false) }.unwrap();
    let Data::Text {
        codes: Codes::Logical(values),
        ..
    } = borrowed.data
    else {
        panic!()
    };
    assert_eq!(values.as_ptr(), logical.as_ptr());

    // Missing reader callback is rejected instead of dereferencing null.
    input.read_chars = None;
    assert!(unsafe { column(&input, codes.len(), false) }.is_err());

    // Multi-batch text column (> CHAR_BATCH) borrows every original string and tracks positions.
    let total = CHAR_BATCH * 2 + 17;
    let mut many = vec![c"alpha".as_ptr(); total];
    many[0] = std::ptr::null();
    many[CHAR_BATCH] = c"beta".as_ptr();
    many[total - 1] = c"gamma".as_ptr();
    let text_input = Input {
        col: 0,
        kind: 4,
        name: c"t".as_ptr(),
        real: std::ptr::null(),
        integer: std::ptr::null(),
        clock: std::ptr::null(),
        strings: many.as_ptr().cast(),
        read_chars: Some(test_read_chars),
        size: many.len(),
    };
    let text_col = unsafe { column(&text_input, many.len(), true) }.unwrap();
    let Data::Text {
        codes: Codes::Dictionary { rows, positions },
        labels: dict,
    } = text_col.data
    else {
        panic!()
    };
    assert_eq!(rows.len(), total);
    assert_eq!(rows[0], u32::MAX);
    assert_eq!(dict, ["alpha", "beta", "gamma"]);
    assert_eq!(positions, [1, CHAR_BATCH as u32, (total - 1) as u32]);
    assert_eq!(dict[1].as_ptr(), many[CHAR_BATCH].cast());
}

#[test]
fn deliver_frame_catches_panics_without_flushing_partial_bytes() {
    let mut out = Vec::new();
    let status = deliver_frame(&mut out, |pipe| {
        pipe.write_all(b"partial")?;
        panic!("boom");
    });
    assert_eq!(status, -1);
    assert!(out.is_empty());
}

#[test]
fn numeric_query_borrows_the_input_and_writes_the_callers_indices() {
    let values = [2.0, -0.0, 0.0, f64::NAN, -1.0];
    let mut input = Input {
        col: 0,
        kind: 1,
        name: c"x".as_ptr(),
        real: values.as_ptr(),
        integer: std::ptr::null(),
        clock: std::ptr::null(),
        strings: std::ptr::null(),
        read_chars: None,
        size: 0,
    };
    let mut indices = [0; 5];
    let mut report = Report::default();
    // SAFETY: the three buffers are disjoint, initialized and live for both calls.
    unsafe {
        let borrowed = column(&input, values.len(), false).unwrap();
        let Data::Number {
            values: Numbers::Real(slice),
            ..
        } = borrowed.data
        else {
            panic!()
        };
        assert_eq!(slice.as_ptr(), values.as_ptr());
        let count = r4vs_query(
            cr#"{"table":{"row":0,"col":0,"sort":0,"down":false,"search":"","filters":[]}}"#
                .as_ptr(),
            c"".as_ptr(),
            &input,
            1,
            indices.as_mut_ptr(),
            values.len(),
            &mut report,
        );
        assert_eq!(count, 5);
        assert!(report.owner.is_null());
        assert_eq!(indices, [5, 2, 3, 1, 4]);
        // Interior NUL bytes in diagnostics are stripped instead of collapsing report.error to "".
        let mut bad_report = Report::default();
        let bad = r4vs_query(
            cr#"{"table":{"row":0,"col":0,"sort":null,"down":false,"search":"","filters":[{"col":0,"name":"a\u0000b","text":"","values":[]}]}}"#
                .as_ptr(),
            c"".as_ptr(),
            &input,
            1,
            indices.as_mut_ptr(),
            values.len(),
            &mut bad_report,
        );
        assert_eq!(bad, -1);
        assert!(!bad_report.error.is_null());
        let msg = CStr::from_ptr(bad_report.error).to_str().unwrap();
        assert_eq!(msg, "Column ab changed. Clear its filter to continue.");
        r4vs_release(&mut bad_report);
        input.real = std::ptr::null();
        assert!(column(&input, values.len(), false).is_err());
    }
}

// Only derived indices, counts, bins or a diagnostic survive the borrow.
// C reads the slices synchronously under R_ExecWithCleanup, including on R errors.
#[repr(C)]
#[derive(Default)]
struct Report {
    owner: *mut Summaries,
    items: *const Summary,
    count: usize,
    error: *mut c_char,
}

// The views borrow the heap storage of the facets beside them, which never moves.
struct Summaries {
    _facets: Vec<Facet>,
    views: Vec<Summary>,
}

#[repr(C)]
struct Summary {
    choices: *const Choice,
    listed: usize,
    bins: *const Bin,
    spans: usize,
    rows: usize,
    missing: usize,
    distinct: usize,
}

// SAFETY: view.c calls this exactly once on the same invocation's zero-initialized report.
#[unsafe(no_mangle)]
unsafe extern "C" fn r4vs_release(report: &mut Report) {
    if !report.owner.is_null() {
        drop(unsafe { Box::from_raw(report.owner) });
    }
    if !report.error.is_null() {
        drop(unsafe { std::ffi::CString::from_raw(report.error) });
    }
}

/// # Safety
/// Called only by view.c. Inputs satisfy column's contract. The two outputs
/// are initialized, disjoint, writable and not accessible to R during the call.
/// C owns the report until r4vs_release. Never unwind into C.
#[unsafe(no_mangle)]
unsafe extern "C" fn r4vs_query(
    request: *const c_char,
    locale: *const c_char,
    inputs: *const Input,
    n: usize,
    indices: *mut i32,
    rows: usize,
    report: &mut Report,
) -> i32 {
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<i32, String> {
            let request: Request =
                serde_json::from_slice(unsafe { CStr::from_ptr(request) }.to_bytes())
                    .map_err(|e| e.to_string())?;
            let locale = unsafe { CStr::from_ptr(locale) }
                .to_str()
                .map_err(|e| e.to_string())?;
            let mut view = View {
                rows,
                columns: Default::default(),
            };
            for input in unsafe { slice::from_raw_parts(inputs, n) } {
                let find = &request.table.find;
                let listed = find.facet == Some(input.col) || find.summaries.contains(&input.col);
                view.columns
                    .insert(input.col, unsafe { column(input, rows, listed)? });
            }
            let out = if rows == 0 {
                &mut [][..]
            } else {
                unsafe { slice::from_raw_parts_mut(indices, rows) }
            };
            // Structured fork-join inside install() guarantees every worker finishes
            // borrowing R storage before control returns to C.
            let (count, facets) =
                query_pool()?.install(|| view.query(&request.table, locale, out))?;
            if !facets.is_empty() {
                let views = facets.iter().map(|facet| Summary {
                    choices: facet.values.as_ptr(),
                    listed: facet.values.len(),
                    bins: facet.bins.as_ptr(),
                    spans: facet.bins.len(),
                    rows: facet.rows,
                    missing: facet.missing,
                    distinct: facet.distinct,
                });
                let owner = Box::new(Summaries {
                    views: views.collect(),
                    _facets: facets,
                });
                *report = Report {
                    items: owner.views.as_ptr(),
                    count: owner.views.len(),
                    owner: Box::into_raw(owner),
                    error: std::ptr::null_mut(),
                };
            }
            Ok(count as i32)
        }));
    match result {
        Ok(Ok(count)) => count,
        failure => {
            let error = failure
                .ok()
                .and_then(Result::err)
                .unwrap_or_else(|| "Rust viewer query failed".into())
                .replace('\0', "");
            let message = if error.is_empty() {
                "Rust viewer query failed".into()
            } else {
                error
            };
            report.error = std::ffi::CString::new(message)
                .expect("NUL bytes removed")
                .into_raw();
            -1
        }
    }
}
