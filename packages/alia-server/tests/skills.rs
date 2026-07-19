mod support;

use alia_server::providers::SkillInfo;
use alia_server::providers::skills::builtin::{
    BuiltinSkills, LoadedSkill, builtin_skill_preferred_tools, builtin_skill_seeds,
};
use alia_server::providers::skills::markdown::parse_skill_file;
#[cfg(feature = "llm-openai")]
use alia_server::{
    api,
    config::ServerConfig,
    entity::{registry_artifact, registry_dependency, skill, skill_preferred_tool, tool, user},
    event::EventBus,
    module::ServerBuilder,
    providers::PluginSkillDefinition,
    state::AppState,
};
#[cfg(feature = "llm-openai")]
use anyhow::Context;
#[cfg(feature = "llm-openai")]
use chrono::Utc;
#[cfg(feature = "llm-openai")]
use futures::FutureExt;
#[cfg(feature = "llm-openai")]
use reqwest::{Client, Method, Response, StatusCode};
#[cfg(feature = "llm-openai")]
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};
#[cfg(feature = "llm-openai")]
use serde_json::{Value, json};
#[cfg(feature = "llm-openai")]
use std::{
    future::Future,
    panic::{AssertUnwindSafe, resume_unwind},
    sync::Arc,
};
#[cfg(feature = "llm-openai")]
use support::postgres::with_isolated_postgres;
#[cfg(feature = "llm-openai")]
use tokio_util::sync::CancellationToken;
#[cfg(feature = "llm-openai")]
use uuid::Uuid;

// ── builtin seeds ──────────────────────────────────────────────────────

#[test]
fn test_seed_data() {
    let seeds = builtin_skill_seeds();
    assert_eq!(seeds.len(), 7);

    let names: Vec<String> = seeds.iter().map(|s| s.name.clone().unwrap()).collect();
    assert!(!names.contains(&"smart_light_control".to_string()));
    assert!(!names.contains(&"smart_ac_control".to_string()));
    assert!(!names.contains(&"smart_appliance".to_string()));
    assert!(names.contains(&"timer_alarm".to_string()));
    assert!(names.contains(&"weather_query".to_string()));
    assert!(names.contains(&"device_status".to_string()));
    assert!(names.contains(&"home_assistant_lights".to_string()));
    assert!(names.contains(&"embedded_volume_control".to_string()));
    assert!(names.contains(&"memory_query".to_string()));
    assert!(names.contains(&"rule_management".to_string()));
}

#[test]
fn test_seed_data_uses_skill_preferred_tools() {
    let bindings = builtin_skill_preferred_tools();
    assert_eq!(bindings.len(), 7);
    assert!(bindings.iter().any(|(skill, tools)| {
        *skill == "device_status" && tools == &["sensor_read", "sensor_list"]
    }));
    assert!(bindings.iter().any(|(skill, tools)| {
        *skill == "embedded_volume_control" && tools == &["embedded_volume_control"]
    }));
    assert!(bindings.iter().any(|(skill, tools)| {
        *skill == "home_assistant_lights"
            && tools == &["home_assistant_list_lights", "home_assistant_light_control"]
    }));
    assert!(
        !bindings
            .iter()
            .any(|(_, tools)| tools.contains(&"device_control"))
    );
}

#[test]
fn home_assistant_light_skill_matches_list_and_control_intents() {
    let seed = builtin_skill_seeds()
        .into_iter()
        .find(|seed| seed.name.clone().unwrap() == "home_assistant_lights")
        .expect("home assistant light skill seed");
    let keywords = seed
        .intent_patterns
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    let skill = LoadedSkill {
        info: SkillInfo {
            name: "home_assistant_lights".into(),
            display_name: "Home Assistant Lights".into(),
            description: "List or control Home Assistant lights".into(),
            category: "device".into(),
        },
        keywords,
        preferred_tools: vec![
            "home_assistant_list_lights".to_string(),
            "home_assistant_light_control".to_string(),
        ],
        prompt_template: None,
        cacheable: false,
        priority: 10,
    };

    assert!(
        BuiltinSkills::calculate_match_score("能看到我home assistant里的灯吗？", &skill) > 0.3,
        "should confidently match Home Assistant light lookup intent"
    );
    assert!(
        BuiltinSkills::calculate_match_score("那帮我把这盏灯打开", &skill) > 0.3,
        "should confidently match contextual light control intent"
    );
    assert!(
        BuiltinSkills::calculate_match_score("开灯", &skill) > 0.0,
        "short light commands should at least score as a light intent"
    );
}

#[test]
fn embedded_volume_skill_matches_simplified_and_traditional_mic_volume() {
    let seed = builtin_skill_seeds()
        .into_iter()
        .find(|seed| seed.name.clone().unwrap() == "embedded_volume_control")
        .expect("embedded volume skill seed");
    let keywords = seed
        .intent_patterns
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    let skill = LoadedSkill {
        info: SkillInfo {
            name: "embedded_volume_control".into(),
            display_name: "Embedded Volume".into(),
            description: "Adjust embedded audio volume".into(),
            category: "device".into(),
        },
        keywords,
        preferred_tools: vec!["embedded_volume_control".to_string()],
        prompt_template: None,
        cacheable: false,
        priority: 9,
    };

    assert!(
        BuiltinSkills::calculate_match_score("把麦克风的声音调整到5", &skill) > 0.0,
        "should match simplified Chinese mic volume intent"
    );
    assert!(
        BuiltinSkills::calculate_match_score("把麥克風的聲音調整到5", &skill) > 0.0,
        "should match traditional Chinese mic volume intent"
    );
    assert!(
        BuiltinSkills::calculate_match_score("把麦克風的聲音調整到5", &skill) > 0.0,
        "should match mixed simplified/traditional mic volume intent"
    );
}

#[test]
fn test_match_scoring() {
    let skill = LoadedSkill {
        info: SkillInfo {
            name: "test".into(),
            display_name: "Test".into(),
            description: "Test skill".into(),
            category: "test".into(),
        },
        keywords: vec!["timer".into(), "set timer".into(), "reminder".into()],
        preferred_tools: vec!["schedule_task".to_string()],
        prompt_template: None,
        cacheable: false,
        priority: 0,
    };

    let score = BuiltinSkills::calculate_match_score("please set a timer", &skill);
    assert!(score > 0.0, "should match timer intent");

    let score = BuiltinSkills::calculate_match_score("I feel good today", &skill);
    assert_eq!(score, 0.0, "should not match irrelevant text");
}

#[test]
fn skill_match_scoring_rewards_trigger_quality_without_pattern_count_penalty() {
    let mut many_patterns = (0..64)
        .map(|index| format!("unrelated trigger {index}"))
        .collect::<Vec<_>>();
    many_patterns.push("specific needle".to_string());
    let single_match = LoadedSkill {
        info: SkillInfo {
            name: "single_match".into(),
            display_name: "Single Match".into(),
            description: String::new(),
            category: "test".into(),
        },
        keywords: many_patterns,
        preferred_tools: vec![],
        prompt_template: None,
        cacheable: false,
        priority: 0,
    };
    assert!(
        BuiltinSkills::calculate_match_score("please use the specific needle", &single_match) > 0.3,
        "one valid trigger must clear the match threshold even in a rich pattern catalog"
    );

    let short_match = LoadedSkill {
        info: SkillInfo {
            name: "short_match".into(),
            display_name: "Short Match".into(),
            description: String::new(),
            category: "test".into(),
        },
        keywords: vec!["weather".into()],
        preferred_tools: vec![],
        prompt_template: None,
        cacheable: false,
        priority: 0,
    };
    let rich_match = LoadedSkill {
        info: SkillInfo {
            name: "rich_match".into(),
            display_name: "Rich Match".into(),
            description: String::new(),
            category: "test".into(),
        },
        keywords: vec!["weather".into(), "weather tomorrow".into()],
        preferred_tools: vec![],
        prompt_template: None,
        cacheable: false,
        priority: 0,
    };
    let intent = "what is the weather tomorrow";
    assert!(
        BuiltinSkills::calculate_match_score(intent, &rich_match)
            > BuiltinSkills::calculate_match_score(intent, &short_match),
        "a longer, multi-trigger match should outrank a single short trigger"
    );
}

#[test]
fn builtin_skills_do_not_publish_overbroad_standalone_triggers() {
    let forbidden = ["打开", "关闭", "查看", "当"];
    for seed in builtin_skill_seeds() {
        let name = seed.name.as_ref();
        let patterns = seed
            .intent_patterns
            .as_ref()
            .as_array()
            .expect("builtin intent patterns should be an array");
        for pattern in patterns {
            let pattern = pattern
                .as_str()
                .expect("builtin intent pattern should be a string")
                .trim();
            assert!(
                !forbidden.contains(&pattern),
                "builtin skill {name} still exposes overbroad trigger {pattern:?}"
            );
        }
    }
}

#[cfg(feature = "llm-openai")]
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_skill_mutations_refresh_catalog_and_registry_without_restart() {
    with_isolated_postgres(|db| async move {
        with_skills_http_server(db, |server| async move {
            let suffix = Uuid::new_v4().simple().to_string();
            let skill_name = format!("api_catalog_test_{suffix}");
            let create_intent = format!("catalog create {suffix}");
            let update_intent = format!("catalog update {suffix}");
            let update_secondary_intent = format!("{update_intent} secondary");
            let initial_revision = server
                .state
                .modules
                .skills
                .match_and_resolve(&format!("no dynamic skill {suffix}"))
                .await
                .expect("initial skill routing snapshot should load")
                .catalog_revision;
            assert_ne!(
                initial_revision, 0,
                "initial catalog revision must be non-zero"
            );

            let created = expect_json(
                server
                    .request(
                        Method::POST,
                        "/api/v1/skills",
                        Some(json!({
                            "name": skill_name,
                            "display_name": "API Catalog Test",
                            "description": "created by integration test",
                            "category": "test",
                            "intent_patterns": [
                                format!("  {create_intent}  "),
                                create_intent.to_ascii_uppercase()
                            ],
                            "preferred_tools": ["get_current_time"],
                            "prompt_template": "created prompt",
                            "cacheable": false,
                            "enabled": true,
                            "priority": 100
                        })),
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_active_mutation(&created);
            assert_eq!(created["skill"]["name"], skill_name);
            assert_eq!(created["skill"]["intent_patterns"], json!([create_intent]));
            assert_eq!(
                created["skill"]["preferred_tools"],
                json!(["get_current_time"])
            );
            let created_skill_id = Uuid::parse_str(
                created["skill"]["id"]
                    .as_str()
                    .expect("created skill response should contain an id"),
            )
            .unwrap();
            let create_revision = assert_skill_resolution(
                &server.state,
                &format!("please {create_intent} now"),
                &skill_name,
                "created prompt",
                &["get_current_time"],
            )
            .await;
            assert!(create_revision > initial_revision);
            assert_registry_state(
                &server.state.db,
                &skill_name,
                true,
                Some("get_current_time"),
            )
            .await;
            assert_skill_intent_patterns(&server.state.db, &skill_name, &[&create_intent]).await;

            let updated = expect_json(
                server
                    .request(
                        Method::PUT,
                        &format!("/api/v1/skills/{skill_name}"),
                        Some(json!({
                            "intent_patterns": [
                                format!("  {update_intent}  "),
                                update_intent.to_ascii_uppercase(),
                                update_secondary_intent
                            ],
                            "preferred_tools": ["calculate"],
                            "prompt_template": "updated prompt"
                        })),
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_active_mutation(&updated);
            assert_eq!(updated["skill"]["prompt_template"], "updated prompt");
            assert_eq!(updated["skill"]["preferred_tools"], json!(["calculate"]));
            assert_eq!(
                updated["skill"]["intent_patterns"],
                json!([update_intent, update_secondary_intent])
            );
            let update_no_match_revision = assert_no_skill_match(
                &server.state,
                &format!("please {create_intent} now"),
                &skill_name,
            )
            .await;
            let update_revision = assert_skill_resolution(
                &server.state,
                &format!("please {update_intent} now"),
                &skill_name,
                "updated prompt",
                &["calculate"],
            )
            .await;
            assert_eq!(update_no_match_revision, update_revision);
            assert!(update_revision > create_revision);
            assert_registry_state(&server.state.db, &skill_name, true, Some("calculate")).await;
            assert_skill_intent_patterns(
                &server.state.db,
                &skill_name,
                &[&update_intent, &update_secondary_intent],
            )
            .await;

            let disabled = expect_json(
                server
                    .request(
                        Method::PUT,
                        &format!("/api/v1/skills/{skill_name}"),
                        Some(json!({"enabled": false})),
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_active_mutation(&disabled);
            assert_eq!(disabled["skill"]["enabled"], false);
            let disabled_revision = assert_no_skill_match(
                &server.state,
                &format!("please {update_intent} now"),
                &skill_name,
            )
            .await;
            assert!(disabled_revision > update_revision);
            assert_skill_not_listed(&server.state, &skill_name).await;
            assert_registry_state(&server.state.db, &skill_name, false, Some("calculate")).await;

            let reenabled = expect_json(
                server
                    .request(
                        Method::PUT,
                        &format!("/api/v1/skills/{skill_name}"),
                        Some(json!({"enabled": true})),
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_active_mutation(&reenabled);
            let reenabled_revision = assert_skill_resolution(
                &server.state,
                &format!("please {update_intent} now"),
                &skill_name,
                "updated prompt",
                &["calculate"],
            )
            .await;
            assert!(reenabled_revision > disabled_revision);

            let deleted = expect_json(
                server
                    .request(
                        Method::DELETE,
                        &format!("/api/v1/skills/{skill_name}"),
                        None,
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(deleted["persisted"], true);
            assert_eq!(deleted["catalog_status"], "active");
            assert_eq!(deleted["success"], true);
            let deleted_revision = assert_no_skill_match(
                &server.state,
                &format!("please {update_intent} now"),
                &skill_name,
            )
            .await;
            assert!(deleted_revision > reenabled_revision);
            assert_skill_not_listed(&server.state, &skill_name).await;
            assert_deleted_registry_state(&server.state.db, &skill_name, Some(created_skill_id))
                .await;

            let tie_intent = format!("priority tie {suffix}");
            let low_priority_name = format!("priority_low_{suffix}");
            let high_priority_name = format!("priority_high_{suffix}");
            for (name, priority) in [(&low_priority_name, 1), (&high_priority_name, 20)] {
                let response = expect_json(
                    server
                        .request(
                            Method::POST,
                            "/api/v1/skills",
                            Some(json!({
                                "name": name,
                                "display_name": name,
                                "description": null,
                                "category": "test",
                                "intent_patterns": [tie_intent],
                                "preferred_tools": [],
                                "prompt_template": null,
                                "cacheable": false,
                                "enabled": true,
                                "priority": priority
                            })),
                        )
                        .await,
                    StatusCode::OK,
                )
                .await;
                assert_active_mutation(&response);
            }
            let priority_match = server
                .state
                .modules
                .skills
                .match_skill(&format!("please handle {tie_intent}"))
                .await
                .unwrap()
                .expect("equal-confidence skills should match");
            assert_eq!(priority_match.name, high_priority_name);
            for name in [&low_priority_name, &high_priority_name] {
                let response = expect_json(
                    server
                        .request(Method::DELETE, &format!("/api/v1/skills/{name}"), None)
                        .await,
                    StatusCode::OK,
                )
                .await;
                assert_eq!(response["catalog_status"], "active");
            }

            let plugin_name = format!("skills_test_plugin_{suffix}");
            let plugin_skill_name = format!("plugin_skill_{suffix}");
            let plugin_intent = format!("plugin intent {suffix}");
            server
                .state
                .modules
                .skills
                .register_plugin_skill(
                    &plugin_name,
                    PluginSkillDefinition {
                        name: plugin_skill_name.clone(),
                        display_name: "Plugin Skill".to_string(),
                        description: None,
                        category: "test".to_string(),
                        intent_patterns: vec![
                            format!("  {plugin_intent}  "),
                            plugin_intent.to_ascii_uppercase(),
                        ],
                        preferred_tools: vec!["get_current_time".to_string()],
                        prompt_template: Some("plugin prompt".to_string()),
                        cacheable: false,
                        priority: 100,
                    },
                )
                .await
                .expect("valid plugin skill should register");
            assert_skill_intent_patterns(&server.state.db, &plugin_skill_name, &[&plugin_intent])
                .await;
            assert_skill_resolution(
                &server.state,
                &format!("please {plugin_intent}"),
                &plugin_skill_name,
                "plugin prompt",
                &["get_current_time"],
            )
            .await;
            assert_eq!(
                server
                    .state
                    .modules
                    .skills
                    .unregister_plugin_skills(&plugin_name)
                    .await
                    .expect("plugin skills should unregister"),
                1
            );
            assert_deleted_registry_state(&server.state.db, &plugin_skill_name, None).await;
        })
        .await;
    })
    .await;
}

#[cfg(feature = "llm-openai")]
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_skill_member_cannot_create_update_or_delete_skills() {
    with_isolated_postgres(|db| async move {
        with_skills_http_server(db, |server| async move {
            const PROTECTED_SKILL: &str = "weather_query";

            let suffix = Uuid::new_v4().simple().to_string();
            let attempted_name = format!("member_forbidden_{suffix}");
            let protected_before = skill::Entity::find()
                .filter(skill::Column::Name.eq(PROTECTED_SKILL))
                .one(&server.state.db)
                .await
                .unwrap()
                .expect("protected builtin skill should exist");
            let initial_revision = current_catalog_revision(&server.state).await;

            let listed = expect_json(
                server
                    .request_as_member(Method::GET, "/api/v1/skills", None)
                    .await,
                StatusCode::OK,
            )
            .await;
            assert!(listed.is_array());

            let fetched = expect_json(
                server
                    .request_as_member(
                        Method::GET,
                        &format!("/api/v1/skills/{PROTECTED_SKILL}"),
                        None,
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(fetched["name"], PROTECTED_SKILL);

            let matched = expect_json(
                server
                    .request_as_member(
                        Method::POST,
                        "/api/v1/skills/match",
                        Some(json!({"intent": "weather forecast"})),
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert!(matched["matched"].is_boolean());

            let forbidden_create = expect_json(
                server
                    .request_as_member(
                        Method::POST,
                        "/api/v1/skills",
                        Some(json!({
                            "name": attempted_name,
                            "display_name": "Member Must Not Create",
                            "description": null,
                            "category": "test",
                            "intent_patterns": [format!("member create {suffix}")],
                            "preferred_tools": [],
                            "prompt_template": null,
                            "cacheable": false,
                            "enabled": true,
                            "priority": 100
                        })),
                    )
                    .await,
                StatusCode::FORBIDDEN,
            )
            .await;
            assert_eq!(forbidden_create["error"]["code"], "AUTH_FORBIDDEN");
            assert_deleted_registry_state(&server.state.db, &attempted_name, None).await;
            assert_eq!(
                current_catalog_revision(&server.state).await,
                initial_revision
            );

            let forbidden_update = expect_json(
                server
                    .request_as_member(
                        Method::PUT,
                        &format!("/api/v1/skills/{PROTECTED_SKILL}"),
                        Some(json!({
                            "display_name": "Member Must Not Update",
                            "intent_patterns": [format!("member update {suffix}")],
                            "preferred_tools": [],
                            "enabled": false
                        })),
                    )
                    .await,
                StatusCode::FORBIDDEN,
            )
            .await;
            assert_eq!(forbidden_update["error"]["code"], "AUTH_FORBIDDEN");
            let protected_after_update = skill::Entity::find()
                .filter(skill::Column::Name.eq(PROTECTED_SKILL))
                .one(&server.state.db)
                .await
                .unwrap()
                .expect("forbidden update must not remove the protected skill");
            assert_eq!(protected_after_update, protected_before);
            assert_eq!(
                current_catalog_revision(&server.state).await,
                initial_revision
            );

            let forbidden_delete = expect_json(
                server
                    .request_as_member(
                        Method::DELETE,
                        &format!("/api/v1/skills/{PROTECTED_SKILL}"),
                        None,
                    )
                    .await,
                StatusCode::FORBIDDEN,
            )
            .await;
            assert_eq!(forbidden_delete["error"]["code"], "AUTH_FORBIDDEN");
            let protected_after_delete = skill::Entity::find()
                .filter(skill::Column::Name.eq(PROTECTED_SKILL))
                .one(&server.state.db)
                .await
                .unwrap()
                .expect("forbidden delete must not remove the protected skill");
            assert_eq!(protected_after_delete, protected_before);
            assert_eq!(
                current_catalog_revision(&server.state).await,
                initial_revision
            );
        })
        .await;
    })
    .await;
}

#[cfg(feature = "llm-openai")]
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_skill_disabled_builtin_remains_disabled_after_module_restart() {
    with_isolated_postgres(|db| async move {
        const SKILL_NAME: &str = "weather_query";

        with_skills_http_server(db.clone(), |server| async move {
            let disabled = expect_json(
                server
                    .request(
                        Method::PUT,
                        &format!("/api/v1/skills/{SKILL_NAME}"),
                        Some(json!({"enabled": false})),
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_active_mutation(&disabled);
            assert_eq!(disabled["skill"]["enabled"], false);
            assert_skill_not_listed(&server.state, SKILL_NAME).await;
        })
        .await;

        // Starting a fresh module registry reruns builtin seeding against the
        // same persisted database, matching a normal server restart.
        with_skills_http_server(db, |server| async move {
            let persisted = expect_json(
                server
                    .request(Method::GET, &format!("/api/v1/skills/{SKILL_NAME}"), None)
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(persisted["enabled"], false);
            assert_skill_not_listed(&server.state, SKILL_NAME).await;
            assert_no_skill_match(&server.state, "天气", SKILL_NAME).await;
        })
        .await;
    })
    .await;
}

#[cfg(feature = "llm-openai")]
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_skill_mutation_failures_roll_back_all_registry_changes() {
    with_isolated_postgres(|db| async move {
        with_skills_http_server(db, |server| async move {
            let suffix = Uuid::new_v4().simple().to_string();
            let rejected_name = format!("api_rejected_test_{suffix}");
            let missing_tool = format!("missing_tool_{suffix}");

            for (index, invalid_patterns) in [json!([]), json!(["   "]), json!(["valid", 7])]
                .into_iter()
                .enumerate()
            {
                let invalid_name = format!("api_invalid_patterns_{index}_{suffix}");
                let response = server
                    .request(
                        Method::POST,
                        "/api/v1/skills",
                        Some(json!({
                            "name": invalid_name,
                            "display_name": "Invalid Patterns",
                            "description": null,
                            "category": "test",
                            "intent_patterns": invalid_patterns,
                            "preferred_tools": [],
                            "prompt_template": null,
                            "cacheable": false,
                            "enabled": true,
                            "priority": 0
                        })),
                    )
                    .await;
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                assert_deleted_registry_state(&server.state.db, &invalid_name, None).await;
            }

            let invalid_plugin_skill = format!("invalid_plugin_skill_{suffix}");
            let plugin_error = server
                .state
                .modules
                .skills
                .register_plugin_skill(
                    &format!("invalid_plugin_{suffix}"),
                    PluginSkillDefinition {
                        name: invalid_plugin_skill.clone(),
                        display_name: "Invalid Plugin Skill".to_string(),
                        description: None,
                        category: "test".to_string(),
                        intent_patterns: vec![],
                        preferred_tools: vec![],
                        prompt_template: None,
                        cacheable: false,
                        priority: 0,
                    },
                )
                .await
                .expect_err("plugin skills with empty intent patterns must be rejected");
            assert!(plugin_error.to_string().contains("intent_patterns"));
            assert_deleted_registry_state(&server.state.db, &invalid_plugin_skill, None).await;

            let rejected_create = server
                .request(
                    Method::POST,
                    "/api/v1/skills",
                    Some(json!({
                        "name": rejected_name,
                        "display_name": "Rejected API Skill",
                        "description": null,
                        "category": "test",
                        "intent_patterns": [format!("rejected create {suffix}")],
                        "preferred_tools": [missing_tool],
                        "prompt_template": "must roll back",
                        "cacheable": false,
                        "enabled": true,
                        "priority": 10
                    })),
                )
                .await;
            assert_eq!(rejected_create.status(), StatusCode::BAD_REQUEST);
            assert_deleted_registry_state(&server.state.db, &rejected_name, None).await;

            let skill_name = format!("api_rollback_test_{suffix}");
            let stable_intent = format!("stable intent {suffix}");
            let created = expect_json(
                server
                    .request(
                        Method::POST,
                        "/api/v1/skills",
                        Some(json!({
                            "name": skill_name,
                            "display_name": "Stable API Skill",
                            "description": "stable description",
                            "category": "test",
                            "intent_patterns": [
                                format!("  {stable_intent}  "),
                                stable_intent.to_ascii_uppercase()
                            ],
                            "preferred_tools": ["get_current_time"],
                            "prompt_template": "stable prompt",
                            "cacheable": false,
                            "enabled": true,
                            "priority": 100
                        })),
                    )
                    .await,
                StatusCode::OK,
            )
            .await;
            assert_active_mutation(&created);
            assert_eq!(created["skill"]["intent_patterns"], json!([stable_intent]));
            let stable_revision = assert_skill_resolution(
                &server.state,
                &format!("please {stable_intent} now"),
                &skill_name,
                "stable prompt",
                &["get_current_time"],
            )
            .await;

            for invalid_patterns in [json!([]), json!(["   "]), json!(["valid", true])] {
                let rejected_update = server
                    .request(
                        Method::PUT,
                        &format!("/api/v1/skills/{skill_name}"),
                        Some(json!({"intent_patterns": invalid_patterns})),
                    )
                    .await;
                assert_eq!(rejected_update.status(), StatusCode::BAD_REQUEST);
            }
            assert_skill_intent_patterns(&server.state.db, &skill_name, &[&stable_intent]).await;

            let rejected_update = server
                .request(
                    Method::PUT,
                    &format!("/api/v1/skills/{skill_name}"),
                    Some(json!({
                        "display_name": "Must Not Persist",
                        "intent_patterns": [format!("rejected update {suffix}")],
                        "preferred_tools": [missing_tool],
                        "prompt_template": "must not persist"
                    })),
                )
                .await;
            assert_eq!(rejected_update.status(), StatusCode::BAD_REQUEST);

            let persisted = skill::Entity::find()
                .filter(skill::Column::Name.eq(&skill_name))
                .one(&server.state.db)
                .await
                .unwrap()
                .expect("original skill should survive rejected update");
            assert_eq!(persisted.display_name, "Stable API Skill");
            assert_eq!(persisted.intent_patterns, json!([stable_intent]));
            assert_eq!(persisted.prompt_template.as_deref(), Some("stable prompt"));
            assert_registry_state(
                &server.state.db,
                &skill_name,
                true,
                Some("get_current_time"),
            )
            .await;
            let revision_after_rejected_update = assert_skill_resolution(
                &server.state,
                &format!("please {stable_intent} now"),
                &skill_name,
                "stable prompt",
                &["get_current_time"],
            )
            .await;
            assert_eq!(revision_after_rejected_update, stable_revision);

            let blocker_name = format!("api_delete_blocker_{suffix}");
            server
                .state
                .artifacts
                .upsert_artifact(
                    &alia_server::registry::ArtifactRef::tool(&blocker_name),
                    "manual",
                )
                .await
                .unwrap();
            server
                .state
                .artifacts
                .replace_dependencies(
                    &alia_server::registry::ArtifactRef::tool(&blocker_name),
                    &[alia_server::registry::ArtifactRef::skill(&skill_name)],
                )
                .await
                .unwrap();

            let rejected_delete = server
                .request(
                    Method::DELETE,
                    &format!("/api/v1/skills/{skill_name}"),
                    None,
                )
                .await;
            assert_eq!(rejected_delete.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_registry_state(
                &server.state.db,
                &skill_name,
                true,
                Some("get_current_time"),
            )
            .await;
            let revision_after_rejected_delete = assert_skill_resolution(
                &server.state,
                &format!("please {stable_intent} now"),
                &skill_name,
                "stable prompt",
                &["get_current_time"],
            )
            .await;
            assert_eq!(revision_after_rejected_delete, stable_revision);
        })
        .await;
    })
    .await;
}

// ── markdown parser ────────────────────────────────────────────────────

#[test]
fn test_parse_skill_file_basic() {
    let content = r#"+++
name = "test_skill"
display_name = "Test Skill"
category = "utility"
intent_patterns = ["test", "demo"]
priority = 5
+++

This is the prompt template.
"#;
    let parsed = parse_skill_file(content).unwrap();
    assert_eq!(parsed.frontmatter.name, "test_skill");
    assert_eq!(parsed.frontmatter.display_name, "Test Skill");
    assert_eq!(parsed.frontmatter.category, "utility");
    assert_eq!(parsed.frontmatter.intent_patterns, vec!["test", "demo"]);
    assert_eq!(parsed.frontmatter.priority, 5);
    assert!(parsed.frontmatter.enabled);
    assert!(!parsed.frontmatter.cacheable);
    assert!(parsed.frontmatter.preferred_tools.is_empty());
    assert_eq!(
        parsed.prompt_template.as_deref(),
        Some("This is the prompt template.")
    );
}

#[test]
fn test_parse_skill_file_with_preferred_tools() {
    let content = r#"+++
name = "weather"
display_name = "Weather Lookup"
category = "information"
intent_patterns = ["weather", "forecast"]
preferred_tools = ["sensor_read", "sensor_list"]
cacheable = true
+++

Check the weather for {location}.
"#;
    let parsed = parse_skill_file(content).unwrap();
    assert_eq!(parsed.frontmatter.name, "weather");
    assert!(parsed.frontmatter.cacheable);
    assert_eq!(
        parsed.frontmatter.preferred_tools,
        vec!["sensor_read", "sensor_list"]
    );
}

#[test]
fn test_parse_skill_file_normalizes_and_deduplicates_intent_patterns() {
    let content = r#"+++
name = "normalized"
display_name = "Normalized"
category = "test"
intent_patterns = ["  Weather Lookup  ", "weather lookup", "WEATHER LOOKUP", "Forecast"]
+++
"#;
    let parsed = parse_skill_file(content).unwrap();
    assert_eq!(
        parsed.frontmatter.intent_patterns,
        vec!["Weather Lookup", "Forecast"]
    );
}

#[test]
fn test_parse_skill_file_rejects_empty_or_blank_intent_patterns() {
    for intent_patterns in ["[]", r#"["   "]"#] {
        let content = format!(
            r#"+++
name = "invalid"
display_name = "Invalid"
category = "test"
intent_patterns = {intent_patterns}
+++
"#
        );
        let error = parse_skill_file(&content)
            .err()
            .expect("empty and blank intent patterns must be rejected")
            .to_string();
        assert!(
            error.contains("intent_patterns"),
            "unexpected error: {error}"
        );
    }
}

#[test]
fn test_parse_skill_file_rejects_legacy_tools_field() {
    let content = r#"+++
name = "weather"
display_name = "Weather Lookup"
category = "information"
intent_patterns = ["weather", "forecast"]
tools = ["sensor_read", "sensor_list"]
+++

Check the weather.
"#;
    let result = parse_skill_file(content);
    assert!(result.is_err(), "legacy tools field should be rejected");
    let err = result.err().unwrap().to_string();
    assert!(
        err.contains("unknown field `tools`"),
        "legacy tools field should be rejected, got: {err}"
    );
}

#[test]
fn test_parse_skill_file_no_body() {
    let content = r#"+++
name = "no_body"
display_name = "No Body"
category = "test"
intent_patterns = ["test"]
+++
"#;
    let parsed = parse_skill_file(content).unwrap();
    assert!(parsed.prompt_template.is_none());
}

#[test]
fn test_parse_skill_file_missing_delimiter() {
    let result = parse_skill_file("no delimiter");
    assert!(result.is_err());
}

#[test]
fn test_parse_skill_file_missing_closing() {
    let result = parse_skill_file("+++\nname = \"x\"\n");
    assert!(result.is_err());
}

#[cfg(feature = "llm-openai")]
#[derive(Clone)]
struct SkillsHttpClient {
    state: AppState,
    client: Client,
    base_url: String,
    bearer_token: String,
    member_bearer_token: String,
}

#[cfg(feature = "llm-openai")]
struct RunningSkillsHttpServer {
    client: SkillsHttpClient,
    http_cancel: CancellationToken,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

#[cfg(feature = "llm-openai")]
async fn with_skills_http_server<F, Fut>(db: DatabaseConnection, test: F)
where
    F: FnOnce(SkillsHttpClient) -> Fut,
    Fut: Future<Output = ()>,
{
    let server = RunningSkillsHttpServer::start(db).await;
    let outcome = AssertUnwindSafe(test(server.client.clone()))
        .catch_unwind()
        .await;
    let shutdown = server.shutdown().await;

    match outcome {
        Ok(()) => shutdown.expect("skills HTTP test server should shut down cleanly"),
        Err(payload) => {
            if let Err(error) = shutdown {
                eprintln!("failed to stop skills HTTP test server after panic: {error:#}");
            }
            resume_unwind(payload);
        }
    }
}

#[cfg(feature = "llm-openai")]
impl RunningSkillsHttpServer {
    async fn start(db: DatabaseConnection) -> Self {
        let config = Arc::new(test_server_config());
        let event_bus = EventBus::new(32);
        let cancel_token = CancellationToken::new();
        let state = ServerBuilder::new(config, db, event_bus, cancel_token)
            .build()
            .await
            .expect("isolated skills API server should build");

        let user_id = Uuid::new_v4();
        let email = format!("skills-test-{user_id}@example.invalid");
        let now = Utc::now();
        user::ActiveModel {
            id: Set(user_id),
            email: Set(email.clone()),
            name: Set("Skills Test Admin".to_string()),
            password_hash: Set("not-used-by-this-test".to_string()),
            role: Set("admin".to_string()),
            status: Set("active".to_string()),
            last_login_at: Set(None),
            created_at: Set(now.into()),
            updated_at: Set(now.into()),
        }
        .insert(&state.db)
        .await
        .expect("test admin should be inserted");
        let bearer_token = state
            .jwt_keys
            .encode(user_id, &email, "Skills Test Admin", "admin", 1)
            .expect("test JWT should encode");

        let member_id = Uuid::new_v4();
        let member_email = format!("skills-test-member-{member_id}@example.invalid");
        user::ActiveModel {
            id: Set(member_id),
            email: Set(member_email.clone()),
            name: Set("Skills Test Member".to_string()),
            password_hash: Set("not-used-by-this-test".to_string()),
            role: Set("user".to_string()),
            status: Set("active".to_string()),
            last_login_at: Set(None),
            created_at: Set(now.into()),
            updated_at: Set(now.into()),
        }
        .insert(&state.db)
        .await
        .expect("test member should be inserted");
        let member_bearer_token = state
            .jwt_keys
            .encode(member_id, &member_email, "Skills Test Member", "user", 1)
            .expect("test member JWT should encode");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("skills HTTP test listener should bind");
        let address = listener.local_addr().unwrap();
        let http_cancel = CancellationToken::new();
        let shutdown = http_cancel.clone();
        let app = api::routes().with_state(state.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move { shutdown.cancelled().await })
                .await
        });

        Self {
            client: SkillsHttpClient {
                state,
                client: Client::new(),
                base_url: format!("http://{address}"),
                bearer_token,
                member_bearer_token,
            },
            http_cancel,
            task,
        }
    }

    async fn shutdown(self) -> anyhow::Result<()> {
        self.http_cancel.cancel();
        self.client.state.cancel_token.cancel();
        self.task.await.context("skills HTTP task panicked")??;
        self.client.state.channels.shutdown().await;
        self.client.state.modules.shutdown().await;
        Ok(())
    }
}

#[cfg(feature = "llm-openai")]
impl SkillsHttpClient {
    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> Response {
        self.request_with_token(&self.bearer_token, method, path, body)
            .await
    }

    async fn request_as_member(&self, method: Method, path: &str, body: Option<Value>) -> Response {
        self.request_with_token(&self.member_bearer_token, method, path, body)
            .await
    }

    async fn request_with_token(
        &self,
        bearer_token: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Response {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base_url))
            .bearer_auth(bearer_token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        request
            .send()
            .await
            .expect("skills API request should send")
    }
}

#[cfg(feature = "llm-openai")]
async fn expect_json(response: Response, expected_status: StatusCode) -> Value {
    let actual_status = response.status();
    let body = response
        .text()
        .await
        .expect("skills API response body should read");
    assert_eq!(
        actual_status, expected_status,
        "unexpected skills API response: {body}"
    );
    serde_json::from_str(&body).expect("skills API response should be JSON")
}

#[cfg(feature = "llm-openai")]
fn assert_active_mutation(response: &Value) {
    assert_eq!(response["persisted"], true);
    assert_eq!(response["catalog_status"], "active");
    assert!(response["skill"].is_object());
}

#[cfg(feature = "llm-openai")]
async fn current_catalog_revision(state: &AppState) -> u64 {
    state
        .modules
        .skills
        .match_and_resolve("skills authorization revision probe")
        .await
        .expect("active catalog routing snapshot should succeed")
        .catalog_revision
}

#[cfg(feature = "llm-openai")]
async fn assert_skill_resolution(
    state: &AppState,
    intent: &str,
    expected_name: &str,
    expected_prompt: &str,
    expected_tools: &[&str],
) -> u64 {
    let snapshot = state
        .modules
        .skills
        .match_and_resolve(intent)
        .await
        .expect("active catalog routing snapshot should succeed");
    let resolved = snapshot
        .matched
        .expect("expected active skill should match and resolve");
    assert_eq!(resolved.matched.name, expected_name);
    assert_eq!(
        resolved.resolution.system_prompt.as_deref(),
        Some(expected_prompt)
    );
    assert_eq!(
        resolved.resolution.preferred_tools,
        expected_tools
            .iter()
            .map(|tool| (*tool).to_string())
            .collect::<Vec<_>>()
    );
    snapshot.catalog_revision
}

#[cfg(feature = "llm-openai")]
async fn assert_no_skill_match(state: &AppState, intent: &str, excluded_name: &str) -> u64 {
    let snapshot = state
        .modules
        .skills
        .match_and_resolve(intent)
        .await
        .expect("active catalog routing snapshot should succeed");
    assert_ne!(
        snapshot
            .matched
            .as_ref()
            .map(|resolved| resolved.matched.name.as_str()),
        Some(excluded_name),
        "disabled, deleted, or superseded skill must not remain active"
    );
    snapshot.catalog_revision
}

#[cfg(feature = "llm-openai")]
async fn assert_skill_not_listed(state: &AppState, excluded_name: &str) {
    let names = state
        .modules
        .skills
        .list_skills()
        .await
        .expect("active catalog should list")
        .into_iter()
        .map(|skill| skill.name)
        .collect::<Vec<_>>();
    assert!(!names.iter().any(|name| name == excluded_name));
}

#[cfg(feature = "llm-openai")]
async fn assert_skill_intent_patterns(
    db: &DatabaseConnection,
    skill_name: &str,
    expected: &[&str],
) {
    let persisted = skill::Entity::find()
        .filter(skill::Column::Name.eq(skill_name))
        .one(db)
        .await
        .unwrap()
        .expect("skill row should exist");
    assert_eq!(persisted.intent_patterns, json!(expected));
}

#[cfg(feature = "llm-openai")]
async fn assert_registry_state(
    db: &DatabaseConnection,
    skill_name: &str,
    enabled: bool,
    expected_tool: Option<&str>,
) {
    let skill = skill::Entity::find()
        .filter(skill::Column::Name.eq(skill_name))
        .one(db)
        .await
        .unwrap()
        .expect("skill row should exist");
    assert_eq!(skill.enabled, enabled);
    assert_eq!(skill.source, "api");

    let artifact = registry_artifact::Entity::find()
        .filter(registry_artifact::Column::ArtifactKind.eq("skill"))
        .filter(registry_artifact::Column::ArtifactName.eq(skill_name))
        .one(db)
        .await
        .unwrap()
        .expect("skill registry artifact should exist");
    assert_eq!(artifact.owner_kind, "api");
    assert_eq!(artifact.owner_name, "api");
    assert_eq!(artifact.source, "api");

    let bindings = skill_preferred_tool::Entity::find()
        .filter(skill_preferred_tool::Column::SkillId.eq(skill.id))
        .all(db)
        .await
        .unwrap();
    let dependencies = registry_dependency::Entity::find()
        .filter(registry_dependency::Column::DependentKind.eq("skill"))
        .filter(registry_dependency::Column::DependentName.eq(skill_name))
        .all(db)
        .await
        .unwrap();

    match expected_tool {
        Some(expected_tool) => {
            assert_eq!(bindings.len(), 1);
            let bound_tool = tool::Entity::find_by_id(bindings[0].tool_id)
                .one(db)
                .await
                .unwrap()
                .expect("preferred tool row should exist");
            assert_eq!(bound_tool.name, expected_tool);
            assert_eq!(dependencies.len(), 1);
            assert_eq!(dependencies[0].dependency_kind, "tool");
            assert_eq!(dependencies[0].dependency_name, expected_tool);
        }
        None => {
            assert!(bindings.is_empty());
            assert!(dependencies.is_empty());
        }
    }
}

#[cfg(feature = "llm-openai")]
async fn assert_deleted_registry_state(
    db: &DatabaseConnection,
    skill_name: &str,
    skill_id: Option<Uuid>,
) {
    let persisted_skill = skill::Entity::find()
        .filter(skill::Column::Name.eq(skill_name))
        .one(db)
        .await
        .unwrap();
    assert!(persisted_skill.is_none());

    let artifact = registry_artifact::Entity::find()
        .filter(registry_artifact::Column::ArtifactKind.eq("skill"))
        .filter(registry_artifact::Column::ArtifactName.eq(skill_name))
        .one(db)
        .await
        .unwrap();
    assert!(artifact.is_none());

    let dependent_edges = registry_dependency::Entity::find()
        .filter(registry_dependency::Column::DependentKind.eq("skill"))
        .filter(registry_dependency::Column::DependentName.eq(skill_name))
        .all(db)
        .await
        .unwrap();
    let dependency_edges = registry_dependency::Entity::find()
        .filter(registry_dependency::Column::DependencyKind.eq("skill"))
        .filter(registry_dependency::Column::DependencyName.eq(skill_name))
        .all(db)
        .await
        .unwrap();
    assert!(dependent_edges.is_empty());
    assert!(dependency_edges.is_empty());

    if let Some(skill_id) = skill_id {
        let bindings = skill_preferred_tool::Entity::find()
            .filter(skill_preferred_tool::Column::SkillId.eq(skill_id))
            .all(db)
            .await
            .unwrap();
        assert!(bindings.is_empty());
    }
}

#[cfg(feature = "llm-openai")]
fn test_server_config() -> ServerConfig {
    let mut config: ServerConfig = toml::from_str(
        r#"
[server]
host = "127.0.0.1"
port = 0
log_level = "error"

[database]
url = "postgres://test.invalid/isolated"
max_connections = 1
min_connections = 0

[auth]
jwt_secret = "test-secret"
server_keypair_path = "server.key"
jwt_expiry_hours = 1
refresh_expiry_days = 1
argon2_memory_kib = 8
argon2_iterations = 1
argon2_parallelism = 1

[modules]
stt = "noop"
tts = "noop"

[llm.roles]
minor = "noop"
major = "noop"
default = "noop"
embedding = "noop"
"#,
    )
    .expect("static skills API test config should deserialize");
    config.config_dir =
        std::env::temp_dir().join(format!("alia-skills-api-test-{}", Uuid::new_v4().simple()));
    config
}
