use std::collections::HashSet;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

const MANIFEST_SCHEMA_VERSION: u32 = 1;
const MAX_PROFILES: usize = 128;
const MAX_ENROLLMENT_WAVS_PER_PROFILE: usize = 32;
const MAX_TRIALS: usize = 10_000;
const MAX_IDENTIFIER_CHARS: usize = 128;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchmarkManifest {
    pub schema_version: u32,
    pub enrollments: Vec<EnrollmentSpec>,
    pub trials: Vec<TrialSpec>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentSpec {
    pub profile_id: String,
    pub wav_paths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialSpec {
    pub trial_id: String,
    pub wav_path: String,
    pub expected_profile_id: Option<String>,
}

impl BenchmarkManifest {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            bail!(
                "unsupported speaker benchmark manifest schema_version {}; expected {}",
                self.schema_version,
                MANIFEST_SCHEMA_VERSION
            );
        }
        if self.enrollments.is_empty() {
            bail!("speaker benchmark manifest requires at least one enrollment profile");
        }
        if self.enrollments.len() > MAX_PROFILES {
            bail!("speaker benchmark manifest exceeds {MAX_PROFILES} enrollment profiles");
        }
        if self.trials.is_empty() {
            bail!("speaker benchmark manifest requires at least one trial");
        }
        if self.trials.len() > MAX_TRIALS {
            bail!("speaker benchmark manifest exceeds {MAX_TRIALS} trials");
        }

        let mut profile_ids = HashSet::with_capacity(self.enrollments.len());
        for enrollment in &self.enrollments {
            validate_identifier("profile_id", &enrollment.profile_id)?;
            if !profile_ids.insert(enrollment.profile_id.as_str()) {
                bail!(
                    "duplicate enrollment profile_id '{}'",
                    enrollment.profile_id
                );
            }
            if enrollment.wav_paths.is_empty() {
                bail!(
                    "enrollment profile '{}' requires at least one WAV",
                    enrollment.profile_id
                );
            }
            if enrollment.wav_paths.len() > MAX_ENROLLMENT_WAVS_PER_PROFILE {
                bail!(
                    "enrollment profile '{}' exceeds {} WAVs",
                    enrollment.profile_id,
                    MAX_ENROLLMENT_WAVS_PER_PROFILE
                );
            }
            for wav_path in &enrollment.wav_paths {
                validate_path_text("enrollment wav_path", wav_path)?;
            }
        }

        let mut trial_ids = HashSet::with_capacity(self.trials.len());
        for trial in &self.trials {
            validate_identifier("trial_id", &trial.trial_id)?;
            if !trial_ids.insert(trial.trial_id.as_str()) {
                bail!("duplicate trial_id '{}'", trial.trial_id);
            }
            validate_path_text("trial wav_path", &trial.wav_path)?;
            if let Some(expected) = trial.expected_profile_id.as_deref() {
                validate_identifier("expected_profile_id", expected)?;
                if !profile_ids.contains(expected) {
                    bail!(
                        "trial '{}' references unknown expected_profile_id '{}'",
                        trial.trial_id,
                        expected
                    );
                }
            }
        }

        Ok(())
    }
}

fn validate_identifier(label: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("{label} must not be blank");
    }
    if value != value.trim() {
        bail!("{label} must not have leading or trailing whitespace");
    }
    if value.chars().count() > MAX_IDENTIFIER_CHARS {
        bail!("{label} exceeds {MAX_IDENTIFIER_CHARS} characters");
    }
    if value.chars().any(char::is_control) {
        bail!("{label} must not contain control characters");
    }
    Ok(())
}

fn validate_path_text(label: &str, value: &str) -> Result<()> {
    let value = value.trim();
    if value.is_empty() {
        bail!("{label} must not be blank");
    }
    if value.chars().any(|character| character == '\0') {
        bail!("{label} must not contain NUL");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SpeakerPolicy {
    pub accept_threshold: f32,
    pub min_top1_margin: f32,
}

impl SpeakerPolicy {
    pub fn validate(self) -> Result<Self> {
        if !self.accept_threshold.is_finite() || !(0.0..=1.0).contains(&self.accept_threshold) {
            bail!("accept_threshold must be finite and in 0.0..=1.0");
        }
        if !self.min_top1_margin.is_finite() || !(0.0..=1.0).contains(&self.min_top1_margin) {
            bail!("min_top1_margin must be finite and in 0.0..=1.0");
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CandidateScore {
    pub profile_id: String,
    pub score: f32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum SpeakerDecision {
    Known {
        profile_id: String,
        score: f32,
        second_score: Option<f32>,
        margin: Option<f32>,
    },
    NeedsRemoteReview {
        candidate_profile_id: Option<String>,
        score: Option<f32>,
        second_score: Option<f32>,
        margin: Option<f32>,
        reason: ReviewReason,
    },
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewReason {
    NoCandidates,
    BelowAcceptThreshold,
    InsufficientMargin,
}

pub fn classify_candidates(
    candidates: &[CandidateScore],
    policy: SpeakerPolicy,
) -> Result<SpeakerDecision> {
    let policy = policy.validate()?;
    let mut candidates = candidates
        .iter()
        .filter(|candidate| !candidate.profile_id.trim().is_empty() && candidate.score.is_finite())
        .cloned()
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| right.score.total_cmp(&left.score));
    let mut seen_profiles = HashSet::with_capacity(candidates.len());
    candidates.retain(|candidate| seen_profiles.insert(candidate.profile_id.clone()));

    let Some(top) = candidates.first() else {
        return Ok(SpeakerDecision::NeedsRemoteReview {
            candidate_profile_id: None,
            score: None,
            second_score: None,
            margin: None,
            reason: ReviewReason::NoCandidates,
        });
    };
    let second_score = candidates.get(1).map(|candidate| candidate.score);
    let margin = second_score.map(|second| top.score - second);

    if top.score < policy.accept_threshold {
        return Ok(SpeakerDecision::NeedsRemoteReview {
            candidate_profile_id: Some(top.profile_id.clone()),
            score: Some(top.score),
            second_score,
            margin,
            reason: ReviewReason::BelowAcceptThreshold,
        });
    }
    if margin.is_some_and(|value| value < policy.min_top1_margin) {
        return Ok(SpeakerDecision::NeedsRemoteReview {
            candidate_profile_id: Some(top.profile_id.clone()),
            score: Some(top.score),
            second_score,
            margin,
            reason: ReviewReason::InsufficientMargin,
        });
    }

    Ok(SpeakerDecision::Known {
        profile_id: top.profile_id.clone(),
        score: top.score,
        second_score,
        margin,
    })
}

impl SpeakerDecision {
    pub fn known_profile_id(&self) -> Option<&str> {
        match self {
            Self::Known { profile_id, .. } => Some(profile_id),
            Self::NeedsRemoteReview { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct AccuracySummary {
    pub trials: u64,
    pub known_trials: u64,
    pub unknown_trials: u64,
    pub correct_known_accepts: u64,
    pub correct_unknown_reviews: u64,
    pub false_rejects: u64,
    pub misidentifications: u64,
    pub false_accepts: u64,
    pub remote_reviews: u64,
}

impl AccuracySummary {
    pub fn observe(&mut self, expected_profile_id: Option<&str>, decision: &SpeakerDecision) {
        self.trials += 1;
        match (expected_profile_id, decision.known_profile_id()) {
            (Some(expected), Some(actual)) if expected == actual => {
                self.known_trials += 1;
                self.correct_known_accepts += 1;
            }
            (Some(_), Some(_)) => {
                self.known_trials += 1;
                self.misidentifications += 1;
            }
            (Some(_), None) => {
                self.known_trials += 1;
                self.false_rejects += 1;
                self.remote_reviews += 1;
            }
            (None, Some(_)) => {
                self.unknown_trials += 1;
                self.false_accepts += 1;
            }
            (None, None) => {
                self.unknown_trials += 1;
                self.correct_unknown_reviews += 1;
                self.remote_reviews += 1;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct LatencySummary {
    pub count: u64,
    pub min_us: u64,
    pub mean_us: f64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

pub fn summarize_latencies(latencies_us: &[u64]) -> LatencySummary {
    if latencies_us.is_empty() {
        return LatencySummary::default();
    }

    let mut sorted = latencies_us.to_vec();
    sorted.sort_unstable();
    let sum = sorted.iter().map(|value| *value as u128).sum::<u128>();
    LatencySummary {
        count: sorted.len() as u64,
        min_us: sorted[0],
        mean_us: sum as f64 / sorted.len() as f64,
        p50_us: percentile(&sorted, 0.50),
        p95_us: percentile(&sorted, 0.95),
        p99_us: percentile(&sorted, 0.99),
        max_us: *sorted.last().expect("latency list is non-empty"),
    }
}

fn percentile(sorted: &[u64], quantile: f64) -> u64 {
    let index = ((sorted.len() - 1) as f64 * quantile).ceil() as usize;
    sorted[index.min(sorted.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> SpeakerPolicy {
        SpeakerPolicy {
            accept_threshold: 0.6,
            min_top1_margin: 0.05,
        }
    }

    #[test]
    fn manifest_rejects_unknown_expected_profile() {
        let manifest = BenchmarkManifest {
            schema_version: 1,
            enrollments: vec![EnrollmentSpec {
                profile_id: "alice".to_string(),
                wav_paths: vec!["enroll/alice.wav".to_string()],
            }],
            trials: vec![TrialSpec {
                trial_id: "bob-1".to_string(),
                wav_path: "test/bob.wav".to_string(),
                expected_profile_id: Some("bob".to_string()),
            }],
        };

        assert!(
            manifest
                .validate()
                .expect_err("unknown expected profile should fail")
                .to_string()
                .contains("unknown expected_profile_id")
        );
    }

    #[test]
    fn manifest_rejects_ambiguous_whitespace_in_identifiers() {
        let manifest = BenchmarkManifest {
            schema_version: 1,
            enrollments: vec![EnrollmentSpec {
                profile_id: " alice".to_string(),
                wav_paths: vec!["enroll/alice.wav".to_string()],
            }],
            trials: vec![TrialSpec {
                trial_id: "alice-1".to_string(),
                wav_path: "test/alice.wav".to_string(),
                expected_profile_id: None,
            }],
        };

        assert!(
            manifest
                .validate()
                .expect_err("leading identifier whitespace should fail")
                .to_string()
                .contains("leading or trailing whitespace")
        );
    }

    #[test]
    fn classification_requires_threshold_and_margin() {
        let below_threshold = classify_candidates(
            &[CandidateScore {
                profile_id: "alice".to_string(),
                score: 0.59,
            }],
            policy(),
        )
        .expect("valid classification");
        assert!(matches!(
            below_threshold,
            SpeakerDecision::NeedsRemoteReview {
                reason: ReviewReason::BelowAcceptThreshold,
                ..
            }
        ));

        let insufficient_margin = classify_candidates(
            &[
                CandidateScore {
                    profile_id: "alice".to_string(),
                    score: 0.72,
                },
                CandidateScore {
                    profile_id: "bob".to_string(),
                    score: 0.69,
                },
            ],
            policy(),
        )
        .expect("valid classification");
        assert!(matches!(
            insufficient_margin,
            SpeakerDecision::NeedsRemoteReview {
                reason: ReviewReason::InsufficientMargin,
                ..
            }
        ));

        let known = classify_candidates(
            &[
                CandidateScore {
                    profile_id: "bob".to_string(),
                    score: 0.61,
                },
                CandidateScore {
                    profile_id: "alice".to_string(),
                    score: 0.80,
                },
            ],
            policy(),
        )
        .expect("valid classification");
        assert_eq!(known.known_profile_id(), Some("alice"));
    }

    #[test]
    fn classification_keeps_only_the_best_score_per_profile() {
        let decision = classify_candidates(
            &[
                CandidateScore {
                    profile_id: "alice".to_string(),
                    score: 0.80,
                },
                CandidateScore {
                    profile_id: "bob".to_string(),
                    score: 0.70,
                },
                CandidateScore {
                    profile_id: "alice".to_string(),
                    score: 0.60,
                },
            ],
            policy(),
        )
        .expect("valid classification");

        assert!(matches!(
            decision,
            SpeakerDecision::Known {
                profile_id,
                second_score: Some(second_score),
                ..
            } if profile_id == "alice" && second_score == 0.70
        ));
    }

    #[test]
    fn accuracy_separates_reject_misidentification_and_false_accept() {
        let mut summary = AccuracySummary::default();
        let alice = SpeakerDecision::Known {
            profile_id: "alice".to_string(),
            score: 0.8,
            second_score: None,
            margin: None,
        };
        let review = SpeakerDecision::NeedsRemoteReview {
            candidate_profile_id: None,
            score: None,
            second_score: None,
            margin: None,
            reason: ReviewReason::NoCandidates,
        };

        summary.observe(Some("alice"), &alice);
        summary.observe(Some("bob"), &alice);
        summary.observe(Some("alice"), &review);
        summary.observe(None, &alice);
        summary.observe(None, &review);

        assert_eq!(summary.trials, 5);
        assert_eq!(summary.correct_known_accepts, 1);
        assert_eq!(summary.misidentifications, 1);
        assert_eq!(summary.false_rejects, 1);
        assert_eq!(summary.false_accepts, 1);
        assert_eq!(summary.correct_unknown_reviews, 1);
        assert_eq!(summary.remote_reviews, 2);
    }

    #[test]
    fn latency_summary_uses_nearest_rank_ceiling() {
        let summary = summarize_latencies(&[10, 20, 30, 40, 50]);
        assert_eq!(summary.min_us, 10);
        assert_eq!(summary.p50_us, 30);
        assert_eq!(summary.p95_us, 50);
        assert_eq!(summary.p99_us, 50);
        assert_eq!(summary.max_us, 50);
        assert_eq!(summary.mean_us, 30.0);
    }
}
