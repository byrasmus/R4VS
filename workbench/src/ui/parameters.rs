//! RStudio's Knit with Parameters. The form lists what the saved report declares and sends only
//! the values that differ from it.
use super::*;

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub(super) enum Value {
    Switch(bool),
    Number(f64),
    Text(String),
    List(Vec<Value>),
}

impl Value {
    fn text(&self) -> String {
        match self {
            Value::Switch(on) => on.to_string(),
            Value::Number(number) => number.to_string(),
            Value::Text(text) => text.clone(),
            Value::List(_) => String::new(),
        }
    }

    // A single value and a list of one mean the same in R.
    fn has(&self, value: &Value) -> bool {
        match self {
            Value::List(list) => list.contains(value),
            one => one == value,
        }
    }
}

#[derive(Deserialize)]
struct Choice {
    label: String,
    value: Value,
}

#[derive(Deserialize)]
pub(super) struct Field {
    name: String,
    label: String,
    input: String,
    value: Option<Value>,
    // A default written as code. R works it out when the report runs.
    code: Option<String>,
    multiple: bool,
    choices: Vec<Choice>,
    min: Option<Value>,
    max: Option<Value>,
    step: Option<Value>,
}

/// The form the user has open, for one saved version of the report.
#[derive(Deserialize)]
pub(super) struct Form {
    id: u32,
    version: u32,
    fields: Vec<Field>,
    // What the user chose last time.
    values: Vec<(String, Value)>,
    // What each control held when it was drawn. A control cannot always hold the report's value,
    // so only one the user changed says anything.
    #[serde(skip)]
    drawn: Vec<String>,
}

fn held(control: &web_sys::Element) -> String {
    if let Some(input) = control.dyn_ref::<HtmlInputElement>() {
        return match input.type_().as_str() {
            "checkbox" => input.checked().to_string(),
            _ => input.value(),
        };
    }
    if let Some(area) = control.dyn_ref::<HtmlTextAreaElement>() {
        return area.value();
    }
    picked_options(control).join(" ")
}

fn picked_options(control: &web_sys::Element) -> Vec<String> {
    let options = control.query_selector_all("option:checked").unwrap();
    (0..options.length())
        .filter_map(|i| {
            let option = options.get(i)?.unchecked_into::<web_sys::Element>();
            option.get_attribute("value")
        })
        .collect()
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => Some(*number),
        _ => None,
    }
}

impl Field {
    // A slider can only stand on its steps. Without one that reaches the default, it moves freely.
    fn slider(&self, index: usize, value: Option<&Value>) -> Option<String> {
        let (min, max) = (number(self.min.as_ref())?, number(self.max.as_ref())?);
        let own = number(self.value.as_ref())?;
        let whole = [min, max, own].iter().all(|n| n.fract() == 0.0);
        let step = number(self.step.as_ref()).or(whole.then_some(1.0));
        let step = step.filter(|step| {
            let steps = (own - min) / step;
            *step > 0.0 && (steps - steps.round()).abs() < 1e-9
        });
        let step = step.map_or("any".to_owned(), |step| step.to_string());
        let value = number(value)?;
        Some(format!(
            "<div class='size'><input type='range' id='parameter-{index}' value='{value}' \
             min='{min}' max='{max}' step='{step}'><output for='parameter-{index}'>{value}</output></div>"
        ))
    }

    // None says the value cannot be used, and Some(None) that the report's own stays.
    fn chosen(&self, control: &web_sys::Element) -> Option<Option<Value>> {
        let input = control.dyn_ref::<HtmlInputElement>();
        let chosen = match (self.input.as_str(), input) {
            ("checkbox", Some(input)) => Value::Switch(input.checked()),
            ("numeric" | "slider", Some(input)) => {
                if !input.check_validity() {
                    return None;
                }
                if input.value().is_empty() {
                    return Some(None);
                }
                let number = input.value_as_number();
                if !number.is_finite() {
                    return None;
                }
                Value::Number(number)
            }
            ("date", Some(input)) if input.value().is_empty() => {
                return input.check_validity().then_some(None);
            }
            (_, Some(input)) => Value::Text(input.value()),
            _ if control.has_type::<HtmlTextAreaElement>() => Value::Text(held(control)),
            _ => {
                let picked = picked_options(control);
                let picked = picked.iter().filter_map(|index| {
                    let index: usize = index.parse().ok()?;
                    Some(self.choices.get(index)?.value.clone())
                });
                let picked: Vec<_> = picked.collect();
                if self.multiple {
                    let before = self.value.as_ref();
                    let same = picked.iter().all(|v| before.is_some_and(|b| b.has(v)))
                        && match before {
                            Some(Value::List(list)) => list.len() == picked.len(),
                            Some(_) => picked.len() == 1,
                            None => picked.is_empty(),
                        };
                    return Some((!same).then_some(Value::List(picked)));
                }
                return Some(
                    picked
                        .into_iter()
                        .next()
                        .filter(|v| Some(v) != self.value.as_ref()),
                );
            }
        };
        let kept = match &self.code {
            Some(_) => chosen == Value::Text(String::new()),
            None => Some(&chosen) == self.value.as_ref(),
        };
        Some((!kept).then_some(chosen))
    }

    fn draw(&self, index: usize, earlier: Option<&Value>) -> String {
        let value = earlier.or(self.value.as_ref());
        let id = format!("parameter-{index}");
        let mut html = if self.input == "none" {
            format!("<span>{}</span>", escape(&self.label))
        } else {
            format!("<label for='{id}'>{}</label>", escape(&self.label))
        };
        let text = value.map(Value::text).unwrap_or_default();
        let limit = |name: &str, limit: &Option<Value>| {
            limit.as_ref().map_or(String::new(), |limit| {
                format!(" {name}='{}'", escape(&limit.text()))
            })
        };
        match self.input.as_str() {
            "none" => write!(
                html,
                "<span>Set in the report. It cannot be changed here.</span>"
            ),
            "select" | "radio" => {
                let many = if self.multiple { " multiple" } else { "" };
                write!(html, "<select id='{id}'{many}>").unwrap();
                let listed = self
                    .value
                    .as_ref()
                    .is_some_and(|value| self.choices.iter().any(|choice| value.has(&choice.value)));
                if self.code.is_some() || (!listed && !self.multiple) {
                    html.push_str("<option value=''>Set by the report</option>");
                }
                for (i, choice) in self.choices.iter().enumerate() {
                    let on = value.is_some_and(|value| value.has(&choice.value));
                    let on = if on { " selected" } else { "" };
                    write!(html, "<option value='{i}'{on}>{}</option>", escape(&choice.label))
                        .unwrap();
                }
                html.push_str("</select>");
                Ok(())
            }
            "checkbox" => {
                let on = if value == Some(&Value::Switch(true)) {
                    " checked"
                } else {
                    ""
                };
                write!(html, "<input type='checkbox' id='{id}'{on}>")
            }
            "slider" if let Some(slider) = self.slider(index, value) => {
                html.push_str(&slider);
                Ok(())
            }
            "file" => write!(
                html,
                "<div class='size'><input id='{id}' value='{}' placeholder='{}' autocomplete='off' spellcheck='false'>\
                 <button data-browse='{index}' aria-label='Browse for {}'>Browse…</button></div>",
                escape(&text),
                escape(self.code.as_deref().unwrap_or_default()),
                escape(&self.label)
            ),
            // A date field has no room for the code that stands in for a blank one.
            "date" => {
                let code = self.code.as_deref().unwrap_or_default();
                write!(
                    html,
                    "<div class='size'><input type='date' id='{id}' value='{}' aria-describedby='{id}-code'>\
                     <code id='{id}-code'>{}</code></div>",
                    escape(&text),
                    escape(code)
                )
            }
            "numeric" | "slider" => write!(
                html,
                "<input type='number' id='{id}' value='{}' step='any'{}{}>",
                escape(&text),
                limit("min", &self.min),
                limit("max", &self.max),
            ),
            // A line break is lost in a single-line field. HTML drops the first one after the tag.
            kind if kind != "password" && text.contains('\n') => write!(
                html,
                "<textarea id='{id}' rows='3' spellcheck='false'>\n{}</textarea>",
                escape(&text)
            ),
            kind => {
                let kind = match kind {
                    "password" => "password",
                    _ => "text",
                };
                let hint = self.code.as_deref().unwrap_or_default();
                write!(
                    html,
                    "<input type='{kind}' id='{id}' value='{}' placeholder='{}' autocomplete='off' spellcheck='false'>",
                    escape(&text),
                    escape(hint)
                )
            }
        }
        .unwrap();
        html
    }
}

fn control(index: usize) -> web_sys::Element {
    el(&format!("parameter-{index}")).into()
}

pub(super) fn open(ui: &mut Ui, mut form: Form) {
    let mut html = String::new();
    for (index, field) in form.fields.iter().enumerate() {
        let earlier = form.values.iter().find(|(name, _)| *name == field.name);
        html.push_str(&field.draw(index, earlier.map(|(_, value)| value)));
    }
    let none = form.fields.is_empty();
    el("parameter-fields").set_inner_html(&html);
    el("parameters-form").set_hidden(none);
    el("parameters-none").set_hidden(!none);
    el("parameters-note").set_hidden(none);
    el("parameters-knit").set_hidden(none);
    el("parameters-error").set_hidden(true);
    let label = el("render-label").inner_text();
    el("parameters-title").set_inner_text(&format!("{label} with Parameters"));
    el("parameters-knit").set_inner_text(&label);
    el("parameters").set_hidden(false);
    form.drawn = form
        .fields
        .iter()
        .enumerate()
        .map(|(index, field)| match field.input.as_str() {
            "none" => String::new(),
            _ => held(&control(index)),
        })
        .collect();
    match form.fields.iter().position(|field| field.input != "none") {
        Some(first) => focus(&format!("parameter-{first}")),
        None => focus("parameters-cancel"),
    }
    ui.form = Some(form);
}

pub(super) fn close() {
    if UI.with_borrow_mut(|ui| ui.form.take()).is_some() {
        el("parameters").set_hidden(true);
        // A password must not stay in the page.
        el("parameter-fields").set_inner_html("");
        focus("script");
    }
}

/// The file the user picked for one field.
#[derive(Deserialize)]
pub(super) struct Picked {
    id: u32,
    index: usize,
    path: String,
}

pub(super) fn picked(ui: &Ui, picked: Picked) {
    let open = ui
        .form
        .as_ref()
        .filter(|form| form.id == picked.id && form.version == ui.version && !ui.pending)
        .and_then(|form| form.fields.get(picked.index));
    if open.is_some_and(|field| field.input == "file") {
        let id = format!("parameter-{}", picked.index);
        field(&id).set_value(&picked.path);
        focus(&id);
    }
}

fn refuse(text: &str) {
    let error = el("parameters-error");
    error.set_inner_text(text);
    error.set_hidden(false);
}

fn knit() {
    // What the user typed stays until the report can be knitted with it.
    let edited = UI.with_borrow(|ui| {
        let form = ui.form.as_ref();
        form.is_some_and(|form| ui.pending || ui.version != form.version)
    });
    if edited {
        refuse(
            "The document changed after this form opened. Undo the edit, or cancel and open the form again.",
        );
        return;
    }
    let mut wrong = None;
    let Some((id, values)) = UI.with_borrow(|ui| {
        let form = ui.form.as_ref()?;
        let mut values = Vec::new();
        for (index, field) in form.fields.iter().enumerate() {
            if field.input == "none" {
                continue;
            }
            let control = control(index);
            let input = control.dyn_ref::<HtmlInputElement>();
            // Letters in a number field and half a date read as empty but are a change.
            let unreadable =
                input.is_some_and(|input| input.value().is_empty() && !input.check_validity());
            if held(&control) == form.drawn[index] && !unreadable {
                let earlier = form.values.iter().find(|(name, _)| *name == field.name);
                values.extend(earlier.cloned());
                continue;
            }
            match field.chosen(&control) {
                Some(Some(value)) => values.push((field.name.clone(), value)),
                Some(None) => {}
                None => {
                    wrong = Some((index, field.label.clone(), field.input == "date"));
                    return None;
                }
            }
        }
        Some((form.id, values))
    }) else {
        if let Some((index, label, date)) = wrong {
            refuse(&match date {
                true => format!("Give a whole date for {label}, or clear it."),
                false => format!("Give a number within the limits for {label}."),
            });
            focus(&format!("parameter-{index}"));
        }
        return;
    };
    let format = el("parameters-format").unchecked_into::<web_sys::HtmlSelectElement>();
    let format = format.value();
    close();
    select("viewer");
    send(Action::Knit {
        action: &format,
        id,
        values,
    });
}

pub(super) fn mount() {
    click("parameters-cancel", close);
    click("parameters-knit", knit);
    let fields = el("parameter-fields");
    listen(&fields, "click", |e: MouseEvent| {
        if let Some(index) = row_index(&e, "data-browse")
            && let Some(id) = UI.with_borrow(|ui| ui.form.as_ref().map(|form| form.id))
        {
            send(Action::Browse { id, index });
        }
    });
    prevent_number_wheel(&fields);
    listen(&fields, "input", |e: web_sys::Event| {
        if let Some(input) = e
            .target()
            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
            && input.type_() == "range"
            && let Some(shown) = input.next_element_sibling()
        {
            shown.set_text_content(Some(&input.value()));
        }
    });
    listen(&fields, "keydown", |e: KeyboardEvent| {
        let target: web_sys::Element = e.target().unwrap().unchecked_into();
        if e.key() == "Enter"
            && !e.is_composing()
            && !matches!(target.tag_name().as_str(), "BUTTON" | "TEXTAREA")
        {
            e.prevent_default();
            knit();
        }
    });
}
