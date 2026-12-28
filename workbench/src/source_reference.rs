use super::{Card, Function, REFERENCE, Source, identifier, parameters};

#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Deserialize))]
pub struct Page {
    pub version: String,
    pub exports: Option<Vec<String>>,
    pub title: Option<String>,
    pub usage: Option<String>,
    pub example: Option<String>,
    pub docs: Option<Vec<(String, String)>>,
}

pub struct Library {
    pub name: String,
    pub attached: bool,
    error: Option<String>,
    functions: Vec<Function>,
}

impl Library {
    pub fn matching(&self, prefix: &str) -> &[Function] {
        let start = self.functions.partition_point(|f| f.name.as_str() < prefix);
        let rest = &self.functions[start..];
        &rest[..rest.partition_point(|f| f.name.starts_with(prefix))]
    }
}

pub fn bundled(name: &str) -> bool {
    static PACKAGES: std::sync::LazyLock<std::collections::HashSet<&str>> =
        std::sync::LazyLock::new(|| REFERENCE.iter().map(|f| f.origin.as_str()).collect());
    PACKAGES.contains(name)
}

impl Source {
    pub fn next_library(&self) -> Option<Card> {
        self.attached
            .iter()
            .filter(|name| name.as_str() != "datasets")
            .filter_map(|name| self.package_hint(name))
            .find(|hint| hint.request.is_some())
    }

    pub fn package_hint(&self, name: &str) -> Option<Card> {
        if !identifier(name)
            || name.contains('_')
            || !name.starts_with(|c: char| c.is_ascii_alphabetic())
            || !name.is_ascii()
            || bundled(name)
        {
            return None;
        }
        let lib = self.libraries.iter().find(|l| l.name == name);
        let mut card = Card {
            title: format!("{name}::"),
            ..Card::default()
        };
        if let Some(lib) = lib {
            card.detail = lib.error.clone()?;
            card.retry = Some(name.into());
        } else {
            card.request = Some((name.into(), String::new()));
        }
        Some(card)
    }

    pub fn install_page(&mut self, package: String, topic: &str, result: Result<Page, String>) {
        let attached = &self.attached;
        if topic.is_empty() {
            let mut functions = Vec::new();
            let error = match result {
                Ok(page) => {
                    for name in page
                        .exports
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|s| identifier(s))
                    {
                        functions.push(Function {
                            name,
                            origin: package.clone(),
                            version: Some(page.version.clone()),
                            needs_page: true,
                            ..Function::default()
                        });
                    }
                    functions.sort_by(|a, b| a.name.cmp(&b.name));
                    None
                }
                Err(e) => Some(e),
            };
            self.libraries.push(Library {
                attached: attached.contains(&package),
                name: package,
                functions,
                error,
            });
            self.libraries.sort_by_key(|lib| {
                attached
                    .iter()
                    .position(|p| *p == lib.name)
                    .unwrap_or(usize::MAX)
            });
            return;
        }
        let Some(lib) = self.libraries.iter_mut().find(|l| l.name == package) else {
            return;
        };
        let Some(f) = lib.functions.iter_mut().find(|f| f.name == topic) else {
            return;
        };
        f.needs_page = false;
        match result {
            Ok(page) if f.version.as_ref() == Some(&page.version) => {
                f.summary = page.title.unwrap_or_default();
                f.example = page.example.unwrap_or_default();
                f.docs = page
                    .docs
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(n, d)| (n.into(), d.into()))
                    .collect();
                let usage = page.usage.unwrap_or_default();
                // Rd can document several calls. Only use the exact function's usage.
                for (offset, line) in usage.match_indices(topic) {
                    if usage[..offset]
                        .rsplit('\n')
                        .next()
                        .is_some_and(|s| s.trim().is_empty())
                        && let Some(args) = parameters(&usage[offset + line.len()..])
                    {
                        f.args = args;
                        break;
                    }
                }
            }
            Ok(_) => {
                f.failed = true;
                f.summary = "Package changed. Refresh the R session metadata.".into();
            }
            Err(error) => {
                f.failed = true;
                f.summary = error;
            }
        }
    }
}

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
                docs.push((key.into(), text.into()));
            }
            Function {
                origin,
                name,
                summary,
                example,
                args,
                extra,
                docs,
                ..Function::default()
            }
        })
        .collect();
    index.sort_by(|a, b| a.name.cmp(&b.name));
    index
}
