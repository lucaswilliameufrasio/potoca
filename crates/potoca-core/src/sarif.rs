//! SARIF 2.1.0 export for code-scanning tools.

use serde_json::{Value, json};

use crate::{ContractResult, Status};

fn level(status: Status) -> Option<&'static str> {
    match status {
        Status::Violated | Status::Error => Some("error"),
        Status::Inconclusive | Status::Unsupported | Status::Timeout => Some("warning"),
        _ => None,
    }
}

/// Build a SARIF log. Only properties that did not hold produce results;
/// successful properties are listed as rules so their absence is visible.
pub fn to_sarif(results: &[ContractResult], tool_version: &str) -> Value {
    let mut rules = Vec::new();
    let mut sarif_results = Vec::new();
    for r in results {
        for p in &r.properties {
            let rule_id = format!("{}/{}", r.contract, p.name);
            let mut rule = json!({
                "id": rule_id,
                "name": p.name,
                "shortDescription": { "text": p.expression.clone().unwrap_or_else(|| p.name.clone()) },
                "properties": { "origin": p.origin, "contract_file": r.contract_file, "status": p.status },
            });
            if let (true, Some(m)) = (p.status.is_success(), &p.message) {
                rule["fullDescription"] = json!({ "text": m });
            }
            rules.push(rule);
            let Some(level) = level(p.status) else {
                continue;
            };
            let mut text = format!("{} {}: {}", p.status, r.contract, p.name);
            if let Some(m) = &p.message {
                text.push_str(&format!(" — {m}"));
            }
            text.push_str(&format!(" (reproduce: {})", r.reproduce));
            let loc = p.location.clone().or_else(|| {
                p.counterexample
                    .as_ref()
                    .and_then(|c| c.steps.iter().rev().find_map(|s| s.location.clone()))
            });
            let mut res = json!({
                "ruleId": rule_id,
                "level": level,
                "message": { "text": text },
                "partialFingerprints": { "potocaResult": format!("{}:{}", r.id, p.name) },
                "properties": { "status": p.status, "subject": p.subject, "backend": r.backend },
            });
            if let Some(l) = loc {
                res["locations"] = json!([{
                    "physicalLocation": {
                        "artifactLocation": { "uri": l.file },
                        "region": { "startLine": l.line.max(1), "startColumn": l.column.max(1) }
                    }
                }]);
            }
            if let Some(cx) = &p.counterexample {
                let flow: Vec<Value> = cx
                    .steps
                    .iter()
                    .filter_map(|s| {
                        let l = s.location.as_ref()?;
                        Some(json!({
                            "location": {
                                "physicalLocation": {
                                    "artifactLocation": { "uri": l.file },
                                    "region": { "startLine": l.line.max(1) }
                                },
                                "message": { "text": format!("#{} caller {} {} {}", s.index, s.caller, s.event, s.action) }
                            }
                        }))
                    })
                    .collect();
                if !flow.is_empty() {
                    res["codeFlows"] = json!([{ "threadFlows": [{ "locations": flow }] }]);
                }
            }
            sarif_results.push(res);
        }
    }
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": {
                "name": "potoca",
                "version": tool_version,
                "informationUri": "https://github.com/lucaswilliameufrasio/potoca",
                "rules": rules,
            }},
            "results": sarif_results,
        }]
    })
}
