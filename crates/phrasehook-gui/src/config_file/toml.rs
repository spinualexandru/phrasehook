//! Patching the agent's names, variables, phrase rules and settings into a TOML config, keeping
//! its comments and layout.

use anyhow::{Result, anyhow};
use toml_edit::{
    Array, ArrayOfTables, DocumentMut, InlineTable, Item, Key, RawString, Table, Value, value,
};

use super::{ActionPatch, NameEdit, NewRule, Op, Scalar, VarPatch};

pub(super) fn apply(text: &str, ops: &[Op]) -> Result<String> {
    let mut doc: DocumentMut = text.parse()?;
    // In the order `diff` lists them, so a new `[agent]` comes before a new `[vars]`.
    for op in ops {
        match op {
            Op::SetNames(names) => set_names(&mut doc, names)?,
            Op::SetVars(patches) => set_vars(&mut doc, patches)?,
            Op::Set { table, key, value } => set_setting(&mut doc, table, key, *value)?,
            _ => {}
        }
    }
    let phrases = doc.entry("phrases").or_insert(Item::None);
    let was_inline = phrases.is_value();
    // `phrases = [{ .. }]` becomes `[[phrases]]` tables, which every edit below works on.
    let tables = match std::mem::take(phrases) {
        Item::None => ArrayOfTables::new(),
        Item::Value(Value::Array(list)) if list.is_empty() => ArrayOfTables::new(),
        item => item
            .into_array_of_tables()
            .map_err(|_| anyhow!("`phrases` is not a list of tables"))?,
    };
    *phrases = Item::ArrayOfTables(tables);
    if was_inline {
        // The spacing of `phrases = ` would otherwise end up inside the `[[phrases ]]` header.
        if let Some(mut key) = doc.key_mut("phrases") {
            key.leaf_decor_mut().clear();
        }
    }
    let rules = doc["phrases"].as_array_of_tables_mut().expect("just set");

    for op in ops {
        match op {
            Op::SetEnabled(i, enabled) => set(rule(rules, *i)?, "enabled", *enabled),
            Op::SetPhrase(i, phrase) => set_phrase(rule(rules, *i)?, phrase),
            Op::SetActions(i, patches) => {
                let rule = rule(rules, *i)?;
                let loaded = rule.get_mut("actions").map(std::mem::take);
                let actions = patched_actions(loaded.unwrap_or_default(), patches)?;
                rule.insert("actions", Item::ArrayOfTables(actions));
            }
            Op::Remove(i) => {
                rule(rules, *i)?;
                rules.remove(*i);
            }
            Op::Push(new) => rules.push(new_rule(new)?),
            Op::SetNames(_) | Op::SetVars(_) | Op::Set { .. } => {}
        }
    }
    Ok(doc.to_string())
}

impl From<Scalar<'_>> for Value {
    fn from(scalar: Scalar) -> Value {
        match scalar {
            Scalar::Str(s) => s.into(),
            Scalar::Bool(b) => b.into(),
            Scalar::Int(n) => n.into(),
            Scalar::Float(x) => x.into(),
        }
    }
}

/// Set `key` of the settings table `name`, keeping the comment beside a value it replaces.
fn set_setting(doc: &mut DocumentMut, name: &str, key: &str, new: Scalar) -> Result<()> {
    if !doc.contains_key(name) {
        let table = new_settings_table(doc);
        doc.insert(name, Item::Table(table));
    }
    let item = &mut doc[name];
    if let Some(table) = item.as_table_mut() {
        set(table, key, new);
        return Ok(());
    }
    // `engine = { model = "zh-en" }`
    let table = item
        .as_inline_table_mut()
        .ok_or_else(|| anyhow!("`{name}` is not a table"))?;
    let mut new = Value::from(new);
    match table.get_mut(key) {
        Some(old) => {
            *new.decor_mut() = std::mem::take(old.decor_mut());
            *old = new;
        }
        None => {
            table.insert(key, new);
        }
    }
    Ok(())
}

/// Set the agent's `names`, keeping the comment and spacing around the list it replaces.
fn set_names(doc: &mut DocumentMut, names: &[NameEdit]) -> Result<()> {
    if !doc.contains_key("agent") {
        let table = new_settings_table(doc);
        doc.insert("agent", Item::Table(table));
    }
    let agent = doc["agent"]
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("`agent` is not a table"))?;
    let mut list = names_list(names);
    match agent.get_mut("names") {
        Some(item) => {
            if let Some(old) = item.as_value_mut() {
                *list.decor_mut() = std::mem::take(old.decor_mut());
            }
            *item = Item::Value(list);
        }
        None => {
            agent.insert("names", Item::Value(list));
        }
    }
    Ok(())
}

/// `names` as the file lists them: on one line when each is a plain string, else one a line.
fn names_list(names: &[NameEdit]) -> Value {
    let mut list = Array::new();
    for name in names {
        if name.sounds_like.is_empty() {
            list.push(name.name);
        } else {
            let mut table = InlineTable::new();
            table.insert("name", name.name.into());
            let spellings = name.sounds_like.iter().copied().collect::<Array>();
            table.insert("may_sound_like", Value::Array(spellings));
            list.push(table);
        }
    }
    if names.iter().any(|name| !name.sounds_like.is_empty()) {
        for item in list.iter_mut() {
            item.decor_mut().set_prefix("\n  ");
        }
        list.set_trailing("\n");
        list.set_trailing_comma(true);
    }
    Value::Array(list)
}

/// Rebuild the `vars` table from `patches`, in the file's order with new variables last. A kept
/// variable keeps its comments, and its value's when the value doesn't change.
fn set_vars(doc: &mut DocumentMut, patches: &[VarPatch]) -> Result<()> {
    if !doc.contains_key("vars") {
        let table = new_settings_table(doc);
        doc.insert("vars", Item::Table(table));
    }
    let vars = doc["vars"]
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("`vars` is not a table"))?;
    let names: Vec<String> = vars.iter().map(|(name, _)| name.to_owned()).collect();
    if let Some(origin) =
        (patches.iter().filter_map(|p| p.origin)).find(|o| !names.iter().any(|n| n == o))
    {
        return Err(anyhow!("variable `{origin}` is not in the file"));
    }
    let mut loaded = Vec::with_capacity(names.len());
    for name in &names {
        let key = vars.key(name).cloned().expect("listed above");
        let item = vars.remove(name).expect("listed above");
        loaded.push((key, item));
    }
    // Loaded variables first, so a swap of two names comes out in the file's order.
    let kept = loaded.into_iter().filter_map(|(key, item)| {
        let patch = patches.iter().find(|p| p.origin == Some(key.get()))?;
        Some((patch, Some((key, item))))
    });
    let added = patches.iter().filter(|p| p.origin.is_none());
    for (patch, loaded) in kept
        .chain(added.map(|patch| (patch, None)))
        .collect::<Vec<_>>()
    {
        let (key, mut item) = match loaded {
            Some((key, item)) if key.get() == patch.name => (key, item),
            Some((key, item)) => (
                Key::new(patch.name).with_leaf_decor(key.leaf_decor().clone()),
                item,
            ),
            None => (Key::new(patch.name), Item::None),
        };
        if let Some(new) = patch.value {
            let mut new = Value::from(new);
            if let Some(old) = item.as_value_mut() {
                *new.decor_mut() = std::mem::take(old.decor_mut());
            }
            item = Item::Value(new);
        }
        vars.entry_format(&key).or_insert(item);
    }
    Ok(())
}

/// An empty table, placed after the file's last settings table (`[feedback]`, say) and so
/// before its `[[phrases]]`.
fn new_settings_table(doc: &DocumentMut) -> Table {
    let mut table = Table::new();
    table.decor_mut().set_prefix("\n");
    let last_settings = doc
        .iter()
        .filter_map(|(_, item)| item.as_table()?.position())
        .max();
    table.set_position(last_settings);
    table
}

fn rule(rules: &mut ArrayOfTables, i: usize) -> Result<&mut Table> {
    rules
        .get_mut(i)
        .ok_or_else(|| anyhow!("phrase rule {i} is not in the file"))
}

/// Set `key`, keeping the comment and spacing around a value it replaces. A new key takes the
/// indentation of the table's other keys.
fn set(table: &mut Table, key: &str, new: impl Into<Value>) {
    let mut new: Value = new.into();
    if let Some(item) = table.get_mut(key) {
        if let Some(old) = item.as_value_mut() {
            *new.decor_mut() = std::mem::take(old.decor_mut());
        }
        *item = Item::Value(new);
        return;
    }
    let indent = key_indent(table);
    table.insert(key, Item::Value(new));
    if let (Some(indent), Some(mut key)) = (indent, table.key_mut(key)) {
        key.leaf_decor_mut().set_prefix(indent);
    }
}

fn blank(prefix: Option<&RawString>) -> Option<String> {
    let prefix = prefix?.as_str()?;
    (!prefix.is_empty() && prefix.chars().all(|c| c == ' ' || c == '\t')).then(|| prefix.to_owned())
}

/// The whitespace the table's first key is indented by, if any.
fn key_indent(table: &Table) -> Option<String> {
    let (first, _) = table.iter().next()?;
    blank(table.key(first)?.leaf_decor().prefix())
}

/// Replace the rule's first template: `phrase`, or the head of `phrases` when it has no `phrase`.
fn set_phrase(rule: &mut Table, phrase: &str) {
    let has_phrase = rule
        .get("phrase")
        .and_then(Item::as_str)
        .is_some_and(|p| !p.is_empty());
    let first_of_list = rule
        .get_mut("phrases")
        .and_then(Item::as_array_mut)
        .and_then(|list| list.get_mut(0));
    match first_of_list {
        Some(first) if !has_phrase => {
            let decor = std::mem::take(first.decor_mut());
            *first = Value::from(phrase);
            *first.decor_mut() = decor;
        }
        _ => set(rule, "phrase", phrase),
    }
}

/// A rule's `actions` as tables, whichever of the accepted spellings the file uses.
fn action_tables(actions: Item) -> Result<Vec<Table>> {
    fn from_value(action: Value) -> Result<Table> {
        match action {
            Value::String(command) => {
                let mut table = Table::new();
                table.insert("command", value(command.into_value()));
                Ok(table)
            }
            Value::InlineTable(table) => Ok(table.into_table()),
            _ => Err(anyhow!("an action is neither a command string nor a table")),
        }
    }
    match actions {
        Item::None => Ok(Vec::new()),
        Item::ArrayOfTables(tables) => Ok(tables.into_iter().collect()),
        Item::Table(table) => Ok(vec![table]),
        Item::Value(Value::Array(list)) => list.into_iter().map(from_value).collect(),
        Item::Value(single) => Ok(vec![from_value(single)?]),
    }
}

/// The actions `patches` make of a rule's loaded `actions`.
fn patched_actions(actions: Item, patches: &[ActionPatch]) -> Result<ArrayOfTables> {
    let mut loaded: Vec<Option<Table>> = action_tables(actions)?.into_iter().map(Some).collect();
    // New actions are indented as the rule's other actions are.
    let sibling = loaded.first().and_then(Option::as_ref);
    let table_indent = sibling.and_then(|s| blank(s.decor().prefix()));
    let key_indent = sibling.and_then(key_indent);
    let mut actions = ArrayOfTables::new();
    for patch in patches {
        let mut action = match patch.origin {
            Some(j) => loaded
                .get_mut(j)
                .and_then(Option::take)
                .ok_or_else(|| anyhow!("action {j} is not in the file"))?,
            None => {
                let mut table = Table::new();
                if let Some(indent) = &table_indent {
                    table.decor_mut().set_prefix(indent.as_str());
                }
                table.insert("type", value(patch.kind.as_str()));
                if let (Some(indent), Some(mut key)) = (&key_indent, table.key_mut("type")) {
                    key.leaf_decor_mut().set_prefix(indent.as_str());
                }
                table
            }
        };
        for &(key, new) in &patch.set {
            set(&mut action, key, new);
        }
        // Written where the list now puts it, not where the file had it.
        action.set_position(None);
        actions.push(action);
    }
    Ok(actions)
}

fn new_rule(new: &NewRule) -> Result<Table> {
    let mut rule = Table::new();
    rule.decor_mut().set_prefix("\n");
    if !new.enabled {
        rule.insert("enabled", value(false));
    }
    rule.insert("phrase", value(new.phrase));
    let actions = patched_actions(Item::None, &new.actions)?;
    rule.insert("actions", Item::ArrayOfTables(actions));
    Ok(rule)
}
