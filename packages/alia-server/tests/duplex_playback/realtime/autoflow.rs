//! Distinct HTTP and websocket destinations. An endpoint with the same model
//! revision must not inherit a different endpoint's Live capabilities.
use super::*;
use alia_server::{
    config::LiveConfig,
    deployment::{PartKind, TurnDemand},
};
use tokio::time::Instant;

fn publish(state: &AppState, camera: Option<&Endpoint>, simultaneous: bool) {
    let manager = &state.modules.deployment;
    let mut config = manager.status().unwrap().deployment.unwrap();
    let expected = config.version;
    config.version += 1;
    config.live.as_mut().unwrap().combination = "manual_voice_audio".into();
    let chat = config.profiles.get_mut("chat").unwrap();
    chat.model = "round-a".into();
    chat.combinations = vec!["text".into(), "multimodal".into()];
    config.providers.insert(
        "local".into(),
        serde_json::from_value(json!({
            "type":"gemini","base_url":"http://127.0.0.1:1","credential_env":""
        }))
        .unwrap(),
    );
    config
        .autoflow
        .policies
        .entry("chat".into())
        .or_default()
        .inputs = vec!["device_audio".into()];
    config.autoflow.simultaneous = simultaneous;
    if let Some(camera) = camera {
        config.providers.insert(
            "camera".into(),
            serde_json::from_value(json!({
                "type":"gemini","base_url":camera.url(),"credential_env":""
            }))
            .unwrap(),
        );
        config.autoflow.live = vec![LiveConfig {
            provider: "camera".into(),
            model: peer::MODEL.into(),
            combination: "manual_av_image_text_audio".into(),
            tools: false,
        }];
    }
    manager.publish(expected, config).unwrap();
}

#[tokio::test]
async fn p4_07_autoflow_round_voice_and_live_av_are_distinct() {
    with_live(1,4096,false,|mut rig| async move {
        let c=Endpoint::bind().await;
        publish(&rig.state,Some(&c),false);
        let plan=rig.state.modules.deployment.snapshot().unwrap();
        let round=plan.select_turn(&TurnDemand{parts:vec![PartKind::DeviceAudio],..Default::default()},Instant::now()).unwrap();
        assert_eq!(round.conversation.model,"round-a");
        let av=TurnDemand{parts:vec![PartKind::VideoAudio],..Default::default()};
        let admitted=plan.select_node("live",&av,Instant::now()).unwrap();
        assert_eq!(admitted.live.as_ref().unwrap().provider,"camera");
        assert_eq!(admitted.decision.as_ref().unwrap().excluded["live"],"combination");
        let d=&mut rig.devices[0];
        d.grant(true,true).await;
        d.action(Kind::Begin,0).await;
        d.admitted().await;
        let (mut camera,_)=c.accept().await;
        assert_eq!(camera.input("activityStart").await,json!({}));
        d.audio(13).await;
        d.send(Event::CameraJpeg(jpeg(14))).await;
        camera.expect_blob("audio",&pcm(13,1600)).await;
        camera.expect_blob("video",&jpeg(14)).await;
        d.grant(false,false).await;
        camera.closed().await;
        publish(&rig.state,Some(&c),true);
        let strict=rig.state.modules.deployment.snapshot().unwrap();
        let denied=strict.select_node("live",&av,Instant::now()).err().unwrap();
        assert_eq!(denied.excluded.len(),2);
        assert!(denied.excluded.values().all(|s|s=="combination"));
        d.grant(true,true).await;
        d.action(Kind::Begin,0).await;
        let result=bounded(d.events.message()).await;
        assert!(matches!(result,Err(e) if e.code()==tonic::Code::FailedPrecondition));
        rig.endpoint.no_reconnect().await;
        c.no_reconnect().await;
        eprintln!("P4-07 round=round-a B_ws=0 C_ws=1 audio=1 video=1 simultaneous_denied: new_ws=0 uploads=0");
    }).await;
}

#[tokio::test]
async fn p4_08_autoflow_keeps_voice_until_explicit_new_grant() {
    with_live(1,4096,false,|mut rig|async move {
        publish(&rig.state,None,false);
        let d=&mut rig.devices[0];
        d.grant(true,false).await;
        d.action(Kind::Begin,0).await;
        d.admitted().await;
        let (mut b,_)=rig.endpoint.accept().await;
        assert_eq!(b.input("activityStart").await,json!({}));
        d.audio(10).await;
        b.expect_blob("audio",&pcm(10,1600)).await;
        let c=Endpoint::bind().await;
        publish(&rig.state,Some(&c),false);
        // A preview has no effect on the current voice connection. Even a
        // sender ignoring its local camera gate cannot acquire video here.
        d.send(Event::CameraJpeg(jpeg(11))).await;
        d.send(Event::ImageJpeg(jpeg(12))).await;
        d.send(Event::Text("voice-still-open".into())).await;
        assert_eq!(b.input("text").await,"voice-still-open");
        c.no_reconnect().await;
        let old=d.generation;
        d.grant(true,true).await;
        b.closed().await;
        d.action(Kind::Begin,0).await;
        d.admitted().await;
        let (mut fresh,_)=c.accept().await;
        assert_eq!(fresh.input("activityStart").await,json!({}));
        d.generation=old;
        d.send(Event::CameraJpeg(jpeg(21))).await;
        d.generation+=1;
        d.audio(31).await;
        d.send(Event::CameraJpeg(jpeg(22))).await;
        fresh.expect_blob("audio",&pcm(31,1600)).await;
        fresh.expect_blob("video",&jpeg(22)).await;
        d.grant(false,false).await;
        fresh.closed().await;
        rig.endpoint.no_reconnect().await;
        c.no_reconnect().await;
        eprintln!("P4-08 generation=1→2 voice_B=1 camera_before=0 C_before=0 C_after=1 fresh_video=1 old_tracks=0");
    }).await;
}
