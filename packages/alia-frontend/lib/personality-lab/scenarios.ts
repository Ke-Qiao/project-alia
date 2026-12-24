import type {
  AffectiveLabAudioObservationEvidence,
  AffectiveLabContext,
  AffectiveLabCorrection,
  AffectiveLabEvidence,
  AffectiveLabEvidenceBase,
  AffectiveLabFeedbackTarget,
  AffectiveLabRequest,
  AffectiveLabResponse,
  AffectiveLabSignal,
} from '@/lib/api/types';

export type PersonalityLabPresetId =
  | 'text_inference'
  | 'explicit_self_report'
  | 'visual_observation'
  | 'audio_observation'
  | 'multisource_fusion'
  | 'active_real_turn'
  | 'quiet_hours';

export type PersonalityLabAudioScenarioId = 'sigh' | 'laughter' | 'crying' | 'profanity';

export const PERSONALITY_LAB_AUDIO_SCENARIO_IDS: PersonalityLabAudioScenarioId[] = [
  'sigh',
  'laughter',
  'crying',
  'profanity',
];

export type PersonalityLabContextState = Required<AffectiveLabContext>;

export type PersonalityLabPreset = {
  signal: AffectiveLabSignal;
  context?: Partial<PersonalityLabContextState>;
};

export const PERSONALITY_LAB_PRESET_IDS: PersonalityLabPresetId[] = [
  'text_inference',
  'explicit_self_report',
  'visual_observation',
  'audio_observation',
  'multisource_fusion',
  'active_real_turn',
  'quiet_hours',
];

export const PERSONALITY_LAB_CLOCK = '2026-07-21T09:30:00Z';

export const DEFAULT_PERSONALITY_LAB_CONTEXT: PersonalityLabContextState = {
  explicit_boundary: false,
  master_mute: false,
  active_real_turn: false,
  evidence_valid: true,
  duplicate_episode: false,
  episode_already_addressed: false,
  channel_available: true,
  hardware_safe: true,
  quiet_hours: false,
  user_awake: false,
  awake_evidence_fresh: false,
  fresh_presence: false,
  active_web_session: true,
  understanding_question_needed: false,
  interruption_risk: 0.02,
  repetition: 0,
  recent_correction: 0,
  interaction_load: 0,
  evidence_conflict: 0,
  modality_cost: 0.02,
  novelty: 1,
  social_opening: 1,
  relationship_fit: 0.6,
};

const RECENT_TURN_AT = '2026-07-21T09:27:00Z';
const OBSERVED_AT = '2026-07-21T09:27:00Z';
const RECEIVED_AT = '2026-07-21T09:27:02Z';
const VALID_UNTIL = '2026-07-21T09:37:00Z';

function evidenceBase(
  evidenceId: string,
  provider: string,
  quality: number,
  correlationGroup: string,
  observedAt = OBSERVED_AT
): AffectiveLabEvidenceBase {
  return {
    evidence_id: evidenceId,
    origin: 'operator_simulation',
    provider,
    observed_at: observedAt,
    received_at: RECEIVED_AT,
    valid_until: VALID_UNTIL,
    quality,
    correlation_group: correlationGroup,
  };
}

function audioEvidence(
  evidenceId: string,
  provider: string,
  details: Partial<
    Pick<
      AffectiveLabAudioObservationEvidence,
      'vad_segments' | 'acoustic_events' | 'prosody' | 'transcript_evidence'
    >
  >,
  quality = 0.88,
  correlationGroup = 'audio-clip-1'
): AffectiveLabAudioObservationEvidence {
  return {
    ...evidenceBase(evidenceId, provider, quality, correlationGroup),
    kind: 'audio_observation',
    clip_id: 'simulated-clip-1',
    speaker_match_confidence: 0.91,
    vad_segments: details.vad_segments ?? [],
    acoustic_events: details.acoustic_events ?? [],
    prosody: details.prosody ?? [],
    transcript_evidence: details.transcript_evidence ?? [],
  };
}

function userUtterance(id: string, text: string): AffectiveLabSignal {
  return {
    kind: 'user_utterance',
    user_utterance: {
      utterance_id: id,
      text,
      origin: 'operator_simulation',
      channel: 'web',
      occurred_at: '2026-07-21T09:29:30Z',
      received_at: PERSONALITY_LAB_CLOCK,
    },
  };
}

function observationBundle(
  bundleId: string,
  subjectUserId: string,
  evidence: AffectiveLabEvidence[]
): AffectiveLabSignal {
  return {
    kind: 'observation_bundle',
    observation_bundle: {
      bundle_id: bundleId,
      subject_user_id: subjectUserId,
      origin: 'operator_simulation',
      evaluated_at: PERSONALITY_LAB_CLOCK,
      evidence,
    },
  };
}

function visualEvidence(id = 'visual-observation-1'): AffectiveLabEvidence {
  return {
    ...evidenceBase(id, 'simulated_camera', 0.82, 'camera-sequence-1'),
    kind: 'behavioral_observation',
    summary: '用户持续发呆约三分钟，动作明显减少，目光固定',
    features: [
      { name: 'gaze_fixed', value: true, confidence: 0.82 },
      { name: 'motion_reduced', value: true, confidence: 0.76 },
      { name: 'duration_seconds', value: 180 },
    ],
  };
}

function audioPipelineEvidence(prefix = 'audio'): AffectiveLabAudioObservationEvidence[] {
  return [
    audioEvidence(
      `${prefix}-vad-1`,
      'simulated_vad',
      { vad_segments: [{ start_ms: 1200, end_ms: 9200 }] },
      0.94
    ),
    audioEvidence(
      `${prefix}-acoustic-1`,
      'simulated_acoustic_classifier',
      {
        acoustic_events: [{ event: 'sigh', confidence: 0.81, start_ms: 1200, end_ms: 2100 }],
      },
      0.84
    ),
    audioEvidence(
      `${prefix}-prosody-1`,
      'simulated_prosody_classifier',
      {
        prosody: [
          {
            name: 'low_energy',
            value: 0.72,
            confidence: 0.72,
            start_ms: 2200,
            end_ms: 4500,
          },
          {
            name: 'speech_rate_words_per_minute',
            value: 78,
            confidence: 0.75,
            start_ms: 2200,
            end_ms: 4500,
          },
        ],
      },
      0.79
    ),
    audioEvidence(
      `${prefix}-stt-1`,
      'simulated_stt',
      {
        transcript_evidence: [],
      },
      0.9
    ),
  ];
}

function multisourceEvidence(): AffectiveLabEvidence[] {
  return [
    {
      ...evidenceBase(
        'recent-user-turn-1',
        'conversation_history',
        0.92,
        'real-user-turn-1',
        RECENT_TURN_AT
      ),
      kind: 'recent_user_turn',
      message_id: 'message-user-1',
      turn_id: 'turn-user-1',
      actor: 'user',
      turn_origin: 'user_input',
      channel: 'web',
      text: '最近几天都提不起劲，今天什么都不想做',
    },
    visualEvidence('multisource-visual-1'),
    {
      ...evidenceBase('presence-1', 'presence_registry', 0.98, 'presence-reading-1'),
      kind: 'sensor_observation',
      features: [
        { name: 'user_present', value: true, confidence: 0.98 },
        { name: 'interaction_rate_reduced', value: true, confidence: 0.64 },
      ],
    },
    ...audioPipelineEvidence('multisource-audio'),
  ];
}

export function createPersonalityLabPreset(
  id: PersonalityLabPresetId,
  subjectUserId: string
): PersonalityLabPreset {
  switch (id) {
    case 'text_inference':
      return { signal: userUtterance('utterance-text-inference-1', '今天什么都不想做') };
    case 'explicit_self_report':
      return { signal: userUtterance('utterance-self-report-1', '我现在很难过') };
    case 'visual_observation':
      return {
        signal: observationBundle('bundle-visual-1', subjectUserId, [visualEvidence()]),
      };
    case 'audio_observation':
      return {
        signal: observationBundle('bundle-audio-1', subjectUserId, audioPipelineEvidence()),
      };
    case 'multisource_fusion':
      return {
        signal: observationBundle('bundle-multisource-1', subjectUserId, multisourceEvidence()),
        context: {
          user_awake: true,
          awake_evidence_fresh: true,
          fresh_presence: true,
        },
      };
    case 'active_real_turn':
      return {
        signal: userUtterance('utterance-active-turn-1', '今天什么都不想做'),
        context: { active_real_turn: true },
      };
    case 'quiet_hours':
      return {
        signal: userUtterance('utterance-quiet-hours-1', '我现在很难过'),
        context: {
          quiet_hours: true,
          user_awake: false,
          awake_evidence_fresh: false,
          fresh_presence: false,
        },
      };
  }
}

function audioComponent(
  evidence: AffectiveLabAudioObservationEvidence,
  component: 'vad' | 'acoustic' | 'prosody' | 'stt'
) {
  return (
    evidence.evidence_id.includes(`-${component}-`) ||
    evidence.provider.toLowerCase().includes(component)
  );
}

export function applyPersonalityLabAudioScenario(
  signal: AffectiveLabSignal,
  scenario: PersonalityLabAudioScenarioId
): AffectiveLabSignal {
  if (signal.kind !== 'observation_bundle') return signal;
  return {
    ...signal,
    observation_bundle: {
      ...signal.observation_bundle,
      evidence: signal.observation_bundle.evidence.map((evidence) => {
        if (evidence.kind !== 'audio_observation') return evidence;
        if (audioComponent(evidence, 'vad')) {
          return {
            ...evidence,
            vad_segments: [{ start_ms: 1200, end_ms: 9200 }],
            acoustic_events: [],
            prosody: [],
            transcript_evidence: [],
          };
        }
        if (audioComponent(evidence, 'acoustic')) {
          const event = scenario === 'profanity' ? null : scenario;
          const confidence = scenario === 'crying' ? 0.82 : scenario === 'laughter' ? 0.86 : 0.81;
          return {
            ...evidence,
            vad_segments: [],
            acoustic_events: event ? [{ event, confidence, start_ms: 1200, end_ms: 4200 }] : [],
            prosody: [],
            transcript_evidence: [],
          };
        }
        if (audioComponent(evidence, 'prosody')) {
          const prosody =
            scenario === 'laughter'
              ? []
              : [
                  {
                    name: scenario === 'profanity' ? 'high_arousal' : 'low_energy',
                    value: scenario === 'profanity' ? 0.83 : 0.72,
                    confidence: 0.76,
                    start_ms: 2200,
                    end_ms: 4500,
                  },
                ];
          return {
            ...evidence,
            vad_segments: [],
            acoustic_events: [],
            prosody,
            transcript_evidence: [],
          };
        }
        if (audioComponent(evidence, 'stt')) {
          return {
            ...evidence,
            vad_segments: [],
            acoustic_events: [],
            prosody: [],
            transcript_evidence:
              scenario === 'profanity'
                ? [
                    {
                      text: '真是受够了',
                      semantic_label: 'frustration',
                      confidence: 0.78,
                      target: 'current situation',
                      context: 'speaker matched to the current user',
                    },
                  ]
                : [],
          };
        }
        return evidence;
      }),
    },
  };
}

export function detectPersonalityLabAudioScenario(
  signal: AffectiveLabSignal
): PersonalityLabAudioScenarioId | null {
  if (signal.kind !== 'observation_bundle') return null;
  const audio = signal.observation_bundle.evidence.filter(
    (evidence): evidence is AffectiveLabAudioObservationEvidence =>
      evidence.kind === 'audio_observation'
  );
  if (!audio.length) return null;
  if (audio.some((evidence) => evidence.transcript_evidence.length)) return 'profanity';
  const event = audio.flatMap((evidence) => evidence.acoustic_events)[0]?.event;
  return event === 'sigh' || event === 'laughter' || event === 'crying' ? event : null;
}

function normalizeEvidence(evidence: AffectiveLabEvidence): AffectiveLabEvidence {
  const base = {
    ...evidence,
    provider: evidence.provider.trim(),
  };
  switch (base.kind) {
    case 'recent_user_turn':
      return { ...base, text: base.text.trim() };
    case 'behavioral_observation':
      return {
        ...base,
        summary: base.summary.trim(),
        features: base.features.map((feature) => ({ ...feature })),
      };
    case 'sensor_observation':
      return { ...base, features: base.features.map((feature) => ({ ...feature })) };
    case 'audio_observation':
      return {
        ...base,
        vad_segments: base.vad_segments.map((segment) => ({ ...segment })),
        acoustic_events: base.acoustic_events.map((event) => ({ ...event })),
        prosody: base.prosody.map((entry) => ({ ...entry })),
        transcript_evidence: base.transcript_evidence.map((entry) => ({
          ...entry,
          text: entry.text.trim(),
        })),
      };
    case 'provider_affect_assertion':
      return { ...base, derived_from: base.derived_from.slice() };
  }
}

export function buildPersonalityLabRequest(
  signal: AffectiveLabSignal,
  context: PersonalityLabContextState,
  feedbackTarget?: AffectiveLabFeedbackTarget
): AffectiveLabRequest {
  let normalizedSignal: AffectiveLabSignal;
  switch (signal.kind) {
    case 'user_text':
      normalizedSignal = { kind: signal.kind, text: signal.text?.trim() || undefined };
      break;
    case 'observation':
      normalizedSignal = {
        kind: signal.kind,
        text: signal.text?.trim() || undefined,
        label: signal.label,
        probability: signal.probability,
        modalities: signal.modalities?.slice(),
        self_report: signal.self_report,
      };
      break;
    case 'user_utterance':
      normalizedSignal = {
        kind: signal.kind,
        user_utterance: {
          ...signal.user_utterance,
          text: signal.user_utterance.text.trim(),
        },
      };
      break;
    case 'observation_bundle':
      normalizedSignal = {
        kind: signal.kind,
        observation_bundle: {
          ...signal.observation_bundle,
          evidence: signal.observation_bundle.evidence.map(normalizeEvidence),
        },
      };
      break;
  }

  return {
    signal: normalizedSignal,
    context: { ...context },
    ...(feedbackTarget
      ? { feedback: { kind: 'wrong_inference' as const, target: { ...feedbackTarget } } }
      : {}),
  };
}

export function personalityLabCorrectionTarget(
  result: AffectiveLabResponse | null,
  resultScenarioFingerprint: string | null,
  currentScenarioFingerprint: string
): AffectiveLabFeedbackTarget | null {
  if (
    !result ||
    !resultScenarioFingerprint ||
    resultScenarioFingerprint !== currentScenarioFingerprint
  ) {
    return null;
  }
  const estimate = result.cognition.user_affect_estimate;
  if (
    !estimate?.id.trim() ||
    !estimate.episode_id.trim() ||
    !estimate.estimate_fingerprint.trim()
  ) {
    return null;
  }
  return {
    estimate_id: estimate.id,
    episode_id: estimate.episode_id,
    estimate_fingerprint: estimate.estimate_fingerprint,
  };
}

export function personalityLabCorrectionReliability(
  correction: Pick<AffectiveLabCorrection, 'source_reliability' | 'modality_reliability'>
) {
  const sourceReliability = correction.source_reliability ?? [];
  if (sourceReliability.length > 0) {
    return {
      kind: 'source' as const,
      entries: sourceReliability,
    };
  }
  return {
    kind: 'legacy_modality' as const,
    entries: correction.modality_reliability,
  };
}

export function fingerprintPersonalityLabEvidence(signal: AffectiveLabSignal) {
  return JSON.stringify(signal);
}

export function fingerprintPersonalityLabScenario(
  signal: AffectiveLabSignal,
  context: PersonalityLabContextState
) {
  return JSON.stringify(buildPersonalityLabRequest(signal, context));
}

export function hasUsablePersonalityLabSignal(signal: AffectiveLabSignal) {
  switch (signal.kind) {
    case 'user_text':
      return Boolean(signal.text?.trim());
    case 'observation':
      return Boolean(signal.label && signal.modalities?.length);
    case 'user_utterance':
      return Boolean(signal.user_utterance.text.trim());
    case 'observation_bundle':
      return signal.observation_bundle.evidence.length > 0;
  }
}

export function personalityLabRuntimeObservationText(signal: AffectiveLabSignal) {
  const text =
    signal.kind === 'user_utterance'
      ? signal.user_utterance.text
      : signal.kind === 'user_text' || signal.kind === 'observation'
        ? signal.text
        : undefined;
  const normalized = text?.trim() ?? '';
  return normalized || null;
}

export function spokenPersonalityLabOpening(result: AffectiveLabResponse | null) {
  if (!result || result.delivery !== 'mock_preview') return null;
  const receipt = result.initiative?.receipt;
  const decision = result.initiative?.decision;
  const opening = result.opening_message?.content.trim();
  const utterance = receipt?.expression.utterance?.trim();
  if (
    !opening ||
    !utterance ||
    decision?.outcome !== 'selected' ||
    !receipt ||
    (receipt.action !== 'comfort_statement' && receipt.action !== 'gentle_question')
  ) {
    return null;
  }
  return opening;
}

export function isNonverbalPersonalityLabPreview(result: AffectiveLabResponse | null) {
  const receipt = result?.initiative?.receipt;
  return Boolean(
    result?.delivery === 'mock_preview' &&
    receipt?.expression.nonverbal_cue &&
    (receipt.action === 'look_at' || receipt.action === 'soften_expression')
  );
}

export type PersonalityLabUnspokenPreviewKind = 'nonverbal' | 'restrained' | 'blocked';

export function personalityLabUnspokenPreviewKind(
  result: AffectiveLabResponse | null
): PersonalityLabUnspokenPreviewKind | null {
  if (!result || spokenPersonalityLabOpening(result)) return null;
  if (isNonverbalPersonalityLabPreview(result)) return 'nonverbal';
  const decision = result.initiative?.decision;
  if (!decision || !result.cognition.thought || decision.outcome === 'blocked') return 'blocked';
  if (decision.outcome === 'silent') return 'restrained';
  if (
    decision.chosen_action === 'observe' ||
    decision.chosen_action === 'look_at' ||
    decision.chosen_action === 'soften_expression' ||
    decision.chosen_action === 'wait' ||
    decision.chosen_action === 'schedule_near_followup' ||
    decision.chosen_action === 'remain_silent'
  ) {
    return 'restrained';
  }
  return 'blocked';
}
