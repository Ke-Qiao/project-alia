//! Local parsers receive only anonymous descriptors. No command shell, inherited
//! credentials, writable output paths, remote protocols, or parser diagnostics.
use anyhow::{Context, Result, ensure};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

pub(super) static SLOTS: Semaphore = Semaphore::const_new(2);

pub(in crate::media) fn command(tool: &str) -> Result<Command> {
    let path = ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"]
        .into_iter()
        .map(|dir| Path::new(dir).join(tool))
        .find(|path| path.is_file())
        .context("local media support unavailable")?;
    let mut cmd = Command::new(path);
    cmd.env_clear()
        .env("LC_ALL", "C")
        .current_dir("/")
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(cmd)
}

pub(in crate::media) async fn filter(
    mut cmd: Command,
    input: &[u8],
    limit: usize,
) -> Result<Vec<u8>> {
    let _slot = SLOTS.acquire().await?;
    // An MP4 can put its index after the payload. Its input and output must
    // both support seeks. The OS releases anonymous files on error/cancellation.
    let mut source = File::from_std(tempfile::tempfile()?);
    source.write_all(input).await?;
    source.rewind().await?;
    let output = tempfile::tempfile()?;
    cmd.stdin(source.into_std().await)
        .stdout(output.try_clone()?);
    #[cfg(unix)]
    // SAFETY: after fork only setrlimit and errno are used, without allocation.
    unsafe {
        cmd.pre_exec(move || {
            for (kind, max) in [
                (libc::RLIMIT_CORE, 0),
                (libc::RLIMIT_FSIZE, limit as libc::rlim_t),
                (libc::RLIMIT_CPU, 5),
                #[cfg(target_os = "linux")]
                (libc::RLIMIT_AS, 768 * 1024 * 1024),
            ] {
                let bound = libc::rlimit {
                    rlim_cur: max,
                    rlim_max: max,
                };
                if libc::setrlimit(kind, &bound) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    ensure!(cfg!(unix), "bounded media processes unavailable");
    let mut child = cmd.spawn()?;
    let stderr = child
        .stderr
        .take()
        .context("missing media diagnostic pipe")?;
    tokio::time::timeout(Duration::from_secs(8), async {
        // Keep stderr private, including on parse errors. A repair warning
        // invalidates the input. Read-only font caches can be absent.
        let mut diagnostics = String::new();
        stderr.take(4097).read_to_string(&mut diagnostics).await?;
        ensure!(
            diagnostics.len() <= 4096
                && diagnostics.lines().all(|line| {
                    line.is_empty()
                        || line == "Fontconfig error: No writable cache directories"
                        || (line.starts_with("\t/") && line.ends_with("/fontconfig"))
                }),
            "media parser diagnostic"
        );
        ensure!(child.wait().await?.success(), "media parser failed");
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let mut output = File::from_std(output);
    output.rewind().await?;
    let mut bytes = Vec::new();
    output
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= limit,
        "invalid media output size"
    );
    Ok(bytes)
}
