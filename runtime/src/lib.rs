//! Synchronous entry points for the registered R routines in view.c.
mod image;
mod share;
mod table;
mod window;

use serde::Deserialize;
use std::ffi::{CStr, c_char};
use std::slice;
use table::{Bin, Choice, Codes, Column, Data, Facet, Layout, Numbers, View};

#[repr(C)]
struct Input {
    col: u32,
    kind: i32,
    name: *const c_char,
    real: *const f64,
    integer: *const i32,
    clock: *const f64,
    strings: *const *const c_char,
    size: usize,
}

#[derive(Deserialize)]
struct Request {
    table: window::Window,
}

// SAFETY: view.c constructs descriptors only for rooted R vectors of the checked
// lengths. The descriptor and every referenced buffer live through this call.
// No R API or callback runs while Rust borrows them. No borrow enters the cache.
unsafe fn column(input: &Input, rows: usize, facet: Option<u32>) -> Result<Column<'_>, String> {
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
        5 => Layout::Factor,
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
    if input.size > 0 && (input.strings.is_null() || !input.strings.is_aligned()) {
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
        let strings = if input.size == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(input.strings, input.size) }
        };
        let mut labels = Vec::new();
        let mut codes = Vec::with_capacity(if layout == Layout::Text { rows } else { 0 });
        let mut positions = Vec::new();
        let mut missing_level = None;
        let mut dictionary = hashbrown::HashMap::new();
        for (position, &ptr) in strings.iter().enumerate() {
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
            let text = unsafe { CStr::from_ptr(ptr) }
                .to_str()
                .map_err(|e| e.to_string())?;
            if layout == Layout::Factor {
                labels.push(text);
            } else if facet != Some(input.col) {
                // Only a facet needs distinct labels. Sorting groups equal keys itself.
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
        let codes = if layout == Layout::Factor {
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

#[test]
fn factor_query_borrows_codes_and_labels() {
    let codes = [1, i32::MIN, 1];
    let labels = [c"abc".as_ptr()];
    let input = Input {
        col: 0,
        kind: 5,
        name: c"x".as_ptr(),
        real: std::ptr::null(),
        integer: codes.as_ptr(),
        clock: std::ptr::null(),
        strings: labels.as_ptr(),
        size: labels.len(),
    };
    // SAFETY: local buffers and static labels outlive the column.
    let borrowed = unsafe { column(&input, codes.len(), None) }.unwrap();
    let Data::Text {
        codes: Codes::Factor(slice, None),
        labels: names,
    } = borrowed.data
    else {
        panic!()
    };
    assert_eq!(slice.as_ptr(), codes.as_ptr());
    assert_eq!(names[0].as_ptr(), labels[0].cast());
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
        size: 0,
    };
    let mut indices = [0; 5];
    let mut report = Report::default();
    // SAFETY: the three buffers are disjoint, initialized and live for both calls.
    unsafe {
        let borrowed = column(&input, values.len(), None).unwrap();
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
        input.real = std::ptr::null();
        assert!(column(&input, values.len(), None).is_err());
    }
}

// Only derived indices, counts, bins or a diagnostic survive the borrow.
// C reads the slices synchronously under R_ExecWithCleanup, including on R errors.
#[repr(C)]
#[derive(Default)]
struct Report {
    owner: *mut Facet,
    choices: *const Choice,
    listed: usize,
    bins: *const Bin,
    spans: usize,
    missing: usize,
    distinct: usize,
    error: *mut c_char,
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
                view.columns.insert(input.col, unsafe {
                    column(input, rows, request.table.find.facet)?
                });
            }
            let out = if rows == 0 {
                &mut [][..]
            } else {
                unsafe { slice::from_raw_parts_mut(indices, rows) }
            };
            // Join every worker before returning control to R.
            let (count, facet) = rayon::ThreadPoolBuilder::new()
                .build_scoped(
                    |worker| worker.run(),
                    |pool| pool.install(|| view.query(&request.table, locale, out)),
                )
                .map_err(|e| e.to_string())??;
            if let Some(facet) = facet {
                let facet = Box::new(facet);
                *report = Report {
                    choices: facet.values.as_ptr(),
                    listed: facet.values.len(),
                    bins: facet.bins.as_ptr(),
                    spans: facet.bins.len(),
                    missing: facet.missing,
                    distinct: facet.distinct,
                    owner: Box::into_raw(facet),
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
                .unwrap_or_else(|| "Rust viewer query failed".into());
            report.error = std::ffi::CString::new(error).unwrap_or_default().into_raw();
            -1
        }
    }
}
