use phrasehook_core::config::DEFAULT_TOML_CONFIG;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use tempfile::TempDir;

use super::*;
use crate::app::{Page, view};

/// A window on the Phrases page over a config file holding `text`.
fn window(text: &str) -> (Runtime<State>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, text).unwrap();
    (window_at(&path), dir)
}

fn window_at(path: &Path) -> Runtime<State> {
    let state = State {
        phrases: Editor::open(path),
        ..State::demo(Page::Phrases)
    };
    let mut rt = Runtime::new(state, view, theme::WINDOW, Env::default());
    rt.frame(0.0);
    rt
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
    }
}

/// Press `key`, scrolled into view first as a person would.
fn press(rt: &mut Runtime<State>, key: &str) {
    let target = key.to_owned();
    rt.update(move |_, tx| tx.scroll_into_view(target));
    settle(rt);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is mounted"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn key(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
}

/// The key of the `i`th rule's card.
fn rule(rt: &Runtime<State>, i: usize) -> String {
    format!("rule-{}", rt.state.phrases.rules[i].id)
}

fn on_disk(dir: &TempDir) -> String {
    std::fs::read_to_string(dir.path().join("config.toml")).unwrap()
}

#[test]
fn the_file_s_rules_are_listed_and_nothing_is_unsaved() {
    let (rt, dir) = window(DEFAULT_TOML_CONFIG);
    let editor = &rt.state.phrases;
    assert_eq!(editor.rules.len(), 2);
    assert_eq!(editor.rules[0].phrase.text, "Hey, {{name}}");
    assert!(!editor.is_dirty());
    // Shown from `~` when the temporary directory is under home, as on Windows.
    let path = super::shown(&dir.path().join("config.toml"));
    assert_eq!(editor.check().0, Status::Path(path));
    assert!(rt.find(&format!("{}/phrase", rule(&rt, 1))).is_some());
}

#[test]
fn a_switched_on_rule_is_written_by_save_and_only_then() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    let switch = format!("{}/enabled", rule(&rt, 1));
    press(&mut rt, &switch);
    assert!(rt.state.phrases.rules[1].enabled);
    assert_eq!(rt.state.phrases.check().0, Status::Unsaved);
    assert_eq!(on_disk(&dir), DEFAULT_TOML_CONFIG);

    press(&mut rt, "save");
    assert_eq!(rt.state.phrases.check().0, Status::Saved);
    assert_eq!(
        on_disk(&dir),
        DEFAULT_TOML_CONFIG.replace("enabled = false\nphrase", "enabled = true\nphrase")
    );
}

#[test]
fn typing_in_a_phrase_field_edits_that_rule() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    let field = format!("{}/phrase", rule(&rt, 0));
    press(&mut rt, &field);
    key(&mut rt, Key::End);
    key(&mut rt, Key::Text("!".into()));
    assert_eq!(rt.state.phrases.rules[0].phrase.text, "Hey, {{name}}!");
    assert_eq!(rt.state.phrases.rules[1].phrase.text, "Bye, {{name}}");

    press(&mut rt, "save");
    assert!(on_disk(&dir).contains("phrase = \"Hey, {{name}}!\""));
    // The drafts carry on from the saved file: a second edit saves on top of the first.
    press(&mut rt, &field);
    key(&mut rt, Key::End);
    key(&mut rt, Key::Text("?".into()));
    press(&mut rt, "save");
    assert!(on_disk(&dir).contains("phrase = \"Hey, {{name}}!?\""));
}

#[test]
fn a_new_phrase_cannot_be_saved_until_it_is_complete() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    press(&mut rt, "add-phrase");
    assert_eq!(rt.state.phrases.rules.len(), 3);
    assert_eq!(
        rt.state.phrases.check().0,
        Status::Problem("Phrase 3 is empty.".into())
    );

    // The new card's phrase field has the keyboard, and so does the field of an action added
    // to it.
    let card = rule(&rt, 2);
    rt.paste("Lights on");
    settle(&mut rt);
    assert_eq!(rt.state.phrases.rules[2].phrase.text, "Lights on");
    assert_eq!(rt.state.phrases.check().0, Status::Unsaved);
    press(&mut rt, &format!("{card}/add-command"));
    assert_eq!(
        rt.state.phrases.check().0,
        Status::Problem("Phrase 3: a command action needs a command.".into())
    );
    press(&mut rt, "save");
    assert_eq!(on_disk(&dir), DEFAULT_TOML_CONFIG, "Save is disabled");

    let action = format!("action-{}", rt.state.phrases.rules[2].actions[0].id);
    press(&mut rt, &format!("{card}/{action}/command"));
    rt.paste("lights on");
    settle(&mut rt);
    press(&mut rt, "save");
    assert_eq!(rt.state.phrases.check().0, Status::Saved);
    assert!(on_disk(&dir).ends_with(
        "\n[[phrases]]\nphrase = \"Lights on\"\n\n[[phrases.actions]]\ntype = \"command\"\ncommand = \"lights on\"\n"
    ));
}

#[test]
fn a_new_action_s_first_field_takes_the_keyboard_with_its_value_selected() {
    let (mut rt, _dir) = window(DEFAULT_TOML_CONFIG);
    let card = rule(&rt, 1);
    press(&mut rt, &format!("{card}/add-sound"));
    rt.paste("ding");
    settle(&mut rt);
    let action = &rt.state.phrases.rules[1].actions[1];
    assert_eq!(action.kind, Kind::Sound);
    assert_eq!(
        action.inputs[0].text, "ding",
        "typing replaces the starting value"
    );
}

#[test]
fn actions_and_rules_are_added_and_removed_from_their_rows() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    let first = rule(&rt, 0);
    press(&mut rt, &format!("{first}/add-webhook"));
    assert_eq!(rt.state.phrases.rules[0].actions.len(), 3);
    assert_eq!(rt.state.phrases.rules[0].actions[2].kind, Kind::Webhook);

    let webhook = format!("action-{}", rt.state.phrases.rules[0].actions[2].id);
    press(&mut rt, &format!("{first}/{webhook}/remove"));
    assert_eq!(rt.state.phrases.rules[0].actions.len(), 2);
    assert!(!rt.state.phrases.is_dirty(), "back to what the file says");

    let notify = format!("action-{}", rt.state.phrases.rules[0].actions[0].id);
    press(&mut rt, &format!("{first}/{notify}/remove"));
    let second = rule(&rt, 1);
    press(&mut rt, &format!("{second}/remove"));
    press(&mut rt, "save");

    let saved = on_disk(&dir);
    assert!(!saved.contains("Bye, {{name}}"), "{saved}");
    assert!(!saved.contains("type = \"notify\""), "{saved}");
    assert!(saved.contains("sound = \"chime\""), "{saved}");
}

#[test]
fn revert_drops_unsaved_changes_and_reads_the_file_again() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    press(&mut rt, "add-phrase");
    let outside = DEFAULT_TOML_CONFIG.replace("Bye, {{name}}", "Later, {{name}}");
    std::fs::write(dir.path().join("config.toml"), &outside).unwrap();

    press(&mut rt, "revert");
    let editor = &rt.state.phrases;
    assert_eq!(editor.rules.len(), 2);
    assert_eq!(editor.rules[1].phrase.text, "Later, {{name}}");
    assert!(!editor.is_dirty());
}

#[test]
fn a_file_changed_behind_the_window_is_not_overwritten() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    let switch = format!("{}/enabled", rule(&rt, 1));
    press(&mut rt, &switch);
    let outside = DEFAULT_TOML_CONFIG.replace("num_threads = 2", "num_threads = 4");
    std::fs::write(dir.path().join("config.toml"), &outside).unwrap();

    press(&mut rt, "save");
    assert!(
        matches!(rt.state.phrases.check().0, Status::Failed(e) if e.contains("changed on disk"))
    );
    assert_eq!(on_disk(&dir), outside);
}

#[test]
fn a_missing_or_broken_config_says_so_instead_of_listing_rules() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut rt = window_at(&path);
    assert!(rt.find("message").is_some());
    assert!(rt.find("add-phrase").is_none());

    std::fs::write(&path, "[[phrases]]\nphrase = \"\"\n").unwrap();
    press(&mut rt, "revert");
    assert!(
        matches!(&rt.state.phrases.source, Source::Invalid { error, .. } if error.contains("phrases[0]"))
    );

    std::fs::write(&path, "[[phrases]]\nphrase = \"Hey\"\n").unwrap();
    press(&mut rt, "revert");
    assert_eq!(rt.state.phrases.rules.len(), 1);
    assert!(rt.find("add-phrase").is_some());
}

#[test]
fn settings_only_the_file_can_change_are_shown_but_not_lost() {
    let source = "[[phrases]]\nphrases = [\"Hey\", \"Hi\"]\ncooldown = 5.0\nactions = [{ args = [\"notify-send\", \"hi\"] }]\n";
    let (mut rt, dir) = window(source);
    let card = rule(&rt, 0);
    assert!(rt.find(&format!("{card}/hidden")).is_some());
    let action = format!("action-{}", rt.state.phrases.rules[0].actions[0].id);
    assert!(rt.find(&format!("{card}/{action}/args")).is_some());

    press(&mut rt, &format!("{card}/enabled"));
    press(&mut rt, "save");
    let saved = on_disk(&dir);
    assert!(saved.contains("phrases = [\"Hey\", \"Hi\"]"), "{saved}");
    assert!(
        saved.contains("args = [\"notify-send\", \"hi\"]"),
        "{saved}"
    );
    assert!(saved.contains("enabled = false"), "{saved}");
}

/// Type `text` one key at a time, as a person would.
fn type_text(rt: &mut Runtime<State>, text: &str) {
    for c in text.chars() {
        key(rt, Key::Text(c.to_string()));
    }
    settle(rt);
}

/// The names of the variables suggested, in order; empty when the list is closed.
fn suggested(rt: &Runtime<State>) -> Vec<String> {
    rt.state
        .phrases
        .completion()
        .map(|c| c.suggestions.into_iter().map(|s| s.name).collect())
        .unwrap_or_default()
}

/// The `slot`th field of the `i`th rule's `j`th action.
fn action_field(rt: &Runtime<State>, i: usize, j: usize, slot: &str) -> String {
    let action = rt.state.phrases.rules[i].actions[j].id;
    format!("{}/action-{action}/{slot}", rule(rt, i))
}

#[test]
fn opening_braces_in_a_phrase_suggests_the_variables_a_phrase_can_use() {
    let (mut rt, _dir) = window(DEFAULT_TOML_CONFIG);
    let field = format!("{}/phrase", rule(&rt, 1));
    press(&mut rt, &field);
    key(&mut rt, Key::End);
    type_text(&mut rt, " {{");
    assert_eq!(suggested(&rt), ["name"]);
    assert!(
        rt.find("completions-option-name").is_some(),
        "the list is shown"
    );

    type_text(&mut rt, "ag");
    assert!(suggested(&rt).is_empty(), "nothing in a phrase holds `ag`");
    key(&mut rt, Key::Backspace);
    key(&mut rt, Key::Backspace);
    type_text(&mut rt, "N");
    assert_eq!(suggested(&rt), ["name"]);
    key(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.phrases.rules[1].phrase.text,
        "Bye, {{name}} {{name}}"
    );
    assert!(suggested(&rt).is_empty(), "closed once the braces are");
    settle(&mut rt);
    assert!(rt.find("completions-option-name").is_none());
}

#[test]
fn an_action_filters_every_variable_by_what_is_typed() {
    let (mut rt, _dir) = window(DEFAULT_TOML_CONFIG);
    let command = action_field(&rt, 1, 0, "command");
    press(&mut rt, &command);
    key(&mut rt, Key::End);
    type_text(&mut rt, " {{");
    assert_eq!(suggested(&rt).len(), BUILTINS.len());
    type_text(&mut rt, "hos");
    assert_eq!(suggested(&rt), ["hostname"]);
    type_text(&mut rt, "tz");
    assert!(suggested(&rt).is_empty(), "nothing holds `hostz`");
}

#[test]
fn arrows_pick_a_suggestion_tab_puts_it_in_and_escape_puts_the_list_away() {
    let (mut rt, _dir) = window(DEFAULT_TOML_CONFIG);
    let command = action_field(&rt, 1, 0, "command");
    press(&mut rt, &command);
    let field = rt.state.phrases.focus;
    assert!(field.is_some());
    let text = |rt: &Runtime<State>| rt.state.phrases.rules[1].actions[0].inputs[0].text.clone();
    let before = text(&rt);
    key(&mut rt, Key::End);
    type_text(&mut rt, " {{");
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Up);
    assert_eq!(rt.state.phrases.completion().unwrap().active, 1);
    key(&mut rt, Key::Tab);
    assert_eq!(text(&rt), format!("{before} {{{{phrase}}}}"));
    assert_eq!(rt.state.phrases.focus, field);

    type_text(&mut rt, " {{");
    key(&mut rt, Key::Escape);
    assert!(suggested(&rt).is_empty());
    key(&mut rt, Key::Enter);
    assert_eq!(
        text(&rt),
        format!("{before} {{{{phrase}}}} {{{{"),
        "Enter is the field's own again"
    );
    type_text(&mut rt, "mat");
    assert_eq!(suggested(&rt), ["matched"], "typing brings it back");
}

#[test]
fn a_suggestion_can_be_picked_with_the_pointer() {
    let (mut rt, _dir) = window(DEFAULT_TOML_CONFIG);
    let body = action_field(&rt, 0, 0, "body");
    press(&mut rt, &body);
    key(&mut rt, Key::Home);
    type_text(&mut rt, "{{us}} ");
    for _ in 0.."}} ".len() {
        key(&mut rt, Key::Left);
    }
    assert_eq!(suggested(&rt), ["user"]);
    let (x, y) = rt
        .find("completions-option-user")
        .expect("the row is shown");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    let text = &rt.state.phrases.rules[0].actions[0].inputs[1].text;
    assert!(text.starts_with("{{user}} Heard"), "{text}");
    assert!(suggested(&rt).is_empty());
}

#[test]
fn variables_are_added_offered_and_saved() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    assert!(rt.find("variables/builtins/builtin-hostname").is_some());
    press(&mut rt, "add-variable");
    let var = format!("var-{}", rt.state.phrases.vars[0].id);
    assert_eq!(
        rt.state.phrases.check().0,
        Status::Problem("A variable has no name.".into())
    );
    // The new name field has the keyboard.
    type_text(&mut rt, "hostname");
    assert_eq!(
        rt.state.phrases.check().0,
        Status::Problem("`hostname` is a built-in variable: give yours another name.".into())
    );
    press(&mut rt, &format!("{var}/name"));
    for _ in 0.."hostname".len() {
        key(&mut rt, Key::Backspace);
    }
    type_text(&mut rt, "project");
    press(&mut rt, &format!("{var}/value"));
    type_text(&mut rt, "phrasehook");
    assert_eq!(rt.state.phrases.check().0, Status::Unsaved);

    let command = action_field(&rt, 1, 0, "command");
    press(&mut rt, &command);
    key(&mut rt, Key::End);
    type_text(&mut rt, " {{pro");
    assert_eq!(suggested(&rt), ["project"]);
    let project = rt.state.phrases.completion().unwrap().suggestions[0].clone();
    assert_eq!(project.about, "phrasehook");
    key(&mut rt, Key::Enter);

    press(&mut rt, "save");
    assert_eq!(rt.state.phrases.check().0, Status::Saved);
    let saved = on_disk(&dir);
    assert!(
        saved.contains("\n[vars]\nproject = \"phrasehook\"\n"),
        "{saved}"
    );
    let end = if cfg!(windows) {
        "{{hostname}}') {{project}}\""
    } else {
        "{{hostname}}' {{project}}\""
    };
    assert!(saved.contains(end), "{saved}");

    press(&mut rt, &format!("{var}/remove"));
    press(&mut rt, "save");
    assert!(!on_disk(&dir).contains("project = "));
}

#[test]
fn a_loaded_variable_can_be_renamed() {
    let (mut rt, dir) = window("[vars]\nproject = \"x\" # kept\n\n[[phrases]]\nphrase = \"Hey\"\n");
    assert_eq!(rt.state.phrases.vars.len(), 1);
    assert!(!rt.state.phrases.is_dirty());
    let var = format!("var-{}", rt.state.phrases.vars[0].id);
    press(&mut rt, &format!("{var}/name"));
    key(&mut rt, Key::End);
    type_text(&mut rt, "s");
    press(&mut rt, "save");
    assert!(on_disk(&dir).contains("[vars]\nprojects = \"x\" # kept\n"));
    assert!(!rt.state.phrases.is_dirty());
}

/// The key of the agent's `i`th name row.
fn name_row(rt: &Runtime<State>, i: usize) -> String {
    format!("agent/name-{}", rt.state.phrases.names[i].id)
}

#[test]
fn the_agent_s_names_are_edited_in_their_card_and_saved() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    let loaded: Vec<_> = (rt.state.phrases.names.iter())
        .map(|n| (n.name.text.as_str(), n.sounds_like.text.as_str()))
        .collect();
    assert_eq!(
        loaded,
        [("Computer", "Comm pewter"), ("Newton", "Newtown, Newawn")]
    );
    let newton = name_row(&rt, 1);
    assert!(rt.find(&format!("{newton}/sounds-like")).is_some());

    press(&mut rt, "add-name");
    assert_eq!(
        rt.state.phrases.check().0,
        Status::Problem("A name of the agent is empty.".into())
    );
    // The new name field has the keyboard.
    type_text(&mut rt, "newton ");
    assert_eq!(
        rt.state.phrases.check().0,
        Status::Problem("The agent has the name `Newton` twice.".into())
    );
    press(&mut rt, &format!("{newton}/remove"));
    assert_eq!(rt.state.phrases.check().0, Status::Unsaved);
    let added = name_row(&rt, 1);
    press(&mut rt, &format!("{added}/sounds-like"));
    type_text(&mut rt, "Noo ton, , Newt");

    press(&mut rt, "save");
    assert_eq!(rt.state.phrases.check().0, Status::Saved);
    let saved = on_disk(&dir);
    assert!(
        saved.contains(
            "names = [\n  { name = \"Computer\", may_sound_like = [\"Comm pewter\"] },\n  { name = \"newton\", may_sound_like = [\"Noo ton\", \"Newt\"] },\n]\n"
        ),
        "{saved}"
    );
    assert!(!rt.state.phrases.is_dirty());
}

#[test]
fn a_phrase_with_name_in_it_needs_the_agent_to_have_one() {
    let (mut rt, dir) = window(DEFAULT_TOML_CONFIG);
    let before = on_disk(&dir);
    for _ in 0..2 {
        let first = name_row(&rt, 0);
        press(&mut rt, &format!("{first}/remove"));
    }
    assert_eq!(
        rt.state.phrases.check().0,
        Status::Problem("A phrase uses {{name}}: give the agent a name.".into())
    );
    press(&mut rt, "save");
    assert_eq!(on_disk(&dir), before);
}
