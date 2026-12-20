//! The Phrases page: the config file's agent names, template variables and phrase rules,
//! edited as drafts and saved on request.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use phrasehook_core::config::ActionType;
use rune::{
    Color, El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, rich, row, spacer, text,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, PopupItem,
    PopupList, Switch, TextInput, glyphs, scroll_bar,
};

use crate::app::State;
use crate::config_file::{Action, ActionEdit, ConfigFile, Edits, NameEdit, RuleEdit, VarEdit};
use crate::theme;

mod complete;

use complete::{BUILTINS, Context, Suggestion};

/// The kinds of action a rule can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    /// An argv-list command: shown, but only editable in the file.
    Args,
    Notify,
    Sound,
    Webhook,
}

/// One text field of an action.
struct Slot {
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    /// Fixed width in points; `None` takes the room that is left.
    width: Option<f32>,
}

/// The rule's phrase field.
const PHRASE: Slot = Slot {
    key: "phrase",
    label: "Phrase",
    placeholder: "Hey, {{name}}",
    width: None,
};

/// A name of the agent, and the other ways it may be heard.
const NAME: Slot = Slot {
    key: "name",
    label: "Name",
    placeholder: "Computer",
    width: Some(160.0),
};
const SOUNDS_LIKE: Slot = Slot {
    key: "sounds-like",
    label: "Sounds like",
    placeholder: "Other spellings, comma-separated",
    width: None,
};

/// A variable's name and value fields.
const VAR_NAME: Slot = Slot {
    key: "name",
    label: "Variable name",
    placeholder: "name",
    width: Some(160.0),
};
const VAR_VALUE: Slot = Slot {
    key: "value",
    label: "Value",
    placeholder: "Value",
    width: None,
};

impl Kind {
    /// The kinds the page can add.
    const ADDABLE: [Kind; 4] = [Kind::Command, Kind::Notify, Kind::Sound, Kind::Webhook];

    /// What the action does, at the start of its row.
    fn verb(self) -> &'static str {
        match self {
            Kind::Command | Kind::Args => "Run",
            Kind::Notify => "Notify",
            Kind::Sound => "Play",
            Kind::Webhook => "Call",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Command | Kind::Args => "Command",
            Kind::Notify => "Notification",
            Kind::Sound => "Sound",
            Kind::Webhook => "Webhook",
        }
    }

    fn of(action: &Action) -> Self {
        match action {
            Action::Command(_) => Kind::Command,
            Action::Args(_) => Kind::Args,
            Action::Notify { .. } => Kind::Notify,
            Action::Sound(_) => Kind::Sound,
            Action::Webhook(_) => Kind::Webhook,
        }
    }

    /// The `type` the file gives this kind.
    fn action_type(self) -> ActionType {
        match self {
            Kind::Command | Kind::Args => ActionType::Command,
            Kind::Notify => ActionType::Notify,
            Kind::Sound => ActionType::Sound,
            Kind::Webhook => ActionType::Webhook,
        }
    }

    fn slots(self) -> &'static [Slot] {
        const fn slot(key: &'static str, label: &'static str, placeholder: &'static str) -> Slot {
            Slot {
                key,
                label,
                placeholder,
                width: None,
            }
        }
        // A PowerShell command on Windows, a POSIX shell one elsewhere.
        const EXAMPLE: &str = if cfg!(windows) {
            "Start-Process notepad"
        } else {
            "notify-send 'Hello'"
        };
        const COMMAND: &[Slot] = &[slot("command", "Command", EXAMPLE)];
        const NOTIFY: &[Slot] = &[
            Slot {
                width: Some(120.0),
                ..slot("title", "Title", "Title")
            },
            slot("body", "Body", "Heard '{{phrase}}'"),
        ];
        const SOUND: &[Slot] = &[slot("sound", "Sound", "chime, ding, pop or a file path")];
        const WEBHOOK: &[Slot] = &[slot("url", "URL", "https://example.com/hook")];
        match self {
            Kind::Command => COMMAND,
            Kind::Args => &[],
            Kind::Notify => NOTIFY,
            Kind::Sound => SOUND,
            Kind::Webhook => WEBHOOK,
        }
    }

    /// What a new action of this kind starts as.
    fn starting(self) -> Action<'static> {
        match self {
            Kind::Command => Action::Command("".into()),
            Kind::Args => Action::Args((&[][..]).into()),
            Kind::Notify => Action::Notify {
                title: "phrasehook".into(),
                body: "Heard '{{phrase}}'".into(),
            },
            Kind::Sound => Action::Sound("chime".into()),
            Kind::Webhook => Action::Webhook("".into()),
        }
    }
}

struct ActionDraft {
    id: u64,
    origin: Option<usize>,
    kind: Kind,
    /// One edit per slot of `kind`.
    inputs: Vec<TextEdit>,
    /// The argv of a `Kind::Args` action.
    args: Vec<String>,
}

impl ActionDraft {
    fn new(id: u64, origin: Option<usize>, action: &Action) -> Self {
        Self {
            id,
            origin,
            kind: Kind::of(action),
            inputs: action
                .fields()
                .map(|(_, value)| TextEdit::new(value))
                .collect(),
            args: match action {
                Action::Args(args) => args.to_vec(),
                _ => Vec::new(),
            },
        }
    }

    /// The action as drafted, borrowing the drafted values.
    fn action(&self) -> Action<'_> {
        let value = |slot: usize| {
            let text = self.inputs.get(slot).map_or("", |edit| edit.text.as_str());
            Cow::Borrowed(text)
        };
        match self.kind {
            Kind::Command => Action::Command(value(0)),
            Kind::Args => Action::Args(Cow::Borrowed(&self.args)),
            Kind::Notify => Action::Notify {
                title: value(0),
                body: value(1),
            },
            Kind::Sound => Action::Sound(value(0)),
            Kind::Webhook => Action::Webhook(value(0)),
        }
    }

    /// What keeps this action from being saved, if anything.
    fn problem(&self) -> Option<&'static str> {
        let missing = self
            .inputs
            .first()
            .is_some_and(|e| e.text.trim().is_empty());
        match self.kind {
            Kind::Command if missing => Some("a command action needs a command"),
            Kind::Sound if missing => Some("a sound action needs a sound"),
            Kind::Webhook if missing => Some("a webhook action needs a URL"),
            _ => None,
        }
    }
}

struct RuleDraft {
    id: u64,
    origin: Option<usize>,
    enabled: bool,
    phrase: TextEdit,
    actions: Vec<ActionDraft>,
}

/// A name the agent answers to.
struct NameDraft {
    id: u64,
    name: TextEdit,
    /// The other spellings, comma-separated.
    sounds_like: TextEdit,
}

impl NameDraft {
    fn name(&self) -> &str {
        self.name.text.trim()
    }

    fn sounds_like(&self) -> Vec<&str> {
        (self.sounds_like.text.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// What keeps this name from being saved, if anything, among `all`.
    fn problem(&self, all: &[NameDraft]) -> Option<String> {
        let name = self.name();
        if name.is_empty() {
            return Some("A name of the agent is empty.".to_owned());
        }
        let same = |other: &&NameDraft| other.name().to_lowercase() == name.to_lowercase();
        if all.iter().filter(same).count() > 1 {
            return Some(format!("The agent has the name `{name}` twice."));
        }
        None
    }
}

/// A variable of the `vars` table.
struct VarDraft {
    id: u64,
    /// The name it was loaded under, or `None` for a new one.
    origin: Option<String>,
    name: TextEdit,
    value: TextEdit,
}

impl VarDraft {
    /// What keeps this variable from being saved, if anything, among `all`.
    fn problem(&self, all: &[VarDraft]) -> Option<String> {
        let name = self.name.text.as_str();
        if name.is_empty() {
            return Some("A variable has no name.".to_owned());
        }
        if !name.chars().all(complete::is_name_char) {
            return Some(format!(
                "Variable `{name}`: a name has only letters, digits, _, - and ."
            ));
        }
        if complete::is_builtin(name) {
            return Some(format!(
                "`{name}` is a built-in variable: give yours another name."
            ));
        }
        if all.iter().filter(|v| v.name.text == name).count() > 1 {
            return Some(format!("Two variables are named `{name}`."));
        }
        None
    }
}

/// Which text field an edit goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Name { name: u64 },
    SoundsLike { name: u64 },
    Phrase { rule: u64 },
    Action { rule: u64, action: u64, slot: usize },
    VarName { var: u64 },
    VarValue { var: u64 },
}

impl Field {
    /// Where the field's text is filled in as a template, if it is.
    fn context(self) -> Option<Context> {
        match self {
            Field::Phrase { .. } => Some(Context::Phrase),
            Field::Action { .. } => Some(Context::Action),
            Field::Name { .. }
            | Field::SoundsLike { .. }
            | Field::VarName { .. }
            | Field::VarValue { .. } => None,
        }
    }
}

/// The variables offered for the name typed at the caret of a field.
struct Completion {
    field: Field,
    /// Where the typed name starts in the field's text.
    start: usize,
    suggestions: Vec<Suggestion>,
    /// The highlighted suggestion: Enter or Tab puts it in.
    active: usize,
}

enum Source {
    /// No config file exists at this path yet.
    Missing(PathBuf),
    /// The file is there but the daemon's loader rejects it.
    Invalid {
        path: PathBuf,
        error: String,
    },
    Loaded(Box<ConfigFile>),
}

/// The outcome of the last save.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Notice {
    None,
    Saved,
    Failed(String),
}

/// The line under the page title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status<'a> {
    /// Nothing to report: the config file's path.
    Path(String),
    Unsaved,
    Saved,
    /// The drafts can't be saved as they are.
    Problem(String),
    /// The last save failed.
    Failed(&'a str),
}

pub struct Editor {
    source: Source,
    names: Vec<NameDraft>,
    vars: Vec<VarDraft>,
    rules: Vec<RuleDraft>,
    next_id: u64,
    notice: Notice,
    /// Takes the edits of a field whose rule, action or variable is gone.
    orphan: TextEdit,
    /// The field holding keyboard focus.
    focus: Option<Field>,
    /// The suggestion picked with the arrow keys or the pointer, by name; `None` is the first.
    highlight: Option<String>,
    /// The field and name start whose suggestions Escape put away, until the next edit.
    dismissed: Option<(Field, usize)>,
}

impl Editor {
    /// The editor over the config file at `path`.
    pub fn open(path: &Path) -> Self {
        let source = if path.is_file() {
            match ConfigFile::load(path) {
                Ok(file) => Source::Loaded(Box::new(file)),
                Err(err) => Source::Invalid {
                    path: path.to_owned(),
                    error: format!("{err:#}"),
                },
            }
        } else {
            Source::Missing(path.to_owned())
        };
        Self::over(source)
    }

    /// The editor over an already loaded file.
    pub fn with_file(file: ConfigFile) -> Self {
        Self::over(Source::Loaded(Box::new(file)))
    }

    fn over(source: Source) -> Self {
        let mut editor = Self {
            source,
            names: Vec::new(),
            vars: Vec::new(),
            rules: Vec::new(),
            next_id: 0,
            notice: Notice::None,
            orphan: TextEdit::default(),
            focus: None,
            highlight: None,
            dismissed: None,
        };
        editor.reset_drafts();
        editor
    }

    /// The loaded config file, which the General page's settings are saved through too.
    pub fn file(&self) -> Option<&ConfigFile> {
        match &self.source {
            Source::Loaded(file) => Some(file),
            _ => None,
        }
    }

    pub fn file_mut(&mut self) -> Option<&mut ConfigFile> {
        match &mut self.source {
            Source::Loaded(file) => Some(file),
            _ => None,
        }
    }

    fn path(&self) -> &Path {
        match &self.source {
            Source::Missing(path) | Source::Invalid { path, .. } => path,
            Source::Loaded(file) => &file.path,
        }
    }

    fn id(&mut self) -> u64 {
        next(&mut self.next_id)
    }

    /// Drop the drafts for the loaded file's names, variables and rules.
    fn reset_drafts(&mut self) {
        let Self {
            source,
            names,
            vars,
            rules,
            next_id,
            ..
        } = self;
        let (loaded_names, loaded, loaded_vars) = match source {
            Source::Loaded(file) => (&file.names[..], &file.rules[..], &file.vars[..]),
            _ => (&[][..], &[][..], &[][..]),
        };
        *names = loaded_names
            .iter()
            .map(|name| NameDraft {
                id: next(next_id),
                name: TextEdit::new(&*name.name),
                sounds_like: TextEdit::new(name.sounds_like.join(", ")),
            })
            .collect();
        *vars = loaded_vars
            .iter()
            .map(|var| VarDraft {
                id: next(next_id),
                origin: Some(var.name.clone()),
                name: TextEdit::new(&*var.name),
                value: TextEdit::new(&*var.value),
            })
            .collect();
        *rules = loaded
            .iter()
            .enumerate()
            .map(|(i, rule)| RuleDraft {
                id: next(next_id),
                origin: Some(i),
                enabled: rule.enabled,
                phrase: TextEdit::new(&*rule.phrase),
                actions: (rule.actions.iter().enumerate())
                    .map(|(j, action)| ActionDraft::new(next(next_id), Some(j), action))
                    .collect(),
            })
            .collect();
    }

    pub fn is_dirty(&self) -> bool {
        self.file().is_some_and(|f| f.is_changed_by(&self.edits()))
    }

    /// What keeps the drafts from being saved, if anything.
    fn problem(&self) -> Option<String> {
        if let Some(problem) = self.names.iter().find_map(|name| name.problem(&self.names)) {
            return Some(problem);
        }
        let named = |rule: &RuleDraft| complete::uses(&rule.phrase.text, "name");
        if self.names.is_empty() && self.rules.iter().any(named) {
            return Some("A phrase uses {{name}}: give the agent a name.".to_owned());
        }
        if let Some(problem) = self.vars.iter().find_map(|var| var.problem(&self.vars)) {
            return Some(problem);
        }
        self.rules.iter().enumerate().find_map(|(i, rule)| {
            let n = i + 1;
            if rule.phrase.text.trim().is_empty() {
                return Some(format!("Phrase {n} is empty."));
            }
            let problem = rule.actions.iter().find_map(ActionDraft::problem)?;
            Some(format!("Phrase {n}: {problem}."))
        })
    }

    /// The status line, and whether the drafts can be saved, from one comparison with the file.
    fn check(&self) -> (Status<'_>, bool) {
        let dirty = self.is_dirty();
        let problem = if dirty { self.problem() } else { None };
        let can_save = dirty && problem.is_none();
        let status = match (&self.notice, problem) {
            (_, Some(problem)) => Status::Problem(problem),
            (Notice::Failed(error), None) => Status::Failed(error),
            _ if dirty => Status::Unsaved,
            (Notice::Saved, None) => Status::Saved,
            _ => Status::Path(shown(self.path())),
        };
        (status, can_save)
    }

    /// Write the drafts to the config file; the daemon picks the change up by itself.
    pub fn save(&mut self) {
        if self.problem().is_some() {
            return;
        }
        let Source::Loaded(file) = &mut self.source else {
            return;
        };
        let edits = edits(&self.names, &self.vars, &self.rules);
        if !file.is_changed_by(&edits) {
            return;
        }
        let saved = file.save(&edits);
        match saved {
            Ok(()) => {
                // The file now holds the drafts, its rules in draft order: keep the drafts, and
                // with them each field's caret and undo history.
                for var in &mut self.vars {
                    var.origin = Some(var.name.text.clone());
                }
                for (i, rule) in self.rules.iter_mut().enumerate() {
                    rule.origin = Some(i);
                    for (j, action) in rule.actions.iter_mut().enumerate() {
                        action.origin = Some(j);
                    }
                }
                if self.is_dirty() {
                    self.reset_drafts();
                }
                self.notice = Notice::Saved;
            }
            Err(err) => self.notice = Notice::Failed(format!("{err:#}")),
        }
    }

    /// Drop every unsaved change and read the file again.
    pub fn revert(&mut self) {
        *self = Self::open(self.path());
    }

    fn rule_mut(&mut self, id: u64) -> Option<&mut RuleDraft> {
        self.rules.iter_mut().find(|rule| rule.id == id)
    }

    /// The starter config with a rule and an action being added, for a scene.
    pub fn demo_adding(file: ConfigFile) -> Self {
        let mut editor = Self::with_file(file);
        if let Some(first) = editor.rules.first().map(|rule| rule.id) {
            editor.add_action(first, Kind::Webhook);
        }
        editor.add_rule();
        editor
    }

    /// The starter config with a variable, and `{{n` typed into a phrase, for a scene.
    pub fn demo_completing(file: ConfigFile) -> Self {
        let mut editor = Self::with_file(file);
        if let Some(var) = editor.add_var() {
            *editor.field_mut(Field::VarName { var }) = TextEdit::new("project");
            *editor.field_mut(Field::VarValue { var }) = TextEdit::new("phrasehook");
        }
        let Some(rule) = editor.rules.first().map(|rule| rule.id) else {
            return editor;
        };
        let field = Field::Phrase { rule };
        let edit = editor.field_mut(field);
        let mut typed = focused(TextEdit::new(format!("{} {{{{", edit.text)));
        typed.set_caret(typed.text.len());
        *edit = typed;
        editor.focus = Some(field);
        editor
    }

    /// Append an empty rule, and say which it is.
    pub fn add_rule(&mut self) -> Option<u64> {
        self.file()?;
        let rule = RuleDraft {
            id: self.id(),
            origin: None,
            enabled: true,
            phrase: focused(TextEdit::default()),
            actions: Vec::new(),
        };
        let id = rule.id;
        self.rules.push(rule);
        Some(id)
    }

    fn remove_rule(&mut self, id: u64) {
        self.rules.retain(|rule| rule.id != id);
    }

    fn toggle_rule(&mut self, id: u64) {
        if let Some(rule) = self.rule_mut(id) {
            rule.enabled = !rule.enabled;
        }
    }

    /// Append an action to a rule, and say which it is.
    fn add_action(&mut self, rule: u64, kind: Kind) -> Option<u64> {
        let mut action = ActionDraft::new(self.id(), None, &kind.starting());
        if let Some(first) = action.inputs.first_mut() {
            *first = focused(std::mem::take(first));
        }
        let id = action.id;
        self.rule_mut(rule)?.actions.push(action);
        Some(id)
    }

    fn remove_action(&mut self, rule: u64, action: u64) {
        if let Some(rule) = self.rule_mut(rule) {
            rule.actions.retain(|a| a.id != action);
        }
    }

    /// The drafts as edits to the file, borrowing their values.
    fn edits(&self) -> Edits<'_> {
        edits(&self.names, &self.vars, &self.rules)
    }

    /// Append an empty name, and say which it is.
    pub fn add_name(&mut self) -> Option<u64> {
        self.file()?;
        let name = NameDraft {
            id: self.id(),
            name: focused(TextEdit::default()),
            sounds_like: TextEdit::default(),
        };
        let id = name.id;
        self.names.push(name);
        Some(id)
    }

    fn remove_name(&mut self, id: u64) {
        self.names.retain(|name| name.id != id);
    }

    /// Append an empty variable, and say which it is.
    pub fn add_var(&mut self) -> Option<u64> {
        self.file()?;
        let var = VarDraft {
            id: self.id(),
            origin: None,
            name: focused(TextEdit::default()),
            value: TextEdit::default(),
        };
        let id = var.id;
        self.vars.push(var);
        Some(id)
    }

    fn remove_var(&mut self, id: u64) {
        self.vars.retain(|var| var.id != id);
    }

    fn field(&self, field: Field) -> Option<&TextEdit> {
        let rule = |id| self.rules.iter().find(|r| r.id == id);
        let var = |id| self.vars.iter().find(|v| v.id == id);
        let name = |id| self.names.iter().find(|n| n.id == id);
        match field {
            Field::Name { name: id } => name(id).map(|n| &n.name),
            Field::SoundsLike { name: id } => name(id).map(|n| &n.sounds_like),
            Field::Phrase { rule: id } => rule(id).map(|r| &r.phrase),
            Field::Action {
                rule: id,
                action,
                slot,
            } => rule(id)
                .and_then(|r| r.actions.iter().find(|a| a.id == action))
                .and_then(|a| a.inputs.get(slot)),
            Field::VarName { var: id } => var(id).map(|v| &v.name),
            Field::VarValue { var: id } => var(id).map(|v| &v.value),
        }
    }

    fn field_mut(&mut self, field: Field) -> &mut TextEdit {
        let found = match field {
            Field::Name { name } => (self.names.iter_mut())
                .find(|n| n.id == name)
                .map(|n| &mut n.name),
            Field::SoundsLike { name } => (self.names.iter_mut())
                .find(|n| n.id == name)
                .map(|n| &mut n.sounds_like),
            Field::Phrase { rule } => self
                .rules
                .iter_mut()
                .find(|r| r.id == rule)
                .map(|r| &mut r.phrase),
            Field::Action { rule, action, slot } => self
                .rules
                .iter_mut()
                .find(|r| r.id == rule)
                .and_then(|r| r.actions.iter_mut().find(|a| a.id == action))
                .and_then(|a| a.inputs.get_mut(slot)),
            Field::VarName { var } => (self.vars.iter_mut())
                .find(|v| v.id == var)
                .map(|v| &mut v.name),
            Field::VarValue { var } => (self.vars.iter_mut())
                .find(|v| v.id == var)
                .map(|v| &mut v.value),
        };
        found.unwrap_or(&mut self.orphan)
    }

    /// The variables a template filled in `context` can use: the built-in ones, then the
    /// drafted ones with a usable name.
    fn variables(&self, context: Context) -> impl Iterator<Item = Suggestion> {
        let builtins = (BUILTINS.iter())
            .filter(move |b| context == Context::Action || b.in_phrases)
            .map(|b| Suggestion {
                name: b.name.to_owned(),
                about: b.about.to_owned(),
            });
        let own = (self.vars.iter())
            .filter(|var| var.problem(&self.vars).is_none())
            .map(|var| Suggestion {
                name: var.name.text.clone(),
                about: var.value.text.clone(),
            });
        builtins.chain(own.collect::<Vec<_>>())
    }

    /// The suggestions for the name typed at the focused field's caret, if it is in an open
    /// `{{` and some variable holds what is typed.
    fn completion(&self) -> Option<Completion> {
        let field = self.focus?;
        let context = field.context()?;
        let (start, typed) = complete::typed_at(self.field(field)?)?;
        if self.dismissed == Some((field, start)) {
            return None;
        }
        let suggestions = complete::matching(typed, self.variables(context));
        let highlighted = (self.highlight.as_ref())
            .and_then(|name| suggestions.iter().position(|s| &s.name == name));
        (!suggestions.is_empty()).then(|| Completion {
            field,
            start,
            active: highlighted.unwrap_or(0),
            suggestions,
        })
    }

    fn focus_changed(&mut self, field: Field, focused: bool) {
        if focused {
            self.focus = Some(field);
            self.highlight = None;
        } else if self.focus == Some(field) {
            self.focus = None;
        }
    }

    /// A field's text changed: what was picked and put away was for what it said before.
    fn edited(&mut self) {
        self.highlight = None;
        self.dismissed = None;
    }

    /// Put the variable `name` in at the focused field's caret.
    fn complete(&mut self, name: &str) {
        if let Some(field) = self.focus {
            complete::complete(self.field_mut(field), name);
            self.edited();
        }
    }

    fn highlight(&mut self, index: usize) {
        if let Some(completion) = self.completion() {
            self.highlight = (completion.suggestions.get(index)).map(|s| s.name.clone());
        }
    }

    /// The keys an open list of suggestions takes from `field`; whether it took `ev`.
    fn completion_key(&mut self, field: Field, ev: &KeyEvent) -> bool {
        let Some(completion) = self.completion().filter(|c| c.field == field) else {
            return false;
        };
        let mods = ev.mods;
        if mods.ctrl || mods.alt || mods.cmd || mods.logo {
            return false;
        }
        let count = completion.suggestions.len();
        let step = |by: usize| (completion.active + by) % count;
        let picked = match ev.key {
            Key::Down if !mods.shift => step(1),
            Key::Up if !mods.shift => step(count - 1),
            Key::Enter | Key::Tab if !mods.shift => {
                let name = completion.suggestions[completion.active].name.clone();
                self.complete(&name);
                return true;
            }
            Key::Escape => {
                self.dismissed = Some((field, completion.start));
                return true;
            }
            _ => return false,
        };
        self.highlight = Some(completion.suggestions[picked].name.clone());
        true
    }
}

/// The drafts as edits to the file, borrowing their values.
fn edits<'a>(names: &'a [NameDraft], vars: &'a [VarDraft], rules: &'a [RuleDraft]) -> Edits<'a> {
    let names = names.iter().map(|name| NameEdit {
        name: name.name(),
        sounds_like: name.sounds_like(),
    });
    let vars = vars.iter().map(|var| VarEdit {
        origin: var.origin.as_deref(),
        name: &var.name.text,
        value: &var.value.text,
    });
    let rules = rules.iter().map(|rule| RuleEdit {
        origin: rule.origin,
        enabled: rule.enabled,
        phrase: &rule.phrase.text,
        actions: (rule.actions.iter())
            .map(|action| ActionEdit {
                origin: action.origin,
                action: action.action(),
            })
            .collect(),
    });
    Edits {
        names: Some(names.collect()),
        rules: rules.collect(),
        vars: vars.collect(),
    }
}

/// Take the next id from `counter`.
fn next(counter: &mut u64) -> u64 {
    *counter += 1;
    *counter
}

/// `path` as a person writes it, with their home directory as `~`.
fn shown(path: &Path) -> String {
    let home = std::env::home_dir();
    match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

/// The width of a card row's leading column: the rule's switch, an action's verb.
const LEAD_WIDTH: f32 = 44.0;
const ROW_GAP: f32 = 8.0;

/// `edit` holding keyboard focus with its text selected: a field just added, ready to be typed
/// into or over.
fn focused(mut edit: TextEdit) -> TextEdit {
    edit.focused = true;
    edit.anchor = 0;
    edit.focus = edit.text.len();
    edit
}

/// The key of the box the suggestions hang under: one inside the field they are for.
const COMPLETION_ANCHOR: &str = "completion-anchor";

/// The page, and in `layer` the suggestions for the field being typed in, if any.
pub fn view(editor: &Editor, k: &Kit, layer: &mut Vec<El>) -> El {
    let (status, can_save) = editor.check();
    let completion = editor.completion();
    if let Some(completion) = &completion {
        suggestions(completion, k, layer);
    }
    let open = completion.as_ref();
    let page = col()
        .key("phrases")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(theme::PANEL_PADDING)
        .gap(12.0)
        .child(header(can_save, k))
        .child(status_line(&status, k));
    match &editor.source {
        Source::Missing(_) => page.child(message(
            "There is no config file yet. Run `phrasehook init` to create one, then press Revert.",
            k,
        )),
        Source::Invalid { error, .. } => page.child(message(
            &format!("The config file can't be read: {error}. Fix it, then press Revert."),
            k,
        )),
        Source::Loaded(file) => page.child(rules(editor, file, open, k)),
    }
}

/// The variables that fit the name being typed, under the field it is typed in.
fn suggestions(completion: &Completion, k: &Kit, layer: &mut Vec<El>) {
    let items = completion
        .suggestions
        .iter()
        .map(|s| PopupItem::new(&s.name, &s.name).description(&s.about));
    PopupList::new("completions", COMPLETION_ANCHOR)
        .placement(Placement::BottomStart)
        .label("Variables")
        .width(320.0)
        .items(items)
        .active(Some(completion.active))
        .on_active(|s: &mut State, i| s.phrases.highlight(i))
        .on_choose(|s: &mut State, name: &str, _: &mut Tx| s.phrases.complete(name))
        .build(k, layer);
}

fn header(can_save: bool, k: &Kit) -> El {
    row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(
            text("Phrases")
                .role("heading")
                .font(theme::PAGE_TITLE)
                .color(k.c.text_base),
        )
        .child(spacer())
        .child(
            Button::new("Revert")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.phrases.revert())
                .build(k)
                .key("revert"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .disabled(!can_save)
                .on_press(|s: &mut State| s.phrases.save())
                .build(k)
                .key("save"),
        )
}

fn status_line(status: &Status, k: &Kit) -> El {
    let (message, color) = match status {
        Status::Path(path) => (path.as_str(), k.c.text_faint),
        Status::Unsaved => ("Unsaved changes", k.c.text_muted),
        Status::Saved => ("Saved. The daemon reloads it by itself.", k.c.text_muted),
        Status::Problem(problem) => (problem.as_str(), k.c.warning.fg),
        Status::Failed(error) => (*error, k.c.danger.fg),
    };
    note("status", message, k.ty.small, color)
}

fn message(message: &str, k: &Kit) -> El {
    note("message", message, k.ty.ui, k.c.text_muted)
}

/// A full-width line of wrapping text.
fn note(key: &'static str, text: &str, font: TextStyle, color: Color) -> El {
    rich(text, Vec::new())
        .key(key)
        .w_full()
        .font(font)
        .color(color)
}

fn rules(editor: &Editor, file: &ConfigFile, open: Option<&Completion>, k: &Kit) -> El {
    let cards = editor.rules.iter().map(|rule| {
        let loaded = rule.origin.and_then(|i| file.rules.get(i));
        rule_card(rule, loaded.map_or(&[], |r| r.hidden.as_slice()), open, k)
    });
    let list = col()
        .w_full()
        .gap(10.0)
        .pb(4.0)
        .child(agent(&editor.names, k))
        .child(variables(&editor.vars, k))
        .children(cards)
        .child(
            Button::new("Add phrase")
                .icon(&glyphs::PLUS)
                .on_press_tx(|s: &mut State, tx: &mut Tx| {
                    if let Some(id) = s.phrases.add_rule() {
                        // The new card lands below the fold of a full list.
                        tx.scroll_into_view(format!("rule-{id}"));
                    }
                })
                .build(k)
                .key("add-phrase")
                .self_start(),
        );
    let viewport = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(list);
    scroll_bar(k, "rules-area", "rules", viewport)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
}

/// A card of the page above the phrase rules: a heading, a note and `rows`, with a button that
/// adds one more.
fn card(
    key: &'static str,
    title: &'static str,
    about: &'static str,
    rows: El,
    add: El,
    k: &Kit,
) -> El {
    col()
        .key(key)
        .role("group")
        .label(title)
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(12.0)
        .fill(k.c.layer_01)
        .child(
            text(title)
                .role("heading")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(note("about", about, k.ty.small, k.c.text_faint))
        .child(rows)
        // In the column the fields take, as the rule cards' Then row puts its buttons.
        .child(
            row()
                .w_full()
                .gap(ROW_GAP)
                .child(el().w(LEAD_WIDTH))
                .child(add),
        )
}

/// The agent: the names it answers to, which `{{name}}` stands for.
fn agent(names: &[NameDraft], k: &Kit) -> El {
    let rows = col()
        .w_full()
        .gap(8.0)
        .children(names.iter().map(|name| name_row(name, k)));
    let add = Button::new("Name")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .icon(&glyphs::PLUS)
        .on_press(|s: &mut State| {
            s.phrases.add_name();
        })
        .build(k)
        .key("add-name");
    card(
        "agent",
        "Agent",
        "The names it answers to. A phrase with {{name}} is listened for with each of them.",
        rows,
        add,
        k,
    )
}

fn name_row(name: &NameDraft, k: &Kit) -> El {
    let id = name.id;
    row()
        .key(format!("name-{id}"))
        .w_full()
        .center_y()
        .gap(ROW_GAP)
        .child(
            text("Name")
                .w(LEAD_WIDTH)
                .font(k.ty.ui)
                .color(k.c.text_muted),
        )
        .child(input(&name.name, &NAME, Field::Name { name: id }, None, k))
        .child(
            text("sounds like")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .a11y_hidden(),
        )
        .child(input(
            &name.sounds_like,
            &SOUNDS_LIKE,
            Field::SoundsLike { name: id },
            None,
            k,
        ))
        .child(
            IconButton::new(&glyphs::CLOSE)
                .variant(IconButtonVariant::Ghost)
                .label("Remove name")
                .on_press(move |s: &mut State| s.phrases.remove_name(id))
                .build(k)
                .key("remove"),
        )
}

/// The `vars` table: names a template fills in from `{{name}}`, beside the built-in ones.
fn variables(vars: &[VarDraft], k: &Kit) -> El {
    let builtins = BUILTINS.iter().map(|b| {
        text(b.name)
            .key(format!("builtin-{}", b.name))
            .label(format!("{}: {}", b.name, b.about))
            .px(6.0)
            .py(2.0)
            .radius(6.0)
            .fill(k.c.layer_02)
            .font(k.ty.small)
            .color(k.c.text_muted)
    });
    let builtins = row()
        .key("builtins")
        .role("list")
        .label("Built-in variables")
        .w_full()
        .center_y()
        .gap(4.0)
        .flex_wrap()
        .child(
            text("Built in")
                .w(LEAD_WIDTH)
                .font(k.ty.ui)
                .color(k.c.text_faint),
        )
        .children(builtins);
    let rows = col()
        .w_full()
        .gap(8.0)
        .child(builtins)
        .children(vars.iter().map(|var| var_row(var, k)));
    let add = Button::new("Variable")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .icon(&glyphs::PLUS)
        .on_press(|s: &mut State| {
            s.phrases.add_var();
        })
        .build(k)
        .key("add-variable");
    card(
        "variables",
        "Variables",
        "Type {{ in a phrase or action to put a variable in.",
        rows,
        add,
        k,
    )
}

fn var_row(var: &VarDraft, k: &Kit) -> El {
    let id = var.id;
    row()
        .key(format!("var-{id}"))
        .w_full()
        .center_y()
        .gap(ROW_GAP)
        .child(
            text("Set")
                .w(LEAD_WIDTH)
                .font(k.ty.ui)
                .color(k.c.text_muted),
        )
        .child(input(
            &var.name,
            &VAR_NAME,
            Field::VarName { var: id },
            None,
            k,
        ))
        .child(input(
            &var.value,
            &VAR_VALUE,
            Field::VarValue { var: id },
            None,
            k,
        ))
        .child(
            IconButton::new(&glyphs::CLOSE)
                .variant(IconButtonVariant::Ghost)
                .label("Remove variable")
                .on_press(move |s: &mut State| s.phrases.remove_var(id))
                .build(k)
                .key("remove"),
        )
}

fn rule_card(rule: &RuleDraft, hidden: &[String], open: Option<&Completion>, k: &Kit) -> El {
    let id = rule.id;
    let switch = Switch::new(rule.enabled)
        .label("Listen for this phrase")
        .hide_label()
        .on_toggle(move |s: &mut State| s.phrases.toggle_rule(id))
        .build(k)
        .key("enabled");
    let head = row()
        .w_full()
        .center_y()
        .gap(ROW_GAP)
        // In the column the action rows' verbs take, so the fields below line up with this one.
        .child(row().w(LEAD_WIDTH).child(switch))
        .child({
            let field = Field::Phrase { rule: id };
            input(&rule.phrase, &PHRASE, field, open, k)
        })
        .child(
            IconButton::new(&glyphs::CLOSE)
                .variant(IconButtonVariant::Ghost)
                .label("Remove phrase")
                .on_press(move |s: &mut State| s.phrases.remove_rule(id))
                .build(k)
                .key("remove"),
        );
    let mut card = col()
        .key(format!("rule-{id}"))
        .role("group")
        .label(rule.phrase.text.as_str())
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(12.0)
        .fill(k.c.layer_01)
        .child(head)
        .children(
            rule.actions
                .iter()
                .map(|action| action_row(id, action, open, k)),
        )
        .child(add_actions(id, k));
    if !hidden.is_empty() {
        let text = format!("Also set in the config file: {}.", hidden.join(", "));
        card = card.child(note("hidden", &text, k.ty.small, k.c.text_faint));
    }
    card
}

fn action_row(rule: u64, action: &ActionDraft, open: Option<&Completion>, k: &Kit) -> El {
    let id = action.id;
    let verb = text(action.kind.verb())
        .w(LEAD_WIDTH)
        .font(k.ty.ui)
        .color(k.c.text_muted);
    let fields = action.kind.slots().iter().enumerate().map(|(slot, spec)| {
        let field = Field::Action {
            rule,
            action: id,
            slot,
        };
        input(&action.inputs[slot], spec, field, open, k)
    });
    let mut line = row()
        .key(format!("action-{id}"))
        .w_full()
        .center_y()
        .gap(ROW_GAP)
        .child(verb)
        .children(fields);
    if action.kind == Kind::Args {
        // Shown as the file has it; turning an argv list into a shell line isn't the page's call.
        line = line.child(
            text(action.args.join(" "))
                .key("args")
                .grow(1.0)
                .min_w(0.0)
                .font(k.ty.mono)
                .color(k.c.text_muted),
        );
    }
    line.child(
        IconButton::new(&glyphs::CLOSE)
            .variant(IconButtonVariant::Ghost)
            .label(format!(
                "Remove {} action",
                action.kind.name().to_lowercase()
            ))
            .on_press(move |s: &mut State| s.phrases.remove_action(rule, id))
            .build(k)
            .key("remove"),
    )
}

fn add_actions(rule: u64, k: &Kit) -> El {
    let buttons = Kind::ADDABLE.map(|kind| {
        Button::new(kind.name())
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .icon(&glyphs::PLUS)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                if let Some(id) = s.phrases.add_action(rule, kind) {
                    tx.scroll_into_view(format!("rule-{rule}/action-{id}"));
                }
            })
            .build(k)
            .key(format!("add-{}", kind.action_type().as_str()))
    });
    row()
        .w_full()
        .center_y()
        .gap(4.0)
        .flex_wrap()
        .child(
            text("Then")
                .w(LEAD_WIDTH)
                .font(k.ty.ui)
                .color(k.c.text_faint),
        )
        .children(buttons)
}

/// A text field bound to one of the editor's drafts, with the suggestions under it when `open`
/// is for it.
fn input(edit: &TextEdit, slot: &Slot, field: Field, open: Option<&Completion>, k: &Kit) -> El {
    let open = open.filter(|c| c.field == field);
    let mut built = TextInput::new(edit)
        .label(slot.label)
        .placeholder(slot.placeholder)
        .width(slot.width)
        .on_edit(move |s: &mut State| s.phrases.field_mut(field))
        .on_change(|s: &mut State, _: &mut Tx| s.phrases.edited())
        .on_focus_change(move |s: &mut State, focused, _: &mut Tx| {
            s.phrases.focus_changed(field, focused)
        })
        .on_key(move |s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            s.phrases.completion_key(field, ev)
        });
    if let Some(open) = open {
        let active = &open.suggestions[open.active].name;
        built = built
            .auto_complete(rune::AutoComplete::List)
            .active_descendant(Some(format!("completions-option-{active}")));
    }
    let mut built = built.build(k).key(slot.key);
    if open.is_some() {
        // The field's whole box, out of the row's flow.
        built = built.child(
            el().key(COMPLETION_ANCHOR)
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .a11y_hidden(),
        );
    }
    if slot.width.is_some() {
        built
    } else {
        built.grow(1.0).min_w(0.0)
    }
}

#[cfg(test)]
mod tests;
