//! Patching the agent's names, variables, phrase rules and settings into a JSON config, keeping
//! its key order.

use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value, json};

use super::{ActionPatch, NameEdit, NewRule, Op, Scalar, VarPatch};

type Object = Map<String, Value>;

pub(super) fn apply(text: &str, ops: &[Op]) -> Result<String> {
    let mut doc: Value = serde_json::from_str(text)?;
    let root = doc
        .as_object_mut()
        .context("the config is not a JSON object")?;
    for op in ops {
        match op {
            Op::SetNames(names) => set_names(root, names)?,
            Op::SetVars(patches) => set_vars(root, patches)?,
            Op::Set { table, key, value } => set_setting(root, table, key, *value)?,
            _ => {}
        }
    }
    let rules = root
        .entry("phrases")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("`phrases` is not a list")?;

    for op in ops {
        match op {
            Op::SetEnabled(i, enabled) => {
                rule(rules, *i)?.insert("enabled".to_owned(), json!(enabled));
            }
            Op::SetPhrase(i, phrase) => set_phrase(rule(rules, *i)?, phrase),
            Op::SetActions(i, patches) => {
                let rule = rule(rules, *i)?;
                // Taken in place, so the key keeps its position.
                let loaded = rule.get_mut("actions").map(Value::take);
                let actions = patched_actions(loaded.unwrap_or_default(), patches)?;
                rule.insert("actions".to_owned(), Value::Array(actions));
            }
            Op::Remove(i) => {
                rule(rules, *i)?;
                rules.remove(*i);
            }
            Op::Push(new) => rules.push(new_rule(new)?),
            Op::SetNames(_) | Op::SetVars(_) | Op::Set { .. } => {}
        }
    }
    Ok(serde_json::to_string_pretty(&doc)? + "\n")
}

/// Set `key` of the settings object `name`, in place when the object has it.
fn set_setting(root: &mut Object, name: &str, key: &str, new: Scalar) -> Result<()> {
    let table = root
        .entry(name)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("`{name}` is not an object"))?;
    let new = match new {
        Scalar::Str(s) => json!(s),
        Scalar::Bool(b) => json!(b),
        Scalar::Int(n) => json!(n),
        Scalar::Float(x) => json!(x),
    };
    table.insert(key.to_owned(), new);
    Ok(())
}

/// Set the agent's `names`: plain strings, or objects for names with other spellings.
fn set_names(root: &mut Object, names: &[NameEdit]) -> Result<()> {
    let agent = root
        .entry("agent")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("`agent` is not an object")?;
    let list = names.iter().map(|name| {
        if name.sounds_like.is_empty() {
            json!(name.name)
        } else {
            json!({"name": name.name, "may_sound_like": name.sounds_like})
        }
    });
    agent.insert("names".to_owned(), Value::Array(list.collect()));
    Ok(())
}

/// Rebuild the `vars` object from `patches`, in the file's order with new variables last.
fn set_vars(root: &mut Object, patches: &[VarPatch]) -> Result<()> {
    let vars = root
        .entry("vars")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("`vars` is not an object")?;
    let loaded = std::mem::take(vars);
    if let Some(origin) =
        (patches.iter().filter_map(|p| p.origin)).find(|o| !loaded.contains_key(*o))
    {
        return Err(anyhow!("variable `{origin}` is not in the file"));
    }
    // Loaded variables first, so a swap of two names comes out in the file's order.
    let kept = loaded.into_iter().filter_map(|(name, value)| {
        let patch = patches.iter().find(|p| p.origin == Some(name.as_str()))?;
        Some((patch, value))
    });
    let added = patches.iter().filter(|p| p.origin.is_none());
    let all: Vec<_> = kept
        .chain(added.map(|patch| (patch, Value::Null)))
        .collect();
    for (patch, value) in all {
        let value = patch.value.map_or(value, |new| json!(new));
        vars.insert(patch.name.to_owned(), value);
    }
    Ok(())
}

fn rule(rules: &mut [Value], i: usize) -> Result<&mut Object> {
    rules
        .get_mut(i)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| anyhow!("phrase rule {i} is not in the file"))
}

/// Replace the rule's first template: `phrase`, or the head of `phrases` when it has no `phrase`.
fn set_phrase(rule: &mut Object, phrase: &str) {
    let has_phrase = rule
        .get("phrase")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.is_empty());
    let first_of_list = rule
        .get_mut("phrases")
        .and_then(Value::as_array_mut)
        .and_then(|list| list.first_mut());
    match first_of_list {
        Some(first) if !has_phrase => *first = json!(phrase),
        _ => {
            rule.insert("phrase".to_owned(), json!(phrase));
        }
    }
}

/// A rule's `actions` as objects, whichever of the accepted spellings the file uses.
fn action_objects(actions: Value) -> Result<Vec<Object>> {
    fn from_value(action: Value) -> Result<Object> {
        match action {
            Value::String(command) => Ok(Object::from_iter([(
                "command".to_owned(),
                Value::String(command),
            )])),
            Value::Object(object) => Ok(object),
            _ => Err(anyhow!(
                "an action is neither a command string nor an object"
            )),
        }
    }
    match actions {
        Value::Null => Ok(Vec::new()),
        Value::Array(list) => list.into_iter().map(from_value).collect(),
        single => Ok(vec![from_value(single)?]),
    }
}

/// The actions `patches` make of a rule's loaded `actions`.
fn patched_actions(actions: Value, patches: &[ActionPatch]) -> Result<Vec<Value>> {
    let mut loaded: Vec<Option<Object>> = action_objects(actions)?.into_iter().map(Some).collect();
    patches
        .iter()
        .map(|patch| {
            let mut action = match patch.origin {
                Some(j) => loaded
                    .get_mut(j)
                    .and_then(Option::take)
                    .ok_or_else(|| anyhow!("action {j} is not in the file"))?,
                None => Object::from_iter([("type".to_owned(), json!(patch.kind.as_str()))]),
            };
            for (key, new) in &patch.set {
                action.insert((*key).to_owned(), json!(new));
            }
            Ok(Value::Object(action))
        })
        .collect()
}

fn new_rule(new: &NewRule) -> Result<Value> {
    let mut rule = Object::new();
    if !new.enabled {
        rule.insert("enabled".to_owned(), json!(false));
    }
    rule.insert("phrase".to_owned(), json!(new.phrase));
    let actions = patched_actions(Value::Null, &new.actions)?;
    rule.insert("actions".to_owned(), Value::Array(actions));
    Ok(Value::Object(rule))
}
