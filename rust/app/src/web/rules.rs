//! The rules page, the form of a rule, and applying it.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use form_urlencoded::Serializer;
use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::transaction_form::leave;
use super::ui::{self, Page};
use crate::error::Result;
use crate::id::Id;
use crate::model::label::Choice;
use crate::model::rule::{
    self, Action, Change, Condition, Field, Options, Rule, SORTS, Saved, Test,
};
use crate::money::Currency;

const LIST: &str = "/rules";
const BREADCRUMBS: &[&str] = &["Home", "Rules"];

/// A rule in the list.
struct Line {
    id: Id,
    name: Option<String>,
    is_active: bool,
    condition: Option<String>,
    conditions: usize,
    action: String,
    actions: usize,
    applies_to: String,
}

#[derive(Template)]
#[template(path = "rules/index.html")]
struct Index<'a> {
    page: Page<'a>,
    rules: Vec<Line>,
    by_date: bool,
    is_descending: bool,
}

impl Index<'_> {
    fn sort_by(&self) -> &'static str {
        let [by_name, by_date] = SORTS;
        if self.by_date { by_date.0 } else { by_name.0 }
    }

    /// The address with the other direction.
    fn turned(&self) -> String {
        let direction = if self.is_descending { "asc" } else { "desc" };
        let query = Serializer::new(String::new())
            .append_pair("direction", direction)
            .append_pair("sort_by", self.sort_by())
            .finish();
        format!("{LIST}?{query}")
    }
}

/// The fields of one test. `prefix` is what the names of its fields start with.
struct Row {
    prefix: String,
    field: Field,
    operator: String,
    value: String,
}

enum Item {
    One(Row),
    Group {
        prefix: String,
        any: bool,
        rows: Vec<Row>,
    },
}

struct Step {
    prefix: String,
    change: Change,
    value: String,
}

#[derive(Template)]
#[template(path = "rules/form.html")]
struct Form {
    /// None for a new one.
    id: Option<Id>,
    name: String,
    since: String,
    items: Vec<Item>,
    steps: Vec<Step>,
    options: Options,
    /// What can be offered as an action.
    changes: Vec<Change>,
    /// For the scripts that change the fields.
    filters: String,
    executors: String,
    step: String,
    problem: String,
}

#[derive(Template)]
#[template(path = "rules/confirm.html")]
struct Confirm {
    id: Id,
    name: Option<String>,
    count: usize,
}

impl Confirm {
    fn title(&self) -> String {
        match &self.name {
            Some(name) => format!("Confirm changes to \"{name}\""),
            None => "Confirm changes".into(),
        }
    }
}

impl Form {
    fn button(&self) -> &'static str {
        match self.id {
            None => "Create Rule",
            Some(_) => "Update Rule",
        }
    }

    fn load(
        db: &Connection,
        current: &Current,
        id: Option<Id>,
        rule: &Rule,
        has_ai: bool,
    ) -> Result<Self> {
        let family = &current.family;
        let options = Options::load(db, family.id)?;
        let step = Currency::new(&family.currency, &family.locale).step();
        let changes: Vec<Change> = Change::ALL
            .into_iter()
            .filter(|change| {
                // Without an AI service, only rules that have these show them.
                has_ai
                    || !change.needs_ai()
                    || rule.actions.iter().any(|action| action.change == *change)
            })
            .collect();
        let pairs = |choices: &[Choice]| {
            choices
                .iter()
                .map(|choice| json!([choice.name, choice.id.to_string()]))
                .collect::<Vec<_>>()
        };
        let filters: Vec<Value> = Field::ALL
            .into_iter()
            .map(|field| {
                json!({
                    "type": field.input(), "key": field.key(), "label": field.label(),
                    "operators": field.operators(), "options": pairs(options.of_field(field)), "number_step": step,
                })
            })
            .collect();
        let executors: Vec<Value> = changes
            .iter()
            .map(|change| {
                json!({
                    "type": change.input(), "key": change.key(), "label": change.label(),
                    "options": pairs(options.of_change(change)),
                })
            })
            .collect();

        let row = |prefix: String, test: &Test| Row {
            prefix,
            field: test.field,
            operator: test.operator.clone(),
            value: test.value.clone(),
        };
        let items = rule
            .conditions
            .iter()
            .enumerate()
            .map(|(index, condition)| {
                let prefix = format!("rule[conditions_attributes][{index}]");
                match condition {
                    Condition::Test(test) => Item::One(row(prefix, test)),
                    Condition::Group { any, tests } => Item::Group {
                        rows: tests
                            .iter()
                            .enumerate()
                            .map(|(place, test)| {
                                row(
                                    format!("{prefix}[sub_conditions_attributes][{place}]"),
                                    test,
                                )
                            })
                            .collect(),
                        any: *any,
                        prefix,
                    },
                }
            });
        let steps = rule.actions.iter().enumerate().map(|(index, action)| Step {
            prefix: format!("rule[actions_attributes][{index}]"),
            change: action.change,
            value: action.value.clone(),
        });
        Ok(Self {
            id,
            name: rule.name.clone().unwrap_or_default(),
            since: rule.since.map_or(String::new(), |date| date.to_string()),
            items: items.collect(),
            steps: steps.collect(),
            filters: Value::from(filters).to_string(),
            executors: Value::from(executors).to_string(),
            options,
            changes,
            step,
            problem: String::new(),
        })
    }

    fn title(&self) -> String {
        match self.id {
            None => "New transaction rule".into(),
            Some(_) if self.name.is_empty() => "Edit transaction rule".into(),
            Some(_) => format!("Edit transaction rule \"{}\"", self.name),
        }
    }

    fn action(&self) -> String {
        match self.id {
            None => LIST.into(),
            Some(id) => format!("{LIST}/{id}"),
        }
    }

    /// For the templates that the scripts copy. `IDX_PLACEHOLDER` becomes a number of its own.
    fn blank(&self) -> Row {
        blank("rule[conditions_attributes][IDX_PLACEHOLDER]".into())
    }

    fn blank_group(&self) -> &'static str {
        "rule[conditions_attributes][IDX_PLACEHOLDER]"
    }

    fn blank_in_group(&self, group: &str) -> Row {
        blank(format!(
            "{group}[sub_conditions_attributes][IDX_CHILD_PLACEHOLDER]"
        ))
    }

    fn blank_step(&self) -> Step {
        Step {
            prefix: "rule[actions_attributes][IDX_PLACEHOLDER]".into(),
            change: Change::Category,
            value: String::new(),
        }
    }
}

fn blank(prefix: String) -> Row {
    Row {
        prefix,
        field: Field::Name,
        operator: "like".into(),
        value: String::new(),
    }
}

/// The attributes of each thing in a list in a form, such as `[conditions_attributes][3][value]`, in the order in
/// which they were sent. What the names have after the number stays.
fn nested<'a>(
    fields: impl Iterator<Item = (&'a str, &'a str)>,
    list: &str,
) -> Vec<Vec<(&'a str, &'a str)>> {
    let mut found: Vec<(&str, Vec<(&str, &str)>)> = Vec::new();
    for (name, value) in fields {
        let Some((number, rest)) = name
            .strip_prefix(list)
            .and_then(|rest| rest.strip_prefix('['))
            .and_then(|rest| rest.split_once(']'))
        else {
            continue;
        };
        match found.iter_mut().find(|(known, _)| *known == number) {
            Some((_, attributes)) => attributes.push((rest, value)),
            None => found.push((number, vec![(rest, value)])),
        }
    }
    found
        .into_iter()
        .map(|(_, attributes)| attributes)
        .collect()
}

/// The last value of an attribute, or nothing.
fn attribute<'a>(attributes: &[(&str, &'a str)], name: &str) -> &'a str {
    let found = attributes.iter().rev().find(|(known, _)| *known == name);
    found.map_or("", |(_, value)| value)
}

fn is_removed(attributes: &[(&str, &str)]) -> bool {
    matches!(attribute(attributes, "[_destroy]"), "true" | "1")
}

/// A test that was typed. An unknown kind gets an operator that nothing has, so that the rule is not saved: without
/// this condition it would change more.
fn test(attributes: &[(&str, &str)]) -> Test {
    let field = Field::by_key(attribute(attributes, "[condition_type]"));
    Test {
        field: field.unwrap_or(Field::Name),
        operator: field
            .map_or("", |_| attribute(attributes, "[operator]"))
            .to_owned(),
        value: attribute(attributes, "[value]").to_owned(),
    }
}

/// What the form sent, and the problem that only the form can see.
fn typed(request: &Request) -> (Rule, Option<&'static str>) {
    let conditions = nested(request.fields(), "rule[conditions_attributes]")
        .into_iter()
        .filter(|attributes| !is_removed(attributes))
        .map(|attributes| {
            if attribute(&attributes, "[condition_type]") != "compound" {
                return Condition::Test(test(&attributes));
            }
            let inner = nested(attributes.iter().copied(), "[sub_conditions_attributes]");
            Condition::Group {
                any: attribute(&attributes, "[operator]") == "or",
                tests: inner
                    .iter()
                    .filter(|attributes| !is_removed(attributes))
                    .map(|attributes| test(attributes))
                    .collect(),
            }
        })
        .collect();
    let mut problem = None;
    let actions = nested(request.fields(), "rule[actions_attributes]")
        .into_iter()
        .filter(|attributes| !is_removed(attributes))
        .filter_map(|attributes| {
            let Some(change) = Change::by_key(attribute(&attributes, "[action_type]")) else {
                problem = Some("Actions type is not known");
                return None;
            };
            let value = match change.input() {
                "function" => String::new(),
                _ => attribute(&attributes, "[value]").to_owned(),
            };
            Some(Action { change, value })
        })
        .collect();
    let name = request.text("rule[name]").trim();
    let rule = Rule {
        name: Some(name.to_owned()).filter(|name| !name.is_empty()),
        since: request.text("rule[effective_date]").parse::<Date>().ok(),
        conditions,
        actions,
    };
    (rule, problem)
}

fn address_id(request: &Request) -> Option<Id> {
    request.text("id").parse().ok()
}

/// The rule in the address.
fn find(db: &Connection, current: &Current, id: Option<Id>) -> Result<Option<Saved>> {
    match id {
        Some(id) => rule::find(db, current.family.id, id),
        None => Ok(None),
    }
}

fn describe(options: &Options, test: &Test) -> String {
    let value = match test.field {
        Field::Merchant => Options::name(options.of_field(test.field), &test.value),
        Field::Name | Field::Amount => &test.value,
    };
    format!("{} {} {value}", test.field.label(), test.operator)
}

fn line(options: &Options, saved: Saved) -> Line {
    let rule = saved.rule;
    let action = rule.actions.first().map_or(String::new(), |action| {
        let label = action.change.label();
        if action.change.input() == "select" {
            let name = Options::name(options.of_change(action.change), &action.value);
            format!("{label} to {name}")
        } else {
            label.to_owned()
        }
    });
    Line {
        id: saved.id,
        is_active: saved.is_active,
        condition: rule
            .conditions
            .first()
            .and_then(Condition::first)
            .map(|test| describe(options, test)),
        conditions: rule.conditions.len(),
        action,
        actions: rule.actions.len(),
        applies_to: rule.since.map_or_else(
            || "All past and future transactions".into(),
            |date| format!("transactions on or after {}", date.strftime("%b %-d, %Y")),
        ),
        name: rule.name,
    }
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let by_date = request.text("sort_by") == "updated_at";
    let is_descending = request.text("direction") == "desc";
    let rules = request.app.db.read(|db| {
        let options = Options::load(db, family)?;
        let rules = rule::list(db, family, by_date, is_descending)?;
        Ok(rules
            .into_iter()
            .map(|saved| line(&options, saved))
            .collect())
    })?;
    ui::show(&Index {
        page: request.page(Some(current)),
        rules,
        by_date,
        is_descending,
    })
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    // The offer after a changed category brings the action along.
    let actions = Change::by_key(request.text("action_type"))
        .map(|change| Action {
            change,
            value: request.text("action_value").to_owned(),
        })
        .into_iter()
        .collect();
    let rule = Rule {
        actions,
        ..Rule::default()
    };
    let has_ai = request.app.ai.is_some();
    let form = request
        .app
        .db
        .read(|db| Form::load(db, current, None, &rule, has_ai))?;
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form)
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    let id = address_id(request);
    let form = request.app.db.read(|db| {
        let Some(saved) = find(db, current, id)? else {
            return Ok(None);
        };
        let has_ai = request.app.ai.is_some();
        Form::load(db, current, Some(saved.id), &saved.rule, has_ai).map(Some)
    })?;
    match form {
        Some(form) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form),
        None => missing(request, current),
    }
}

/// Shows the form again with what was typed and what is wrong.
fn show_problems(
    request: &Request,
    current: &Current,
    id: Option<Id>,
    rule: &Rule,
    problems: &[&str],
) -> Result<Response> {
    let has_ai = request.app.ai.is_some();
    let mut form = request
        .app
        .db
        .read(|db| Form::load(db, current, id, rule, has_ai))?;
    form.problem = ui::sentence(problems);
    show_dialog(
        request,
        current,
        StatusCode::UNPROCESSABLE_ENTITY,
        BREADCRUMBS,
        &form,
    )
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let (rule, problem) = typed(request);
    let mut problems = rule.problems();
    problems.extend(problem);
    if !problems.is_empty() {
        return show_problems(request, current, None, &rule, &problems);
    }
    let family = current.family.id;
    let id = request.app.db.write(|db| rule.save(db, family, None))?;
    redirect(&format!("{LIST}/{id}/confirm"))
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let id = address_id(request);
    let Some(saved) = request.app.db.read(|db| find(db, current, id))? else {
        return missing(request, current);
    };
    let family = current.family.id;
    // The switch in the list only sends whether the rule is on.
    if request.param("rule[resource_type]").is_none() {
        if let Some(active) = request.param("rule[active]") {
            let is_active = matches!(active, "1" | "true");
            request
                .app
                .db
                .write(|db| rule::set_active(db, saved.id, is_active))?;
        }
    } else {
        let (rule, problem) = typed(request);
        let mut problems = rule.problems();
        problems.extend(problem);
        if !problems.is_empty() {
            return show_problems(request, current, Some(saved.id), &rule, &problems);
        }
        request
            .app
            .db
            .write(|db| rule.save(db, family, Some(saved.id)))?;
    }
    request.notice("Rule updated");
    leave(request, &request.page_behind_or(LIST))
}

/// Asks before a rule changes transactions.
pub fn confirm(request: &mut Request, current: &Current) -> Result<Response> {
    let id = address_id(request);
    let dialog = request.app.db.read(|db| {
        let Some(saved) = find(db, current, id)? else {
            return Ok(None);
        };
        Ok(Some(Confirm {
            id: saved.id,
            count: saved.rule.count(db, current.family.id)?,
            name: saved.rule.name,
        }))
    })?;
    match dialog {
        Some(dialog) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &dialog),
        None => missing(request, current),
    }
}

/// Switches a rule on and lets it change what matches now.
pub fn apply(request: &mut Request, current: &Current) -> Result<Response> {
    let id = address_id(request);
    let is_applied = request.app.db.write(|db| {
        let Some(saved) = find(db, current, id)? else {
            return Ok(false);
        };
        rule::set_active(db, saved.id, true)?;
        saved.rule.apply(db, current.family.id)?;
        Ok(true)
    })?;
    // For the questions to the AI.
    request.app.bell.ring();
    if !is_applied {
        return missing(request, current);
    }
    request.notice("Transaction rule activated");
    redirect(&request.page_behind_or(LIST))
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    let family = current.family.id;
    if !request.app.db.write(|db| rule::delete(db, family, id))? {
        return missing(request, current);
    }
    request.notice("Rule deleted");
    redirect(LIST)
}

pub fn delete_all(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    request.app.db.write(|db| rule::delete_all(db, family))?;
    request.notice("All rules deleted");
    redirect(LIST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_in_a_form() {
        let sent = [
            ("rule[actions_attributes][7][value]", "x"),
            (
                "rule[conditions_attributes][20][condition_type]",
                "compound",
            ),
            (
                "rule[conditions_attributes][20][sub_conditions_attributes][5][value]",
                "a",
            ),
            ("rule[conditions_attributes][3][value]", "b"),
            ("rule[conditions_attributes][20][operator]", "or"),
        ];
        let found = nested(sent.into_iter(), "rule[conditions_attributes]");
        assert_eq!(found.len(), 2);
        assert_eq!(attribute(&found[0], "[operator]"), "or");
        assert_eq!(attribute(&found[1], "[value]"), "b");
        let inner = nested(found[0].iter().copied(), "[sub_conditions_attributes]");
        assert_eq!(inner, [vec![("[value]", "a")]]);
    }
}
