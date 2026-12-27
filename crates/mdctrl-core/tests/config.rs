//! Configuration assembly behavior through the public API.

use std::collections::BTreeMap;

use mdctrl_core::workspace::{LogFormat, RuleSeverity, StaleSource, Tokenizer};
use mdctrl_core::{
    ConfigLayer, ConfigLayerKind, ConfigOverrides, ConfigWarning, ConfigWarningKind, ErrorReport,
    assemble_config,
};
use mdctrl_protocol::{ByteSize, ConfigFingerprint, DurationMs, Value};

fn object(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn strings(values: &[&str]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|value| Value::String((*value).to_owned()))
            .collect(),
    )
}

fn string(value: &str) -> Value {
    Value::String(value.to_owned())
}

fn layer(kind: ConfigLayerKind, fingerprint: &str, values: Value) -> ConfigLayer {
    let Value::Object(values) = values else {
        panic!("layer values must be an object");
    };
    ConfigLayer {
        kind,
        fingerprint: ConfigFingerprint::new(fingerprint).unwrap(),
        values,
    }
}

fn overrides(values: Value) -> ConfigOverrides {
    let Value::Object(values) = values else {
        panic!("override values must be an object");
    };
    ConfigOverrides { values }
}

fn code(report: &ErrorReport) -> String {
    report.primary().code().to_string()
}

fn has_warning(
    warnings: &[ConfigWarning],
    layer: ConfigLayerKind,
    kind: ConfigWarningKind,
    path: &str,
) -> bool {
    warnings
        .iter()
        .any(|warning| warning.layer == layer && warning.kind == kind && warning.key_path == path)
}

fn details_object(report: &ErrorReport) -> BTreeMap<String, Value> {
    match report.primary().details() {
        Some(Value::Object(entries)) => entries,
        other => panic!("expected object details, got {other:?}"),
    }
}

#[test]
fn defaults_and_layer_priority_follow_shared_local_overrides() {
    let shared = layer(
        ConfigLayerKind::Shared,
        "fp-shared",
        object([
            (
                "index",
                object([
                    ("pinyin", Value::Bool(true)),
                    ("weights", object([("title", Value::Float(4.0))])),
                ]),
            ),
            ("tags", object([("custom", strings(&["team"]))])),
        ]),
    );
    let local = layer(
        ConfigLayerKind::Local,
        "fp-local",
        object([
            (
                "logging",
                object([("level", string("debug")), ("format", string("json"))]),
            ),
            (
                "agent",
                object([(
                    "provider",
                    object([("endpoint", string("http://localhost"))]),
                )]),
            ),
        ]),
    );
    let input = [local.clone(), shared.clone()];
    let default_assembly = assemble_config(&[], &ConfigOverrides::default()).unwrap();
    assert_eq!(default_assembly.config.history.series.max_changes, 100);
    assert_eq!(default_assembly.config.media.image.max_pixels, 40_000_000);
    assert!(default_assembly.config.layers.is_empty());

    let assembly = assemble_config(&input, &ConfigOverrides::default()).unwrap();
    assert_eq!(
        assembly
            .config
            .layers
            .iter()
            .map(|layer| (layer.kind, layer.fingerprint.as_str()))
            .collect::<Vec<_>>(),
        [
            (ConfigLayerKind::Shared, "fp-shared"),
            (ConfigLayerKind::Local, "fp-local"),
        ]
    );
    assert!(assembly.config.index.pinyin);
    assert_eq!(assembly.config.index.weights.title, 4.0);
    assert_eq!(assembly.config.index.weights.body, 1.0);
    assert_eq!(assembly.config.index.weights.path, 1.5);
    assert_eq!(assembly.config.tags.custom, ["team"]);
    assert_eq!(assembly.config.logging.level, "debug");
    assert_eq!(assembly.config.logging.format, LogFormat::Json);
    assert_eq!(assembly.config.agent.provider.endpoint, "http://localhost");

    let assembly = assemble_config(
        &input,
        &overrides(object([
            ("index", object([("include_ignored", Value::Bool(true))])),
            ("logging", object([("format", string("text"))])),
        ])),
    )
    .unwrap();
    assert!(assembly.config.index.include_ignored);
    assert_eq!(assembly.config.logging.format, LogFormat::Text);
    assert_eq!(assembly.config.layers.len(), 2);
}

#[test]
fn all_configuration_sections_are_typed_and_applied() {
    let shared = layer(
        ConfigLayerKind::Shared,
        "fp-shared",
        object([
            (
                "workspace",
                object([
                    ("include", strings(&["docs/**/*.md"])),
                    ("exclude", strings(&["**/draft/**"])),
                    ("follow_symlinks", Value::Bool(true)),
                ]),
            ),
            ("tags", object([("custom", strings(&["team"]))])),
            (
                "history",
                object([
                    (
                        "series",
                        object([
                            ("idle_ms", Value::Integer(100)),
                            ("span_ms", Value::Integer(200)),
                            ("max_changes", Value::Integer(5)),
                        ]),
                    ),
                    (
                        "retention",
                        object([
                            ("max_age_days", Value::Integer(7)),
                            ("max_nodes", Value::Integer(9)),
                        ]),
                    ),
                ]),
            ),
            (
                "index",
                object([
                    ("tokenizer", string("trigram")),
                    ("pinyin", Value::Bool(true)),
                    (
                        "weights",
                        object([
                            ("title", Value::Float(2.5)),
                            ("body", Value::Integer(2)),
                            ("path", Value::Float(0.5)),
                        ]),
                    ),
                    ("include_ignored", Value::Bool(true)),
                ]),
            ),
            (
                "health",
                object([
                    (
                        "rules",
                        object([
                            (
                                "broken-link",
                                object([
                                    ("enabled", Value::Bool(false)),
                                    ("severity", string("error")),
                                ]),
                            ),
                            ("orphan", object([("severity", string("warning"))])),
                        ]),
                    ),
                    (
                        "required_metadata",
                        object([("docs/**", strings(&["title", "tags"]))]),
                    ),
                    (
                        "stale",
                        object([
                            ("period_days", Value::Integer(30)),
                            ("source", string("git")),
                            ("review_field", string("reviewed")),
                            ("review_header_pattern", string("^Reviewed:")),
                        ]),
                    ),
                    ("entry_documents", strings(&["README.md", "docs/index.md"])),
                ]),
            ),
            (
                "media",
                object([
                    ("timeout_ms", Value::Integer(1000)),
                    ("concurrency", Value::Integer(2)),
                    ("cache", object([("max_bytes", Value::Integer(1024))])),
                    (
                        "image",
                        object([
                            ("max_bytes", Value::Integer(2048)),
                            ("max_pixels", Value::Integer(300)),
                        ]),
                    ),
                    ("remote_images", Value::Bool(true)),
                ]),
            ),
            (
                "plugins",
                object([
                    ("declarations", strings(&["plugin-a"])),
                    ("lock", object([("plugin-a", string("checksum"))])),
                ]),
            ),
            (
                "agent",
                object([
                    ("context", object([("max_bytes", Value::Integer(4096))])),
                    (
                        "workflow",
                        object([
                            ("max_tool_rounds", Value::Integer(3)),
                            ("max_run_ms", Value::Integer(2000)),
                        ]),
                    ),
                ]),
            ),
        ]),
    );
    let local = layer(
        ConfigLayerKind::Local,
        "fp-local",
        object([
            (
                "media",
                object([(
                    "renderer",
                    object([
                        ("mathjax", string("/bin/mathjax")),
                        ("typst", string("")),
                        ("mermaid", string("mmdc")),
                    ]),
                )]),
            ),
            (
                "plugins",
                object([(
                    "capabilities",
                    object([("plugin-a", strings(&["workspace.read"]))]),
                )]),
            ),
            (
                "agent",
                object([
                    (
                        "provider",
                        object([
                            ("endpoint", string("http://127.0.0.1")),
                            ("model", string("model-a")),
                            ("timeout_ms", Value::Integer(500)),
                        ]),
                    ),
                    ("remote_egress", object([("confirmed", Value::Bool(true))])),
                ]),
            ),
            (
                "git",
                object([
                    ("executable", string("/usr/bin/git")),
                    ("refresh_interval_ms", Value::Integer(100)),
                    ("show_author_email", Value::Bool(true)),
                ]),
            ),
            (
                "logging",
                object([("level", string("warn")), ("format", string("json"))]),
            ),
        ]),
    );
    let assembly = assemble_config(&[shared, local], &ConfigOverrides::default()).unwrap();
    let config = assembly.config;
    assert!(assembly.warnings.is_empty());
    assert_eq!(config.workspace.include, ["docs/**/*.md"]);
    assert_eq!(config.workspace.exclude, ["**/draft/**"]);
    assert!(config.workspace.follow_symlinks);
    assert_eq!(config.tags.custom, ["team"]);
    assert_eq!(config.history.series.idle_ms, DurationMs(100));
    assert_eq!(config.history.series.span_ms, DurationMs(200));
    assert_eq!(config.history.series.max_changes, 5);
    assert_eq!(config.history.retention.max_age_days, 7);
    assert_eq!(config.history.retention.max_nodes, 9);
    assert_eq!(config.index.tokenizer, Tokenizer::Trigram);
    assert!(config.index.pinyin);
    assert_eq!(config.index.weights.title, 2.5);
    assert_eq!(config.index.weights.body, 2.0);
    assert_eq!(config.index.weights.path, 0.5);
    assert!(config.index.include_ignored);
    assert!(!config.health.rules.broken_link.enabled);
    assert_eq!(
        config.health.rules.broken_link.severity,
        RuleSeverity::Error
    );
    assert!(config.health.rules.orphan.enabled);
    assert_eq!(config.health.rules.orphan.severity, RuleSeverity::Warning);
    assert_eq!(
        config.health.required_metadata.get("docs/**").unwrap(),
        &["title", "tags"]
    );
    assert_eq!(config.health.stale.period_days, 30);
    assert_eq!(config.health.stale.source, StaleSource::Git);
    assert_eq!(config.health.stale.review_field, "reviewed");
    assert_eq!(config.health.stale.review_header_pattern, "^Reviewed:");
    assert_eq!(
        config.health.entry_documents,
        ["README.md", "docs/index.md"]
    );
    assert_eq!(config.media.renderer.mathjax, "/bin/mathjax");
    assert_eq!(config.media.renderer.typst, "");
    assert_eq!(config.media.renderer.mermaid, "mmdc");
    assert_eq!(config.media.timeout_ms, DurationMs(1000));
    assert_eq!(config.media.concurrency, 2);
    assert_eq!(config.media.cache.max_bytes, ByteSize(1024));
    assert_eq!(config.media.image.max_bytes, ByteSize(2048));
    assert_eq!(config.media.image.max_pixels, 300);
    assert!(config.media.remote_images);
    assert_eq!(
        config.plugins.declarations,
        [Value::String("plugin-a".to_owned())]
    );
    assert_eq!(
        config.plugins.lock.get("plugin-a"),
        Some(&Value::String("checksum".to_owned()))
    );
    assert_eq!(
        config.plugins.capabilities.get("plugin-a"),
        Some(&strings(&["workspace.read"]))
    );
    assert_eq!(config.agent.provider.endpoint, "http://127.0.0.1");
    assert_eq!(config.agent.provider.model, "model-a");
    assert_eq!(config.agent.provider.timeout_ms, DurationMs(500));
    assert_eq!(config.agent.context.max_bytes, ByteSize(4096));
    assert_eq!(config.agent.workflow.max_tool_rounds, 3);
    assert_eq!(config.agent.workflow.max_run_ms, DurationMs(2000));
    assert!(config.agent.remote_egress.confirmed);
    assert_eq!(config.git.executable, "/usr/bin/git");
    assert_eq!(config.git.refresh_interval_ms, DurationMs(100));
    assert!(config.git.show_author_email);
    assert_eq!(config.logging.level, "warn");
    assert_eq!(config.logging.format, LogFormat::Json);
}

#[test]
fn unknown_keys_warn_and_suspected_credentials_do_not_leak_values() {
    let shared = layer(
        ConfigLayerKind::Shared,
        "fp-shared",
        object([
            (
                "workspace",
                object([
                    ("follow_symlinks", Value::Bool(true)),
                    ("future_key", Value::Integer(1)),
                ]),
            ),
            (
                "index",
                object([
                    ("unknown", Value::Bool(true)),
                    ("weights", object([("unknown_weight", Value::Integer(2))])),
                    ("api_key", string("super-secret-value")),
                ]),
            ),
            ("future_section", object([("thing", Value::Bool(true))])),
        ]),
    );
    let assembly = assemble_config(&[shared], &ConfigOverrides::default()).unwrap();
    assert!(assembly.config.workspace.follow_symlinks);
    let warnings = assembly.warnings;
    for path in [
        "workspace.future_key",
        "index.unknown",
        "index.weights.unknown_weight",
        "index.api_key",
        "future_section",
    ] {
        assert!(
            has_warning(
                &warnings,
                ConfigLayerKind::Shared,
                ConfigWarningKind::UnknownKey,
                path
            ),
            "missing unknown warning for {path}"
        );
    }
    assert!(has_warning(
        &warnings,
        ConfigLayerKind::Shared,
        ConfigWarningKind::SuspectedCredential,
        "index.api_key"
    ));
    let rendered = format!("{warnings:?}");
    assert!(!rendered.contains("super-secret-value"));

    let invalid = assemble_config(
        &[layer(
            ConfigLayerKind::Shared,
            "fp-shared",
            object([("index", object([("pinyin", string("bad-secret"))]))]),
        )],
        &ConfigOverrides::default(),
    )
    .unwrap_err();
    assert_eq!(code(&invalid), "workspace.config_invalid");
    assert!(!format!("{:?}", invalid.primary().details()).contains("bad-secret"));

    for (values, path) in [
        (object([("future", Value::Bool(true))]), "future"),
        (
            object([(
                "index",
                object([("weights", object([("future", Value::Integer(1))]))]),
            )]),
            "index.weights.future",
        ),
    ] {
        let error = assemble_config(&[], &overrides(values)).unwrap_err();
        assert_eq!(code(&error), "workspace.config_invalid");
        let details = details_object(&error);
        assert!(!details.contains_key("layer"));
        assert_eq!(
            details.get("key_path"),
            Some(&Value::String(path.to_owned()))
        );
    }
}

#[test]
fn wrong_layer_keys_return_config_forbidden() {
    let cases = [
        (
            ConfigLayerKind::Local,
            object([(
                "workspace",
                object([("follow_symlinks", Value::Bool(true))]),
            )]),
            "workspace.follow_symlinks",
        ),
        (
            ConfigLayerKind::Shared,
            object([(
                "media",
                object([("renderer", object([("mathjax", string("mathjax"))]))]),
            )]),
            "media.renderer",
        ),
        (
            ConfigLayerKind::Local,
            object([(
                "history",
                object([("series", Value::Object(BTreeMap::new()))]),
            )]),
            "history.series",
        ),
        (
            ConfigLayerKind::Shared,
            object([("agent", object([("provider", string("not-a-table"))]))]),
            "agent.provider",
        ),
        (
            ConfigLayerKind::Local,
            object([("media", object([("timeout_ms", Value::Integer(1))]))]),
            "media.timeout_ms",
        ),
        (
            ConfigLayerKind::Shared,
            object([("git", object([("executable", string("git"))]))]),
            "git.executable",
        ),
        (
            ConfigLayerKind::Shared,
            object([("logging", object([("level", string("debug"))]))]),
            "logging.level",
        ),
    ];
    for (kind, values, path) in cases {
        let error =
            assemble_config(&[layer(kind, "fp", values)], &ConfigOverrides::default()).unwrap_err();
        assert_eq!(code(&error), "workspace.config_forbidden", "{path}");
        let details = details_object(&error);
        assert_eq!(
            details.get("layer"),
            Some(&Value::String(
                if kind == ConfigLayerKind::Shared {
                    "shared"
                } else {
                    "local"
                }
                .to_owned()
            ))
        );
        assert_eq!(
            details.get("key_path"),
            Some(&Value::String(path.to_owned()))
        );
        assert!(!format!("{error:?}").contains("secret"));
    }
}

#[test]
fn invalid_types_values_and_globs_return_config_invalid() {
    let shared_invalid = [
        (
            object([("workspace", object([("include", strings(&["/abs.md"]))]))]),
            "workspace.include",
        ),
        (
            object([("workspace", object([("exclude", strings(&["../x"]))]))]),
            "workspace.exclude",
        ),
        (
            object([("workspace", object([("include", strings(&["bad\0glob"]))]))]),
            "workspace.include",
        ),
        (
            object([("index", object([("tokenizer", string("invalid"))]))]),
            "index.tokenizer",
        ),
        (
            object([(
                "index",
                object([("weights", object([("title", Value::Float(-1.0))]))]),
            )]),
            "index.weights.title",
        ),
        (
            object([("media", object([("concurrency", Value::Integer(-1))]))]),
            "media.concurrency",
        ),
        (
            object([(
                "history",
                object([("series", object([("idle_ms", Value::Integer(-1))]))]),
            )]),
            "history.series.idle_ms",
        ),
        (
            object([(
                "health",
                object([("stale", object([("source", string("future"))]))]),
            )]),
            "health.stale.source",
        ),
        (
            object([(
                "health",
                object([("required_metadata", object([("/abs", strings(&["title"]))]))]),
            )]),
            "health.required_metadata",
        ),
    ];
    for (values, path) in shared_invalid {
        let error = assemble_config(
            &[layer(ConfigLayerKind::Shared, "fp", values.clone())],
            &ConfigOverrides::default(),
        )
        .unwrap_err();
        assert_eq!(code(&error), "workspace.config_invalid", "{path}");
        let details = details_object(&error);
        assert_eq!(
            details.get("key_path"),
            Some(&Value::String(path.to_owned()))
        );
    }

    let local_invalid = [
        (
            object([("logging", object([("format", string("yaml"))]))]),
            "logging.format",
        ),
        (
            object([("logging", object([("level", Value::Bool(true))]))]),
            "logging.level",
        ),
        (
            object([(
                "media",
                object([("renderer", object([("mathjax", Value::Bool(true))]))]),
            )]),
            "media.renderer.mathjax",
        ),
    ];
    for (values, path) in local_invalid {
        let error = assemble_config(
            &[layer(ConfigLayerKind::Local, "fp", values)],
            &ConfigOverrides::default(),
        )
        .unwrap_err();
        assert_eq!(code(&error), "workspace.config_invalid", "{path}");
        let details = details_object(&error);
        assert_eq!(
            details.get("key_path"),
            Some(&Value::String(path.to_owned()))
        );
    }
}
