//! Tests for TOML/JSON configuration loading, validation, and phrase expansion.

use phrasehook_core::config::{
    ActionType, AppConfig, DEFAULT_JSON_CONFIG, DEFAULT_TOML_CONFIG, expand_config_phrases,
    load_config,
};
use serde_json::json;

fn phrases<T>(items: &[std::sync::Arc<T>], f: impl Fn(&T) -> &str) -> Vec<String> {
    items.iter().map(|item| f(item).to_string()).collect()
}

#[test]
fn agent_names_expand_into_triggers_and_variants() {
    let user_config = json!({
        "agent": {
            "names": [
                {
                    "name": "Orchestrator",
                    "may_sound_like": ["Orchestractor", "Or ke' strator"],
                },
                {
                    "name": "Newton",
                    "may_sound_like": ["Newtown", "Newawn"],
                },
            ],
        },
        "phrases": [
            {
                "phrase": "Hey, {{name}}",
                "actions": [
                    {
                        "type": "command",
                        "command": "ydotool type Hey, {{hostname}}",
                    }
                ],
            },
            {
                "phrase": "Bye, {{name}}",
                "actions": [
                    {
                        "type": "command",
                        "command": "poweroff",
                    }
                ],
            },
        ],
    });
    let dir = tempfile::tempdir().unwrap();
    let cfg_file = dir.path().join("config.json");
    std::fs::write(&cfg_file, user_config.to_string()).unwrap();

    let (cfg, loaded_path) = load_config(Some(&cfg_file)).unwrap();
    assert_eq!(loaded_path, cfg_file);

    let (triggers, variants) = expand_config_phrases(&cfg);
    assert_eq!(
        phrases(&triggers, |t| &t.canonical_phrase),
        [
            "Hey, Orchestrator",
            "Hey, Newton",
            "Bye, Orchestrator",
            "Bye, Newton",
        ]
    );
    assert_eq!(
        phrases(&triggers, |t| &t.name),
        ["Orchestrator", "Newton", "Orchestrator", "Newton"]
    );

    assert_eq!(
        phrases(&variants, |v| &v.spoken_text),
        [
            "Hey, Orchestrator",
            "Hey, Orchestractor",
            "Hey, Or ke' strator",
            "Hey, Newton",
            "Hey, Newtown",
            "Hey, Newawn",
            "Bye, Orchestrator",
            "Bye, Orchestractor",
            "Bye, Or ke' strator",
            "Bye, Newton",
            "Bye, Newtown",
            "Bye, Newawn",
        ]
    );
    assert_eq!(
        phrases(&variants, |v| &v.keyword_id),
        (0..12).map(|i| format!("kw_{i}")).collect::<Vec<_>>()
    );
}

#[test]
fn default_toml_and_json_configs_validate() {
    let dir = tempfile::tempdir().unwrap();

    let toml_path = dir.path().join("config.toml");
    std::fs::write(&toml_path, DEFAULT_TOML_CONFIG).unwrap();
    let (cfg_toml, _) = load_config(Some(&toml_path)).unwrap();
    let (triggers_t, variants_t) = expand_config_phrases(&cfg_toml);
    assert_eq!(triggers_t.len(), 2);
    assert_eq!(variants_t.len(), 5);

    let json_path = dir.path().join("config.json");
    std::fs::write(&json_path, DEFAULT_JSON_CONFIG).unwrap();
    let (cfg_json, _) = load_config(Some(&json_path)).unwrap();
    let (triggers_j, variants_j) = expand_config_phrases(&cfg_json);
    assert_eq!(triggers_j.len(), triggers_t.len());
    assert_eq!(variants_j.len(), variants_t.len());

    // Both starter configs describe the same settings.
    assert_eq!(cfg_toml, cfg_json);

    // Keep both models single-threaded even when the config omits the thread counts.
    let implicit = AppConfig::from_json_value(json!({})).unwrap();
    for cfg in [&cfg_toml, &implicit] {
        assert_eq!(cfg.engine.num_threads, 1);
        assert_eq!(cfg.vad.num_threads, 1);
    }
}

#[test]
fn static_phrases_and_name_cross_product() {
    let cfg = AppConfig::from_json_value(json!({
        "agent": {"names": ["Alpha", "Al"]},
        "phrases": [
            {
                "phrase": "Hey computer",
                "may_sound_like": ["Hey commuter"],
                "actions": ["echo hi"],
            },
            {
                "phrase": "Yo {{name}}",
                "may_sound_like": ["Hello {{name}}"],
                "actions": {"command": "echo {{name}}"},
            },
            {
                // A name written into the phrase is all it answers to.
                "phrase": "Wake Al",
                "actions": [{"type": "notify", "body": "{{name}}"}],
            },
            {
                "phrase": "Disabled phrase",
                "enabled": false,
                "actions": ["echo nope"],
            },
        ],
    }))
    .unwrap();

    let (triggers, variants) = expand_config_phrases(&cfg);
    assert_eq!(
        phrases(&triggers, |t| &t.canonical_phrase),
        ["Hey computer", "Yo Alpha", "Yo Al", "Wake Al"]
    );
    assert_eq!(
        phrases(&variants, |v| &v.spoken_text),
        [
            "Hey computer",
            "Hey commuter",
            "Yo Alpha",
            "Hello Alpha",
            "Yo Al",
            "Hello Al",
            "Wake Al",
        ]
    );
    assert_eq!(phrases(&triggers, |t| &t.name), ["", "Alpha", "Al", ""]);
    assert_eq!(triggers[0].actions[0].command.as_deref(), Some("echo hi"));
    assert_eq!(
        triggers[1].actions[0].command.as_deref(),
        Some("echo {{name}}")
    );
    assert_eq!(triggers[3].actions[0].kind, ActionType::Notify);
    assert_eq!(
        phrases(&triggers, |t| &t.trigger_id),
        ["rule_0_t0", "rule_1_t0_n0", "rule_1_t0_n1", "rule_2_t0"]
    );
}

#[test]
fn the_agent_is_called_computer_unless_named() {
    let cfg = AppConfig::from_toml_str("[[phrases]]\nphrase = \"Hey, {{name}}\"\n").unwrap();
    let (triggers, _) = expand_config_phrases(&cfg);
    assert_eq!(
        phrases(&triggers, |t| &t.canonical_phrase),
        ["Hey, Computer"]
    );

    let err = AppConfig::from_toml_str(
        "[agent]\nnames = []\n\n[[phrases]]\nphrase = \"Hey, {{name}}\"\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("`agent.names` is empty"), "{err}");
    // Without a phrase that needs one, the agent may go unnamed.
    AppConfig::from_toml_str("[agent]\nnames = []\n\n[[phrases]]\nphrase = \"Hey\"\n").unwrap();
}

#[test]
fn invalid_action_rejected() {
    let result = AppConfig::from_json_value(json!({
        "phrases": [
            {
                "phrase": "Hey computer",
                "actions": [{"type": "command"}],
            }
        ]
    }));
    assert!(result.is_err());
}

#[test]
fn action_shorthand_types_are_inferred() {
    let cfg = AppConfig::from_json_value(json!({
        "phrases": [{
            "phrase": "Hey computer",
            "actions": [
                "echo one",
                {"args": ["echo", "two"]},
                {"url": "http://localhost/hook", "payload": {"a": 1}},
                {"sound": "ding"},
                {"title": "Hi"},
            ],
        }]
    }))
    .unwrap();
    let kinds: Vec<ActionType> = cfg.phrases[0].actions.iter().map(|a| a.kind).collect();
    assert_eq!(
        kinds,
        [
            ActionType::Command,
            ActionType::Command,
            ActionType::Webhook,
            ActionType::Sound,
            ActionType::Notify,
        ]
    );
    assert!(cfg.phrases[0].actions[0].shell);
    assert!(!cfg.phrases[0].actions[1].shell);
    assert_eq!(cfg.phrases[0].actions[2].payload, Some(json!({"a": 1})));
}

#[test]
fn schema_violations_are_rejected() {
    let bad_configs = [
        json!({"unknown_section": {}}),
        json!({"engine": {"num_threads": 0}}),
        json!({"engine": {"precision": "int4"}}),
        json!({"vad": {"hangover_ms": 50}}),
        json!({"audio": {"backend": "jack"}}),
        json!({"agent": {"names": [" "]}}),
        json!({"agent": {"name": "A"}}),
        json!({"agent": {"names": ["A"], "vars": {"x": 1}}}),
        json!({"agent": {"names": [{"name": "A", "vars": {"x": 1}}]}}),
        json!({"agents": [{"names": ["A"]}]}),
        json!({"phrases": [{"phrase": "Hi", "agents": ["A"]}]}),
        json!({"phrases": [{"actions": ["echo hi"]}]}),
        json!({"phrases": [{"phrase": "Hi", "threshold": 1.5}]}),
        json!({"phrases": [{"phrase": "Hi", "actions": [{"command": "a", "args": ["b"]}]}]}),
        json!({"phrases": [{"phrase": "Hi", "actions": [{"type": "webhook"}]}]}),
        json!({"phrases": [{"phrase": "Hi", "actions": [{"command": "a", "bogus": 1}]}]}),
        json!({"agent": {"names": [{"name": "A", "maySoundLike": ["Ay"]}]}}),
        json!({"feedback": {"sound": false}}),
        json!({"feedback": {"sound": ""}}),
    ];
    for bad in bad_configs {
        assert!(
            AppConfig::from_json_value(bad.clone()).is_err(),
            "expected rejection of {bad}"
        );
    }
}

#[test]
fn feedback_sound_is_optional() {
    let sound = |feedback: serde_json::Value| {
        AppConfig::from_json_value(json!({"feedback": feedback}))
            .unwrap()
            .feedback
            .sound
    };
    assert_eq!(sound(json!({})), None);
    assert_eq!(sound(json!({"sound": "pop"})).as_deref(), Some("pop"));
}

#[test]
fn vars_merge_into_expansion_and_render_scalars() {
    let cfg = AppConfig::from_toml_str(
        r#"
[vars]
room = "lab"
floor = 2
quiet = true

[agent]
names = ["Alpha"]

[[phrases]]
phrase = "{{name}} in the {{room}} floor {{floor}} {{quiet}}"
actions = "echo hi"
"#,
    )
    .unwrap();
    let (triggers, _) = expand_config_phrases(&cfg);
    assert_eq!(
        triggers[0].canonical_phrase,
        "Alpha in the lab floor 2 true"
    );
}

#[test]
fn phrases_cannot_use_the_variables_of_a_match() {
    for phrase in ["Hey {{matched}}", "On {{ hostname }}"] {
        let err = AppConfig::from_json_value(json!({
            "phrases": [{"phrase": phrase, "actions": ["echo {{matched}}"]}],
        }))
        .unwrap_err()
        .to_string();
        assert!(err.contains("only for actions"), "{err}");
    }
    let err = AppConfig::from_json_value(json!({
        "phrases": [{"phrase": "Hey {{name}}", "may_sound_like": ["Hay {{phrase}}"]}],
    }))
    .unwrap_err()
    .to_string();
    assert!(err.starts_with("phrases[0]: {{phrase}}"), "{err}");
}
