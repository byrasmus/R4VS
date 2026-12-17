use rayon::prelude::*;

pub fn filter(
    values: impl Iterator<Item = f64>,
    keep: &mut [bool],
    min: f64,
    max: f64,
    present: bool,
    missing: bool,
) {
    for (keep, value) in std::iter::zip(keep, values) {
        let inside = present & (value >= min) & (value <= max);
        *keep &= if value.is_nan() { missing } else { inside };
    }
}

pub fn write_order(
    rows: impl Iterator<Item = usize>,
    keep: Option<&[bool]>,
    out: &mut [i32],
) -> usize {
    let mut count = 0;
    for row in rows {
        if keep.is_none_or(|k| k[row]) {
            out[count] = row as i32 + 1;
            count += 1;
        }
    }
    count
}

pub fn numeric_order(
    len: usize,
    at: impl Fn(usize) -> f64 + Sync,
    down: bool,
    keep: Option<&[bool]>,
    out: &mut [i32],
) -> usize {
    let mut rows: Vec<(u64, u32)> = (0..len)
        .into_par_iter()
        .map(|row| {
            // Negate before normalizing signed zeros. Ties still use the original row.
            let value = if down { -at(row) } else { at(row) };
            // With these bits flipped, integers order as the numbers do.
            let bits = (value + 0.0).to_bits();
            let flip = (bits as i64 >> 63) as u64 | 1 << 63;
            let key = if value.is_nan() {
                u64::MAX
            } else {
                bits ^ flip
            };
            (key, row as u32)
        })
        .collect();
    rows.par_sort_unstable();
    write_order(rows.into_iter().map(|(_, row)| row as usize), keep, out)
}
