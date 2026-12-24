use super::*;

#[tokio::test]
async fn p0_02_invalid_binding_after_graph_publication_updates_last_failure() {
    with_fixture(|mut f| async move {
        let (url, probe, job) = deployment::endpoint().await;
        configure(&mut f, &url, &url, false);
        let server = Running::start(&mut f).await;
        let editor = &server.editor;
        let initial = editor.read().await;
        let mut graph = initial["templates"]["native"].clone();
        select_profile(&mut graph, "native");
        let draft = editor.save(&initial, &graph, &initial["layout"]).await;
        let preview = editor.preview(&draft, None).await;
        let published = editor.publish(&preview, None).await;
        assert_eq!(published["version"], 2);
        let current = response(editor.get("/deployment"), 200).await;
        assert_eq!(current["active_version"], 2);
        assert!(current["last_failure"].is_null());
        let mut invalid = current["deployment"].clone();
        invalid["version"] = json!(3);
        invalid["maintenance"] = json!("absent-review-profile");
        invalid["profiles"]["native"]["model"] = json!("unpublished-review-model");
        response(
            editor.put(
                "/deployment",
                &json!({"expected_version":2, "deployment":invalid}),
            ),
            400,
        )
        .await;
        let observed = response(editor.get("/deployment"), 200).await;
        let disk = ServerConfig::load(&f.config.config_path)
            .unwrap()
            .deployment;
        let calls = probe.0.lock().unwrap().len();
        server.stop().await;
        job.abort();
        assert!(disk.publication.is_some());
        assert_eq!(disk.version, 2);
        assert_eq!(observed["active_version"], 2);
        assert_eq!(observed["committed_version"], 2);
        assert!(observed["generation"] == current["generation"]);
        assert_eq!(calls, 0);
        let reason = observed["last_failure"].as_str().expect("missing failure");
        assert!(reason.contains("deployment.maintenance"));
        assert!(!reason.contains("unpublished-review-model"));
        assert!(observed["deployment"] == current["deployment"]);
    })
    .await;
}

#[tokio::test]
async fn p0_04_same_value_retry_after_another_manager_publishes() {
    with_fixture(|mut f| async move {
        let (url, probe, job) = deployment::endpoint().await;
        configure(&mut f, &url, &url, false);
        let server = Running::start(&mut f).await;
        let editor = &server.editor;
        let mut candidate = response(editor.get("/deployment"), 200).await["deployment"].clone();
        candidate["version"] = json!(2);
        candidate["profiles"]["chat"]["model"] = json!("review-v2");
        let retry = json!({"expected_version":1, "deployment":candidate});
        let first = response(editor.put("/deployment", &retry), 200).await;
        let same = response(editor.put("/deployment", &retry), 200).await;
        assert_eq!(first["active_version"], 2);
        assert!(first["generation"] == same["generation"]);
        let v2 = ServerConfig::load(&f.config.config_path).unwrap();
        assert_eq!(v2.deployment.version, 2);
        let writer =
            alia_server::deployment::DeploymentManager::new(&v2, Default::default()).unwrap();
        let mut next = v2.deployment.clone();
        next.version = 3;
        next.profiles.get_mut("chat").unwrap().model = "review-v3".into();
        let winner = writer.publish(2, next).unwrap();
        assert_eq!(winner.active_version, Some(3));
        assert_eq!(winner.committed_version, Some(3));
        let status = editor
            .put("/deployment", &retry)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16();
        let observed = response(editor.get("/deployment"), 200).await;
        let disk = ServerConfig::load(&f.config.config_path)
            .unwrap()
            .deployment;
        let calls = probe.0.lock().unwrap().len();
        server.stop().await;
        job.abort();
        assert_eq!(calls, 0);
        assert_eq!(disk.version, 3);
        assert!(observed["generation"] != first["generation"]);
        assert!(observed["deployment"]["profiles"]["chat"]["model"] == "review-v3");
        assert_eq!(
            (
                status,
                observed["committed_version"].as_u64(),
                observed["active_version"].as_u64()
            ),
            (409, Some(3), Some(3)),
            "durable version 3 must win over an obsolete retry of version 2"
        );
    })
    .await;
}
