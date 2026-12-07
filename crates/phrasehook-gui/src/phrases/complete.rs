//! Suggesting template variables while the caret is in an open `{{` of a phrase or action.

use rune::TextEdit;

/// Where a template is filled in, which decides the variables it can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    /// A phrase to listen for: filled in before listening, from the agent's names and the
    /// `vars` table.
    Phrase,
    /// An action's field: filled in when the phrase is heard.
    Action,
}

/// A variable the daemon fills in by itself.
pub struct Builtin {
    pub name: &'static str,
    pub about: &'static str,
    /// Whether a phrase can use it, besides an action.
    pub in_phrases: bool,
}

pub const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "name",
        about: "The agent's name",
        in_phrases: true,
    },
    Builtin {
        name: "phrase",
        about: "The phrase, filled in",
        in_phrases: false,
    },
    Builtin {
        name: "matched",
        about: "The words heard",
        in_phrases: false,
    },
    Builtin {
        name: "trigger_id",
        about: "The heard phrase's id",
        in_phrases: false,
    },
    Builtin {
        name: "hostname",
        about: "This computer's name",
        in_phrases: false,
    },
    Builtin {
        name: "user",
        about: "Your user name",
        in_phrases: false,
    },
    Builtin {
        name: "timestamp",
        about: "When it was heard",
        in_phrases: false,
    },
];

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|b| b.name == name)
}

/// A character a variable's name can have, as the daemon's templates read them.
pub fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// Whether `template` puts in the variable `name`, as `{{name}}` or `{{ name }}`.
pub fn uses(template: &str, name: &str) -> bool {
    template
        .split("{{")
        .skip(1)
        .filter_map(|rest| rest.split_once("}}"))
        .any(|(inside, _)| inside.trim() == name)
}

/// A variable to offer, with what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    pub about: String,
}

/// The variable name being typed at the caret, inside an open `{{`: where it starts, and what
/// is typed of it up to the caret.
pub fn typed_at(edit: &TextEdit) -> Option<(usize, &str)> {
    let (caret, end) = edit.range();
    if caret != end || edit.is_composing() {
        return None;
    }
    let before = &edit.text[..caret];
    let open = before.rfind("{{")?;
    let typed = before[open + 2..].trim_start_matches(' ');
    typed
        .chars()
        .all(is_name_char)
        .then_some((caret - typed.len(), typed))
}

/// The `candidates` that hold `typed`, ignoring case: those starting with it first, each group
/// in the order given.
pub fn matching(typed: &str, candidates: impl IntoIterator<Item = Suggestion>) -> Vec<Suggestion> {
    let typed = typed.to_lowercase();
    let (mut starting, inside): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .filter(|s| s.name.to_lowercase().contains(&typed))
        .partition(|s| s.name.to_lowercase().starts_with(&typed));
    starting.extend(inside);
    starting
}

/// Put `name` in place of the variable name around the caret, close its braces unless they
/// are closed already, and leave the caret after them.
pub fn complete(edit: &mut TextEdit, name: &str) {
    let Some((start, typed)) = typed_at(edit) else {
        return;
    };
    let caret = start + typed.len();
    // The rest of a name the caret is inside goes too.
    let rest = &edit.text[caret..];
    let end = caret + rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
    let after = &edit.text[end..];
    let spaces = after.len() - after.trim_start_matches(' ').len();
    let closed = after[spaces..].starts_with("}}");
    edit.set_selection(start, end);
    if closed {
        edit.insert(name);
        edit.set_caret(start + name.len() + spaces + 2);
    } else {
        edit.insert(&format!("{name}}}}}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with the caret where `^` is.
    fn at(text: &str) -> TextEdit {
        let caret = text.find('^').expect("a caret");
        let mut edit = TextEdit::new(text.replace('^', ""));
        edit.set_caret(caret);
        edit
    }

    /// The text and caret `complete` leaves, the caret shown as `^`.
    fn completed(text: &str, name: &str) -> String {
        let mut edit = at(text);
        complete(&mut edit, name);
        let mut out = edit.text.clone();
        out.insert(edit.range().0, '^');
        out
    }

    #[test]
    fn a_name_is_typed_only_inside_an_open_pair_of_braces() {
        assert_eq!(typed_at(&at("Hey {{^")), Some((6, "")));
        assert_eq!(typed_at(&at("Hey {{ ho^")), Some((7, "ho")));
        assert_eq!(typed_at(&at("{{hos^}}")), Some((2, "hos")));
        assert_eq!(typed_at(&at("{{name}} ^")), None);
        assert_eq!(typed_at(&at("{{name|shell^")), None);
        assert_eq!(typed_at(&at("{^")), None);
        assert_eq!(typed_at(&at("plain ^text")), None);
    }

    #[test]
    fn a_template_uses_a_variable_inside_closed_braces() {
        assert!(uses("Hey, {{name}}", "name"));
        assert!(uses("{{ x }} and {{ name }}!", "name"));
        assert!(!uses("Hey, {{name", "name"));
        assert!(!uses("Hey, {{nameless}} name", "name"));
    }

    #[test]
    fn a_selection_is_not_a_caret() {
        let mut edit = TextEdit::new("{{host");
        edit.set_selection(2, 6);
        assert_eq!(typed_at(&edit), None);
    }

    #[test]
    fn names_starting_with_what_is_typed_come_first() {
        let names = ["user", "hostname", "phrase", "host_alias"].map(|name| Suggestion {
            name: name.to_owned(),
            about: String::new(),
        });
        let found = |typed| -> Vec<String> {
            matching(typed, names.clone())
                .into_iter()
                .map(|s| s.name)
                .collect()
        };
        assert_eq!(found("hos"), ["hostname", "host_alias"]);
        assert_eq!(found("AS"), ["phrase", "host_alias"]);
        assert_eq!(found(""), ["user", "hostname", "phrase", "host_alias"]);
        assert!(found("zzz").is_empty());
    }

    #[test]
    fn completing_closes_the_braces_once() {
        assert_eq!(completed("Hey {{^", "name"), "Hey {{name}}^");
        assert_eq!(
            completed("on {{hos^ now", "hostname"),
            "on {{hostname}}^ now"
        );
        assert_eq!(completed("{{^}}", "user"), "{{user}}^");
        assert_eq!(completed("{{ ho^st }} x", "hostname"), "{{ hostname }}^ x");
        assert_eq!(completed("{{na^me}}", "nickname"), "{{nickname}}^");
    }

    #[test]
    fn completing_can_be_undone_in_one_step() {
        let mut edit = at("Hey {{na^");
        complete(&mut edit, "name");
        assert_eq!(edit.text, "Hey {{name}}");
        edit.undo();
        assert_eq!(edit.text, "Hey {{na");
    }
}
