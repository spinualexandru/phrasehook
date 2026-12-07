//! The config file as the window edits it: the agent's names, the template variables and the
//! phrase rules the Phrases page drafts, the audio and engine settings the General page sets one
//! at a time, and saving changed ones back without disturbing anything else in the file.
//!
//! A save patches the parsed document in place, so comments, key order and every setting the
//! editor doesn't show survive. The result is validated with the daemon's own loader before it
//! replaces the file.

use std::borrow::Cow;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use phrasehook_core::config::{
    ActionConfig, ActionType, AppConfig, AudioConfig, ConfigFormat, EngineConfig, PhraseRuleConfig,
    Precision, VadConfig, var_to_string,
};

mod json;
mod toml;

/// What a phrase rule does when it matches, as far as the editor can change it. A loaded rule's
/// actions own their values; an edit's borrow them from the editor's drafts.
#[derive(Clone, Debug, PartialEq)]
pub enum Action<'a> {
    /// A shell command line.
    Command(Cow<'a, str>),
    /// An argv-list command: shown, but only editable in the file.
    Args(Cow<'a, [String]>),
    Notify {
        title: Cow<'a, str>,
        body: Cow<'a, str>,
    },
    /// A built-in tone or a sound file path.
    Sound(Cow<'a, str>),
    /// The URL a webhook posts to.
    Webhook(Cow<'a, str>),
}

impl Action<'_> {
    fn from_config(action: ActionConfig) -> Action<'static> {
        let ActionConfig {
            kind,
            command,
            args,
            title,
            body,
            sound,
            url,
            ..
        } = action;
        match kind {
            ActionType::Command => match command {
                Some(command) => Action::Command(command.into()),
                None => Action::Args(args.unwrap_or_default().into()),
            },
            ActionType::Notify => Action::Notify {
                title: title.into(),
                body: body.into(),
            },
            ActionType::Sound => Action::Sound(sound.into()),
            ActionType::Webhook => Action::Webhook(url.unwrap_or_default().into()),
        }
    }

    /// The `type` the file names this action by.
    fn kind(&self) -> ActionType {
        match self {
            Action::Command(_) | Action::Args(_) => ActionType::Command,
            Action::Notify { .. } => ActionType::Notify,
            Action::Sound(_) => ActionType::Sound,
            Action::Webhook(_) => ActionType::Webhook,
        }
    }

    /// The file keys this action's editable values live under, with the values.
    pub fn fields(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let fields = match self {
            Action::Command(command) => [Some(("command", &**command)), None],
            Action::Args(_) => [None, None],
            Action::Notify { title, body } => [Some(("title", &**title)), Some(("body", &**body))],
            Action::Sound(sound) => [Some(("sound", &**sound)), None],
            Action::Webhook(url) => [Some(("url", &**url)), None],
        };
        fields.into_iter().flatten()
    }
}

/// A phrase rule as the editor shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule<'a> {
    pub enabled: bool,
    /// The rule's first phrase template, e.g. `Hey, {{name}}`.
    pub phrase: Cow<'a, str>,
    pub actions: Vec<Action<'a>>,
    /// The settings it has that the editor doesn't show.
    pub hidden: Vec<String>,
}

/// An edited action; `origin` is its index in the loaded rule, or `None` for a new one.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionEdit<'a> {
    pub origin: Option<usize>,
    pub action: Action<'a>,
}

/// An edited rule; `origin` is its index in the loaded file, or `None` for a new one.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleEdit<'a> {
    pub origin: Option<usize>,
    pub enabled: bool,
    pub phrase: &'a str,
    pub actions: Vec<ActionEdit<'a>>,
}

/// A template variable of the file's `vars` table, its value as a template renders it.
#[derive(Clone, Debug, PartialEq)]
pub struct Var {
    pub name: String,
    pub value: String,
}

/// An edited variable; `origin` is the name it was loaded under, or `None` for a new one.
#[derive(Clone, Debug, PartialEq)]
pub struct VarEdit<'a> {
    pub origin: Option<&'a str>,
    pub name: &'a str,
    pub value: &'a str,
}

/// A name the agent answers to, with the other ways it may be heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Name {
    pub name: String,
    pub sounds_like: Vec<String>,
}

/// A name as edited.
#[derive(Clone, Debug, PartialEq)]
pub struct NameEdit<'a> {
    pub name: &'a str,
    pub sounds_like: Vec<&'a str>,
}

/// Everything the editor changes: the phrase rules and the variables, each listed in full, and
/// the agent's names unless they are left as loaded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits<'a> {
    pub names: Option<Vec<NameEdit<'a>>>,
    pub rules: Vec<RuleEdit<'a>>,
    pub vars: Vec<VarEdit<'a>>,
}

/// One of the audio, engine and VAD settings the General page sets.
#[derive(Clone, Debug, PartialEq)]
pub enum Setting {
    /// `audio.device`: a source name, or `default`.
    Device(String),
    /// `engine.model`: a preset name or a model directory.
    Model(String),
    Precision(Precision),
    NumThreads(i32),
    KeywordsScore(f64),
    KeywordsThreshold(f64),
    Cooldown(f64),
    VadEnabled(bool),
    VadThreshold(f64),
    PreRollMs(i32),
    HangoverMs(i32),
}

/// A setting's value as the file writes it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scalar<'a> {
    Str(&'a str),
    Bool(bool),
    Int(i64),
    Float(f64),
}

impl Setting {
    /// The table and key the setting lives under.
    fn place(&self) -> (&'static str, &'static str) {
        match self {
            Setting::Device(_) => ("audio", "device"),
            Setting::Model(_) => ("engine", "model"),
            Setting::Precision(_) => ("engine", "precision"),
            Setting::NumThreads(_) => ("engine", "num_threads"),
            Setting::KeywordsScore(_) => ("engine", "keywords_score"),
            Setting::KeywordsThreshold(_) => ("engine", "keywords_threshold"),
            Setting::Cooldown(_) => ("engine", "cooldown"),
            Setting::VadEnabled(_) => ("vad", "enabled"),
            Setting::VadThreshold(_) => ("vad", "threshold"),
            Setting::PreRollMs(_) => ("vad", "pre_roll_ms"),
            Setting::HangoverMs(_) => ("vad", "hangover_ms"),
        }
    }

    fn scalar(&self) -> Scalar<'_> {
        match self {
            Setting::Device(s) | Setting::Model(s) => Scalar::Str(s),
            Setting::Precision(Precision::Int8) => Scalar::Str("int8"),
            Setting::Precision(Precision::Fp32) => Scalar::Str("fp32"),
            Setting::VadEnabled(b) => Scalar::Bool(*b),
            Setting::NumThreads(n) | Setting::PreRollMs(n) | Setting::HangoverMs(n) => {
                Scalar::Int((*n).into())
            }
            Setting::KeywordsScore(x)
            | Setting::KeywordsThreshold(x)
            | Setting::Cooldown(x)
            | Setting::VadThreshold(x) => Scalar::Float(*x),
        }
    }

    /// Whether the file already says this.
    fn holds_in(&self, file: &ConfigFile) -> bool {
        let (e, v, a) = (&file.engine, &file.vad, &file.audio);
        match self {
            Setting::Device(device) => a.device == *device,
            Setting::Model(model) => e.model == *model,
            Setting::Precision(precision) => e.precision == *precision,
            Setting::NumThreads(n) => e.num_threads == *n,
            Setting::KeywordsScore(x) => e.keywords_score == *x,
            Setting::KeywordsThreshold(x) => e.keywords_threshold == *x,
            Setting::Cooldown(x) => e.cooldown == *x,
            Setting::VadEnabled(enabled) => v.enabled == *enabled,
            Setting::VadThreshold(x) => v.threshold == *x,
            Setting::PreRollMs(n) => v.pre_roll_ms == *n,
            Setting::HangoverMs(n) => v.hangover_ms == *n,
        }
    }
}

/// A variable the edited `vars` table holds: the loaded entry it keeps (with its comments), if
/// any, the name it goes under, and the value to set, or `None` to keep the loaded one.
#[derive(Debug, PartialEq)]
struct VarPatch<'a> {
    origin: Option<&'a str>,
    name: &'a str,
    value: Option<&'a str>,
}

/// One action of a rule whose actions changed: the loaded action it keeps (with every setting
/// the editor doesn't show), and the keys to set on it.
#[derive(Debug, PartialEq)]
struct ActionPatch<'a> {
    origin: Option<usize>,
    kind: ActionType,
    set: Vec<(&'static str, &'a str)>,
}

/// A new rule to append.
#[derive(Debug, PartialEq)]
struct NewRule<'a> {
    enabled: bool,
    phrase: &'a str,
    actions: Vec<ActionPatch<'a>>,
}

/// One change to the file. Indices are those of the loaded file's `phrases` list.
#[derive(Debug, PartialEq)]
enum Op<'a> {
    /// The agent's whole `names` list.
    SetNames(&'a [NameEdit<'a>]),
    /// The whole `vars` table: loaded entries no patch keeps are removed.
    SetVars(Vec<VarPatch<'a>>),
    SetEnabled(usize, bool),
    SetPhrase(usize, &'a str),
    SetActions(usize, Vec<ActionPatch<'a>>),
    /// Removals come after every other change to a loaded rule, highest index first.
    Remove(usize),
    Push(NewRule<'a>),
    /// One key of a settings table (`engine`, `vad`, `audio`), which is added if missing.
    Set {
        table: &'static str,
        key: &'static str,
        value: Scalar<'a>,
    },
}

fn action_patches<'a>(loaded: &[Action], edits: &'a [ActionEdit]) -> Vec<ActionPatch<'a>> {
    edits
        .iter()
        .map(|edit| {
            let before = edit.origin.and_then(|i| loaded.get(i));
            ActionPatch {
                origin: before.and(edit.origin),
                kind: edit.action.kind(),
                set: edit
                    .action
                    .fields()
                    .filter(|field| before.is_none_or(|b| !b.fields().any(|f| f == *field)))
                    .collect(),
            }
        })
        .collect()
}

/// The `vars` table `edits` make of the `loaded` variables, or `None` when they change nothing.
fn var_patches<'a>(loaded: &[Var], edits: &'a [VarEdit]) -> Option<Vec<VarPatch<'a>>> {
    let untouched = edits.len() == loaded.len()
        && edits.iter().all(|edit| {
            edit.origin == Some(edit.name)
                && loaded
                    .iter()
                    .any(|var| var.name == edit.name && var.value == edit.value)
        });
    if untouched {
        return None;
    }
    let patches = edits.iter().map(|edit| {
        let before = edit
            .origin
            .and_then(|origin| loaded.iter().find(|var| var.name == origin));
        VarPatch {
            origin: before.and(edit.origin),
            name: edit.name,
            value: match before {
                Some(var) if var.value == edit.value => None,
                _ => Some(edit.value),
            },
        }
    });
    Some(patches.collect())
}

/// The changes that turn the loaded file into `edits`.
fn diff<'a>(file: &ConfigFile, edits: &'a Edits) -> Vec<Op<'a>> {
    let (loaded, vars) = (&file.rules, &file.vars);
    let mut ops = Vec::new();
    if let Some(names) = &edits.names {
        let same = |(edit, name): (&NameEdit, &Name)| {
            edit.name == name.name && edit.sounds_like.iter().eq(&name.sounds_like)
        };
        let untouched = names.len() == file.names.len() && names.iter().zip(&file.names).all(same);
        if !untouched {
            ops.push(Op::SetNames(names));
        }
    }
    ops.extend(var_patches(vars, &edits.vars).map(Op::SetVars));
    let mut pushes = Vec::new();
    let mut kept = vec![false; loaded.len()];
    for edit in &edits.rules {
        let Some((i, before)) = edit.origin.and_then(|i| Some((i, loaded.get(i)?))) else {
            pushes.push(Op::Push(NewRule {
                enabled: edit.enabled,
                phrase: edit.phrase,
                actions: action_patches(&[], &edit.actions),
            }));
            continue;
        };
        kept[i] = true;
        if edit.enabled != before.enabled {
            ops.push(Op::SetEnabled(i, edit.enabled));
        }
        if edit.phrase != before.phrase {
            ops.push(Op::SetPhrase(i, edit.phrase));
        }
        let untouched = edit.actions.len() == before.actions.len()
            && edit
                .actions
                .iter()
                .zip(&before.actions)
                .enumerate()
                .all(|(j, (a, b))| a.origin == Some(j) && a.action == *b);
        if !untouched {
            ops.push(Op::SetActions(
                i,
                action_patches(&before.actions, &edit.actions),
            ));
        }
    }
    // New rules are appended, so removing by index last keeps the other indices valid.
    let removed = (0..loaded.len()).rev().filter(|&i| !kept[i]);
    ops.extend(removed.map(Op::Remove));
    ops.extend(pushes);
    ops
}

/// What a rule sets that the editor leaves to the file, for a note under the rule.
fn hidden_settings(rule: &PhraseRuleConfig) -> Vec<String> {
    // Every field named, so a new one in the schema has to be placed here.
    let PhraseRuleConfig {
        id: _,
        phrase: _,
        phrases: _,
        may_sound_like,
        actions: _,
        boost,
        threshold,
        cooldown,
        enabled: _,
    } = rule;
    let mut hidden = Vec::new();
    match rule.templates().count().saturating_sub(1) {
        0 => {}
        1 => hidden.push("1 more phrasing".to_owned()),
        n => hidden.push(format!("{n} more phrasings")),
    }
    if !may_sound_like.is_empty() {
        hidden.push("sounds-like spellings".to_owned());
    }
    if boost.is_some() || threshold.is_some() || cooldown.is_some() {
        hidden.push("detection tuning".to_owned());
    }
    hidden
}

/// A loaded config file.
#[derive(Debug)]
pub struct ConfigFile {
    pub path: PathBuf,
    format: ConfigFormat,
    /// The file's text as loaded: what a save patches, and how it notices an outside edit.
    text: String,
    /// The agent's names, in order.
    pub names: Vec<Name>,
    pub engine: EngineConfig,
    pub vad: VadConfig,
    pub audio: AudioConfig,
    pub rules: Vec<Rule<'static>>,
    /// The `vars` table, by name.
    pub vars: Vec<Var>,
}

impl ConfigFile {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        Self::parse(path, text)
    }

    /// A config held in `text`, as if loaded from `path`.
    pub fn parse(path: &Path, text: String) -> Result<Self> {
        let format = ConfigFormat::detect(path, &text);
        let config = format.parse(&text)?;
        Ok(Self::from_parsed(path.to_owned(), format, text, config))
    }

    fn from_parsed(path: PathBuf, format: ConfigFormat, text: String, config: AppConfig) -> Self {
        Self {
            path,
            format,
            text,
            names: (config.agent.names.into_iter())
                .map(|name| Name {
                    name: name.name,
                    sounds_like: name.may_sound_like,
                })
                .collect(),
            rules: config.phrases.into_iter().map(rule_from_config).collect(),
            vars: (config.vars.iter())
                .map(|(name, value)| Var {
                    name: name.clone(),
                    value: var_to_string(value),
                })
                .collect(),
            engine: config.engine,
            vad: config.vad,
            audio: config.audio,
        }
    }

    /// Whether saving `edits` would change the file.
    pub fn is_changed_by(&self, edits: &Edits) -> bool {
        !diff(self, edits).is_empty()
    }

    /// The file's text with `edits` in place of its names, variables and phrase rules, and the
    /// config it holds; `None` when the edits change nothing.
    #[cfg(test)]
    fn patched(&self, edits: &Edits) -> Result<Option<(String, AppConfig)>> {
        self.apply(&diff(self, edits))
    }

    /// The file's text with `ops` made, and the config it holds; `None` when there are none.
    fn apply(&self, ops: &[Op]) -> Result<Option<(String, AppConfig)>> {
        if ops.is_empty() {
            return Ok(None);
        }
        let text = match self.format {
            ConfigFormat::Toml => toml::apply(&self.text, ops)?,
            ConfigFormat::Json => json::apply(&self.text, ops)?,
        };
        let config = self.format.parse(&text)?;
        Ok(Some((text, config)))
    }

    /// Write `edits` to the file and take the result as the loaded state. Nothing is written
    /// if the daemon would reject the result or the file changed since it was loaded.
    pub fn save(&mut self, edits: &Edits) -> Result<()> {
        let ops = diff(self, edits);
        self.commit(&ops)
    }

    /// Write one setting to the file, as `save` writes edits. The loaded names, variables and
    /// rules stay as they were, so drafts made against them still apply.
    pub fn set(&mut self, setting: &Setting) -> Result<()> {
        if setting.holds_in(self) {
            return Ok(());
        }
        let (table, key) = setting.place();
        let value = setting.scalar();
        self.commit(&[Op::Set { table, key, value }])
    }

    fn commit(&mut self, ops: &[Op]) -> Result<()> {
        let on_disk = std::fs::read_to_string(&self.path)
            .with_context(|| format!("Failed to read {}", self.path.display()))?;
        if on_disk != self.text {
            bail!("The config file changed on disk. Revert to load it, then edit again.");
        }
        let Some((text, config)) = self.apply(ops)? else {
            return Ok(());
        };
        if text != self.text {
            write_atomically(&self.path, &text)?;
        }
        *self = Self::from_parsed(std::mem::take(&mut self.path), self.format, text, config);
        Ok(())
    }
}

fn rule_from_config(rule: PhraseRuleConfig) -> Rule<'static> {
    let phrase = rule.templates().next().unwrap_or_default().to_owned();
    Rule {
        enabled: rule.enabled,
        phrase: phrase.into(),
        hidden: hidden_settings(&rule),
        actions: rule.actions.into_iter().map(Action::from_config).collect(),
    }
}

/// Replace `path` in one step, so the daemon's watcher never reads half a file.
fn write_atomically(path: &Path, text: &str) -> Result<()> {
    // Through a symlink (a dotfiles checkout, say), so the link stays a link.
    let path = &std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    let write = || -> std::io::Result<()> {
        // Removed again if anything below fails.
        let mut tmp = tempfile::NamedTempFile::new_in(dir.unwrap_or(Path::new(".")))?;
        tmp.write_all(text.as_bytes())?;
        // Keep the mode of the file being replaced.
        tmp.as_file()
            .set_permissions(std::fs::metadata(path)?.permissions())?;
        tmp.persist(path)?;
        Ok(())
    };
    write().with_context(|| format!("Failed to write {}", path.display()))
}

#[cfg(test)]
mod tests;
