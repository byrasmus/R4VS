use super::Function;

const INDEX: &str = include_str!(concat!(env!("OUT_DIR"), "/functions.tsv"));

pub fn version() -> &'static str {
    INDEX.lines().next().unwrap_or_default()
}

pub fn functions() -> Vec<Function> {
    let mut index: Vec<_> = INDEX
        .lines()
        .skip(1)
        .map(|line| {
            // This is a private build artifact generated from the standard R libraries.
            let mut fields = line.split('\t');
            let mut next = || fields.next().unwrap_or_default().to_owned();
            let origin = next();
            let name = next();
            let summary = next();
            let example = next();
            let n = next().parse::<usize>().unwrap_or_default();
            let args = fields.by_ref().take(n).map(str::to_owned).collect();
            let n = fields
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or_default();
            let extra = fields.by_ref().take(n).map(str::to_owned).collect();
            let mut docs = Vec::new();
            while let (Some(key), Some(text)) = (fields.next(), fields.next()) {
                docs.push((key, text));
            }
            Function {
                origin,
                name,
                summary,
                example,
                args,
                extra,
                docs,
            }
        })
        .collect();
    index.sort_by(|a, b| a.name.cmp(&b.name));
    index
}
