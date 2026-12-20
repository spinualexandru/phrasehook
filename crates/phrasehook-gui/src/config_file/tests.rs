use phrasehook_core::config::{DEFAULT_JSON_CONFIG, DEFAULT_TOML_CONFIG};

use super::*;

fn toml(text: &str) -> ConfigFile {
    ConfigFile::parse(Path::new("config.toml"), text.to_owned()).expect("a valid TOML config")
}

fn json(text: &str) -> ConfigFile {
    ConfigFile::parse(Path::new("config.json"), text.to_owned()).expect("a valid JSON config")
}

/// The file's rules as edits that change nothing.
fn edits(file: &ConfigFile) -> Vec<RuleEdit<'_>> {
    edits_of(&file.rules)
}

/// `rules` as edits that change nothing.
fn edits_of<'a>(rules: &'a [Rule]) -> Vec<RuleEdit<'a>> {
    let loaded = |(origin, rule): (usize, &'a Rule)| RuleEdit {
        origin: Some(origin),
        enabled: rule.enabled,
        phrase: &rule.phrase,
        actions: rule
            .actions
            .iter()
            .enumerate()
            .map(|(j, action)| ActionEdit {
                origin: Some(j),
                action: action.clone(),
            })
            .collect(),
    };
    rules.iter().enumerate().map(loaded).collect()
}

/// `rules` as the edits to a file without variables.
fn rule_edits(rules: Vec<RuleEdit>) -> Edits {
    Edits {
        rules,
        ..Edits::default()
    }
}

/// The file's variables as edits that change nothing.
fn var_edits(file: &ConfigFile) -> Vec<VarEdit<'_>> {
    (file.vars.iter())
        .map(|var| VarEdit {
            origin: Some(&var.name),
            name: &var.name,
            value: &var.value,
        })
        .collect()
}

fn new_action(action: Action) -> ActionEdit {
    ActionEdit {
        origin: None,
        action,
    }
}

/// The rules `edits` make of `file`'s: a kept rule keeps the settings the editor doesn't show.
fn rules_of<'a>(file: &ConfigFile, edits: &[RuleEdit<'a>]) -> Vec<Rule<'a>> {
    edits
        .iter()
        .map(|edit| Rule {
            enabled: edit.enabled,
            phrase: edit.phrase.into(),
            actions: edit.actions.iter().map(|a| a.action.clone()).collect(),
            hidden: edit
                .origin
                .and_then(|i| file.rules.get(i))
                .map(|rule| rule.hidden.clone())
                .unwrap_or_default(),
        })
        .collect()
}

/// Patches `edits` in, checks the result reads back as exactly those rules, and returns it.
fn patched(file: &ConfigFile, edits: &[RuleEdit]) -> String {
    let (text, _) = (file
        .patched(&rule_edits(edits.to_vec()))
        .expect("the edits apply"))
    .expect("the edits change the file");
    let reread = ConfigFile::parse(&file.path, text.clone()).expect("the result is valid");
    assert_eq!(reread.rules, rules_of(file, edits), "in:\n{text}");
    text
}

/// The lines that differ between two texts of the same length, as `(before, after)` pairs.
fn changed_lines<'a>(before: &'a str, after: &'a str) -> Vec<(&'a str, &'a str)> {
    assert_eq!(before.lines().count(), after.lines().count(), "{after}");
    let pairs = before.lines().zip(after.lines());
    pairs.filter(|(b, a)| b != a).collect()
}

#[test]
fn the_starter_config_loads_as_its_two_rules() {
    let file = toml(DEFAULT_TOML_CONFIG);
    assert_eq!(
        file.rules,
        [
            Rule {
                enabled: true,
                phrase: "Hey, {{name}}".into(),
                actions: vec![
                    Action::Notify {
                        title: "phrasehook".into(),
                        body: "Heard '{{phrase}}' on {{hostname}} (matched '{{matched}}')".into(),
                    },
                    Action::Sound("chime".into()),
                ],
                hidden: vec![],
            },
            Rule {
                enabled: false,
                phrase: "Bye, {{name}}".into(),
                actions: vec![Action::Command(
                    if cfg!(windows) {
                        "(New-Object -ComObject WScript.Shell).SendKeys('Bye from {{hostname}}')"
                    } else {
                        "ydotool type 'Bye from {{hostname}}'"
                    }
                    .into()
                )],
                hidden: vec![],
            },
        ]
    );
    assert_eq!(json(DEFAULT_JSON_CONFIG).rules, file.rules);
}

#[test]
fn unchanged_rules_change_nothing() {
    for file in [toml(DEFAULT_TOML_CONFIG), json(DEFAULT_JSON_CONFIG)] {
        assert!(!file.is_changed_by(&rule_edits(edits(&file))));
    }
}

#[test]
fn enabling_a_rule_changes_only_its_enabled_line() {
    let file = toml(DEFAULT_TOML_CONFIG);
    let mut edits = edits(&file);
    edits[1].enabled = true;
    let text = patched(&file, &edits);
    assert_eq!(
        changed_lines(&file.text, &text),
        [("enabled = false", "enabled = true")]
    );
}

#[test]
fn editing_a_phrase_and_an_action_keeps_comments_and_other_keys() {
    let file = toml(DEFAULT_TOML_CONFIG);
    let mut edits = edits(&file);
    edits[0].phrase = "Okay, {{name}}";
    edits[0].actions[0].action = Action::Notify {
        title: "phrasehook".into(),
        body: "Heard you".into(),
    };
    let text = patched(&file, &edits);
    assert_eq!(
        changed_lines(&file.text, &text),
        [
            ("phrase = \"Hey, {{name}}\"", "phrase = \"Okay, {{name}}\""),
            (
                "  body = \"Heard '{{phrase}}' on {{hostname}} (matched '{{matched}}')\"",
                "  body = \"Heard you\""
            ),
        ]
    );
    assert!(text.contains("# A phrase with {{name}} is listened for"));
}

#[test]
fn an_action_added_to_an_indented_rule_is_indented_like_its_siblings() {
    let file = toml(DEFAULT_TOML_CONFIG);
    let mut edits = edits(&file);
    edits[1]
        .actions
        .push(new_action(Action::Sound("pop".into())));
    let text = patched(&file, &edits);
    assert!(
        text.ends_with("  [[phrases.actions]]\n  type = \"sound\"\n  sound = \"pop\"\n"),
        "{text}"
    );
}

#[test]
fn rules_and_actions_can_be_added_and_removed() {
    for file in [toml(DEFAULT_TOML_CONFIG), json(DEFAULT_JSON_CONFIG)] {
        let mut edits = edits(&file);
        edits[0].actions.remove(0);
        edits[0].actions.push(new_action(Action::Webhook(
            "http://localhost:1/hook".into(),
        )));
        edits.remove(1);
        edits.push(RuleEdit {
            origin: None,
            enabled: false,
            phrase: "Lights off",
            actions: vec![new_action(Action::Command("lights off".into()))],
        });
        edits.push(RuleEdit {
            origin: None,
            enabled: true,
            phrase: "Lights on",
            actions: Vec::new(),
        });
        let text = patched(&file, &edits);
        assert!(!text.contains("Bye, {{name}}"), "{text}");
        assert!(
            text.contains("engine"),
            "the rest of the file stays: {text}"
        );
    }
}

#[test]
fn a_toml_rule_added_to_the_end_reads_like_a_hand_written_one() {
    let file = toml("[[phrases]]\nphrase = \"Hey\"\n");
    let mut edits = edits(&file);
    edits.push(RuleEdit {
        origin: None,
        enabled: true,
        phrase: "Bye",
        actions: vec![new_action(Action::Sound("pop".into()))],
    });
    assert_eq!(
        patched(&file, &edits),
        "[[phrases]]\nphrase = \"Hey\"\n\n[[phrases]]\nphrase = \"Bye\"\n\n[[phrases.actions]]\ntype = \"sound\"\nsound = \"pop\"\n"
    );
}

#[test]
fn settings_the_editor_does_not_show_survive_an_edit() {
    let source = r#"
[[phrases]]
id = "greet"
phrases = ["Hey, {{name}}", "Hello, {{name}}"] # either works
may_sound_like = ["Hay {{name}}"]
cooldown = 5.0
actions = [
  { command = "say hi", timeout = 3.0, env = { LANG = "C" } },
  { args = ["notify-send", "hi"] },
]

[[phrases]]
phrase = "Bye"
actions = "echo bye"
"#;
    let file = toml(source);
    assert_eq!(
        file.rules[0].hidden,
        [
            "1 more phrasing",
            "sounds-like spellings",
            "detection tuning"
        ]
    );
    assert_eq!(
        file.rules[0].actions[1],
        Action::Args(vec!["notify-send".into(), "hi".into()].into())
    );

    let mut edits = edits(&file);
    edits[0].phrase = "Yo, {{name}}";
    edits[0].actions[0].action = Action::Command("say hello".into());
    edits[1].actions[0].action = Action::Command("echo goodbye".into());
    let text = patched(&file, &edits);

    assert!(text.contains(r#"phrases = ["Yo, {{name}}", "Hello, {{name}}"] # either works"#));
    let config = AppConfig::from_toml_str(&text).unwrap();
    let greet = &config.phrases[0];
    assert_eq!(greet.id.as_deref(), Some("greet"));
    assert_eq!(greet.may_sound_like, ["Hay {{name}}"]);
    assert_eq!(greet.cooldown, Some(5.0));
    assert_eq!(greet.actions[0].command.as_deref(), Some("say hello"));
    assert_eq!(greet.actions[0].timeout, Some(3.0));
    assert_eq!(greet.actions[0].env["LANG"], "C");
    assert_eq!(
        greet.actions[1].args.as_deref(),
        Some(&["notify-send".to_owned(), "hi".to_owned()][..])
    );
    assert_eq!(
        config.phrases[1].actions[0].command.as_deref(),
        Some("echo goodbye")
    );
}

#[test]
fn inline_phrase_lists_and_json_shorthands_can_be_edited() {
    let file = toml("phrases = [{ phrase = \"Hey\", actions = { sound = \"ding\" } }]\n");
    let mut toml_edits = edits(&file);
    toml_edits[0].enabled = false;
    toml_edits[0].actions[0].action = Action::Sound("pop".into());
    let text = patched(&file, &toml_edits);
    assert!(text.starts_with("[[phrases]]\n"), "{text}");

    let file = json(r#"{"phrases": [{"phrases": ["Hey", "Hi"], "actions": "echo hi"}]}"#);
    let mut json_edits = edits(&file);
    json_edits[0].phrase = "Yo";
    json_edits[0].actions[0].action = Action::Command("echo yo".into());
    let text = patched(&file, &json_edits);
    assert!(text.contains(r#""Hi""#), "{text}");
}

#[test]
fn a_result_the_daemon_would_reject_is_refused() {
    let file = toml(DEFAULT_TOML_CONFIG);
    let mut edits = edits(&file);
    edits[0].phrase = "";
    let err = file.patched(&rule_edits(edits)).unwrap_err().to_string();
    assert!(err.contains("phrases[0]"), "{err}");
}

#[test]
fn saving_writes_the_file_and_becomes_the_loaded_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, DEFAULT_TOML_CONFIG).unwrap();
    let mut file = ConfigFile::load(&path).unwrap();

    let rules = file.rules.clone();
    let mut changed = edits_of(&rules);
    changed[1].enabled = true;
    file.save(&rule_edits(changed)).unwrap();

    assert!(file.rules[1].enabled);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), file.text);
    assert!(ConfigFile::load(&path).unwrap().rules[1].enabled);
    let leftovers = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(leftovers, 1, "no temporary file is left behind");
}

#[test]
fn saving_refuses_to_overwrite_an_outside_edit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, DEFAULT_TOML_CONFIG).unwrap();
    let mut file = ConfigFile::load(&path).unwrap();
    let outside = DEFAULT_TOML_CONFIG.replace("num_threads = 2", "num_threads = 4");
    std::fs::write(&path, &outside).unwrap();

    let rules = file.rules.clone();
    let mut changed = edits_of(&rules);
    changed[1].enabled = true;
    let err = file.save(&rule_edits(changed)).unwrap_err().to_string();

    assert!(err.contains("changed on disk"), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), outside);
}

// Windows symlinks need Developer Mode or an elevated process.
#[cfg(unix)]
#[test]
fn saving_through_a_symlink_keeps_the_link() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("dotfiles.toml");
    let link = dir.path().join("config.toml");
    std::fs::write(&real, DEFAULT_TOML_CONFIG).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut file = ConfigFile::load(&link).unwrap();

    let rules = file.rules.clone();
    let mut changed = edits_of(&rules);
    changed[1].enabled = true;
    file.save(&rule_edits(changed)).unwrap();

    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(
        std::fs::read_to_string(&real)
            .unwrap()
            .contains("enabled = true")
    );
}

#[test]
fn a_rule_can_be_added_to_an_empty_or_missing_phrase_list() {
    for source in ["phrases = []\n", ""] {
        let file = toml(source);
        let text = patched(
            &file,
            &[RuleEdit {
                origin: None,
                enabled: true,
                phrase: "Hey",
                actions: Vec::new(),
            }],
        );
        assert!(text.contains("[[phrases]]\nphrase = \"Hey\""), "{text}");
    }
}

/// The file with `vars` in place of its variables, checked to read back as them.
fn with_vars(file: &ConfigFile, vars: Vec<VarEdit>) -> String {
    let expected: Vec<Var> = (vars.iter())
        .map(|v| Var {
            name: v.name.to_owned(),
            value: v.value.to_owned(),
        })
        .collect();
    let edits = Edits {
        rules: edits(file),
        vars,
        ..Edits::default()
    };
    let (text, _) =
        (file.patched(&edits).expect("the edits apply")).expect("the edits change the file");
    let reread = ConfigFile::parse(&file.path, text.clone()).expect("the result is valid");
    let mut sorted = expected;
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(reread.vars, sorted, "in:\n{text}");
    assert_eq!(reread.rules, file.rules, "in:\n{text}");
    text
}

const TOML_VARS: &str = r#"[engine]
model = "gigaspeech-en"

[vars]
# Where the code lives.
project = "phrasehook" # for commands
count = 2
gone = "x"

[[phrases]]
phrase = "Open {{project}}"
actions = "code ~/{{project}}"
"#;

#[test]
fn unchanged_variables_change_nothing() {
    for file in [
        toml(TOML_VARS),
        json(r#"{"vars": {"a": 1, "b": true, "c": "x"}}"#),
    ] {
        let edits = Edits {
            rules: edits(&file),
            vars: var_edits(&file),
            ..Edits::default()
        };
        assert!(!file.is_changed_by(&edits));
    }
}

#[test]
fn variables_values_are_listed_as_templates_render_them() {
    let file = toml(TOML_VARS);
    let listed: Vec<_> = (file.vars.iter())
        .map(|v| (v.name.as_str(), v.value.as_str()))
        .collect();
    assert_eq!(
        listed,
        [("count", "2"), ("gone", "x"), ("project", "phrasehook")]
    );
}

#[test]
fn variables_are_renamed_set_removed_and_added_in_place_in_toml() {
    let file = toml(TOML_VARS);
    let text = with_vars(
        &file,
        vec![
            VarEdit {
                origin: Some("count"),
                name: "count",
                value: "3",
            },
            VarEdit {
                origin: Some("project"),
                name: "repo",
                value: "phrasehook",
            },
            VarEdit {
                origin: None,
                name: "editor",
                value: "code",
            },
        ],
    );
    assert!(
        text.contains(
            "[vars]\n# Where the code lives.\nrepo = \"phrasehook\" # for commands\ncount = \"3\"\neditor = \"code\"\n\n[[phrases]]"
        ),
        "{text}"
    );
}

#[test]
fn a_new_vars_table_goes_after_the_settings_tables() {
    let file = toml(DEFAULT_TOML_CONFIG);
    let text = with_vars(
        &file,
        vec![VarEdit {
            origin: None,
            name: "project",
            value: "phrasehook",
        }],
    );
    let vars = text
        .find("[vars]\nproject = \"phrasehook\"\n")
        .expect(&text);
    assert!(text.find("[feedback]").unwrap() < vars, "{text}");
    assert!(text.find("[agent]").unwrap() < vars, "{text}");
    assert!(vars < text.find("[[phrases]]").unwrap(), "{text}");
}

#[test]
fn two_variables_can_swap_names() {
    let file = toml(TOML_VARS);
    let mut vars = var_edits(&file);
    vars.retain(|v| v.name != "gone");
    vars[0].name = "project";
    vars[1].name = "count";
    let text = with_vars(&file, vars);
    assert!(
        text.contains("count = \"phrasehook\" # for commands\nproject = 2\n"),
        "{text}"
    );
}

#[test]
fn variables_keep_their_order_in_json() {
    let file = json(r#"{"vars": {"b": "1", "a": 2}, "phrases": []}"#);
    let text = with_vars(
        &file,
        vec![
            VarEdit {
                origin: Some("b"),
                name: "bee",
                value: "1",
            },
            VarEdit {
                origin: Some("a"),
                name: "a",
                value: "2",
            },
            VarEdit {
                origin: None,
                name: "c",
                value: "new",
            },
        ],
    );
    assert!(
        text.contains("\"vars\": {\n    \"bee\": \"1\",\n    \"a\": 2,\n    \"c\": \"new\"\n  }"),
        "{text}"
    );
}

/// `names` as edits of the agent's names.
fn names(names: &[(&'static str, &[&'static str])]) -> Vec<NameEdit<'static>> {
    (names.iter())
        .map(|&(name, sounds_like)| NameEdit {
            name,
            sounds_like: sounds_like.to_vec(),
        })
        .collect()
}

/// The file with `names` as the agent's, checked to read back as them with nothing else changed.
fn with_names(file: &ConfigFile, edited: Vec<NameEdit>, vars: Vec<VarEdit>) -> String {
    let expected: Vec<Name> = (edited.iter())
        .map(|n| Name {
            name: n.name.to_owned(),
            sounds_like: n.sounds_like.iter().map(|s| (*s).to_owned()).collect(),
        })
        .collect();
    let edits = Edits {
        names: Some(edited),
        rules: edits(file),
        vars,
    };
    let (text, _) =
        (file.patched(&edits).expect("the edits apply")).expect("the edits change the file");
    let reread = ConfigFile::parse(&file.path, text.clone()).expect("the result is valid");
    assert_eq!(reread.names, expected, "in:\n{text}");
    assert_eq!(reread.rules, file.rules, "in:\n{text}");
    text
}

#[test]
fn the_agent_is_named_computer_unless_the_file_says() {
    let file = toml("[[phrases]]\nphrase = \"Hey, {{name}}\"\n");
    assert_eq!(
        file.names,
        [Name {
            name: "Computer".to_owned(),
            sounds_like: Vec::new(),
        }]
    );
    let file = toml(DEFAULT_TOML_CONFIG);
    assert_eq!(file.names[1].name, "Newton");
    assert_eq!(file.names[1].sounds_like, ["Newtown", "Newawn"]);
}

#[test]
fn unchanged_names_change_nothing() {
    for file in [
        toml(DEFAULT_TOML_CONFIG),
        json(DEFAULT_JSON_CONFIG),
        toml(""),
    ] {
        let loaded = (file.names.iter())
            .map(|n| NameEdit {
                name: &n.name,
                sounds_like: n.sounds_like.iter().map(String::as_str).collect(),
            })
            .collect();
        let edits = Edits {
            names: Some(loaded),
            rules: edits(&file),
            vars: var_edits(&file),
        };
        assert!(!file.is_changed_by(&edits));
    }
}

#[test]
fn names_are_set_in_place_of_the_list_in_toml() {
    let file = toml(DEFAULT_TOML_CONFIG);
    let text = with_names(
        &file,
        names(&[("Computer", &["Comm pewter"]), ("Jarvis", &[])]),
        Vec::new(),
    );
    assert!(
        text.contains(
            "# (`may_sound_like`). A name without those can be a plain string: \"Jarvis\".\nnames = [\n  { name = \"Computer\", may_sound_like = [\"Comm pewter\"] },\n  \"Jarvis\",\n]\n"
        ),
        "{text}"
    );
    assert_eq!(
        changed_lines(DEFAULT_TOML_CONFIG, &text),
        [(
            r#"  { name = "Newton", may_sound_like = ["Newtown", "Newawn"] },"#,
            r#"  "Jarvis","#
        )]
    );
}

#[test]
fn plain_names_go_on_one_line_of_a_new_agent_table() {
    let file = toml("[feedback]\nnotify = false\n\n[[phrases]]\nphrase = \"Hey, {{name}}\"\n");
    let var = VarEdit {
        origin: None,
        name: "x",
        value: "y",
    };
    let text = with_names(&file, names(&[("Jarvis", &[]), ("Friday", &[])]), vec![var]);
    assert_eq!(
        text,
        "[feedback]\nnotify = false\n\n[agent]\nnames = [\"Jarvis\", \"Friday\"]\n\n[vars]\nx = \"y\"\n\n[[phrases]]\nphrase = \"Hey, {{name}}\"\n"
    );
}

#[test]
fn names_are_set_in_json() {
    let file = json(DEFAULT_JSON_CONFIG);
    let text = with_names(
        &file,
        names(&[("Jarvis", &[]), ("Friday", &["Fry day"])]),
        Vec::new(),
    );
    let config = AppConfig::from_json_str(&text).unwrap();
    assert_eq!(config.agent.names.len(), 2);
    assert!(
        text.contains("\"names\": [\n      \"Jarvis\",\n      {\n        \"name\": \"Friday\","),
        "{text}"
    );
}

/// The file's text with `setting` made.
fn with_setting(file: &ConfigFile, setting: Setting) -> String {
    let (table, key) = setting.place();
    let value = setting.scalar();
    let (text, _) = (file.apply(&[Op::Set { table, key, value }]))
        .unwrap()
        .expect("a change");
    text
}

#[test]
fn the_settings_the_general_page_shows_are_loaded() {
    let file = toml(DEFAULT_TOML_CONFIG);
    assert_eq!(file.engine.model, "gigaspeech-en");
    assert_eq!(file.engine.cooldown, 2.0);
    assert!(file.vad.enabled);
    assert_eq!(file.vad.pre_roll_ms, 400);
    assert_eq!(file.audio.device, "default");
}

#[test]
fn a_setting_changes_only_its_own_line_and_keeps_the_comment_beside_it() {
    let file = toml(DEFAULT_TOML_CONFIG);
    let text = with_setting(&file, Setting::Cooldown(3.5));
    assert_eq!(
        changed_lines(DEFAULT_TOML_CONFIG, &text),
        [(
            "cooldown = 2.0            # Seconds before the same wake phrase can fire again",
            "cooldown = 3.5            # Seconds before the same wake phrase can fire again",
        )]
    );
    let text = with_setting(&file, Setting::Device("alsa_input.usb-mic".into()));
    assert_eq!(
        changed_lines(DEFAULT_TOML_CONFIG, &text),
        [(r#"device = "default""#, r#"device = "alsa_input.usb-mic""#)]
    );
    let text = with_setting(&file, Setting::VadEnabled(false));
    assert_eq!(
        changed_lines(DEFAULT_TOML_CONFIG, &text),
        [("enabled = true", "enabled = false")]
    );
    let text = with_setting(&file, Setting::Precision(Precision::Fp32));
    assert_eq!(
        changed_lines(DEFAULT_TOML_CONFIG, &text),
        [(r#"precision = "int8""#, r#"precision = "fp32""#)]
    );
}

#[test]
fn a_setting_missing_from_the_file_is_added_to_its_table() {
    let file = toml("[engine]\nmodel = \"zh-en\"\n\n[[phrases]]\nphrase = \"hi\"\n");
    let text = with_setting(&file, Setting::HangoverMs(1200));
    assert_eq!(
        text,
        "[engine]\nmodel = \"zh-en\"\n\n[vad]\nhangover_ms = 1200\n\n[[phrases]]\nphrase = \"hi\"\n"
    );
    let text = with_setting(&file, Setting::NumThreads(4));
    assert!(text.starts_with("[engine]\nmodel = \"zh-en\"\nnum_threads = 4\n"));

    let inline = toml("engine = { model = \"zh-en\" }\n");
    let text = with_setting(&inline, Setting::Model("gigaspeech-en".into()));
    assert_eq!(text, "engine = { model = \"gigaspeech-en\" }\n");
}

#[test]
fn settings_are_set_in_json() {
    let file = json(DEFAULT_JSON_CONFIG);
    let text = with_setting(&file, Setting::KeywordsThreshold(0.3));
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["engine"]["keywords_threshold"], 0.3);
    let before: serde_json::Value = serde_json::from_str(DEFAULT_JSON_CONFIG).unwrap();
    let keys = |doc: &serde_json::Value| -> Vec<String> {
        doc["engine"].as_object().unwrap().keys().cloned().collect()
    };
    assert_eq!(keys(&doc), keys(&before), "the key keeps its place");

    let bare = json(r#"{"phrases": [{"phrase": "hi"}]}"#);
    let text = with_setting(&bare, Setting::PreRollMs(250));
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["vad"]["pre_roll_ms"], 250);
}

#[test]
fn a_saved_setting_leaves_drafts_of_the_rules_applicable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, DEFAULT_TOML_CONFIG).unwrap();
    let mut file = ConfigFile::load(&path).unwrap();
    let rules = file.rules.clone();

    file.set(&Setting::Cooldown(2.0)).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_TOML_CONFIG);

    file.set(&Setting::KeywordsScore(2.25)).unwrap();
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert!(on_disk.contains("keywords_score = 2.25"));
    assert_eq!(file.engine.keywords_score, 2.25);
    assert_eq!(file.rules, rules);
    assert!(!file.is_changed_by(&rule_edits(edits_of(&rules))));
}

#[test]
fn a_setting_the_daemon_would_reject_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, DEFAULT_TOML_CONFIG).unwrap();
    let mut file = ConfigFile::load(&path).unwrap();
    assert!(file.set(&Setting::KeywordsThreshold(1.5)).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_TOML_CONFIG);
    assert_eq!(file.engine.keywords_threshold, 0.25);
}
