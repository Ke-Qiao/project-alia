use super::*;
use crate::module::playback_session::CaptureControlBarrier;
use alia_core::output_control::OutputBinding;

#[tokio::test]
async fn only_negotiated_sustained_overlap_softens_voice_without_stopping_either_source() {
    for (opt_in, dialogue, alsa) in [
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let (sender, receiver) = channel(8);
        receiver.set_backend(SubmissionBackend {
            instance_id: uuid::Uuid::new_v4(),
            boundary: SubmissionBoundary::CpalCallbackBuffer,
            output_sample_rate_hz: 16000,
            output_channels: 2,
        });
        let session = PlaybackSession::new(Arc::new(LocalBackend(sender)));
        let capture = CaptureControlBarrier::new(opt_in);
        let scope = VoiceScope {
            device_boot_id: uuid::Uuid::new_v4(),
            session_id: uuid::Uuid::new_v4(),
            generation_epoch: 1,
        };
        session
            .activate_with_capture(&scope, capture.clone(), 3000)
            .unwrap();
        if dialogue {
            capture.enable_dialogue().unwrap();
        }
        let mut sequence = 0;
        let mut feed = |n, sample| {
            for _ in 0..n {
                session
                    .accept_capture_audio(&capture, sequence, true, &[sample; 320], || Ok(()))
                    .unwrap();
                sequence += 1;
            }
        };
        let cue = session.start_cue(&scope, 16000).unwrap();
        session.enqueue_cue(&cue, &[5000; 1280]).unwrap();
        session.end_cue(&cue).unwrap();
        let binding = OutputBinding {
            scope,
            response_id: uuid::Uuid::new_v4(),
            context_id: uuid::Uuid::new_v4(),
            server_instance_id: uuid::Uuid::new_v4(),
            initiative_capture: None,
        };
        session.register_output(&binding).unwrap();
        let voice = session
            .begin_bound(&binding, &uuid::Uuid::new_v4().to_string(), 1, 16000)
            .unwrap();
        session.enqueue(&voice, &[12000; 1280]).unwrap();
        session.end(&voice).unwrap();
        let mut buffer = PlaybackBuffer::new(receiver.generation());
        render_pending(&receiver, &mut Renderer::default(), &mut buffer);
        let control = voice.submission.control().unwrap();
        // A brief sound followed by VAD hangover must leave gain at unity.
        feed(8, 1500);
        feed(35, 0);
        assert!(!control.overlap());
        feed(27, 1500);
        assert!(!control.overlap());
        feed(1, 1500);
        assert_eq!(control.overlap(), opt_in && dialogue);
        assert_eq!(control.snapshot().phase, ControlPhase::Running);
        let mut pcm = vec![];
        let (bus, mut clock) = reference_clock(16000, 2);
        for half in 0..2 {
            if half == 1 {
                // VAD is still true, but actual quiet restores the level.
                feed(5, 0);
                assert!(!control.overlap());
            }
            if alsa {
                let mut remaining = 640;
                while remaining > 0 {
                    let (chunk, write) = buffer.alsa_chunk(remaining);
                    let count = (chunk.len() / 2).min(157);
                    assert!(count > 0);
                    pcm.extend_from_slice(&chunk[..2 * count]);
                    let reading = clock.probe.unknown_clock();
                    confirm_alsa_write(&mut buffer, &chunk, count, write, &mut clock, reading)
                        .unwrap();
                    remaining -= count;
                }
            } else {
                for _ in 0..640 {
                    let left = buffer.next_sample();
                    let right = buffer.next_sample();
                    assert_eq!(left, right);
                    pcm.extend([left, right]);
                }
            }
        }
        for (i, frame) in pcm.chunks_exact(2).enumerate() {
            let position = if !opt_in || !dialogue {
                0
            } else if i < 640 {
                i + 1
            } else {
                1279 - i
            };
            let expected = 1000 + (12000 * (1280 - position) / 1280) as i16;
            assert_eq!(frame, [expected; 2], "frame {i} alsa={alsa}");
        }
        if alsa {
            let reference: Vec<_> = reference_data(&bus)
                .into_iter()
                .flat_map(|b| b.samples[..b.sample_count].to_vec())
                .collect();
            assert_eq!(
                reference,
                pcm.iter()
                    .map(|&v| f64::from(v) / 32768.0)
                    .collect::<Vec<_>>()
            );
        }
        for source in [&voice, &cue] {
            assert_eq!(
                source.submission.snapshot(1).submitted_source_frames,
                Some(1280)
            );
        }
        assert_eq!(control.snapshot().phase, ControlPhase::Running);
        session.close_capture(&capture).unwrap();
    }
}
