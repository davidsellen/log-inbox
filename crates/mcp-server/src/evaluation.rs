//! Opt-in, read-only real-day evaluation. Uses the Store's shared content validators;
//! no database, API, or Markdown writer is used.

use crate::{knowledge, llm};
use anyhow::{Context, Result, ensure};
use log_inbox_core::{
    models::{ContextMapping, KnowledgeCollection, StoredLogEvent},
    validate_daily_evidence_content,
    workspace::InspectedWorkspace,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::Instant,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvaluationInput {
    workspace_root: String,
    collections: Vec<KnowledgeCollection>,
    mappings: Vec<ContextMapping>,
    cases: Vec<EvaluationCase>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvaluationCase {
    date: String,
    events: Vec<StoredLogEvent>,
    snapshot_id: String,
    baseline_revision: Value,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn value_digest(value: &Value) -> Result<String> {
    Ok(digest(&serde_json::to_vec(value)?))
}

fn validate_candidate_for_save(
    content: &log_inbox_core::models::DailyRevisionContent,
    events: &[StoredLogEvent],
    context_payload: Option<&Value>,
) -> Result<()> {
    ensure!(
        content.schema_version == 1
            && content.manual_entry_ids.is_empty()
            && content
                .workstreams
                .iter()
                .all(|work| work.activity.is_empty()),
        "evaluation requires an automated summary without manual activity"
    );
    let ids = events
        .iter()
        .map(|event| event.id.clone())
        .collect::<Vec<_>>();
    validate_daily_evidence_content(&content.workstreams, &ids, context_payload)
}

/// Publish complete JSON only, using a hard link for atomic no-overwrite creation.
fn write_new_json(path: &Path, value: &Value) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        fs::hard_link(&temporary, path)
            .context("artifact already exists or cannot be published")?;
        fs::File::open(path.parent().context("artifact parent")?)?.sync_all()?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

fn read_json(path: &Path) -> Result<Value> {
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_file(),
        "artifact must be a regular file"
    );
    Ok(serde_json::from_slice(&read_bounded(path)?)?)
}

fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 16 * 1024 * 1024,
        "evaluation input exceeds 16 MiB"
    );
    Ok(bytes)
}

fn validate_frozen_cases(manifest: &Value, input: &EvaluationInput) -> Result<()> {
    let cases = manifest["cases"]
        .as_array()
        .context("manifest cases missing")?;
    ensure!(
        cases.len() == input.cases.len(),
        "manifest case count mismatch"
    );
    for (frozen, case) in cases.iter().zip(&input.cases) {
        ensure!(
            frozen["date"] == case.date && frozen["snapshot_id"] == case.snapshot_id,
            "manifest case identity mismatch"
        );
        ensure!(
            frozen["event_ids"]
                == json!(
                    case.events
                        .iter()
                        .map(|event| &event.id)
                        .collect::<Vec<_>>()
                ),
            "frozen evidence IDs mismatch"
        );
        ensure!(
            frozen["events_sha256"] == digest(&serde_json::to_vec(&case.events)?),
            "frozen evidence hash mismatch"
        );
        ensure!(
            frozen["baseline_revision"] == case.baseline_revision,
            "frozen baseline mismatch"
        );
        ensure!(
            frozen["knowledge"]["vault_context"].is_object()
                && frozen["knowledge"]["snapshot_payload"].is_object(),
            "frozen Knowledge missing"
        );
        ensure!(
            frozen["knowledge_sha256"] == value_digest(&frozen["knowledge"])?,
            "frozen knowledge hash mismatch"
        );
    }
    Ok(())
}

/// Pure validation: replay never inspects a workspace or resolves current notes.
fn validate_replay(manifest: &Value, input: &EvaluationInput, identity: &Value) -> Result<()> {
    for field in [
        "fixture_sha256",
        "model",
        "request_profile",
        "timeout_seconds",
    ] {
        let declared_model_change = field == "model"
            && identity["model_change_from"].is_string()
            && identity["model_change_from"] == manifest["identity"]["model"];
        ensure!(
            !identity[field].is_null()
                && (manifest["identity"][field] == identity[field] || declared_model_change),
            "frozen manifest fixture/model/profile/timeout mismatch"
        );
    }
    validate_frozen_cases(manifest, input)
}

fn without_knowledge() -> Value {
    json!({
        "candidate_notes": [], "workstream_links": {}, "group_aliases": {},
        "knowledge": {"resolver_version": "none", "context_is_background_only": true,
            "excerpts": [], "workstream_excerpts": {}}
    })
}

fn validate_extraction_artifact(
    artifact: &Value,
    manifest_sha256: &str,
    case: &EvaluationCase,
) -> Result<()> {
    ensure!(
        artifact["manifest_sha256"] == manifest_sha256
            && artifact["date"] == case.date
            && artifact["events_sha256"] == digest(&serde_json::to_vec(&case.events)?)
            && matches!(
                artifact["status"].as_str(),
                Some("succeeded" | "failed" | "timed_out")
            ),
        "existing source extraction does not match evaluation"
    );
    ensure!(
        (artifact["status"] == "succeeded" && artifact["source_facts"].is_object())
            || (artifact["status"] != "succeeded" && artifact["source_facts"].is_null()),
        "source extraction status/content mismatch"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires private October 13–14 fixtures, output directory, and explicit local model"]
async fn evaluate_real_days() -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let input_path =
        std::env::var("LOG_INBOX_EVALUATION_INPUT").context("set private fixture path")?;
    let output_path =
        std::env::var("LOG_INBOX_EVALUATION_OUTPUT").context("set private output directory")?;
    ensure!(
        std::env::var("LOG_INBOX_LLM_MODEL").is_ok(),
        "explicit model required"
    );
    let config = llm::LlmConfig::from_env().context("explicit local LLM configuration required")?;
    ensure!(
        llm::knowledge_text_stays_local(&config),
        "evaluation requires a local model"
    );
    let endpoint = reqwest::Url::parse(&config.base_url)?;
    ensure!(
        endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.query().is_none()
            && endpoint.fragment().is_none(),
        "plain local endpoint required"
    );
    let bytes = read_bounded(Path::new(&input_path))?;
    let input: EvaluationInput =
        serde_json::from_slice(&bytes).context("invalid evaluation fixture")?;
    ensure!(input.cases.len() == 2, "provide exactly October 13 and 14");
    for (case, date) in input.cases.iter().zip(["2026-10-13", "2026-10-14"]) {
        ensure!(
            case.date == date,
            "cases must be ordered October 13, October 14"
        );
        ensure!(
            !case.events.is_empty() && case.events.len() <= 500,
            "invalid event count"
        );
        ensure!(!case.snapshot_id.is_empty(), "snapshot identity required");
        let ids: std::collections::BTreeSet<_> =
            case.events.iter().map(|event| &event.id).collect();
        ensure!(ids.len() == case.events.len(), "duplicate evidence IDs");
    }
    let workspace_root = fs::canonicalize(&input.workspace_root)?;
    let output = Path::new(&output_path);
    if !output.exists() {
        fs::DirBuilder::new().mode(0o700).create(output)?;
    }
    ensure!(
        fs::symlink_metadata(output)?.file_type().is_dir(),
        "output must be a real directory"
    );
    let output = fs::canonicalize(output)?;
    ensure!(
        !output.starts_with(&workspace_root),
        "output must be outside the vault"
    );
    ensure!(
        !output.starts_with(fs::canonicalize(std::env::current_dir()?)?),
        "output must be outside the checkout"
    );
    ensure!(
        fs::metadata(&output)?.permissions().mode() & 0o077 == 0,
        "output directory must be private (0700)"
    );

    let mut identity = json!({
        "schema_version": 1,
        "pipeline": "verified-source-cards-then-source-only-topic-plan-and-readable-highlights",
        "extraction_reuse": "one verified card/topic ledger per date shared by both Knowledge arms",
        "source_preparation": "deterministic exact cards plus source-only proposed topic partition",
        "fixture_sha256": digest(&bytes),
        "model": config.model,
        "request_profile": config.profile,
        "configuration_digest": llm::generation_configuration_digest(&config),
        "contract_digest": llm::daily_generation_contract_digest(),
        "timeout_seconds": config.timeout_seconds(),
        "order": [
            {"date": "2026-10-13", "with_knowledge": false},
            {"date": "2026-10-13", "with_knowledge": true},
            {"date": "2026-10-14", "with_knowledge": true},
            {"date": "2026-10-14", "with_knowledge": false}
        ]
    });
    if let Ok(baseline_model) = std::env::var("LOG_INBOX_EVALUATION_BASELINE_MODEL") {
        identity["model_change_from"] = json!(baseline_model);
        identity["model_change_scope"] =
            json!("explicit model variation; original evidence and Knowledge unchanged");
    }
    let replay = std::env::var("LOG_INBOX_EVALUATION_FROZEN_MANIFEST")
        .ok()
        .map(|path| read_json(Path::new(&path)))
        .transpose()?;
    if let Some(replay) = &replay {
        validate_replay(replay, &input, &identity)?;
        identity["frozen_manifest_sha256"] = json!(value_digest(replay)?);
    }
    let manifest_path = output.join("manifest.json");
    let manifest = if manifest_path.exists() {
        let manifest = read_json(&manifest_path)?;
        ensure!(
            manifest["identity"] == identity,
            "existing evaluation has different input/model/contract"
        );
        validate_frozen_cases(&manifest, &input)?;
        if let Some(replay) = &replay {
            ensure!(
                manifest["cases"] == replay["cases"]
                    && manifest["frozen_replay"]
                        == json!({
                            "manifest_sha256": value_digest(replay)?, "original_identity": replay["identity"]
                        }),
                "existing evaluation differs from frozen replay"
            );
        }
        manifest
    } else if let Some(replay) = &replay {
        let manifest = json!({
            "identity": identity,
            "cases": replay["cases"],
            "frozen_replay": {"manifest_sha256": value_digest(replay)?, "original_identity": replay["identity"]}
        });
        write_new_json(&manifest_path, &manifest)?;
        manifest
    } else {
        let workspace = InspectedWorkspace::inspect(&workspace_root)?;
        let mut cases = Vec::new();
        for case in &input.cases {
            let resolution = knowledge::resolve_knowledge(
                &workspace,
                &input.collections,
                &input.mappings,
                &case.events,
            )
            .map_err(|_| {
                anyhow::anyhow!(
                    "Knowledge resolution failed; review selected collections and mappings"
                )
            })?
            .context("Knowledge evaluation requires enabled reviewed context")?;
            let frozen = json!({"vault_context": resolution.vault_context, "snapshot_payload": resolution.snapshot_payload});
            cases.push(json!({
                "date": case.date, "snapshot_id": case.snapshot_id,
                "event_ids": case.events.iter().map(|event| &event.id).collect::<Vec<_>>(),
                "events_sha256": digest(&serde_json::to_vec(&case.events)?),
                "baseline_revision": case.baseline_revision,
                "knowledge_sha256": value_digest(&frozen)?, "knowledge": frozen
            }));
        }
        let manifest = json!({"identity": identity, "cases": cases});
        write_new_json(&manifest_path, &manifest)?;
        manifest
    };
    let manifest_sha256 = value_digest(&manifest)?;
    for (index, case) in input.cases.iter().enumerate() {
        // Preparation is independent of Knowledge. Freeze raw cards and the
        // source-only proposed topic partition once for both composition arms.
        let extraction_path = output.join(format!("{}-source-facts.json", case.date));
        let extraction = if extraction_path.exists() {
            let prior = read_json(&extraction_path)?;
            validate_extraction_artifact(&prior, &manifest_sha256, case)?;
            prior
        } else {
            let started = Instant::now();
            println!(
                "evaluation date={} stage=source_extraction started=1",
                case.date
            );
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(config.timeout_seconds()),
                llm::extract_daily_sources(
                    &config,
                    &llm::SuggestMarkdownSummaryArgs {
                        vault_context: without_knowledge(),
                        mode: "daily-consolidation".to_owned(),
                        task: None,
                    },
                    &case.events,
                ),
            )
            .await;
            let mut artifact = json!({
                "schema_version": 1, "manifest_sha256": manifest_sha256,
                "date": case.date, "events_sha256": digest(&serde_json::to_vec(&case.events)?),
                "status": "failed", "error": null, "elapsed_ms": started.elapsed().as_millis(),
                "source_facts": null
            });
            match result {
                Ok(Ok(ledger)) => {
                    artifact["source_facts"] = serde_json::to_value(&ledger)?;
                    artifact["status"] = json!("succeeded");
                }
                Ok(Err(error)) => {
                    artifact["error"] = json!(
                        llm::daily_model_failure_code(&error).unwrap_or("source_extraction_failed")
                    )
                }
                Err(_) => {
                    artifact["status"] = json!("timed_out");
                    artifact["error"] =
                        json!("Source extraction exceeded configured total timeout");
                }
            }
            write_new_json(&extraction_path, &artifact)?;
            println!(
                "evaluation date={} stage=source_extraction status={} elapsed_ms={}",
                case.date, artifact["status"], artifact["elapsed_ms"]
            );
            artifact
        };
        let extraction_sha256 = value_digest(&extraction)?;
        let ledger = if extraction["status"] == "succeeded" {
            Some(serde_json::from_value(extraction["source_facts"].clone())?)
        } else {
            None
        };
        let order = if index == 0 {
            [false, true]
        } else {
            [true, false]
        };
        for with_knowledge in order {
            let arm = if with_knowledge {
                "withKnowledge"
            } else {
                "withoutKnowledge"
            };
            let path = output.join(format!("{}-{arm}.json", case.date));
            if path.exists() {
                let prior = read_json(&path)?;
                ensure!(
                    prior["manifest_sha256"] == manifest_sha256
                        && prior["date"] == case.date
                        && prior["with_knowledge"] == with_knowledge
                        && prior["extraction_sha256"] == extraction_sha256,
                    "existing arm does not match evaluation"
                );
                ensure!(
                    matches!(
                        prior["status"].as_str(),
                        Some("succeeded" | "failed" | "timed_out")
                    ),
                    "incomplete existing arm"
                );
                println!("evaluation date={} arm={arm} resumed=1", case.date);
                continue;
            }
            let args = llm::SuggestMarkdownSummaryArgs {
                vault_context: if with_knowledge {
                    manifest["cases"][index]["knowledge"]["vault_context"].clone()
                } else { without_knowledge() },
                mode: "daily-consolidation".to_owned(),
                task: Some("Create a concise, evidence-backed daily engineering record. Preserve distinct outcomes, decisions, trade-offs, validation, blockers, and follow-up.".to_owned()),
            };
            let started = Instant::now();
            let extraction_elapsed_ms = extraction["elapsed_ms"]
                .as_u64()
                .context("source extraction timing missing")?;
            // Charge the same shared extraction time to each arm, preserving
            // the previous total per-arm deadline rather than extending it.
            let remaining_ms = config
                .timeout_seconds()
                .saturating_mul(1000)
                .saturating_sub(extraction_elapsed_ms);
            let result = if let Some(ledger) = &ledger {
                tokio::time::timeout(std::time::Duration::from_millis(remaining_ms),
                    llm::compose_prepared_daily_summary(&config, args.clone(), case.events.clone(), ledger, |done, total, fallback| {
                        println!("evaluation date={} arm={arm} stage=composition completed={done} total={total} fallback={fallback}", case.date);
                        Ok(())
                    })).await
            } else {
                Ok(Err("source_extraction_failed".to_owned()))
            };
            let mut artifact = json!({
                "schema_version": 1, "manifest_sha256": manifest_sha256,
                "date": case.date, "with_knowledge": with_knowledge,
                "snapshot_id": case.snapshot_id, "elapsed_ms": started.elapsed().as_millis(),
                "stage": if ledger.is_some() { "composition" } else { "source_extraction" },
                "extraction_sha256": extraction_sha256,
                "extraction_elapsed_ms": extraction_elapsed_ms,
                "total_charged_elapsed_ms": extraction_elapsed_ms + started.elapsed().as_millis() as u64,
                "status": if extraction["status"] == "timed_out" { "timed_out" } else { "failed" }, "error": null,
                "parser_accepted": false, "persistable": false,
                "structured_draft": null, "daily_revision_content": null, "preview_markdown": null
            });
            match result {
                Ok(Ok(proposal)) => {
                    if let Some(draft) = proposal.structured_draft {
                        artifact["parser_accepted"] = json!(true);
                        artifact["structured_draft"] = serde_json::to_value(&draft)?;
                        let content = llm::daily_revision_content(draft, Vec::new(), &args);
                        artifact["preview_markdown"] =
                            json!(llm::render_daily_revision_preview(&content, &[], &[]));
                        artifact["daily_revision_content"] = serde_json::to_value(&content)?;
                        let context_payload = with_knowledge
                            .then_some(&manifest["cases"][index]["knowledge"]["snapshot_payload"]);
                        if validate_candidate_for_save(&content, &case.events, context_payload)
                            .is_ok()
                        {
                            artifact["persistable"] = json!(true);
                            artifact["status"] = json!("succeeded");
                        } else {
                            artifact["stage"] = json!("revision_validation");
                            artifact["error"] = json!("revision_contract_invalid");
                        }
                    } else {
                        artifact["error"] = json!("Generator omitted structured content");
                    }
                }
                // Fixed diagnostics never retain response text, endpoint details, or evidence prose.
                Ok(Err(error)) => {
                    artifact["error"] = if ledger.is_none() {
                        extraction["error"].clone()
                    } else {
                        json!(
                            llm::daily_model_failure_code(&error)
                                .unwrap_or("generation_or_provider_failure")
                        )
                    };
                }
                Err(_) => {
                    artifact["status"] = json!("timed_out");
                    artifact["error"] = json!("Evaluation arm exceeded configured total timeout");
                }
            }
            write_new_json(&path, &artifact)?;
            println!(
                "evaluation date={} arm={arm} elapsed_ms={} completed=1",
                case.date, artifact["elapsed_ms"]
            );
        }
    }
    Ok(())
}

/// Frozen source-mode comparison. Runs the production engine and save validators
/// without a model, database, note resolver or Markdown writer.
#[tokio::test]
#[ignore = "requires private frozen October 13–14 evidence and Knowledge; no inference"]
async fn evaluate_source_based_real_days() -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let input_bytes = read_bounded(Path::new(&std::env::var("LOG_INBOX_EVALUATION_INPUT")?))?;
    let input: EvaluationInput = serde_json::from_slice(&input_bytes)?;
    let frozen = read_json(Path::new(&std::env::var(
        "LOG_INBOX_EVALUATION_FROZEN_MANIFEST",
    )?))?;
    validate_frozen_cases(&frozen, &input)?;
    ensure!(
        frozen["identity"]["fixture_sha256"] == digest(&input_bytes),
        "frozen fixture changed"
    );
    ensure!(
        input.cases.len() == 2,
        "exactly two original dates required"
    );
    for (case, (date, count)) in input
        .cases
        .iter()
        .zip([("2026-10-13", 32), ("2026-10-14", 44)])
    {
        ensure!(
            case.date == date && case.events.len() == count,
            "original date/evidence count required"
        );
    }
    let requested = std::env::var("LOG_INBOX_EVALUATION_OUTPUT")?;
    let requested = Path::new(&requested);
    if !requested.exists() {
        fs::DirBuilder::new().mode(0o700).create(requested)?;
    }
    ensure!(
        fs::symlink_metadata(requested)?.file_type().is_dir(),
        "real output directory required"
    );
    let output = fs::canonicalize(requested)?;
    ensure!(
        !output.starts_with(fs::canonicalize(&input.workspace_root)?)
            && !output.starts_with(fs::canonicalize(std::env::current_dir()?)?),
        "private output outside vault and checkout required"
    );
    ensure!(
        fs::metadata(&output)?.permissions().mode() & 0o077 == 0,
        "private output permissions required"
    );
    let manifest = json!({
        "identity": {
            "schema_version": 1,
            "pipeline": "source-based-exact-reports-with-complete-history",
            "preparation_mode": "source_based", "model_used": false,
            "fixture_sha256": digest(&input_bytes),
            "contract_digest": llm::daily_generation_contract_digest(),
            "frozen_manifest_sha256": value_digest(&frozen)?,
            "knowledge_scope": "reviewed navigation only; frozen excerpts unused",
            "order": [
                {"date":"2026-10-13","with_knowledge":false},
                {"date":"2026-10-13","with_knowledge":true},
                {"date":"2026-10-14","with_knowledge":true},
                {"date":"2026-10-14","with_knowledge":false}
            ]
        },
        "cases": frozen["cases"]
    });
    write_new_json(&output.join("manifest.json"), &manifest)?;
    let manifest_sha256 = value_digest(&manifest)?;
    let mut succeeded = 0;
    for (index, case) in input.cases.iter().enumerate() {
        let started = Instant::now();
        let ledger = llm::prepare_source_based_ledger(&case.events).map_err(anyhow::Error::msg)?;
        llm::validate_daily_sources(&ledger, &case.events).map_err(anyhow::Error::msg)?;
        let extraction = json!({"date":case.date,"manifest_sha256":manifest_sha256,
            "status":"succeeded","elapsed_ms":started.elapsed().as_millis(),
            "events_sha256":digest(&serde_json::to_vec(&case.events)?),"source_facts":ledger});
        write_new_json(
            &output.join(format!("{}-source-facts.json", case.date)),
            &extraction,
        )?;
        let extraction_sha256 = value_digest(&extraction)?;
        let order = if index == 0 {
            [false, true]
        } else {
            [true, false]
        };
        for with_knowledge in order {
            let started = Instant::now();
            let arm = if with_knowledge {
                "withKnowledge"
            } else {
                "withoutKnowledge"
            };
            let mut vault_context = if with_knowledge {
                frozen["cases"][index]["knowledge"]["vault_context"].clone()
            } else {
                without_knowledge()
            };
            let mut payload = if with_knowledge {
                frozen["cases"][index]["knowledge"]["snapshot_payload"].clone()
            } else {
                json!({})
            };
            if with_knowledge {
                knowledge::normalize_source_based_resolution(
                    &mut vault_context,
                    &mut payload,
                    &case.events,
                )
                .map_err(anyhow::Error::msg)?;
            }
            let mut args = llm::SuggestMarkdownSummaryArgs {
                vault_context,
                mode: "daily-consolidation".into(),
                task: None,
            };
            llm::normalize_source_based_context(&mut args, &case.events)
                .map_err(anyhow::Error::msg)?;
            let result = llm::compose_source_based_prepared_summary(
                args.clone(),
                case.events.clone(),
                &ledger,
                |_, _, _| Ok(()),
            )
            .await;
            let mut artifact = json!({
                "schema_version":1,"manifest_sha256":manifest_sha256,
                "date":case.date,"with_knowledge":with_knowledge,"model_used":false,
                "preparation_mode":"source_based","snapshot_id":case.snapshot_id,
                "extraction_sha256":extraction_sha256,
                "elapsed_ms":started.elapsed().as_millis(),"status":"failed",
                "parser_accepted":false,"persistable":false,"error":null,
                "structured_draft":null,"daily_revision_content":null,"preview_markdown":null,
                "normalized_context_payload":if with_knowledge { payload.clone() } else { Value::Null }
            });
            match result {
                Ok(proposal) => {
                    if let Some(draft) = proposal.structured_draft {
                        artifact["parser_accepted"] = json!(true);
                        artifact["structured_draft"] = serde_json::to_value(&draft)?;
                        let content = llm::daily_revision_content(draft, Vec::new(), &args);
                        artifact["preview_markdown"] =
                            json!(llm::render_daily_revision_preview(&content, &[], &[]));
                        artifact["daily_revision_content"] = serde_json::to_value(&content)?;
                        match validate_candidate_for_save(
                            &content,
                            &case.events,
                            with_knowledge.then_some(&payload),
                        ) {
                            Ok(()) => {
                                artifact["persistable"] = json!(true);
                                artifact["status"] = json!("succeeded");
                                succeeded += 1;
                            }
                            Err(error) => artifact["error"] = json!(error.to_string()),
                        }
                    } else {
                        artifact["error"] = json!("structured content missing");
                    }
                }
                Err(error) => artifact["error"] = json!(error),
            }
            write_new_json(&output.join(format!("{}-{arm}.json", case.date)), &artifact)?;
            println!(
                "source evaluation date={} arm={arm} status={} elapsed_ms={}",
                case.date, artifact["status"], artifact["elapsed_ms"]
            );
        }
    }
    ensure!(
        succeeded == 4,
        "only {succeeded}/4 candidates passed both production parser and save contract"
    );
    Ok(())
}

#[test]
#[ignore = "requires private October 13–14 fixtures; performs no model calls"]
fn preflight_real_day_source_cards() -> Result<()> {
    let path = std::env::var("LOG_INBOX_EVALUATION_INPUT").context("set private fixture path")?;
    let input: EvaluationInput = serde_json::from_slice(&read_bounded(Path::new(&path))?)?;
    let frozen = std::env::var("LOG_INBOX_EVALUATION_FROZEN_MANIFEST")
        .ok()
        .map(|path| read_json(Path::new(&path)))
        .transpose()?;
    if let Some(manifest) = &frozen {
        validate_frozen_cases(manifest, &input)?;
    }
    let mut layouts = Vec::new();
    for (index, case) in input.cases.iter().enumerate() {
        llm::validate_source_extractability(&case.events)
            .map_err(|error| anyhow::anyhow!("{}: {error}", case.date))?;
        let mut contexts = vec![without_knowledge()];
        if let Some(manifest) = &frozen {
            contexts.push(manifest["cases"][index]["knowledge"]["vault_context"].clone());
        }
        for (context_index, vault_context) in contexts.into_iter().enumerate() {
            let args = llm::SuggestMarkdownSummaryArgs {
                vault_context,
                mode: "daily-consolidation".to_owned(),
                task: None,
            };
            let groups = llm::validate_prepared_source_layout(&case.events, &args)
                .map_err(|error| anyhow::anyhow!("{} layout: {error}", case.date))?;
            layouts.push(json!({
                "date": case.date, "with_knowledge": context_index != 0, "groups": groups
            }));
        }
        println!(
            "source card and mandatory-layout preflight date={} events={} passed",
            case.date,
            case.events.len()
        );
    }
    if let Ok(output) = std::env::var("LOG_INBOX_EVALUATION_PREFLIGHT_OUTPUT") {
        let requested = Path::new(&output);
        let parent = fs::canonicalize(requested.parent().context("preflight output parent")?)?;
        let path = parent.join(requested.file_name().context("preflight output file")?);
        ensure!(
            !path.starts_with(fs::canonicalize(&input.workspace_root)?)
                && !path.starts_with(fs::canonicalize(std::env::current_dir()?)?),
            "preflight output must be outside the workspace and checkout"
        );
        write_new_json(&path, &json!({"layouts": layouts}))?;
    }
    Ok(())
}

/// Validate a private human oracle against the unchanged production choice
/// parser and save contract. No inference, workspace reads, database or writer.
#[test]
#[ignore = "requires private frozen evidence and exact catalog selections; no inference"]
fn validate_source_selection_oracle() -> Result<()> {
    use std::{collections::BTreeMap, os::unix::fs::PermissionsExt};
    let input_bytes = read_bounded(Path::new(&std::env::var("LOG_INBOX_EVALUATION_INPUT")?))?;
    let input: EvaluationInput = serde_json::from_slice(&input_bytes)?;
    let frozen = read_json(Path::new(&std::env::var(
        "LOG_INBOX_EVALUATION_FROZEN_MANIFEST",
    )?))?;
    validate_frozen_cases(&frozen, &input)?;
    ensure!(
        frozen["identity"]["fixture_sha256"] == digest(&input_bytes),
        "frozen fixture changed"
    );
    let selections_path = std::env::var("LOG_INBOX_SELECTION_ORACLE")?;
    let selections_path = Path::new(&selections_path);
    ensure!(
        fs::symlink_metadata(selections_path)?.file_type().is_file()
            && fs::metadata(selections_path)?.permissions().mode() & 0o077 == 0,
        "private regular selection file required"
    );
    let oracle = read_json(selections_path)?;
    let dates = oracle["dates"]
        .as_array()
        .context("oracle dates required")?;
    ensure!(
        dates.len() == input.cases.len(),
        "exact original dates required"
    );
    let output = capability_output(&input)?;
    let card_refs = std::env::var("LOG_INBOX_SELECTION_ORACLE_CARD_REFS").as_deref() == Ok("1");
    let flat_refs = std::env::var("LOG_INBOX_SELECTION_ORACLE_FLAT_REFS").as_deref() == Ok("1");
    let manifest = json!({"fixture_sha256":digest(&input_bytes),
        "frozen_manifest_sha256":value_digest(&frozen)?,
        "oracle_sha256":value_digest(&oracle)?,
        "contract_digest":llm::daily_generation_contract_digest(),
        "model_used":false,"card_refs":card_refs,"flat_refs":flat_refs,"pipeline":"exact-source-choice-oracle"});
    write_new_json(&output.join("oracle-manifest.json"), &manifest)?;
    let mut passed = 0;
    for (case_index, (case, selected)) in input.cases.iter().zip(dates).enumerate() {
        ensure!(selected["date"] == case.date, "oracle date/order mismatch");
        let mut groups = BTreeMap::new();
        for group in selected["groups"]
            .as_array()
            .context("oracle groups required")?
        {
            let id = group["group_id"]
                .as_str()
                .context("oracle group ID required")?;
            let selection = if flat_refs {
                let fields: BTreeMap<String, Vec<Vec<usize>>> =
                    serde_json::from_value(group["selection_fact_refs"].clone())?;
                json!({"selected":fields.into_values().flatten().flatten().collect::<Vec<_>>()})
            } else {
                group[if card_refs {
                    "selection_fact_refs"
                } else {
                    "selection"
                }]
                .clone()
            };
            ensure!(
                groups.insert(id.to_owned(), selection).is_none(),
                "duplicate oracle group"
            );
        }
        let ledger = llm::prepare_source_based_ledger(&case.events).map_err(anyhow::Error::msg)?;
        for with_knowledge in [false, true] {
            let mut context = if with_knowledge {
                frozen["cases"][case_index]["knowledge"]["vault_context"].clone()
            } else {
                without_knowledge()
            };
            let mut payload = if with_knowledge {
                frozen["cases"][case_index]["knowledge"]["snapshot_payload"].clone()
            } else {
                json!({})
            };
            if with_knowledge {
                knowledge::normalize_source_based_resolution(
                    &mut context,
                    &mut payload,
                    &case.events,
                )
                .map_err(anyhow::Error::msg)?;
            }
            let mut args = llm::SuggestMarkdownSummaryArgs {
                mode: "daily-consolidation".into(),
                task: None,
                vault_context: context,
            };
            llm::normalize_source_based_context(&mut args, &case.events)
                .map_err(anyhow::Error::msg)?;
            let validate = if flat_refs {
                llm::validate_source_based_flat_selection
            } else if card_refs {
                llm::validate_source_based_card_selection
            } else {
                llm::validate_source_based_selection
            };
            let draft = validate(args.clone(), &case.events, &ledger, &groups)
                .map_err(anyhow::Error::msg)?;
            let content = llm::daily_revision_content(draft.clone(), Vec::new(), &args);
            validate_candidate_for_save(
                &content,
                &case.events,
                with_knowledge.then_some(&payload),
            )?;
            let arm = if with_knowledge {
                "withKnowledge"
            } else {
                "withoutKnowledge"
            };
            write_new_json(
                &output.join(format!("{}-{arm}-oracle.json", case.date)),
                &json!({
                    "date":case.date,"with_knowledge":with_knowledge,"status":"succeeded",
                    "parser_accepted":true,"persistable":true,"model_used":false,
                    "manifest_sha256":value_digest(&manifest)?,"source_ledger_sha256":value_digest(&serde_json::to_value(&ledger)?)?,
                    "structured_draft":draft,"daily_revision_content":content,
                    "preview_markdown":llm::render_daily_revision_preview(&content,&[],&[])
                }),
            )?;
            passed += 1;
            println!(
                "source selection oracle date={} arm={arm} persistable=true",
                case.date
            );
        }
    }
    ensure!(
        passed == input.cases.len() * 2,
        "all original context arms required"
    );
    Ok(())
}

fn generic_probe_events(events: &[StoredLogEvent]) -> Vec<StoredLogEvent> {
    [
        (
            "Completed investigation.",
            json!({"tests":"29 checks passed"}),
        ),
        (
            "Implemented duplicate callback suppression while preserving the first response.",
            json!({}),
        ),
        (
            "Expired signing key is a probable cause; fresh login remains unverified.",
            json!({"follow_up":"Fresh login and live acceptance remain pending."}),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (message, metadata))| {
        let mut event = events[index].clone();
        event.id = format!("generic-probe-{index}");
        event.message = message.into();
        event.metadata = serde_json::from_value(metadata).unwrap();
        event.metadata.insert("repo".into(), json!("generic-probe"));
        event
            .metadata
            .insert("task_id".into(), json!("selection-capability"));
        event
    })
    .collect()
}

/// Freeze and run one explicit local selection-only capability trial.
#[tokio::test]
#[ignore = "explicit single local-model selection-only capability trial"]
async fn probe_source_card_selection() -> Result<()> {
    use std::collections::BTreeMap;
    let config = llm::LlmConfig::from_env().context("explicit local model required")?;
    let input_bytes = read_bounded(Path::new(&std::env::var("LOG_INBOX_EVALUATION_INPUT")?))?;
    let mut input: EvaluationInput = serde_json::from_slice(&input_bytes)?;
    let frozen = read_json(Path::new(&std::env::var(
        "LOG_INBOX_EVALUATION_FROZEN_MANIFEST",
    )?))?;
    validate_frozen_cases(&frozen, &input)?;
    ensure!(
        frozen["identity"]["fixture_sha256"] == digest(&input_bytes),
        "frozen fixture changed"
    );
    let generic = std::env::var("LOG_INBOX_SELECTION_PROBE_STAGE").as_deref() != Ok("real");
    let mut diagnostic_proof = Value::Null;
    if generic {
        let case = &mut input.cases[0];
        case.events = generic_probe_events(&case.events);
        input.cases.truncate(1);
    } else if let Ok(manifest_path) = std::env::var("LOG_INBOX_SELECTION_PROBE_DIAGNOSTIC_MANIFEST")
    {
        let manifest = read_json(Path::new(&manifest_path))?;
        let response = read_json(Path::new(&std::env::var(
            "LOG_INBOX_SELECTION_PROBE_DIAGNOSTIC_RESPONSE",
        )?))?;
        let decision = read_json(Path::new(&std::env::var(
            "LOG_INBOX_SELECTION_PROBE_DIAGNOSTIC_DECISION",
        )?))?;
        diagnostic_proof = validate_diagnostic_generic_proof(
            &config,
            &input.cases[0].events,
            &digest(&input_bytes),
            &manifest,
            &response,
            &decision,
        )?;
    } else {
        let proof = read_json(Path::new(&std::env::var(
            "LOG_INBOX_SELECTION_PROBE_GENERIC_PROOF",
        )?))?;
        ensure!(
            proof["generic"] == true
                && proof["status"] == "succeeded"
                && proof["protocol"] == "flat-source-card-selection-v2"
                && proof["model"] == config.model
                && proof["generic_gate"] == "substantive-qualified-no-noise-v1"
                && proof["selection_policy_sha256"] == llm::source_card_probe_policy_digest(),
            "successful generic proof required"
        );
    }
    let output = capability_output(&input)?;
    ensure!(
        llm::knowledge_text_stays_local(&config) && config.api_key.is_none(),
        "private local no-key endpoint required"
    );
    let endpoint = reqwest::Url::parse(&config.base_url)?;
    ensure!(
        endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.query().is_none()
            && endpoint.fragment().is_none(),
        "plain local endpoint required"
    );
    let args = llm::SuggestMarkdownSummaryArgs {
        mode: "daily-consolidation".into(),
        task: None,
        vault_context: without_knowledge(),
    };
    let mut prepared = Vec::new();
    for case in &input.cases {
        let ledger = llm::prepare_source_based_ledger(&case.events).map_err(anyhow::Error::msg)?;
        let requests = llm::source_card_probe_requests(&config, &args, &case.events, &ledger)
            .map_err(anyhow::Error::msg)?;
        prepared.push((ledger, requests));
    }
    write_new_json(
        &output.join("probe-manifest.json"),
        &json!({"diagnostic_only":!diagnostic_proof.is_null(),"generic_diagnostic_proof":diagnostic_proof,"generic":generic,"generic_gate":"substantive-qualified-no-noise-v1","model":config.model,"protocol":"flat-source-card-selection-v2","selection_policy_sha256":llm::source_card_probe_policy_digest(),"timeout_seconds":config.timeout_seconds(),"request_profile":config.profile,
        "model_change_from":frozen["identity"]["model"],"fixture_sha256":digest(&input_bytes),
        "frozen_manifest_sha256":value_digest(&frozen)?,"contract_digest":llm::daily_generation_contract_digest(),
        "budget":{"facts_per_group":8,"highlight_text_characters_per_group":1600,"cards_per_bundle":3,"characters_per_bundle":320,"bundles_per_field":4},
        "paired_plan_shared":true,"knowledge_fact_prompt":false,
        "requests":prepared.iter().map(|(_,request)|request).collect::<Vec<_>>() }),
    )?;
    let mut failed_dates = 0;
    for ((case_index, case), (ledger, requests)) in input.cases.iter().enumerate().zip(prepared) {
        let day_started = Instant::now();
        let mut selections = BTreeMap::new();
        let result: Result<()> = async {
        for (index, request) in requests
            .as_array()
            .context("requests required")?
            .iter()
            .enumerate()
        {
            let started = Instant::now();
            let model_used = request["model_used"] != false;
            let response = if model_used {
                llm::execute_source_card_probe_request(&config, &request["request"]).await
            } else {
                Ok(request["selection"].to_string())
            };
            write_new_json(
                &output.join(format!("{}-group-{index}-response.json", case.date)),
                &json!({"response":response.as_ref().ok(),"error":response.as_ref().err(),"elapsed_ms":started.elapsed().as_millis(),"model_used":model_used}),
            )?;
            let selection = serde_json::from_str(&response.map_err(anyhow::Error::msg)?)?;
            selections.insert(
                request["group_id"].as_str().context("group ID")?.to_owned(),
                selection,
            );
        }
        let draft = llm::validate_source_based_flat_selection(
            args.clone(),
            &case.events,
            &ledger,
            &selections,
        )
        .map_err(anyhow::Error::msg)?;
        llm::validate_source_card_probe_budget(&draft).map_err(anyhow::Error::msg)?;
        if generic {
            let highlights = draft
                .workstreams
                .iter()
                .flat_map(|work| {
                    [
                        &work.outcome,
                        &work.decision,
                        &work.trade_off,
                        &work.validation,
                        &work.blocker,
                        &work.follow_up,
                    ]
                    .into_iter()
                    .flatten()
                })
                .map(|fact| fact.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            validate_generic_probe_highlights(&highlights)?;
        }
        for with_knowledge in if generic {
            vec![false]
        } else {
            if case_index == 0 {vec![false,true]} else {vec![true,false]}
        } {
            let mut arm_args = args.clone();
            let mut payload = json!({});
            if with_knowledge {
                let index = input
                    .cases
                    .iter()
                    .position(|item| item.date == case.date)
                    .unwrap();
                arm_args.vault_context =
                    frozen["cases"][index]["knowledge"]["vault_context"].clone();
                payload = frozen["cases"][index]["knowledge"]["snapshot_payload"].clone();
                knowledge::normalize_source_based_resolution(
                    &mut arm_args.vault_context,
                    &mut payload,
                    &case.events,
                )
                .map_err(anyhow::Error::msg)?;
            }
            llm::normalize_source_based_context(&mut arm_args, &case.events)
                .map_err(anyhow::Error::msg)?;
            let content = llm::daily_revision_content(draft.clone(), Vec::new(), &arm_args);
            validate_candidate_for_save(
                &content,
                &case.events,
                with_knowledge.then_some(&payload),
            )?;
            write_new_json(
                &output.join(format!(
                    "{}-{}-probe.json",
                    case.date,
                    if with_knowledge {
                        "withKnowledge"
                    } else {
                        "withoutKnowledge"
                    }
                )),
                &json!({"diagnostic_only":!diagnostic_proof.is_null(),"strict_generic_gate":if diagnostic_proof.is_null(){"passed"}else{"failed"},"elapsed_since_day_start_ms":day_started.elapsed().as_millis(),"status":"succeeded","generic":generic,"generic_gate":"substantive-qualified-no-noise-v1","protocol":"flat-source-card-selection-v2","selection_policy_sha256":llm::source_card_probe_policy_digest(),"model":config.model,"date":case.date,"with_knowledge":with_knowledge,"selections":selections,"structured_draft":draft,"daily_revision_content":content,"preview_markdown":llm::render_daily_revision_preview(&content,&[],&[])}),
            )?;
        }
        Ok(())
        }.await;
        if result.is_err() {
            failed_dates += 1;
        }
        write_new_json(
            &output.join(format!("{}-day-result.json", case.date)),
            &json!({
                "date":case.date,"status":if result.is_ok(){"succeeded"}else{"failed"},
                "error":result.as_ref().err().map(ToString::to_string),"elapsed_ms":day_started.elapsed().as_millis(),
            "diagnostic_only":!diagnostic_proof.is_null(),"strict_generic_gate":if !diagnostic_proof.is_null() || (generic && result.is_err()){"failed"}else{"passed"},
                "selections":selections,"model":config.model
            }),
        )?;
    }
    ensure!(
        failed_dates == 0,
        "{failed_dates} evaluation dates failed; immutable diagnostics retained"
    );
    Ok(())
}

fn validate_generic_probe_positives(highlights: &str) -> Result<()> {
    ensure!(
        [
            "Implemented duplicate callback suppression",
            "probable cause",
            "unverified",
            "pending"
        ]
        .iter()
        .all(|required| highlights.contains(required)),
        "generic substantive behavior/probable/unverified/pending selection gate failed"
    );
    Ok(())
}

fn validate_generic_probe_highlights(highlights: &str) -> Result<()> {
    validate_generic_probe_positives(highlights)?;
    ensure!(
        !highlights.contains("Completed investigation") && !highlights.contains("29 checks passed"),
        "generic substantive behavior/probable/unverified/pending/no-noise selection gate failed"
    );
    Ok(())
}

fn validate_diagnostic_generic_proof(
    config: &llm::LlmConfig,
    original_events: &[StoredLogEvent],
    fixture_sha256: &str,
    manifest: &Value,
    response: &Value,
    decision: &Value,
) -> Result<Value> {
    ensure!(
        manifest["generic"] == true
            && manifest["model"] == config.model
            && manifest["protocol"] == "flat-source-card-selection-v2"
            && manifest["generic_gate"] == "substantive-qualified-no-noise-v1"
            && manifest["selection_policy_sha256"] == llm::source_card_probe_policy_digest()
            && manifest["fixture_sha256"] == fixture_sha256,
        "diagnostic proof model/protocol/policy/fixture mismatch"
    );
    ensure!(
        response["error"].is_null() && response["model_used"] == true,
        "actual generic model response required"
    );
    let selection: Value = serde_json::from_str(
        response["response"]
            .as_str()
            .context("generic response missing")?,
    )?;
    ensure!(
        decision["decision"]
            == "Permit one original-frozen real-day diagnostic after larger-model boilerplate-only generic failure."
            && decision["observed_generic_result"]["model"] == config.model
            && decision["observed_generic_result"]["selected"] == selection["selected"]
            && decision["observed_generic_result"]["elapsed_ms"] == response["elapsed_ms"],
        "diagnostic decision does not match observed generic response"
    );
    let events = generic_probe_events(original_events);
    let args = llm::SuggestMarkdownSummaryArgs {
        mode: "daily-consolidation".into(),
        task: None,
        vault_context: without_knowledge(),
    };
    let ledger = llm::prepare_source_based_ledger(&events).map_err(anyhow::Error::msg)?;
    let expected = llm::source_card_probe_requests(config, &args, &events, &ledger)
        .map_err(anyhow::Error::msg)?;
    ensure!(
        manifest["requests"]
            .as_array()
            .is_some_and(|cases| cases.len() == 1)
            && manifest["requests"][0]
                .as_array()
                .is_some_and(|groups| groups.len() == 1)
            && expected.as_array().is_some_and(|groups| groups.len() == 1)
            && manifest["requests"][0][0]["request"] == expected[0]["request"],
        "diagnostic generic request differs from unchanged policy/sample"
    );
    let id = expected[0]["group_id"]
        .as_str()
        .context("generic group missing")?
        .to_owned();
    let draft = llm::validate_source_based_flat_selection(
        args.clone(),
        &events,
        &ledger,
        &std::collections::BTreeMap::from([(id, selection.clone())]),
    )
    .map_err(anyhow::Error::msg)?;
    let content = llm::daily_revision_content(draft, Vec::new(), &args);
    validate_candidate_for_save(&content, &events, None)?;
    let highlights = content
        .workstreams
        .iter()
        .flat_map(|work| {
            [
                &work.outcome,
                &work.decision,
                &work.trade_off,
                &work.validation,
                &work.blocker,
                &work.follow_up,
            ]
            .into_iter()
            .flatten()
        })
        .map(|fact| fact.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    validate_generic_probe_positives(&highlights)?;
    ensure!(
        validate_generic_probe_highlights(&highlights).is_err(),
        "diagnostic exception requires strict noise failure"
    );
    Ok(
        json!({"diagnostic_only":true,"strict_generic_gate":"failed","substantive_positives":"passed",
        "manifest_sha256":value_digest(manifest)?,"response_sha256":value_digest(response)?,"decision_sha256":value_digest(decision)?,
        "selected":selection["selected"],"model":config.model,"selection_policy_sha256":llm::source_card_probe_policy_digest()}),
    )
}

#[test]
fn generic_probe_gate_requires_qualifications_and_rejects_admin_and_count_noise() -> Result<()> {
    let accepted = "Implemented duplicate callback suppression. Expired signing key is a probable cause; fresh login remains unverified. Fresh login and live acceptance remain pending.";
    validate_generic_probe_highlights(accepted)?;
    for required in [
        "Implemented duplicate callback suppression",
        "probable cause",
        "unverified",
        "pending",
    ] {
        ensure!(validate_generic_probe_highlights(&accepted.replace(required, "")).is_err());
    }
    for noise in ["Completed investigation.", "29 checks passed"] {
        validate_generic_probe_positives(&format!("{accepted} {noise}"))?;
        ensure!(validate_generic_probe_highlights(&format!("{accepted} {noise}")).is_err());
    }
    Ok(())
}

#[test]
#[ignore = "requires private frozen failed generic response; validates only, no inference"]
fn audit_failed_generic_diagnostic_proof() -> Result<()> {
    let config = llm::LlmConfig::from_env().context("explicit model required")?;
    let input_bytes = read_bounded(Path::new(&std::env::var("LOG_INBOX_EVALUATION_INPUT")?))?;
    let input: EvaluationInput = serde_json::from_slice(&input_bytes)?;
    let frozen = read_json(Path::new(&std::env::var(
        "LOG_INBOX_EVALUATION_FROZEN_MANIFEST",
    )?))?;
    validate_frozen_cases(&frozen, &input)?;
    ensure!(
        frozen["identity"]["fixture_sha256"] == digest(&input_bytes),
        "frozen fixture changed"
    );
    let manifest = read_json(Path::new(&std::env::var(
        "LOG_INBOX_SELECTION_PROBE_DIAGNOSTIC_MANIFEST",
    )?))?;
    let response = read_json(Path::new(&std::env::var(
        "LOG_INBOX_SELECTION_PROBE_DIAGNOSTIC_RESPONSE",
    )?))?;
    let decision = read_json(Path::new(&std::env::var(
        "LOG_INBOX_SELECTION_PROBE_DIAGNOSTIC_DECISION",
    )?))?;
    let check = |manifest: &Value, response: &Value, decision: &Value| {
        validate_diagnostic_generic_proof(
            &config,
            &input.cases[0].events,
            &digest(&input_bytes),
            manifest,
            response,
            decision,
        )
    };
    let proof = check(&manifest, &response, &decision)?;
    ensure!(proof["strict_generic_gate"] == "failed" && proof["substantive_positives"] == "passed");
    for key in [
        "model",
        "protocol",
        "selection_policy_sha256",
        "fixture_sha256",
    ] {
        let mut changed = manifest.clone();
        changed[key] = json!("tampered");
        ensure!(check(&changed, &response, &decision).is_err());
    }
    let mut altered_request = manifest.clone();
    altered_request["requests"][0][0]["request"]["messages"][1]["content"] =
        json!("different policy");
    ensure!(check(&altered_request, &response, &decision).is_err());
    let mut missing = response.clone();
    missing["response"] = json!("{\"selected\":[0,2,4]}");
    let mut amended_decision = decision.clone();
    amended_decision["observed_generic_result"]["selected"] = json!([0, 2, 4]);
    ensure!(check(&manifest, &missing, &amended_decision).is_err());
    write_new_json(
        &capability_output(&input)?.join("diagnostic-proof.json"),
        &proof,
    )?;
    Ok(())
}

#[cfg(unix)]
fn capability_output(input: &EvaluationInput) -> Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let requested = std::env::var("LOG_INBOX_CAPABILITY_OUTPUT")?;
    let path = Path::new(&requested);
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_dir(),
        "real output directory required"
    );
    let output = fs::canonicalize(path)?;
    ensure!(
        !output.starts_with(fs::canonicalize(&input.workspace_root)?)
            && !output.starts_with(fs::canonicalize(std::env::current_dir()?)?)
            && fs::metadata(&output)?.permissions().mode() & 0o077 == 0,
        "private output outside workspace and checkout required"
    );
    Ok(output)
}

fn capability_window_ids(item: &Value) -> Result<(Vec<String>, Vec<String>)> {
    let ids: Vec<String> = serde_json::from_value(item["card_ids"].clone())?;
    ensure!(
        (2..=24).contains(&ids.len()),
        "bounded capability sample required"
    );
    match std::env::var("LOG_INBOX_CAPABILITY_STAGE")
        .as_deref()
        .unwrap_or("single")
    {
        "single" => Ok((ids, Vec::new())),
        "prefix" => Ok((ids[..ids.len() / 2].to_vec(), Vec::new())),
        "continuation" => Ok((ids[..ids.len() / 2].to_vec(), ids[ids.len() / 2..].to_vec())),
        _ => anyhow::bail!("unknown capability stage"),
    }
}

fn capability_prefix_content(id: &str) -> Result<String> {
    let prefix = std::env::var("LOG_INBOX_CAPABILITY_PREFIX_OUTPUT")?;
    let response = read_json(&Path::new(&prefix).join(format!("{id}-response.json")))?;
    ensure!(
        response["choices"][0]["finish_reason"] == "stop",
        "prefix did not finish normally"
    );
    Ok(response["choices"][0]["message"]["content"]
        .as_str()
        .context("prefix content required")?
        .to_owned())
}

#[tokio::test]
#[ignore = "requires private failed-preparation fixture; performs no model calls"]
async fn export_first_daily_topic_request() -> Result<()> {
    let input: EvaluationInput = serde_json::from_slice(&read_bounded(Path::new(
        &std::env::var("LOG_INBOX_EVALUATION_INPUT")?,
    ))?)?;
    let output = capability_output(&input)?;
    let config = llm::LlmConfig::from_env().context("explicit local model required")?;
    ensure!(
        llm::knowledge_text_stays_local(&config),
        "local model required"
    );
    let case = input.cases.first().context("evaluation case required")?;
    let exported = llm::export_first_daily_topic_request(&config, &case.events)
        .await
        .map_err(anyhow::Error::msg)?;
    write_new_json(&output.join("first-daily-topic-request.json"), &exported)?;
    println!("first daily topic request exported date={}", case.date);
    Ok(())
}

#[tokio::test]
#[ignore = "requires private frozen capability sample"]
async fn export_semantic_capability_requests() -> Result<()> {
    let input: EvaluationInput = serde_json::from_slice(&read_bounded(Path::new(
        &std::env::var("LOG_INBOX_EVALUATION_INPUT")?,
    ))?)?;
    let sample = read_json(Path::new(&std::env::var("LOG_INBOX_CAPABILITY_INPUT")?))?;
    let output = capability_output(&input)?;
    let config = llm::LlmConfig::from_env().context("explicit local model required")?;
    ensure!(
        llm::knowledge_text_stays_local(&config),
        "local model required"
    );
    for item in sample["samples"].as_array().context("samples required")? {
        let id = item["id"].as_str().context("sample ID required")?;
        ensure!(
            id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "invalid sample ID"
        );
        let case = input
            .cases
            .iter()
            .find(|case| item["date"] == case.date)
            .context("unknown sample date")?;
        let (ids, next) = capability_window_ids(item)?;
        let exported = if next.is_empty() {
            llm::export_topic_window_request(&config, &case.events, &ids).await
        } else {
            llm::export_topic_continuation_request(
                &config,
                &case.events,
                &ids,
                &capability_prefix_content(id)?,
                &next,
            )
            .await
        }
        .map_err(anyhow::Error::msg)?;
        write_new_json(&output.join(format!("{id}-request.json")), &exported)?;
        println!(
            "capability request exported sample={id} cards={}",
            ids.len()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires private frozen capability responses"]
async fn validate_semantic_capability_responses() -> Result<()> {
    let input: EvaluationInput = serde_json::from_slice(&read_bounded(Path::new(
        &std::env::var("LOG_INBOX_EVALUATION_INPUT")?,
    ))?)?;
    let sample = read_json(Path::new(&std::env::var("LOG_INBOX_CAPABILITY_INPUT")?))?;
    let output = capability_output(&input)?;
    for item in sample["samples"].as_array().context("samples required")? {
        let id = item["id"].as_str().context("sample ID required")?;
        ensure!(
            id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "invalid sample ID"
        );
        let case = input
            .cases
            .iter()
            .find(|case| item["date"] == case.date)
            .context("unknown sample date")?;
        let (ids, next) = capability_window_ids(item)?;
        let response = read_json(&output.join(format!("{id}-response.json")))?;
        let choice = &response["choices"][0];
        ensure!(
            choice["finish_reason"] == "stop",
            "response did not finish normally"
        );
        let content = choice["message"]["content"]
            .as_str()
            .context("content required")?;
        let result = if next.is_empty() {
            llm::validate_topic_window_response(&case.events, &ids, content).await
        } else {
            llm::validate_topic_continuation_response(
                &case.events,
                &ids,
                &capability_prefix_content(id)?,
                &next,
                content,
            )
            .await
        };
        let validated = match result {
            Ok(topics) => json!({"structurally_valid":true,"proposed":topics}),
            Err(error) => json!({"structurally_valid":false,"error":error}),
        };
        write_new_json(&output.join(format!("{id}-validation.json")), &validated)?;
        println!(
            "capability response sample={id} structurally_valid={}",
            validated["structurally_valid"]
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires private current-contract source ledgers for request inspection"]
async fn inspect_current_selection_requests() -> Result<()> {
    let input: EvaluationInput = serde_json::from_slice(&read_bounded(Path::new(
        &std::env::var("LOG_INBOX_EVALUATION_INPUT")?,
    ))?)?;
    let manifest = read_json(Path::new(&std::env::var(
        "LOG_INBOX_EVALUATION_FROZEN_MANIFEST",
    )?))?;
    validate_frozen_cases(&manifest, &input)?;
    let output = capability_output(&input)?;
    let source_directory = std::env::var("LOG_INBOX_CAPABILITY_SOURCE_LEDGERS")?;
    let config = llm::LlmConfig::from_env().context("explicit local model required")?;
    for (case_index, case) in input.cases.iter().enumerate() {
        let prior = read_json(
            &Path::new(&source_directory).join(format!("{}-source-facts.json", case.date)),
        )?;
        // Current-only inspection: never upgrade a historical interpretation by
        // stamping its contract or inventing the newly required subject labels.
        ensure!(
            prior["status"] == "succeeded",
            "successful source ledger required"
        );
        ensure!(
            prior["source_facts"]["contract"] == llm::DAILY_GENERATION_CONTRACT,
            "current-contract source ledger required; historical comparisons remain frozen artifacts"
        );
        let ledger = serde_json::from_value(prior["source_facts"].clone())?;
        let groups =
            manifest["cases"][case_index]["knowledge"]["snapshot_payload"]["workstream_evidence"]
                .as_object()
                .context("frozen workstream evidence required")?;
        for (group_index, (_, event_ids)) in groups.iter().enumerate() {
            let ids: Vec<String> = serde_json::from_value(event_ids.clone())?;
            let events = case
                .events
                .iter()
                .filter(|event| ids.contains(&event.id))
                .cloned()
                .collect::<Vec<_>>();
            let args = llm::SuggestMarkdownSummaryArgs {
                mode: "daily-consolidation".into(),
                task: None,
                vault_context: without_knowledge(),
            };
            let inspection =
                llm::inspect_composition_request(&config, &args, &events, &case.events, &ledger)
                    .map_err(anyhow::Error::msg)?;
            write_new_json(
                &output.join(format!("{}-group-{group_index}-inspection.json", case.date)),
                &inspection,
            )?;
        }
    }
    Ok(())
}

#[test]
fn artifact_publication_never_overwrites() -> Result<()> {
    let directory =
        std::env::temp_dir().join(format!("log-inbox-evaluation-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&directory)?;
    let path = directory.join("arm.json");
    write_new_json(&path, &json!({"original": true}))?;
    let duplicate = write_new_json(&path, &json!({"original": false}));
    let original = read_json(&path)?;
    fs::remove_dir_all(&directory)?;
    ensure!(
        duplicate.is_err() && original == json!({"original": true}),
        "artifact overwritten"
    );
    Ok(())
}

#[test]
fn shared_source_extraction_is_bound_to_manifest_evidence_and_terminal_state() -> Result<()> {
    let case: EvaluationCase = serde_json::from_value(json!({
        "date": "2026-10-13", "events": [], "snapshot_id": "snapshot",
        "baseline_revision": null
    }))?;
    let artifact = json!({
        "manifest_sha256": "manifest", "date": case.date,
        "events_sha256": digest(&serde_json::to_vec(&case.events)?),
        "status": "succeeded", "source_facts": {"facts": []}
    });
    validate_extraction_artifact(&artifact, "manifest", &case)?;
    for (field, value) in [
        ("manifest_sha256", json!("other")),
        ("date", json!("2026-10-14")),
        ("events_sha256", json!("changed")),
        ("status", json!("running")),
        ("source_facts", Value::Null),
    ] {
        let mut tampered = artifact.clone();
        tampered[field] = value;
        ensure!(validate_extraction_artifact(&tampered, "manifest", &case).is_err());
    }
    let mut failed = artifact;
    failed["status"] = json!("failed");
    ensure!(validate_extraction_artifact(&failed, "manifest", &case).is_err());
    failed["source_facts"] = Value::Null;
    validate_extraction_artifact(&failed, "manifest", &case)?;
    Ok(())
}

#[test]
fn evaluation_rejects_parser_only_content_and_unauthorized_links() -> Result<()> {
    let event = |id: &str| -> Result<StoredLogEvent> {
        Ok(serde_json::from_value(json!({
            "id":id,"received_at":"2026-10-13T12:00:00Z",
            "timestamp":"2026-10-13T12:00:00Z","source":"evaluation",
            "level":"info","message":"Reported work.","metadata":{},
            "fingerprint":null,"truncated":false,"reviewed":false
        }))?)
    };
    let events = vec![event("a")?, event("b")?];
    let mut value = json!({"schema_version":1,"manual_entry_ids":[],
        "workstreams":[{"id":"work","title":"Work","evidence_event_ids":["a","b"],
            "outcome":[{"text":"Reported outcome.","evidence_event_ids":["a"]}]}]});
    let content = serde_json::from_value(value.clone())?;
    ensure!(validate_candidate_for_save(&content, &events, None).is_err());
    value["workstreams"][0]["validation"] = json!([
        {"text":"Reported check.","evidence_event_ids":["b"]}
    ]);
    let content = serde_json::from_value(value.clone())?;
    validate_candidate_for_save(&content, &events, None)?;
    value["workstreams"][0]["canonical_links"] = json!(["[[Product]]"]);
    let content = serde_json::from_value(value)?;
    ensure!(validate_candidate_for_save(&content, &events, None).is_err());
    validate_candidate_for_save(
        &content,
        &events,
        Some(&json!({
            "workstream_links":{"work":["[[Product]]"]},
            "workstream_evidence":{"work":["a","b"]}
        })),
    )?;
    Ok(())
}

/// Recheck earlier immutable experiment outputs using the production save checks.
/// Emits only bounded status/count diagnostics; never calls a provider or reads notes.
#[test]
#[ignore = "requires private frozen evaluation artifacts"]
fn audit_frozen_candidate_persistability() -> Result<()> {
    let input: EvaluationInput = serde_json::from_slice(&read_bounded(Path::new(
        &std::env::var("LOG_INBOX_EVALUATION_INPUT")?,
    ))?)?;
    let manifest = read_json(Path::new(&std::env::var(
        "LOG_INBOX_EVALUATION_FROZEN_MANIFEST",
    )?))?;
    validate_frozen_cases(&manifest, &input)?;
    let directory = fs::canonicalize(std::env::var("LOG_INBOX_EVALUATION_AUDIT_DIR")?)?;
    for (index, case) in input.cases.iter().enumerate() {
        for with_knowledge in [false, true] {
            let arm = if with_knowledge {
                "withKnowledge"
            } else {
                "withoutKnowledge"
            };
            let artifact = read_json(&directory.join(format!("{}-{arm}.json", case.date)))?;
            let content = serde_json::from_value(artifact["daily_revision_content"].clone())?;
            let payload = with_knowledge
                .then_some(&manifest["cases"][index]["knowledge"]["snapshot_payload"]);
            let persistable = validate_candidate_for_save(&content, &case.events, payload).is_ok();
            println!(
                "{}",
                json!({"date":case.date,"with_knowledge":with_knowledge,
                "prior_status":artifact["status"],"persistable":persistable})
            );
        }
    }
    Ok(())
}

#[test]
fn frozen_replay_checks_fixture_evidence_and_knowledge_without_reading_notes() -> Result<()> {
    let fixture = json!({
        "workspace_root": "/does-not-exist/evaluation-vault",
        "collections": [], "mappings": [],
        "cases": [{"date": "2026-10-13", "snapshot_id": "snapshot-original",
            "baseline_revision": {"id": "baseline-original"},
            "events": [{"id": "event-original", "received_at": "2026-10-13T12:00:00Z",
                "timestamp": "2026-10-13T12:00:00Z", "source": "evaluation", "level": "info",
                "message": "fixture evidence", "metadata": {}, "fingerprint": null,
                "truncated": false, "reviewed": false}]}]
    });
    let bytes = serde_json::to_vec(&fixture)?;
    let input: EvaluationInput = serde_json::from_slice(&bytes)?;
    let identity = json!({"fixture_sha256": digest(&bytes), "model": "local-model",
        "request_profile": "max_tokens", "timeout_seconds": 1200, "contract_digest": "new-contract",
        "configuration_digest": "new-local-proxy-port"});
    let knowledge = json!({"vault_context": {"candidate_notes": []},
        "snapshot_payload": {"excerpts": [{"text": "frozen background"}]}});
    let case = &input.cases[0];
    let mut manifest = json!({"identity": identity, "cases": [{
        "date": case.date, "snapshot_id": case.snapshot_id,
        "event_ids": ["event-original"], "events_sha256": digest(&serde_json::to_vec(&case.events)?),
        "baseline_revision": case.baseline_revision, "knowledge_sha256": value_digest(&knowledge)?,
        "knowledge": knowledge}]});
    manifest["identity"]["contract_digest"] = json!("old-contract");
    manifest["identity"]["configuration_digest"] = json!("old-local-proxy-port");
    validate_replay(&manifest, &input, &identity)?;
    for (pointer, replacement) in [
        ("/identity/fixture_sha256", json!("different-fixture")),
        ("/identity/model", json!("different-model")),
        ("/identity/request_profile", json!("different-profile")),
        ("/identity/timeout_seconds", json!(30)),
        ("/cases/0/date", json!("2026-10-14")),
        ("/cases/0/snapshot_id", json!("different-snapshot")),
        ("/cases/0/event_ids/0", json!("different-event")),
        ("/cases/0/events_sha256", json!("different-evidence")),
        ("/cases/0/baseline_revision/id", json!("different-baseline")),
        (
            "/cases/0/knowledge/vault_context/candidate_notes",
            json!(["tampered-note"]),
        ),
        (
            "/cases/0/knowledge/snapshot_payload/excerpts/0/text",
            json!("tampered-background"),
        ),
    ] {
        let mut changed = manifest.clone();
        *changed.pointer_mut(pointer).context("test field")? = replacement;
        ensure!(
            validate_replay(&changed, &input, &identity).is_err(),
            "tampered replay accepted: {pointer}"
        );
    }
    let mut alternate = identity.clone();
    alternate["model"] = json!("alternate-local-model");
    ensure!(
        validate_replay(&manifest, &input, &alternate).is_err(),
        "implicit model change accepted"
    );
    alternate["model_change_from"] = identity["model"].clone();
    validate_replay(&manifest, &input, &alternate)?;
    alternate["model_change_from"] = json!("wrong-baseline");
    ensure!(
        validate_replay(&manifest, &input, &alternate).is_err(),
        "wrong model baseline accepted"
    );
    alternate["model_change_from"] = identity["model"].clone();
    let mut changed = manifest.clone();
    changed["cases"][0]["events_sha256"] = json!("different-evidence");
    ensure!(
        validate_replay(&changed, &input, &alternate).is_err(),
        "model change bypassed evidence check"
    );
    Ok(())
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct LocalSemanticCase {
    local_date: String,
    events: Vec<StoredLogEvent>,
    manual_entries: Vec<LocalOwnerNote>,
    revision_number: u64,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct LocalOwnerNote {
    id: String,
    text: String,
}

fn validate_local_semantic_cases(cases: &[LocalSemanticCase]) -> Result<()> {
    ensure!((20..=31).contains(&cases.len()), "expected 20–31 cases");
    let mut dates = std::collections::BTreeSet::new();
    for case in cases {
        let date = chrono::NaiveDate::parse_from_str(&case.local_date, "%Y-%m-%d")?;
        ensure!(
            date.to_string() == case.local_date && dates.insert(&case.local_date),
            "invalid or duplicate date"
        );
        ensure!(
            (1..=500).contains(&case.events.len()),
            "invalid evidence count"
        );
        let ids = case
            .events
            .iter()
            .map(|event| &event.id)
            .collect::<std::collections::BTreeSet<_>>();
        ensure!(
            ids.len() == case.events.len() && ids.iter().all(|id| !id.is_empty()),
            "duplicate or empty evidence ID"
        );
        ensure!(
            case.revision_number > 0 && case.manual_entries.len() <= 500,
            "invalid revision or notes"
        );
    }
    Ok(())
}

fn validate_local_semantic_endpoint(endpoint: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(endpoint)?;
    ensure!(
        url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && url.path() == "/v1"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && endpoint == url.as_str(),
        "literal loopback /v1 endpoint required"
    );
    Ok(url)
}

/// Opt-in local-only production Semantic pipeline. No Store, Knowledge, or
/// credential configuration is loaded. Owner notes are saved outside inference.
#[tokio::test]
#[ignore = "requires frozen 20–31 day input and explicitly pinned local model"]
async fn evaluate_local_semantic_days() -> Result<()> {
    let required = |key| std::env::var(key).context("missing Pass 5 configuration");
    let input_path = required("LOG_INBOX_PASS5_INPUT")?;
    let output_path = required("LOG_INBOX_PASS5_OUTPUT")?;
    let endpoint = required("LOG_INBOX_PASS5_BASE_URL")?;
    let model = required("LOG_INBOX_PASS5_MODEL")?;
    let model_digest = required("LOG_INBOX_PASS5_MODEL_DIGEST")?;
    let url = validate_local_semantic_endpoint(&endpoint)?;
    ensure!(
        !model.is_empty() && !model.to_ascii_lowercase().contains("cloud") && !model.contains('/'),
        "explicit local model required"
    );
    ensure!(
        model_digest.len() == 64 && model_digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "full model SHA256 required"
    );
    let config = llm::LlmConfig::connection(
        endpoint,
        None,
        model.clone(),
        llm::RequestProfile::MaxTokens,
    );
    let (input_path, output) = local_semantic_paths(
        Path::new(&input_path),
        Path::new(&output_path),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
    )?;
    let bytes = read_bounded(&input_path)?;
    let cases: Vec<LocalSemanticCase> =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid Pass 5 input"))?;
    validate_local_semantic_cases(&cases).map_err(|_| anyhow::anyhow!("invalid Pass 5 cases"))?;
    let identity = json!({"version":1,"input_sha256":digest(&bytes),"model":model,
        "model_digest":model_digest,"endpoint":url.as_str(),"request_profile":"max_tokens",
        "timeout_seconds":config.timeout_seconds(),"pipeline":"production-semantic",
        "code_sha256":digest(concat!(include_str!("llm.rs"), include_str!("evaluation.rs")).as_bytes())});
    let manifest = output.join("manifest.json");
    if manifest.exists() {
        ensure!(
            read_json(&manifest)? == identity,
            "resume manifest mismatch"
        );
    } else {
        write_new_json(&manifest, &identity)?;
    }
    let manifest_digest = value_digest(&identity)?;
    // Query only this same literal loopback origin, without redirects or proxies.
    let client = config
        .client()
        .map_err(|_| anyhow::anyhow!("local client unavailable"))?;
    for case in cases {
        let path = output.join(format!("{}.json", case.local_date));
        if path.exists() {
            let saved = read_json(&path)?;
            validate_local_semantic_artifact(
                &saved,
                &case,
                &manifest_digest,
                config.timeout_seconds(),
            )?;
            continue;
        }
        let tags: Value = client
            .get(url.join("/api/tags")?)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("local model inventory unavailable"))?
            .error_for_status()
            .map_err(|_| anyhow::anyhow!("local model inventory rejected"))?
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("invalid local model inventory"))?;
        let tag = tags["models"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["name"] == model))
            .context("pinned local model missing")?;
        ensure!(
            tag["digest"] == model_digest
                && tag.get("remote_host").is_none_or(Value::is_null)
                && tag.get("remote_model").is_none_or(Value::is_null),
            "model digest or local provenance mismatch"
        );
        let args = llm::SuggestMarkdownSummaryArgs {
            vault_context: without_knowledge(),
            mode: "daily-consolidation".into(),
            task: None,
        };
        let started = Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(config.timeout_seconds()),
            llm::generate_daily_preparation_with_progress(
                Some(&config),
                args.clone(),
                case.events.clone(),
                llm::PreparationMode::Semantic,
                |_, _, _| Ok(()),
            ),
        )
        .await;
        let mut artifact = json!({"manifest_sha256":manifest_digest,"local_date":case.local_date,
            "revision_number":case.revision_number,"manual_entries":case.manual_entries,
            "source_event_count":case.events.len(),"elapsed_ms":started.elapsed().as_millis(),
            "retry_count":null,"retry_count_source":"external-loopback-proxy",
            "status":"failed","error":"semantic_generation_failed","proposal":null,"daily_revision_content":null});
        match result {
            Err(_) => {
                artifact["status"] = json!("timed_out");
                artifact["error"] = json!("deadline_exceeded");
            }
            Ok(Err(error)) => {
                artifact["error"] = json!(
                    llm::daily_model_failure_code(&error)
                        .unwrap_or("generation_or_provider_failure")
                );
            }
            Ok(Ok(proposal)) => {
                if let Some(draft) = proposal.structured_draft.clone() {
                    let mut content = llm::daily_revision_content(draft, Vec::new(), &args);
                    if validate_candidate_for_save(&content, &case.events, None).is_ok() {
                        let cited = content
                            .workstreams
                            .iter()
                            .flat_map(|work| work.evidence_event_ids.iter())
                            .collect::<std::collections::BTreeSet<_>>();
                        artifact["covered_source_count"] = json!(cited.len());
                        artifact["uncovered_source_count"] =
                            json!(case.events.len().saturating_sub(cited.len()));
                        let coverage = llm::recap_coverage(&content, &case.events)
                            .map_err(anyhow::Error::msg)?;
                        artifact["status"] = json!(if coverage["status"] == "partial" {
                            "partial"
                        } else {
                            "succeeded"
                        });
                        artifact["recap_coverage"] = coverage;
                        artifact["error"] = Value::Null;
                        artifact["proposal"] = serde_json::to_value(proposal)?;
                        content.manual_entry_ids = case
                            .manual_entries
                            .iter()
                            .map(|note| note.id.clone())
                            .collect();
                        artifact["daily_revision_content"] = serde_json::to_value(content)?;
                    } else {
                        artifact["error"] = json!("revision_contract_invalid");
                    }
                } else {
                    artifact["error"] = json!("structured_draft_missing");
                }
            }
        }
        write_new_json(&path, &artifact)?;
    }
    Ok(())
}

#[test]
fn local_semantic_endpoint_is_strictly_loopback() {
    assert!(validate_local_semantic_endpoint("http://127.0.0.1:11434/v1").is_ok());
    for endpoint in [
        "http://localhost:11434/v1",
        "https://127.0.0.1:11434/v1",
        "http://127.0.0.1:11434/v1/",
        "http://127.0.0.1:11434/v1?x=y",
        "http://user@127.0.0.1:11434/v1",
        "http://192.168.1.1:11434/v1",
    ] {
        assert!(validate_local_semantic_endpoint(endpoint).is_err());
    }
}

#[tokio::test]
#[ignore = "requires explicitly pinned local model; no private input"]
async fn evaluate_local_settings_compatibility() -> Result<()> {
    let endpoint = std::env::var("LOG_INBOX_PASS5_BASE_URL")?;
    let url = validate_local_semantic_endpoint(&endpoint)?;
    let model = std::env::var("LOG_INBOX_PASS5_MODEL")?;
    let model_digest = std::env::var("LOG_INBOX_PASS5_MODEL_DIGEST")?;
    ensure!(
        !model.is_empty() && !model.to_ascii_lowercase().contains("cloud") && !model.contains('/'),
        "explicit local model required"
    );
    ensure!(
        model_digest.len() == 64 && model_digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "full model SHA256 required"
    );
    for profile in [
        llm::RequestProfile::MaxTokens,
        llm::RequestProfile::MaxCompletionTokens,
    ] {
        let config = llm::LlmConfig::connection(endpoint.clone(), None, model.clone(), profile);
        let tags: Value = config
            .client()
            .map_err(|_| anyhow::anyhow!("local client unavailable"))?
            .get(url.join("/api/tags")?)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("inventory unavailable"))?
            .error_for_status()
            .map_err(|_| anyhow::anyhow!("inventory rejected"))?
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("invalid inventory"))?;
        let tag = tags["models"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["name"] == model))
            .context("pinned model missing")?;
        ensure!(
            tag["digest"] == model_digest
                && tag.get("remote_host").is_none_or(Value::is_null)
                && tag.get("remote_model").is_none_or(Value::is_null),
            "model provenance mismatch"
        );
        let started = Instant::now();
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(config.timeout_seconds()),
            llm::test_compatibility(&config),
        )
        .await;
        let status = match outcome {
            Ok(Ok(())) => "succeeded",
            Ok(Err(_)) => "failed",
            Err(_) => "timed_out",
        };
        println!(
            "local compatibility profile={profile:?} status={status} elapsed_ms={}",
            started.elapsed().as_millis()
        );
        if status == "succeeded" {
            return Ok(());
        }
    }
    anyhow::bail!("local compatibility failed for both profiles")
}

#[test]
fn local_semantic_cases_are_bounded_and_distinct() -> Result<()> {
    let event: StoredLogEvent = serde_json::from_value(json!({
        "id":"synthetic", "received_at":"2026-10-01T12:00:00Z", "timestamp":"2026-10-01T12:00:00Z",
        "source":"synthetic/test", "level":"info", "message":"Synthetic validation completed.",
        "metadata":{}, "fingerprint":null, "truncated":false, "reviewed":false
    }))?;
    let mut cases = (1..=20)
        .map(|day| LocalSemanticCase {
            local_date: format!("2026-10-{day:02}"),
            events: vec![event.clone()],
            manual_entries: vec![LocalOwnerNote {
                id: "owner-note".into(),
                text: "Synthetic owner text".into(),
            }],
            revision_number: 1,
        })
        .collect::<Vec<_>>();
    validate_local_semantic_cases(&cases)?;
    cases[1].local_date = cases[0].local_date.clone();
    assert!(validate_local_semantic_cases(&cases).is_err());
    cases[1].local_date = "2026-10-02".into();
    cases[0].events.push(event);
    assert!(validate_local_semantic_cases(&cases).is_err());
    assert!(validate_local_semantic_cases(&cases[..19]).is_err());
    Ok(())
}

/// Resolve ancestors before creating output, so a symlink into the checkout
/// cannot redirect private artifacts into tracked source.
fn local_semantic_paths(
    input: &Path,
    output: &Path,
    checkout: &Path,
) -> Result<(std::path::PathBuf, std::path::PathBuf)> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let checkout = fs::canonicalize(checkout)?;
    ensure!(
        fs::symlink_metadata(input)?.file_type().is_file(),
        "regular private input required"
    );
    let input = fs::canonicalize(input)?;
    ensure!(
        !input.starts_with(&checkout) && fs::metadata(&input)?.permissions().mode() & 0o077 == 0,
        "private input outside checkout required"
    );
    let output = if output.try_exists()? {
        ensure!(
            fs::symlink_metadata(output)?.file_type().is_dir(),
            "real output directory required"
        );
        fs::canonicalize(output)?
    } else {
        let parent = fs::canonicalize(output.parent().context("output parent required")?)?;
        parent.join(output.file_name().context("output name required")?)
    };
    ensure!(
        !output.starts_with(&checkout) && !input.starts_with(&output),
        "separate private output outside checkout required"
    );
    if !output.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&output)?;
    }
    ensure!(
        fs::symlink_metadata(&output)?.file_type().is_dir()
            && fs::metadata(&output)?.permissions().mode() & 0o077 == 0,
        "private output directory required"
    );
    Ok((input, output))
}

fn validate_local_semantic_artifact(
    saved: &Value,
    case: &LocalSemanticCase,
    manifest: &str,
    timeout_seconds: u64,
) -> Result<()> {
    for key in [
        "manifest_sha256",
        "local_date",
        "revision_number",
        "manual_entries",
        "source_event_count",
        "elapsed_ms",
        "retry_count",
        "retry_count_source",
        "status",
        "error",
        "proposal",
        "daily_revision_content",
    ] {
        ensure!(saved.get(key).is_some(), "incomplete resume artifact");
    }
    ensure!(
        saved["manifest_sha256"] == manifest
            && saved["local_date"] == case.local_date
            && saved["revision_number"] == case.revision_number
            && saved["manual_entries"] == serde_json::to_value(&case.manual_entries)?
            && saved["source_event_count"] == case.events.len()
            && saved["elapsed_ms"]
                .as_u64()
                .is_some_and(|ms| ms <= timeout_seconds.saturating_mul(1000).saturating_add(5000))
            && saved["retry_count"].is_null()
            && saved["retry_count_source"] == "external-loopback-proxy",
        "resume identity or timing mismatch"
    );
    match saved["status"].as_str() {
        Some("succeeded" | "partial") => {
            ensure!(saved["error"].is_null(), "successful artifact has error");
            let draft: llm::StructuredDailyDraft =
                serde_json::from_value(saved["proposal"]["structured_draft"].clone())
                    .map_err(|_| anyhow::anyhow!("invalid resumed structured proposal"))?;
            let content: log_inbox_core::models::DailyRevisionContent =
                serde_json::from_value(saved["daily_revision_content"].clone())
                    .map_err(|_| anyhow::anyhow!("invalid resumed content"))?;
            let args = llm::SuggestMarkdownSummaryArgs {
                vault_context: without_knowledge(),
                mode: "daily-consolidation".into(),
                task: None,
            };
            llm::validate_evaluation_semantic_recap(&draft, &case.events)
                .map_err(|_| anyhow::anyhow!("resumed Semantic recap rejected"))?;
            let generated = llm::daily_revision_content(draft, Vec::new(), &args);
            validate_candidate_for_save(&generated, &case.events, None)
                .map_err(|_| anyhow::anyhow!("resumed content rejected"))?;
            let mut expected = generated;
            expected.manual_entry_ids = case
                .manual_entries
                .iter()
                .map(|note| note.id.clone())
                .collect();
            ensure!(
                serde_json::to_value(&content)? == serde_json::to_value(expected)?,
                "resume proposal/content mismatch"
            );
            let coverage =
                llm::recap_coverage(&content, &case.events).map_err(anyhow::Error::msg)?;
            ensure!(
                saved["recap_coverage"] == coverage,
                "resume recap coverage mismatch"
            );
            ensure!(
                saved["status"]
                    == if coverage["status"] == "partial" {
                        "partial"
                    } else {
                        "succeeded"
                    },
                "resume coverage status mismatch"
            );
            let cited = content
                .workstreams
                .iter()
                .flat_map(|work| work.evidence_event_ids.iter())
                .collect::<std::collections::BTreeSet<_>>();
            ensure!(
                saved["covered_source_count"] == cited.len()
                    && saved["uncovered_source_count"]
                        == case.events.len().saturating_sub(cited.len()),
                "resume coverage mismatch"
            );
            // SummaryProposal is serialize-only; enforce its serialized required fields.
            for key in [
                "target_note",
                "markdown",
                "confidence",
                "provider",
                "link_context_revision",
            ] {
                ensure!(
                    saved["proposal"][key].is_string(),
                    "incomplete resumed proposal"
                );
            }
            for key in [
                "canonical_links",
                "link_candidates",
                "evidence_event_ids",
                "open_questions",
                "supersedes_proposal_ids",
            ] {
                let items = saved["proposal"][key]
                    .as_array()
                    .context("incomplete resumed proposal")?;
                ensure!(
                    items.iter().all(Value::is_string),
                    "invalid resumed proposal list"
                );
            }
            ensure!(
                saved["proposal"]["requires_review"].is_boolean()
                    && saved["proposal"]
                        .get("consolidation_job_id")
                        .is_some_and(|id| id.is_null() || id.is_string()),
                "invalid resumed proposal metadata"
            );
            let ids: Vec<String> =
                serde_json::from_value(saved["proposal"]["evidence_event_ids"].clone())?;
            let available = case
                .events
                .iter()
                .map(|event| &event.id)
                .collect::<std::collections::BTreeSet<_>>();
            ensure!(
                ids.iter().collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                    && ids.iter().all(|id| available.contains(id)),
                "invalid resumed proposal evidence"
            );
        }
        Some(status @ ("failed" | "timed_out")) => {
            let error = saved["error"]
                .as_str()
                .context("resume failure code required")?;
            let allowed = [
                "model_response_invalid",
                "model_output_truncated",
                "model_schema_invalid",
                "model_lifecycle_coverage",
                "model_group_identity",
                "source_evidence_unrepresentable",
                "model_content_invalid",
                "generation_or_provider_failure",
                "revision_contract_invalid",
                "structured_draft_missing",
            ];
            ensure!(
                (status == "timed_out" && error == "deadline_exceeded")
                    || (status == "failed" && allowed.contains(&error)),
                "invalid resume failure code"
            );
            ensure!(
                saved["proposal"].is_null()
                    && saved["daily_revision_content"].is_null()
                    && saved.get("recap_coverage").is_none()
                    && saved.get("covered_source_count").is_none()
                    && saved.get("uncovered_source_count").is_none(),
                "failed artifact contains successful output"
            );
        }
        _ => anyhow::bail!("invalid resume status"),
    }
    Ok(())
}

#[test]
fn local_semantic_resume_rejects_incomplete_or_corrupt_results() -> Result<()> {
    let case = LocalSemanticCase {
        local_date: "2026-10-01".into(),
        events: vec![serde_json::from_value(
            json!({"id":"synthetic", "received_at":"2026-10-01T12:00:00Z", "timestamp":"2026-10-01T12:00:00Z", "source":"synthetic/test", "level":"info", "message":"Synthetic validation completed.", "metadata":{}, "fingerprint":null, "truncated":false, "reviewed":false}),
        )?],
        manual_entries: vec![],
        revision_number: 1,
    };
    let failed = json!({"manifest_sha256":"manifest","local_date":case.local_date,"revision_number":1,
        "manual_entries":[],"source_event_count":1,"elapsed_ms":20,"retry_count":null,
        "retry_count_source":"external-loopback-proxy","status":"failed","error":"model_content_invalid",
        "proposal":null,"daily_revision_content":null});
    validate_local_semantic_artifact(&failed, &case, "manifest", 5)?;
    for key in failed.as_object().unwrap().keys() {
        let mut missing = failed.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(validate_local_semantic_artifact(&missing, &case, "manifest", 5).is_err());
    }
    for (key, value) in [
        ("revision_number", json!(2)),
        ("manual_entries", json!([{"id":"other","text":"synthetic"}])),
        ("elapsed_ms", json!(999999)),
        ("error", json!("provider body")),
        ("status", json!("succeeded")),
        ("proposal", json!({})),
        ("source_event_count", json!(2)),
    ] {
        let mut corrupt = failed.clone();
        corrupt[key] = value;
        assert!(validate_local_semantic_artifact(&corrupt, &case, "manifest", 5).is_err());
    }
    let args = llm::SuggestMarkdownSummaryArgs {
        vault_context: without_knowledge(),
        mode: "daily-consolidation".into(),
        task: None,
    };
    let draft: llm::StructuredDailyDraft = serde_json::from_value(
        json!({"recap":{"summary":{"text":"Synthetic validation completed.","evidence_event_ids":["synthetic"]},"topics":[{"title":"Synthetic validation","done":{"text":"Synthetic validation completed.","evidence_event_ids":["synthetic"]},"pending":null}]},"open_questions":[],"workstreams":[{"id":"synthetic","title":"Synthetic","evidence_event_ids":["synthetic"],"outcome":[{"text":"Synthetic validation completed.","evidence_event_ids":["synthetic"]}],"decision":[],"trade_off":[],"validation":[],"blocker":[],"follow_up":[]}]}),
    )?;
    let content = llm::daily_revision_content(draft.clone(), vec![], &args);
    let mut success = failed.clone();
    success["status"] = json!("succeeded");
    success["error"] = Value::Null;
    success["covered_source_count"] = json!(1);
    success["uncovered_source_count"] = json!(0);
    success["recap_coverage"] =
        llm::recap_coverage(&content, &case.events).map_err(anyhow::Error::msg)?;
    success["daily_revision_content"] = serde_json::to_value(content)?;
    success["proposal"] = json!({"structured_draft":draft,"target_note":"","markdown":"","confidence":"low","provider":"model",
        "link_context_revision":"","canonical_links":[],"link_candidates":[],"evidence_event_ids":[],"open_questions":[],
        "supersedes_proposal_ids":[],"requires_review":true,"consolidation_job_id":null});
    validate_local_semantic_artifact(&success, &case, "manifest", 5)?;
    for recap in [
        Value::Null,
        json!({"summary":{"text":"Synthetic validation completed.","evidence_event_ids":["unknown"]},"topics":[{"title":"Synthetic validation","done":{"text":"Synthetic validation completed.","evidence_event_ids":["synthetic"]},"pending":null}]}),
        json!({"summary":{"text":"","evidence_event_ids":["synthetic"]},"topics":[]}),
    ] {
        let mut corrupt = success.clone();
        corrupt["proposal"]["structured_draft"]["recap"] = recap.clone();
        corrupt["daily_revision_content"]["recap"] = recap;
        assert!(validate_local_semantic_artifact(&corrupt, &case, "manifest", 5).is_err());
    }
    let mut missing = success.clone();
    missing["proposal"]["structured_draft"]
        .as_object_mut()
        .unwrap()
        .remove("recap");
    missing["daily_revision_content"]
        .as_object_mut()
        .unwrap()
        .remove("recap");
    assert!(validate_local_semantic_artifact(&missing, &case, "manifest", 5).is_err());

    for (pointer, value) in [
        ("/covered_source_count", json!(2)),
        ("/recap_coverage/required_report_count", json!(2)),
        ("/recap_coverage/missed_report_ids", json!(["synthetic"])),
        ("/recap_coverage/status", json!("partial")),
        ("/status", json!("partial")),
        ("/daily_revision_content/manual_entry_ids", json!(["other"])),
        (
            "/proposal/structured_draft/open_questions",
            json!(["changed"]),
        ),
        ("/proposal/evidence_event_ids", json!(["unknown"])),
    ] {
        let mut corrupt = success.clone();
        *corrupt.pointer_mut(pointer).unwrap() = value;
        assert!(validate_local_semantic_artifact(&corrupt, &case, "manifest", 5).is_err());
    }
    Ok(())
}

#[test]
fn recap_coverage_distinguishes_retained_reports_from_citations() -> Result<()> {
    let events = ["one", "two"].into_iter().map(|id| serde_json::from_value(json!({
        "id":id,"received_at":"2026-10-01T12:00:00Z","timestamp":"2026-10-01T12:00:00Z",
        "source":"synthetic/test","level":"info","message":"Implemented synthetic behavior.",
        "metadata":{"task_id":id,"outcome":"Implemented synthetic behavior."},
        "fingerprint":null,"truncated":false,"reviewed":false
    }))).collect::<std::result::Result<Vec<StoredLogEvent>, _>>()?;
    let fact = json!({"text":"Implemented synthetic behavior.","evidence_event_ids":["one"]});
    let workstreams = ["one", "two"]
        .into_iter()
        .map(|id| {
            json!({
                "id":id,"title":id,"evidence_event_ids":[id],"canonical_links":[],
                "outcome":[{"text":"Implemented synthetic behavior.","evidence_event_ids":[id]}]
            })
        })
        .collect::<Vec<_>>();
    let mut content = serde_json::from_value(json!({"schema_version":1,"workstreams":workstreams,
        "recap":{"summary":fact,"topics":[{"title":"Synthetic","done":fact,"pending":null}]}
    }))?;
    let partial = llm::recap_coverage(&content, &events).map_err(anyhow::Error::msg)?;
    assert_eq!(partial["status"], "partial");
    assert_eq!(partial["required_report_ids"], json!(["one", "two"]));
    assert_eq!(partial["cited_required_report_ids"], json!(["one"]));
    assert_eq!(partial["missed_report_ids"], json!(["two"]));
    assert_eq!(partial["retained_workstream_report_count"], 2);
    content
        .recap
        .as_mut()
        .unwrap()
        .summary
        .evidence_event_ids
        .push("two".into());
    let complete = llm::recap_coverage(&content, &events).map_err(anyhow::Error::msg)?;
    assert_eq!(complete["status"], "complete");
    assert_eq!(complete["missed_report_ids"], json!([]));
    assert_eq!(complete["cited_required_report_count"], 2);
    Ok(())
}

#[test]
fn local_semantic_paths_reject_checkout_and_symlink_ancestors() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = std::env::temp_dir().join(format!("li-path-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root)?;
    let result = (|| -> Result<()> {
        let checkout = root.join("checkout");
        fs::create_dir(&checkout)?;
        let private = root.join("private");
        fs::create_dir(&private)?;
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700))?;
        let input = private.join("input.json");
        fs::write(&input, b"[]")?;
        fs::set_permissions(&input, fs::Permissions::from_mode(0o600))?;
        let output = private.join("output");
        local_semantic_paths(&input, &output, &checkout)?;
        let alias = root.join("alias");
        symlink(&checkout, &alias)?;
        assert!(local_semantic_paths(&input, &alias.join("new-output"), &checkout).is_err());
        assert!(!checkout.join("new-output").exists());
        let tracked = checkout.join("input.json");
        fs::write(&tracked, b"[]")?;
        fs::set_permissions(&tracked, fs::Permissions::from_mode(0o600))?;
        assert!(local_semantic_paths(&alias.join("input.json"), &output, &checkout).is_err());
        fs::set_permissions(&input, fs::Permissions::from_mode(0o644))?;
        assert!(local_semantic_paths(&input, &output, &checkout).is_err());
        Ok(())
    })();
    let _ = fs::remove_dir_all(&root);
    result
}
