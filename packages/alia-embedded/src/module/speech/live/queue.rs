//! One bounded producer queue, drained directly by tonic. No media is copied to
//! another sender. Wire identities and capture barriers advance at handoff.
use super::*;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_AUDIO: usize = 32_000;
const MAX_FRAMES: usize = 64;
pub(super) const VIDEO_AGE: Duration = Duration::from_millis(750);
const DATA_AGE: Duration = Duration::from_secs(2);
const CONTROL_AGE: Duration = Duration::from_millis(500);

pub(super) struct Item {
    pub event: Event,
    pub at: Instant,
}
impl Item {
    fn bytes(&self) -> usize {
        match &self.event {
            Event::Audio(a) => a.pcm_s16le.len(),
            Event::Text(t) => t.len(),
            Event::CameraJpeg(j) | Event::ImageJpeg(j) => j.len(),
            _ => 0,
        }
    }
    fn video(&self) -> bool {
        matches!(self.event, Event::CameraJpeg(_))
    }
    fn priority(&self) -> bool {
        matches!(self.event, Event::Grant(_))
            || matches!(&self.event, Event::Action(a) if a.kind() != Kind::End)
    }
}

#[derive(Default)]
pub(super) struct Queue {
    items: VecDeque<Item>,
    audio: usize,
}
impl Queue {
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(super) fn pending_grant(&self) -> Option<LiveGrant> {
        self.items.iter().find_map(|item| match item.event {
            Event::Grant(grant) => Some(grant),
            _ => None,
        })
    }

    pub(super) fn clear(&mut self, status: &mut LiveStatus) {
        status.dropped_video += self.items.iter().filter(|item| item.video()).count() as u64;
        self.items.clear();
        self.audio = 0;
        status.queued_frames = 0;
        status.queued_bytes = 0;
    }

    fn take(&mut self, i: usize, status: &mut LiveStatus) -> Item {
        let item = self.items.remove(i).unwrap();
        let bytes = item.bytes();
        status.queued_frames -= 1;
        status.queued_bytes -= bytes;
        if matches!(item.event, Event::Audio(_)) {
            self.audio -= bytes;
        }
        item
    }

    pub(super) fn push(&mut self, item: Item, s: &mut LiveStatus) -> Result<bool> {
        let bytes = item.bytes();
        let audio = matches!(item.event, Event::Audio(_));
        let control = bytes == 0;
        // Reserve independent control slots and a full second of PCM.
        let frames = if control {
            MAX_FRAMES
        } else if audio {
            MAX_FRAMES - 4
        } else {
            MAX_FRAMES - 16
        };
        let limit = if audio || control {
            MAX_BYTES
        } else {
            MAX_BYTES - MAX_AUDIO + self.audio
        };
        if (item.video() || s.queued_bytes + bytes > limit || s.queued_frames >= frames)
            && let Some(i) = self.items.iter().position(Item::video)
        {
            self.take(i, s);
            s.dropped_video += 1;
        }
        if s.queued_bytes + bytes > limit
            || s.queued_frames >= frames
            || (audio && self.audio + bytes > MAX_AUDIO)
        {
            if item.video() {
                s.dropped_video += 1;
                return Ok(false);
            }
            s.audio_gaps += u64::from(audio);
            bail!("Live upload queue full");
        }
        if audio {
            self.audio += bytes;
        }
        if item.priority() {
            let i = self.items.iter().take_while(|x| x.priority()).count();
            self.items.insert(i, item);
        } else {
            self.items.push_back(item);
        }
        s.queued_frames += 1;
        s.queued_bytes += bytes;
        s.peak_frames = s.peak_frames.max(s.queued_frames);
        s.peak_bytes = s.peak_bytes.max(s.queued_bytes);
        s.peak_audio_bytes = s.peak_audio_bytes.max(self.audio);
        Ok(true)
    }

    pub(super) fn check(&mut self, s: &mut LiveStatus) -> Result<()> {
        if let Some(i) = self
            .items
            .iter()
            .position(|item| item.video() && item.at.elapsed() > VIDEO_AGE)
        {
            self.take(i, s);
            s.dropped_video += 1;
        }
        for item in &self.items {
            if item.at.elapsed()
                > if item.priority() {
                    CONTROL_AGE
                } else {
                    DATA_AGE
                }
            {
                s.audio_gaps += u64::from(matches!(item.event, Event::Audio(_)));
                bail!("Live upload handoff deadline");
            }
        }
        Ok(())
    }
}

impl State {
    pub(super) fn check(&mut self) -> Result<()> {
        self.queue.check(&mut self.status)
    }
}

impl Shared {
    pub(super) fn pop(&self) -> Result<Option<LiveFrame>> {
        let mut s = self.current()?;
        s.check()?;
        if s.queue.is_empty() {
            return Ok(None);
        }
        let State { queue, status, .. } = &mut *s;
        let mut item = queue.take(0, status);
        let seq = s.status.sequence + 1;
        let mut speech = false;
        match &mut item.event {
            Event::Grant(_) => s.wire_generation += 1,
            Event::Audio(_) => {
                ensure!(s.status.microphone, "Live microphone revoked");
                speech = true;
            }
            Event::CameraJpeg(_) => {
                ensure!(s.status.camera, "Live camera revoked");
                s.status.max_video_age_ms = s
                    .status
                    .max_video_age_ms
                    .max(item.at.elapsed().as_millis() as u64);
            }
            Event::Action(action) => {
                action.through_sequence = seq;
                match action.kind() {
                    Kind::Begin | Kind::Correct => {
                        ensure!(s.admissions.len() < 8, "Live admissions stalled");
                        s.admissions.push_back((seq, action.kind()));
                        s.wire_turn += 1;
                    }
                    Kind::Hold => {
                        speech = true;
                        s.hold_sequence = Some(seq);
                    }
                    Kind::Continue => {
                        speech = true;
                        action.hold_sequence =
                            s.hold_sequence.take().context("missing Live Hold")?;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        self.playback
            .accept_capture(&self.capture, seq, speech, || Ok(()))?;
        s.status.sequence = seq;
        Ok(Some(LiveFrame {
            sequence: seq,
            generation: s.wire_generation,
            turn: s.wire_turn,
            captured_us: item
                .at
                .duration_since(s.origin.context("missing Ready clock")?)
                .as_micros() as u64,
            event: Some(item.event),
        }))
    }
}
