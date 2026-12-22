//! The published JSON Schemas must accept every contract and configuration
//! Potoca itself accepts (the examples and the `init` template), and reject
//! obvious mistakes. This keeps editors' validation in step with the parser.

use std::path::{Path, PathBuf};

use serde_json::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn schema(name: &str) -> jsonschema::Validator {
    let text = std::fs::read_to_string(root().join("schemas").join(name)).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    jsonschema::validator_for(&v).unwrap()
}

fn yaml(path: &Path) -> Value {
    serde_saphyr::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn example_contracts_match_the_schema() {
    let s = schema("contract.schema.json");
    let mut n = 0;
    let dirs = ["tickets", "subset", "tickets-rust"]
        .map(|d| root().join("examples").join(d).join(".potoca/contracts"));
    for e in dirs.iter().flat_map(|d| std::fs::read_dir(d).unwrap()) {
        let p = e.unwrap().path();
        if p.to_string_lossy().ends_with(".proof.yaml") {
            let v = yaml(&p);
            let errors: Vec<String> = s.iter_errors(&v).map(|e| e.to_string()).collect();
            assert!(errors.is_empty(), "{}: {errors:?}", p.display());
            n += 1;
        }
    }
    assert!(n >= 35, "{n}");
}

#[test]
fn contract_schema_rejects_mistakes() {
    let s = schema("contract.schema.json");
    let bad = [
        "version: 2\ntarget: {language: go, package: ., type: T}\nactions: [A]\n",
        "version: 1\ntarget: {language: go, package: ., type: T}\nactions: []\n",
        "version: 1\ntarget: {language: python, package: ., type: T}\nactions: [A]\n",
        "version: 1\ntarget: {language: go, package: ., type: T}\nactions: [A]\nmodel: {callers: 9}\n",
        "version: 1\ntarget: {language: go, package: ., type: T}\nactions: [{name: A, params: {x: {}}}]\n",
        "version: 1\ntarget: {language: go, package: ., type: T}\nactions: [A]\nextra: 1\n",
    ];
    for b in bad {
        let v: Value = serde_saphyr::from_str(b).unwrap();
        assert!(!s.is_valid(&v), "schema accepted: {b}");
    }
}

#[test]
fn configs_match_the_schema() {
    let s = schema("potoca.schema.json");
    let template = std::fs::read_to_string(root().join("crates/potoca-cli/src/config.rs")).unwrap();
    let start = template.find("pub const TEMPLATE: &str = r#\"").unwrap()
        + "pub const TEMPLATE: &str = r#\"".len();
    let end = start + template[start..].find("\"#;").unwrap();
    for text in [
        &template[start..end],
        &std::fs::read_to_string(root().join("examples/tickets/potoca.toml")).unwrap(),
        &std::fs::read_to_string(root().join("examples/tickets-rust/potoca.toml")).unwrap(),
    ] {
        let t: toml::Value = toml::from_str(text).unwrap();
        let v = serde_json::to_value(t).unwrap();
        let errors: Vec<String> = s.iter_errors(&v).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{errors:?}");
    }
    let bad: toml::Value =
        toml::from_str("version = 1\n[backends.tlc]\nsandbox = \"maybe\"\n").unwrap();
    assert!(!s.is_valid(&serde_json::to_value(bad).unwrap()));
}

#[test]
fn discover_goldens_match_the_schema() {
    let s = schema("discover.schema.json");
    for rel in [
        "frontends/go/internal/discover/testdata/corpus.golden.json",
        "frontends/go/internal/discover/testdata/tickets.golden.json",
    ] {
        let raw = std::fs::read_to_string(root().join(rel)).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        let errors: Vec<String> = s.iter_errors(&v).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{rel}: {errors:?}");
    }
    let bad = serde_json::json!({
        "format_version": 2,
        "packages": ["./..."],
        "candidates": []
    });
    assert!(!s.is_valid(&bad));
}

#[test]
fn suggest_schema_accepts_valid_and_rejects_non_draft() {
    let s = schema("suggest.schema.json");
    let valid = serde_json::json!({
        "format_version": 1,
        "draft": true,
        "language": "go",
        "package": "./correct/inventory",
        "type": "Inventory",
        "proposer": "deterministic",
        "support": "supported",
        "draft_path": ".potoca/suggestions/correct-inventory-inventory.draft.yaml",
        "supported_methods": ["Confirm", "Expire", "Refund", "Reserve"],
        "unsupported_methods": [],
        "effective_actions": ["Confirm", "Expire", "Refund", "Reserve"],
        "ineffective_actions": [],
        "candidates": [
            {
                "name": "StockConservation",
                "assert": "Available + Refunded + Reserved + Sold == Capacity",
                "kind": "conservation",
                "rationale": "Paired updates move stock between fields.",
                "verdict": "confirmed",
                "status": "MODEL_CHECKED",
                "detail": "confirmed exhaustively by TLC"
            },
            {
                "name": "NonNegativeAvailable",
                "assert": "Available >= 0",
                "kind": "non_negative",
                "rationale": "Modified by arithmetic.",
                "verdict": "vacuous_actions",
                "status": "INCONCLUSIVE",
                "detail": "held on explored states, but action(s) Boost never changed state"
            },
            {
                "name": "NonNegativeReserved",
                "assert": "Reserved >= 0",
                "kind": "non_negative",
                "rationale": "Modified by arithmetic.",
                "verdict": "vacuity_inconclusive",
                "status": "INCONCLUSIVE",
                "detail": "held on explored states, but vacuity check timed out"
            }
        ],
        "builtin_findings": [],
        "notes": [],
        "diagnostics": []
    });
    let errors: Vec<String> = s.iter_errors(&valid).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:?}");

    // `draft: false` must be rejected by the schema.
    let mut non_draft = valid.clone();
    non_draft["draft"] = Value::Bool(false);
    assert!(!s.is_valid(&non_draft));
}
