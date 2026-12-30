//! What the user changes in the chart, from the apps (`createOrganization`, `updateUnit`…). A bot moves with
//! `updateBot`'s `department`.

use super::chart::{Chart, FIRST_ORGANIZATION, Link, Unit, UnitKind};
use super::{edit, lead, share};
use crate::hub::Hub;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

fn text<'a>(b: &'a Value, key: &str) -> Result<&'a str> {
    b[key].as_str().with_context(|| format!("`{key}` is required"))
}

/// Answers the chart's methods; none for another method.
pub fn call(hub: &Hub, method: &str, b: &Value) -> Result<Option<Value>> {
    let changes =
        matches!(method, "createOrganization" | "createDepartment" | "updateUnit" | "deleteUnit" | "setDepartmentLead");
    ensure!(!changes || super::may_edit(hub), "Change the organization on one of your own computers, not a cloud one.");
    Ok(Some(match method {
        "createOrganization" => json!({"id": create(hub, None, b)?}),
        "createDepartment" => json!({"id": create(hub, Some(text(b, "organization")?), b)?}),
        "updateUnit" => {
            update(hub, b)?;
            json!({})
        }
        "deleteUnit" => {
            delete(hub, text(b, "id")?, text(b, "into")?)?;
            json!({})
        }
        "setDepartmentLead" => {
            lead::set(hub, text(b, "id")?, text(b, "botId")?)?;
            json!({})
        }
        "setShare" => {
            let on = b["on"].as_bool().context("`on` is required")?;
            let share = serde_json::from_value(b["share"].clone()).context("a share")?;
            json!({"changed": share::set(hub, share, on)?})
        }
        _ => return Ok(None),
    }))
}

/// Refuses a name another unit beside it has: the user, and the bots, tell them apart by it.
fn check_name(chart: &Chart, id: &str, parent: Option<&str>, name: &str) -> Result<()> {
    let beside = parent.map_or_else(|| chart.organizations(), |parent| chart.departments(parent));
    let name = name.trim().to_lowercase();
    ensure!(
        !beside.iter().any(|u| u.id != id && u.name.to_lowercase() == name),
        "There is one with that name already."
    );
    Ok(())
}

/// A new organization, with a department to begin with, or a new department of `organization`. Its id.
fn create(hub: &Hub, organization: Option<&str>, b: &Value) -> Result<String> {
    let (name, by) = (text(b, "name")?.trim(), hub.host_id.as_str());
    edit(hub, |chart| {
        ensure!(organization.is_none_or(|id| chart.get(id).is_some()), "That organization is gone.");
        check_name(chart, "", organization, name)?;
        let new = |kind, parent: Option<&str>, name: &str, last: Option<i64>| {
            let id = uuid::Uuid::new_v4().to_string();
            let unit = Unit::new(id, kind, parent.map(str::to_owned), name.to_owned(), by);
            Unit { position: last.map_or(0, |last| last + 1), ..unit }
        };
        let id = if let Some(organization) = organization {
            let last = chart.departments(organization).last().map(|d| d.position);
            let mut unit = new(UnitKind::Department, Some(organization), name, last);
            b["about"].as_str().unwrap_or_default().trim().clone_into(&mut unit.about);
            let id = unit.id.clone();
            chart.add(unit);
            id
        } else {
            let last = chart.organizations().last().map(|o| o.position);
            let mut unit = new(UnitKind::Organization, None, name, last);
            b["about"].as_str().unwrap_or_default().trim().clone_into(&mut unit.about);
            let id = unit.id.clone();
            chart.add(new(UnitKind::Department, Some(&id), "General", None));
            chart.add(unit);
            id
        };
        Ok(id)
    })
}

/// Changes a unit's `name`, `about`, `links` or `position`: what `b` leaves out stays.
fn update(hub: &Hub, b: &Value) -> Result<()> {
    let id = text(b, "id")?;
    edit(hub, |chart| {
        let parent = chart.get(id).and_then(|unit| unit.parent.clone());
        if let Some(name) = b["name"].as_str() {
            check_name(chart, id, parent.as_deref(), name)?;
        }
        let unit = chart.get_mut(id)?;
        if let Some(name) = b["name"].as_str() {
            name.trim().clone_into(&mut unit.name);
        }
        if let Some(about) = b["about"].as_str() {
            about.trim().clone_into(&mut unit.about);
        }
        if let Some(position) = b["position"].as_i64() {
            unit.position = position;
        }
        if !b["links"].is_null() {
            unit.links = links(&b["links"])?;
        }
        unit.touch(&hub.host_id);
        Ok(())
    })
}

/// The links an app sends, each with an id (a new one comes without).
fn links(sent: &Value) -> Result<Vec<Link>> {
    let field = |link: &Value, key: &str| link[key].as_str().unwrap_or_default().trim().to_owned();
    let sent = sent.as_array().context("`links` is a list")?;
    let id = |link: &Value| Some(field(link, "id")).filter(|id| !id.is_empty());
    Ok(sent
        .iter()
        .map(|link| Link {
            id: id(link).unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            title: field(link, "title"),
            url: field(link, "url"),
            note: field(link, "note"),
        })
        .collect())
}

/// Refuses `link` (`title`, `url`, `note`) where [`add_link`] would, before the user is asked.
pub fn check_link(chart: &Chart, unit: &Unit, link: &Value) -> Result<()> {
    let mut chart = chart.clone();
    let unit = chart.get_mut(&unit.id)?;
    unit.links.extend(links(&json!([link]))?);
    unit.check()
}

/// Adds `link` to unit `id`, unless it has that address already.
pub fn add_link(hub: &Hub, id: &str, link: &Value) -> Result<()> {
    ensure!(super::may_edit(hub), "The organization is changed on one of the user's own computers.");
    edit(hub, |chart| {
        let unit = chart.get_mut(id)?;
        let new = links(&json!([link]))?.into_iter().filter(|new| !unit.links.iter().any(|l| l.url == new.url));
        let new: Vec<Link> = new.collect();
        unit.links.extend(new);
        unit.touch(&hub.host_id);
        Ok(())
    })
}

/// Deletes a department, whose bots go to department `into` of the same organization, or an organization with all of
/// its departments, whose bots go to department `into` of another one.
fn delete(hub: &Hub, id: &str, into: &str) -> Result<()> {
    edit(hub, |chart| {
        let unit = chart.get(id).context("That organization or department is gone.")?.clone();
        let target = chart.department(into).context("Pick the department its bots go to.")?.clone();
        let mut gone: Vec<String> = vec![unit.id.clone()];
        match unit.kind {
            UnitKind::Department => ensure!(
                target.id != unit.id && target.parent == unit.parent,
                "Its bots go to another department of the same organization."
            ),
            UnitKind::Organization => {
                ensure!(target.parent.as_deref() != Some(id), "Its bots go to a department of another organization.");
                gone.extend(chart.departments(id).into_iter().map(|d| d.id.clone()));
            }
        }
        // The departments before their organization: a department of a deleted one can't be changed.
        for id in gone.iter().rev() {
            let to = (id != &unit.id || unit.kind == UnitKind::Department).then(|| target.id.clone());
            chart.get_mut(id)?.delete(to, &hub.host_id);
        }
        Ok(())
    })
}

/// `renameSection` of an app that knows sections alone: the department called `from` is called `to`, or goes, its bots
/// to the one of that name or, with none, to the organization's first.
pub fn rename_named(hub: &Hub, from: &str, to: Option<&str>) -> Result<()> {
    let chart = Chart::load(&hub.store)?;
    let Some((found, suffix)) = chart.labelled(FIRST_ORGANIZATION, from) else {
        bail!("There is no department called {from}.")
    };
    let (organization, id) = (chart.organization_of(Some(&found.id)).id.clone(), found.id.clone());
    // The name it has in the app, edited: without the organization that stood after it.
    let to = to.map(|name| name.strip_suffix(suffix.as_str()).unwrap_or(name).trim()).filter(|name| !name.is_empty());
    let into = match to {
        Some(name) => match chart.named(&organization, name) {
            Some(same) if same.id == id => None,
            other => other,
        },
        None => Some(
            chart.departments(&organization).into_iter().find(|d| d.id != id).context("It is the only department.")?,
        ),
    };
    match (into, to) {
        (Some(into), _) => delete(hub, &id, &into.id),
        (None, Some(name)) => update(hub, &json!({"id": id, "name": name})),
        (None, None) => Ok(()),
    }
}
