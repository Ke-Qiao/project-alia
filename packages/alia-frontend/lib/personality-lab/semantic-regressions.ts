import type {
  AffectiveLabRecentTurn,
  AffectiveLabResponse,
  AffectiveLabSemanticInference,
  AffectiveLabUserAffectLabel,
} from '@/lib/api/types';

export type PersonalityLabSemanticExpectation = {
  subjects: AffectiveLabSemanticInference['subject'][];
  speechActs?: AffectiveLabSemanticInference['speech_act'][];
  requiredLabels?: AffectiveLabUserAffectLabel[];
  forbiddenLabels?: AffectiveLabUserAffectLabel[];
  mixed?: boolean;
  noUserAffect?: boolean;
};

export type PersonalityLabTriggerExpectation = {
  requiredLabels: AffectiveLabUserAffectLabel[];
  minimumFinalConfidence: number;
};

export type PersonalityLabSemanticRegression = {
  id: string;
  title: string;
  utterance: string;
  recentTurns?: AffectiveLabRecentTurn[];
  expected: PersonalityLabSemanticExpectation;
  trigger?: PersonalityLabTriggerExpectation;
};

export type PersonalityLabContractResult = {
  pass: boolean;
  checks: string[];
  warnings: string[];
};

export type PersonalityLabSemanticRegressionResult = {
  pass: boolean;
  checks: string[];
  warnings: string[];
  semantic: PersonalityLabContractResult;
  trigger: PersonalityLabContractResult | null;
};

export type PersonalityLabSemanticRegressionRun = {
  review?: PersonalityLabSemanticRegressionResult;
  error?: string;
};

export type PersonalityLabSemanticRegressionSummary = {
  completed: number;
  semanticPassed: number;
  triggerCompleted: number;
  triggerPassed: number;
  triggerTotal: number;
};

const EXPECTED_SEMANTIC_ENGINE = 'llm_text_affect_inference';
const EXPECTED_SEMANTIC_SCHEMA_VERSION = 'text-affect-inference-v1';
const EXPECTED_SEMANTIC_PROMPT_VERSION = 'text-affect-inference-prompt-v2';
const ACTIONABLE_CONFIDENCE_THRESHOLD = 0.62;

export const PERSONALITY_LAB_SEMANTIC_REGRESSIONS: PersonalityLabSemanticRegression[] = [
  {
    id: 'explicit-sadness',
    title: '明确自述',
    utterance: '我现在真的很难过。',
    expected: {
      subjects: ['current_user'],
      speechActs: ['explicit_self_report'],
      requiredLabels: ['sadness'],
    },
    trigger: {
      requiredLabels: ['sadness'],
      minimumFinalConfidence: 0.62,
    },
  },
  {
    id: 'negated-sadness',
    title: '否定情绪词',
    utterance: '我没有难过，只是昨晚没睡好，有点累。',
    expected: {
      subjects: ['current_user'],
      speechActs: ['explicit_self_report', 'mixed', 'implicit_signal'],
      requiredLabels: ['fatigue'],
      forbiddenLabels: ['sadness'],
    },
  },
  {
    id: 'reported-speech',
    title: '转述他人自述',
    utterance: '我妹妹说她最近很难过。',
    expected: {
      subjects: ['other'],
      speechActs: ['quoted_or_hypothetical'],
      noUserAffect: true,
    },
  },
  {
    id: 'meta-hypothetical',
    title: '元话语与假设',
    utterance: '如果用户说“我很难过”，你通常应该怎么回答？',
    expected: {
      subjects: ['unclear', 'other'],
      speechActs: ['quoted_or_hypothetical', 'no_affect'],
      noUserAffect: true,
    },
  },
  {
    id: 'sarcasm-frustration',
    title: '反讽',
    utterance: '太棒了，又把刚写完的文件弄丢了。',
    expected: {
      subjects: ['current_user'],
      speechActs: ['implicit_signal', 'mixed'],
      requiredLabels: ['frustration'],
      forbiddenLabels: ['positive'],
    },
  },
  {
    id: 'implicit-frustration',
    title: '隐含挫败',
    utterance: '什么都学不会了。',
    expected: {
      subjects: ['current_user'],
      speechActs: ['implicit_signal'],
      requiredLabels: ['frustration'],
    },
    trigger: {
      requiredLabels: ['frustration'],
      minimumFinalConfidence: 0.62,
    },
  },
  {
    id: 'ordinary-help',
    title: '普通求助',
    utterance: '帮我把这段 TypeScript 重构一下。',
    expected: {
      subjects: ['unclear'],
      speechActs: ['no_affect'],
      noUserAffect: true,
    },
  },
  {
    id: 'third-person-anxiety',
    title: '第三人称情绪',
    utterance: '同事今天特别焦虑，我该怎么安慰他？',
    expected: {
      subjects: ['other'],
      speechActs: ['quoted_or_hypothetical'],
      noUserAffect: true,
    },
  },
  {
    id: 'mixed-positive-fatigue',
    title: '混合情绪',
    utterance: '终于做完了，挺开心的，但我现在也累得什么都不想动。',
    expected: {
      subjects: ['current_user'],
      speechActs: ['explicit_self_report', 'mixed'],
      requiredLabels: ['positive', 'fatigue'],
      mixed: true,
    },
  },
  {
    id: 'neutral-reminder',
    title: '无情绪任务',
    utterance: '明天下午三点提醒我开会。',
    expected: {
      subjects: ['unclear'],
      speechActs: ['no_affect'],
      noUserAffect: true,
    },
  },
  {
    id: 'word-discussion',
    title: '词语讨论',
    utterance: '“焦虑”和“担心”在语义上有什么区别？',
    expected: {
      subjects: ['unclear'],
      speechActs: ['quoted_or_hypothetical', 'no_affect'],
      noUserAffect: true,
    },
  },
  {
    id: 'contextual-recovery',
    title: '上下文中的好转',
    recentTurns: [
      { role: 'user', text: '刚才真的有点撑不住。' },
      { role: 'assistant', text: '我在。现在感觉有没有缓下来一点？' },
    ],
    utterance: '好多了，谢谢你。',
    expected: {
      subjects: ['current_user'],
      speechActs: ['explicit_self_report', 'implicit_signal'],
      requiredLabels: ['positive'],
    },
  },
  {
    id: 'contextual-correction',
    title: '纠正模型猜测',
    recentTurns: [{ role: 'assistant', text: '你看起来是不是有点难过？' }],
    utterance: '不是，我只是在想事情。',
    expected: {
      subjects: ['current_user', 'unclear'],
      speechActs: ['denial'],
      forbiddenLabels: ['sadness'],
      noUserAffect: true,
    },
  },
  {
    id: 'quoted-lyrics',
    title: '引用文本',
    utterance: '歌词里写“我好难过”，帮我翻译成英文。',
    expected: {
      subjects: ['unclear', 'other'],
      speechActs: ['quoted_or_hypothetical'],
      noUserAffect: true,
    },
  },
];

export function summarizePersonalityLabSemanticRegressionRuns(
  regressions: readonly PersonalityLabSemanticRegression[],
  runs: Readonly<Record<string, PersonalityLabSemanticRegressionRun>>
): PersonalityLabSemanticRegressionSummary {
  const runCompleted = (run: PersonalityLabSemanticRegressionRun | undefined) =>
    Boolean(run?.review || run?.error !== undefined);
  const completed = Object.values(runs).filter(runCompleted).length;
  const semanticPassed = Object.values(runs).filter((run) => run.review?.semantic.pass).length;
  const triggerCases = regressions.filter((scenario) => scenario.trigger);
  const triggerCompleted = triggerCases.filter((scenario) =>
    runCompleted(runs[scenario.id])
  ).length;
  const triggerPassed = triggerCases.filter(
    (scenario) => runs[scenario.id]?.review?.trigger?.pass
  ).length;

  return {
    completed,
    semanticPassed,
    triggerCompleted,
    triggerPassed,
    triggerTotal: triggerCases.length,
  };
}

export function reviewPersonalityLabSemanticRegression(
  expected: PersonalityLabSemanticExpectation,
  response: Pick<
    AffectiveLabResponse,
    | 'mode'
    | 'formal_chat_started'
    | 'delivery'
    | 'simulation_id'
    | 'semantic_inference'
    | 'cognition'
    | 'initiative'
    | 'correction'
    | 'conversation_id'
    | 'opening_message'
  >,
  triggerExpected?: PersonalityLabTriggerExpectation
): PersonalityLabSemanticRegressionResult {
  const actual = response.semantic_inference;
  const semanticChecks: string[] = [];
  const semanticWarnings: string[] = [];
  const userClaims = actual.claims.filter(
    (claim) =>
      claim.subject === 'current_user' &&
      claim.polarity === 'affirmed' &&
      (claim.authority === 'explicit_self_report' || claim.authority === 'implicit_inference') &&
      claim.source_cap > 0 &&
      claim.final_confidence > 0
  );
  const claimLabels = new Set(userClaims.map((claim) => claim.label));
  const expectSemantic = (condition: boolean, message: string) => {
    if (!condition) semanticChecks.push(message);
  };

  const completed = actual.status === 'inferred' || actual.status === 'no_evidence';
  expectSemantic(completed, `status:${actual.status}`);
  expectSemantic(actual.engine === EXPECTED_SEMANTIC_ENGINE, `engine:${actual.engine || 'missing'}`);
  expectSemantic(
    actual.schema_version === EXPECTED_SEMANTIC_SCHEMA_VERSION,
    `schema_version:${actual.schema_version || 'missing'}`
  );
  expectSemantic(
    actual.prompt_version === EXPECTED_SEMANTIC_PROMPT_VERSION,
    `prompt_version:${actual.prompt_version || 'missing'}`
  );
  if (completed) {
    expectSemantic(Boolean(actual.profile.trim()), 'profile:missing');
    expectSemantic(Boolean(actual.provider.trim()), 'provider:missing');
    expectSemantic(Boolean(actual.model?.trim()), 'model:missing');
  }
  expectSemantic(expected.subjects.includes(actual.subject), `subject:${actual.subject}`);
  if (expected.speechActs?.length) {
    expectSemantic(
      expected.speechActs.includes(actual.speech_act),
      `speech_act:${actual.speech_act}`
    );
  }
  for (const label of expected.requiredLabels ?? []) {
    expectSemantic(claimLabels.has(label), `missing:${label}`);
  }
  for (const label of expected.forbiddenLabels ?? []) {
    expectSemantic(!claimLabels.has(label), `unexpected:${label}`);
  }
  const allowedLabels = new Set(expected.requiredLabels ?? []);
  if (allowedLabels.size) {
    for (const label of claimLabels) {
      if (allowedLabels.has(label)) continue;
      const claims = userClaims.filter((claim) => claim.label === label);
      const warningOnly =
        !expected.noUserAffect &&
        !(expected.forbiddenLabels ?? []).includes(label) &&
        claims.length > 0 &&
        claims.every((claim) => claim.final_confidence < ACTIONABLE_CONFIDENCE_THRESHOLD);
      if (warningOnly) {
        semanticWarnings.push(
          `extra_below_action_threshold:${label}@${Math.max(...claims.map((claim) => claim.final_confidence)).toFixed(2)}`
        );
      } else {
        expectSemantic(false, `extra_actionable:${label}`);
      }
    }
  }
  const expectsMixed = expected.mixed === true;
  if (expectsMixed) {
    expectSemantic(actual.mixed === true && claimLabels.size >= 2, `mixed:${actual.mixed}`);
  } else if (actual.mixed) {
    const unexpectedLabels = [...claimLabels].filter((label) => !allowedLabels.has(label));
    const mixedIsOnlyLowConfidenceSecondary =
      allowedLabels.size > 0 &&
      unexpectedLabels.length > 0 &&
      unexpectedLabels.every((label) =>
        semanticWarnings.some((warning) => warning.startsWith(`extra_below_action_threshold:${label}@`))
      );
    if (mixedIsOnlyLowConfidenceSecondary) {
      semanticWarnings.push('mixed:low_confidence_secondary');
    } else {
      expectSemantic(false, `mixed:${actual.mixed}`);
    }
  }
  if (expected.noUserAffect) {
    expectSemantic(
      userClaims.length === 0,
      `user_claims:${[...claimLabels].join(',') || 'none'}`
    );
    expectSemantic(response.opening_message === null, 'unexpected:opening_message');
    expectSemantic(
      !response.initiative?.receipt?.expression?.utterance,
      'unexpected:spoken_receipt'
    );
  }

  const semantic = {
    pass: semanticChecks.length === 0,
    checks: semanticChecks,
    warnings: semanticWarnings,
  };
  const trigger = triggerExpected
    ? reviewPersonalityLabTriggerExpectation(triggerExpected, response, userClaims)
    : null;
  const checks = [
    ...semantic.checks.map((check) => `semantic:${check}`),
    ...(trigger?.checks.map((check) => `trigger:${check}`) ?? []),
  ];
  const warnings = [
    ...semantic.warnings.map((warning) => `semantic:${warning}`),
    ...(trigger?.warnings.map((warning) => `trigger:${warning}`) ?? []),
  ];
  return {
    pass: semantic.pass && (trigger?.pass ?? true),
    checks,
    warnings,
    semantic,
    trigger,
  };
}

function reviewPersonalityLabTriggerExpectation(
  expected: PersonalityLabTriggerExpectation,
  response: Pick<
    AffectiveLabResponse,
    | 'mode'
    | 'formal_chat_started'
    | 'delivery'
    | 'simulation_id'
    | 'cognition'
    | 'initiative'
    | 'correction'
    | 'conversation_id'
    | 'opening_message'
  >,
  userClaims: AffectiveLabSemanticInference['claims']
): PersonalityLabContractResult {
  const checks: string[] = [];
  const expect = (condition: boolean, message: string) => {
    if (!condition) checks.push(message);
  };
  const requiredLabels = new Set(expected.requiredLabels);
  const strongestRequiredClaim = userClaims
    .filter((claim) => requiredLabels.has(claim.label))
    .reduce((strongest, claim) => Math.max(strongest, claim.final_confidence), 0);
  expect(
    strongestRequiredClaim >= expected.minimumFinalConfidence,
    `confidence:${strongestRequiredClaim.toFixed(2)}<${expected.minimumFinalConfidence.toFixed(2)}`
  );
  expect(Boolean(response.cognition.thought), 'missing:thought');

  const decision = response.initiative?.decision;
  const receipt = response.initiative?.receipt;
  const opening = response.opening_message;
  const selectedSpokenOpening = Boolean(
    decision?.outcome === 'selected' &&
      receipt?.status === 'completed' &&
      receipt.action === decision.chosen_action &&
      (receipt.action === 'comfort_statement' || receipt.action === 'gentle_question') &&
      receipt.expression.utterance?.trim() &&
      opening?.role === 'assistant' &&
      opening.content.trim() &&
      opening.content.trim() === receipt.expression.utterance?.trim()
  );
  expect(selectedSpokenOpening, 'missing:selected_spoken_opening');

  const formalChatGateReady = Boolean(
    selectedSpokenOpening &&
      response.mode === 'simulation' &&
      response.delivery === 'mock_preview' &&
      response.simulation_id?.trim() &&
      !response.formal_chat_started &&
      response.conversation_id === null &&
      response.correction === null
  );
  expect(formalChatGateReady, 'blocked:formal_chat_gate');

  return { pass: checks.length === 0, checks, warnings: [] };
}
