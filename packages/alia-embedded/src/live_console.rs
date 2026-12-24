//! Local operator for the existing SpeechPipeline. No network listener or
//! persistent grant. The terminal is the only source of explicit consent.
use alia_embedded::module::{
    builder::EmbeddedNode,
    speech::{LiveSession, LiveTurn},
};
use anyhow::{Context, Result, ensure};
use futures::StreamExt;
use tokio::{io::AsyncReadExt, task::JoinSet};
use tokio_util::codec::{FramedRead, LinesCodec};

pub async fn run(node: EmbeddedNode) -> Result<()> {
    let speech = node.registry.speech_pipeline.clone();
    let shutdown = node.cancel_token.clone();
    let service = node.run();
    tokio::pin!(service);
    let operate = async {
        let session = speech.open_live().await?;
        let result = interact(&session).await;
        result.and(session.close().await)
    };
    tokio::select! {
        result = &mut service => result,
        result = operate => {
            shutdown.cancel();
            result.and(service.await)
        }
    }
}

const HELP: &str = "mic on|off   camera on|off|switch   begin   correct   end   等一下   继续   停
text <message>   image <JPEG path>   frame <camera index>   status   quit
Changing a grant retires the current turn. Each frame command captures one new image.";

async fn interact(session: &LiveSession) -> Result<()> {
    let mut lines = FramedRead::new(
        tokio::io::stdin(),
        LinesCodec::new_with_max_length(16 * 1024 + 16),
    );
    let mut camera = JoinSet::new();
    let mut turn = None;
    session.set_grants(false, false)?;
    println!("{HELP}");
    let result = loop {
        println!("{:?}", session.status());
        tokio::select! {
            biased;
            _ = session.closed() => break Ok(()),
            done = camera.join_next(), if !camera.is_empty() => {
                if !matches!(done, Some(Ok(Ok(true)))) { println!("No camera frame queued"); }
            }
            input = lines.next() => {
                let line = match input {
                    Some(Ok(line)) => line,
                    Some(Err(_)) => break Err(anyhow::anyhow!("Live terminal read failed")),
                    None => break Ok(()),
                };
                let command = line.trim();
                if command == "quit" { break Ok(()); }
                if dispatch(command,session,&mut turn,&mut camera).await.is_err() {
                    println!("Command rejected. Check grants, turn state and media format.\n{HELP}");
                }
            }
        }
    };
    // Revoke before waiting on any outstanding native read.
    let _ = session.set_grants(false, false);
    camera.shutdown().await;
    result
}

async fn dispatch(
    command: &str,
    session: &LiveSession,
    turn: &mut Option<LiveTurn>,
    camera: &mut JoinSet<Result<bool>>,
) -> Result<()> {
    let status = session.status();
    match command {
        "mic on" | "mic off" => session.set_grants(command == "mic on", status.camera)?,
        "camera on" | "camera switch" => {
            if !session.request_camera(command == "camera switch")? {
                println!(
                    "Voice stays active. Adding video may switch providers. Use camera switch to authorize a new connection, then begin."
                );
            }
        }
        "camera off" => session.set_grants(status.microphone, false)?,
        "begin" => *turn = Some(session.begin()?),
        "correct" => *turn = Some(session.correct()?),
        "status" => (),
        "help" => println!("{HELP}"),
        _ => {
            let t = turn.as_ref().context("begin required")?;
            match command {
                "end" => t.end()?,
                "等一下" | "继续" | "停" => t.command(command)?,
                _ => match command.split_once(' ') {
                    Some(("image", path)) => t.image(selection(path).await?)?,
                    Some(("text", text)) => t.text(text.to_owned())?,
                    Some(("frame", index)) => {
                        let index = index.parse::<i32>()?;
                        ensure!(
                            status.camera && index >= 0 && camera.is_empty(),
                            "camera disabled or busy"
                        );
                        let t = t.clone();
                        camera.spawn_blocking(move || t.capture_camera(index));
                    }
                    _ => anyhow::bail!("invalid Live command"),
                },
            }
        }
    }
    Ok(())
}

async fn selection(path: &str) -> Result<Vec<u8>> {
    const LIMIT: u64 = 512 * 1024;
    let meta = tokio::fs::symlink_metadata(path).await?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "expected bounded regular file"
    );
    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).await?;
    ensure!(bytes.len() as u64 <= LIMIT, "image grew beyond limit");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn p4_06_only_user_selected_bounded_files_are_read() {
        assert!(super::selection(".").await.is_err());
        let sample = file!();
        let path = if std::path::Path::new(sample).exists() {
            sample
        } else {
            "src/live_console.rs"
        };
        assert_eq!(
            super::selection(path).await.unwrap(),
            include_bytes!("live_console.rs")
        );
    }
}
