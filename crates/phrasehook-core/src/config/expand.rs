//! Expansion of phrase rules into concrete triggers and their spoken variants.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use regex::{Captures, Regex};
use serde_json::Value;

use super::action::ActionConfig;
use super::schema::{AppConfig, Vars};

static TEMPLATE_VAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([a-zA-Z0-9_.-]+)\s*\}\}").unwrap());

/// A canonical expanded wake-phrase trigger bound to a set of actions.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTrigger {
    pub trigger_id: String,
    pub rule_index: usize,
    pub canonical_phrase: String,
    /// The agent's name the phrase was heard with; empty for a phrase without `{{name}}`.
    pub name: String,
    pub actions: Vec<ActionConfig>,
    pub cooldown: f64,
    pub vars: Vars,
}

impl Default for CompiledTrigger {
    fn default() -> Self {
        Self {
            trigger_id: String::new(),
            rule_index: 0,
            canonical_phrase: String::new(),
            name: String::new(),
            actions: Vec::new(),
            cooldown: 2.0,
            vars: Vars::new(),
        }
    }
}

/// An individual acoustic/phonetic variant registered in the KWS engine.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledVariant {
    pub keyword_id: String,
    pub spoken_text: String,
    pub trigger: Arc<CompiledTrigger>,
    pub boost: Option<f64>,
    pub threshold: Option<f64>,
}

/// Render a `vars` value for template substitution: strings as-is, null as empty,
/// everything else in its TOML/JSON spelling (`true`, `2`, `1.5`).
pub fn var_to_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn stringify_vars(vars: &Vars) -> HashMap<String, String> {
    vars.iter()
        .map(|(k, v)| (k.clone(), var_to_string(v)))
        .collect()
}

fn render_phrase_template(template: &str, mapping: &HashMap<String, String>) -> String {
    TEMPLATE_VAR_RE
        .replace_all(template, |caps: &Captures| {
            mapping
                .get(&caps[1])
                .cloned()
                .unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned()
}

/// The built-in variables that describe a match, so that only actions can use them.
pub const ACTION_VARS: &[&str] = &[
    "phrase",
    "matched",
    "trigger_id",
    "hostname",
    "user",
    "timestamp",
];

/// The names of the variables `template` uses.
pub(super) fn template_vars(template: &str) -> impl Iterator<Item = &str> {
    TEMPLATE_VAR_RE
        .captures_iter(template)
        .map(|caps| caps.get(1).map_or("", |m| m.as_str()))
}

fn dedupe_preserve_order<I, S>(items: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let cleaned = item.as_ref().trim();
        if !cleaned.is_empty() && seen.insert(cleaned.to_string()) {
            out.push(cleaned.to_string());
        }
    }
    out
}

/// Expand `{{name}}` across the agent's names, and every phrase across its `may_sound_like`
/// spellings, into triggers and KWS variants.
pub fn expand_config_phrases(
    config: &AppConfig,
) -> (Vec<Arc<CompiledTrigger>>, Vec<Arc<CompiledVariant>>) {
    let mut triggers: Vec<Arc<CompiledTrigger>> = Vec::new();
    let mut variants: Vec<Arc<CompiledVariant>> = Vec::new();
    let mut kw_counter = 0usize;

    let mut push_variants = |variants: &mut Vec<Arc<CompiledVariant>>,
                             spoken: Vec<String>,
                             trigger: &Arc<CompiledTrigger>,
                             boost: Option<f64>,
                             threshold: Option<f64>| {
        for spoken_text in spoken {
            variants.push(Arc::new(CompiledVariant {
                keyword_id: format!("kw_{kw_counter}"),
                spoken_text,
                trigger: Arc::clone(trigger),
                boost,
                threshold,
            }));
            kw_counter += 1;
        }
    };

    for (rule_idx, rule) in config.phrases.iter().enumerate() {
        if !rule.enabled {
            continue;
        }

        let templates = rule.all_templates();
        let base_cooldown = rule.cooldown.unwrap_or(config.engine.cooldown);

        for (tmpl_idx, primary_template) in templates.iter().enumerate() {
            let all_phrase_templates = dedupe_preserve_order(
                std::iter::once(primary_template).chain(rule.may_sound_like.iter()),
            );

            if !template_vars(primary_template).any(|v| v == "name") {
                // Static phrase (no agent expansion)
                let merged_vars = config.vars.clone();
                let mapping = stringify_vars(&merged_vars);
                let canonical = render_phrase_template(primary_template, &mapping);
                let trigger_id = rule
                    .id
                    .clone()
                    .unwrap_or_else(|| format!("rule_{rule_idx}_t{tmpl_idx}"));
                let trigger = Arc::new(CompiledTrigger {
                    trigger_id,
                    rule_index: rule_idx,
                    canonical_phrase: canonical,
                    actions: rule.actions.clone(),
                    cooldown: base_cooldown,
                    vars: merged_vars,
                    ..Default::default()
                });
                triggers.push(Arc::clone(&trigger));

                let spoken_variants = dedupe_preserve_order(
                    all_phrase_templates
                        .iter()
                        .map(|pt| render_phrase_template(pt, &mapping)),
                );
                push_variants(
                    &mut variants,
                    spoken_variants,
                    &trigger,
                    rule.boost,
                    rule.threshold,
                );
                continue;
            }

            // One trigger per name of the agent
            let mapping = stringify_vars(&config.vars);
            for (name_idx, name) in config.agent.names.iter().enumerate() {
                let mut mapping = mapping.clone();
                mapping.insert("name".to_string(), name.name.clone());

                let canonical = render_phrase_template(primary_template, &mapping);
                let rule_id = rule
                    .id
                    .clone()
                    .unwrap_or_else(|| format!("rule_{rule_idx}"));
                let trigger = Arc::new(CompiledTrigger {
                    trigger_id: format!("{rule_id}_t{tmpl_idx}_n{name_idx}"),
                    rule_index: rule_idx,
                    canonical_phrase: canonical,
                    name: name.name.clone(),
                    actions: rule.actions.clone(),
                    cooldown: base_cooldown,
                    vars: config.vars.clone(),
                });
                triggers.push(Arc::clone(&trigger));

                // Cross-product of phrase phonetic templates x the name's phonetic variants
                let spellings = dedupe_preserve_order(
                    std::iter::once(&name.name).chain(name.may_sound_like.iter()),
                );
                let mut spoken_list: Vec<String> = Vec::new();
                for pt in &all_phrase_templates {
                    for spelling in &spellings {
                        mapping.insert("name".to_string(), spelling.clone());
                        spoken_list.push(render_phrase_template(pt, &mapping));
                    }
                }

                push_variants(
                    &mut variants,
                    dedupe_preserve_order(spoken_list),
                    &trigger,
                    rule.boost,
                    rule.threshold,
                );
            }
        }
    }

    (triggers, variants)
}
