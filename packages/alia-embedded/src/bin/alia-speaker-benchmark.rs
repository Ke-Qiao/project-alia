#[cfg(feature = "sherpa-onnx")]
mod enabled {
    use std::collections::HashSet;
    use std::env;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use alia_embedded::speaker_benchmark::{
        AccuracySummary, BenchmarkManifest, CandidateScore, LatencySummary, SpeakerDecision,
        SpeakerPolicy, classify_candidates, summarize_latencies,
    };
    use anyhow::{Context, Result, bail};
    use serde::Serialize;
    use sherpa_onnx::{
        SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig, SpeakerEmbeddingManager, Wave,
    };

    const REQUIRED_SAMPLE_RATE: i32 = 16_000;
    const MAX_MODELS: usize = 8;
    const MAX_ITERATIONS: u32 = 100;
    const MAX_THREADS: i32 = 32;

    #[derive(Debug)]
    struct Args {
        manifest_path: PathBuf,
        models: Vec<ModelSpec>,
        output_path: Option<PathBuf>,
        policy: SpeakerPolicy,
        warmup_iterations: u32,
        measurement_iterations: u32,
        num_threads: i32,
        provider: String,
        debug: bool,
    }

    #[derive(Debug)]
    struct ModelSpec {
        id: String,
        path: PathBuf,
    }

    #[derive(Debug, Serialize)]
    struct BenchmarkReport {
        schema_version: u32,
        manifest_schema_version: u32,
        policy: SpeakerPolicy,
        warmup_iterations: u32,
        measurement_iterations: u32,
        models: Vec<ModelReport>,
    }

    #[derive(Debug, Serialize)]
    struct ModelReport {
        model_id: String,
        model_path: String,
        #[serde(flatten)]
        outcome: ModelOutcome,
    }

    #[derive(Debug, Serialize)]
    #[serde(tag = "status", rename_all = "snake_case")]
    enum ModelOutcome {
        Completed {
            #[serde(flatten)]
            report: Box<CompletedModelReport>,
        },
        Failed {
            error: String,
        },
    }

    #[derive(Debug, Serialize)]
    struct CompletedModelReport {
        embedding_dim: i32,
        enrollment_profiles: usize,
        enrollment_wavs: usize,
        enrollment_extraction_latency: LatencySummary,
        trial_extraction_latency: LatencySummary,
        accuracy: AccuracySummary,
        trials: Vec<TrialReport>,
    }

    #[derive(Debug, Serialize)]
    struct TrialReport {
        trial_id: String,
        wav_path: String,
        expected_profile_id: Option<String>,
        candidates: Vec<CandidateScore>,
        decision: SpeakerDecision,
        extraction_latency: LatencySummary,
    }

    struct Extraction {
        embedding: Vec<f32>,
        latencies_us: Vec<u64>,
    }

    enum ParseOutcome {
        Run(Args),
        Help,
    }

    pub fn run() -> Result<()> {
        let args = match parse_args(env::args_os().skip(1).collect())? {
            ParseOutcome::Run(args) => args,
            ParseOutcome::Help => {
                print_help();
                return Ok(());
            }
        };

        let manifest_json = fs::read_to_string(&args.manifest_path).with_context(|| {
            format!(
                "failed to read benchmark manifest {}",
                args.manifest_path.display()
            )
        })?;
        let manifest: BenchmarkManifest =
            serde_json::from_str(&manifest_json).with_context(|| {
                format!(
                    "failed to parse benchmark manifest {}",
                    args.manifest_path.display()
                )
            })?;
        manifest.validate()?;

        let manifest_dir = args
            .manifest_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut reports = Vec::with_capacity(args.models.len());
        let mut failure_count = 0_usize;

        for model in &args.models {
            eprintln!("benchmarking model '{}'", model.id);
            let outcome = match run_model(&args, &manifest, manifest_dir, model) {
                Ok(completed) => completed,
                Err(error) => {
                    failure_count += 1;
                    eprintln!("model '{}' failed: {error:#}", model.id);
                    ModelOutcome::Failed {
                        error: format!("{error:#}"),
                    }
                }
            };
            reports.push(ModelReport {
                model_id: model.id.clone(),
                model_path: model.path.display().to_string(),
                outcome,
            });
        }

        let report = BenchmarkReport {
            schema_version: 1,
            manifest_schema_version: manifest.schema_version,
            policy: args.policy,
            warmup_iterations: args.warmup_iterations,
            measurement_iterations: args.measurement_iterations,
            models: reports,
        };
        let report_json = serde_json::to_string_pretty(&report)
            .context("failed to serialize speaker benchmark report")?;
        if let Some(output_path) = args.output_path.as_deref() {
            fs::write(output_path, format!("{report_json}\n")).with_context(|| {
                format!("failed to write benchmark report {}", output_path.display())
            })?;
            eprintln!("wrote benchmark report to {}", output_path.display());
        } else {
            println!("{report_json}");
        }

        if failure_count > 0 {
            bail!("{failure_count} model benchmark(s) failed; inspect the report for details");
        }
        Ok(())
    }

    fn run_model(
        args: &Args,
        manifest: &BenchmarkManifest,
        manifest_dir: &Path,
        model: &ModelSpec,
    ) -> Result<ModelOutcome> {
        if !model.path.is_file() {
            bail!("model file does not exist: {}", model.path.display());
        }
        let model_path = utf8_path(&model.path, "model")?;
        let extractor = SpeakerEmbeddingExtractor::create(&SpeakerEmbeddingExtractorConfig {
            model: Some(model_path.to_owned()),
            num_threads: args.num_threads,
            debug: args.debug,
            provider: Some(args.provider.clone()),
        })
        .with_context(|| format!("failed to create extractor for model '{}'", model.id))?;
        if extractor.dim() <= 0 {
            bail!(
                "model '{}' returned invalid embedding dimension {}",
                model.id,
                extractor.dim()
            );
        }
        let manager = SpeakerEmbeddingManager::create(extractor.dim())
            .context("failed to create speaker embedding manager")?;

        if args.warmup_iterations > 0 {
            let warmup_path =
                resolve_manifest_path(manifest_dir, &manifest.enrollments[0].wav_paths[0]);
            extract_embedding(&extractor, &warmup_path, args.warmup_iterations, false)
                .with_context(|| format!("warmup failed for model '{}'", model.id))?;
        }

        let mut enrollment_latencies = Vec::new();
        let mut enrollment_wavs = 0_usize;
        for enrollment in &manifest.enrollments {
            let mut embeddings = Vec::with_capacity(enrollment.wav_paths.len());
            for wav_path in &enrollment.wav_paths {
                let path = resolve_manifest_path(manifest_dir, wav_path);
                let extraction =
                    extract_embedding(&extractor, &path, args.measurement_iterations, true)
                        .with_context(|| {
                            format!(
                                "failed to extract enrollment WAV for profile '{}'",
                                enrollment.profile_id
                            )
                        })?;
                enrollment_latencies.extend(extraction.latencies_us);
                embeddings.push(extraction.embedding);
                enrollment_wavs += 1;
            }
            if !manager.add_list(&enrollment.profile_id, &embeddings) {
                bail!(
                    "failed to add enrollment embeddings for profile '{}'",
                    enrollment.profile_id
                );
            }
        }

        let mut trial_latencies = Vec::new();
        let mut accuracy = AccuracySummary::default();
        let mut trials = Vec::with_capacity(manifest.trials.len());
        for trial in &manifest.trials {
            let path = resolve_manifest_path(manifest_dir, &trial.wav_path);
            let extraction =
                extract_embedding(&extractor, &path, args.measurement_iterations, true)
                    .with_context(|| format!("failed to extract trial '{}'", trial.trial_id))?;
            let extraction_latency = summarize_latencies(&extraction.latencies_us);
            trial_latencies.extend(extraction.latencies_us);

            let candidates = manager
                .get_best_matches(&extraction.embedding, -1.0, 2)
                .into_iter()
                .map(|candidate| CandidateScore {
                    profile_id: candidate.name,
                    score: candidate.score,
                })
                .collect::<Vec<_>>();
            let decision = classify_candidates(&candidates, args.policy)?;
            accuracy.observe(trial.expected_profile_id.as_deref(), &decision);
            trials.push(TrialReport {
                trial_id: trial.trial_id.clone(),
                wav_path: trial.wav_path.clone(),
                expected_profile_id: trial.expected_profile_id.clone(),
                candidates,
                decision,
                extraction_latency,
            });
        }

        Ok(ModelOutcome::Completed {
            report: Box::new(CompletedModelReport {
                embedding_dim: extractor.dim(),
                enrollment_profiles: manifest.enrollments.len(),
                enrollment_wavs,
                enrollment_extraction_latency: summarize_latencies(&enrollment_latencies),
                trial_extraction_latency: summarize_latencies(&trial_latencies),
                accuracy,
                trials,
            }),
        })
    }

    fn extract_embedding(
        extractor: &SpeakerEmbeddingExtractor,
        path: &Path,
        iterations: u32,
        record_last_embedding: bool,
    ) -> Result<Extraction> {
        let path_text = utf8_path(path, "WAV")?;
        let wave = Wave::read(path_text)
            .with_context(|| format!("failed to read mono WAV {}", path.display()))?;
        if wave.sample_rate() != REQUIRED_SAMPLE_RATE {
            bail!(
                "WAV {} has sample rate {}; expected {} Hz",
                path.display(),
                wave.sample_rate(),
                REQUIRED_SAMPLE_RATE
            );
        }
        if wave.samples().is_empty() {
            bail!("WAV {} has no audio samples", path.display());
        }

        let mut embedding = Vec::new();
        let mut latencies_us = Vec::with_capacity(iterations as usize);
        for iteration in 0..iterations {
            let started = Instant::now();
            let stream = extractor
                .create_stream()
                .context("failed to create speaker embedding stream")?;
            stream.accept_waveform(wave.sample_rate(), wave.samples());
            stream.input_finished();
            if !extractor.is_ready(&stream) {
                bail!(
                    "WAV {} does not contain enough usable audio for speaker embedding",
                    path.display()
                );
            }
            let current = extractor
                .compute(&stream)
                .context("speaker embedding computation returned no vector")?;
            let elapsed_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
            if current.len() != extractor.dim() as usize
                || current.iter().any(|value| !value.is_finite())
            {
                bail!("speaker embedding result has invalid shape or values");
            }
            latencies_us.push(elapsed_us);
            if record_last_embedding || iteration + 1 == iterations {
                embedding = current;
            }
        }

        Ok(Extraction {
            embedding,
            latencies_us,
        })
    }

    fn parse_args(values: Vec<OsString>) -> Result<ParseOutcome> {
        if values
            .iter()
            .any(|value| value == "--help" || value == "-h")
        {
            return Ok(ParseOutcome::Help);
        }

        let mut manifest_path = None;
        let mut models = Vec::new();
        let mut output_path = None;
        let mut accept_threshold = 0.60_f32;
        let mut min_top1_margin = 0.05_f32;
        let mut warmup_iterations = 1_u32;
        let mut measurement_iterations = 1_u32;
        let mut num_threads = 1_i32;
        let mut provider = "cpu".to_string();
        let mut debug = false;
        let mut index = 0_usize;

        while index < values.len() {
            let flag = values[index]
                .to_str()
                .context("command-line option is not valid UTF-8")?;
            index += 1;
            match flag {
                "--manifest" => {
                    set_once(
                        &mut manifest_path,
                        PathBuf::from(next_value(&values, &mut index, flag)?),
                        flag,
                    )?;
                }
                "--model" => {
                    let value = next_utf8(&values, &mut index, flag)?;
                    let (id, path) = value
                        .split_once('=')
                        .with_context(|| "--model must use ID=PATH syntax")?;
                    validate_model_id(id)?;
                    if path.trim().is_empty() {
                        bail!("--model path must not be blank");
                    }
                    models.push(ModelSpec {
                        id: id.to_string(),
                        path: PathBuf::from(path),
                    });
                }
                "--output" => {
                    set_once(
                        &mut output_path,
                        PathBuf::from(next_value(&values, &mut index, flag)?),
                        flag,
                    )?;
                }
                "--threshold" => {
                    accept_threshold = parse_number(next_utf8(&values, &mut index, flag)?, flag)?;
                }
                "--min-margin" => {
                    min_top1_margin = parse_number(next_utf8(&values, &mut index, flag)?, flag)?;
                }
                "--warmup" => {
                    warmup_iterations = parse_number(next_utf8(&values, &mut index, flag)?, flag)?;
                }
                "--iterations" => {
                    measurement_iterations =
                        parse_number(next_utf8(&values, &mut index, flag)?, flag)?;
                }
                "--num-threads" => {
                    num_threads = parse_number(next_utf8(&values, &mut index, flag)?, flag)?;
                }
                "--provider" => {
                    provider = next_utf8(&values, &mut index, flag)?.to_string();
                    if provider.trim().is_empty() {
                        bail!("--provider must not be blank");
                    }
                }
                "--debug" => debug = true,
                unknown => bail!("unknown option '{unknown}'; use --help for usage"),
            }
        }

        let manifest_path = manifest_path.context("missing required --manifest PATH")?;
        if models.is_empty() {
            bail!("at least one --model ID=PATH is required");
        }
        if models.len() > MAX_MODELS {
            bail!("at most {MAX_MODELS} models can be benchmarked at once");
        }
        let mut model_ids = HashSet::with_capacity(models.len());
        for model in &models {
            if !model_ids.insert(model.id.as_str()) {
                bail!("duplicate model id '{}'", model.id);
            }
        }
        if warmup_iterations > MAX_ITERATIONS {
            bail!("--warmup must be in 0..={MAX_ITERATIONS}");
        }
        if !(1..=MAX_ITERATIONS).contains(&measurement_iterations) {
            bail!("--iterations must be in 1..={MAX_ITERATIONS}");
        }
        if !(1..=MAX_THREADS).contains(&num_threads) {
            bail!("--num-threads must be in 1..={MAX_THREADS}");
        }
        let policy = SpeakerPolicy {
            accept_threshold,
            min_top1_margin,
        }
        .validate()?;

        Ok(ParseOutcome::Run(Args {
            manifest_path,
            models,
            output_path,
            policy,
            warmup_iterations,
            measurement_iterations,
            num_threads,
            provider,
            debug,
        }))
    }

    fn next_value<'a>(
        values: &'a [OsString],
        index: &mut usize,
        flag: &str,
    ) -> Result<&'a OsString> {
        let value = values
            .get(*index)
            .with_context(|| format!("missing value after {flag}"))?;
        *index += 1;
        Ok(value)
    }

    fn next_utf8<'a>(values: &'a [OsString], index: &mut usize, flag: &str) -> Result<&'a str> {
        next_value(values, index, flag)?
            .to_str()
            .with_context(|| format!("value after {flag} is not valid UTF-8"))
    }

    fn set_once<T>(target: &mut Option<T>, value: T, flag: &str) -> Result<()> {
        if target.replace(value).is_some() {
            bail!("{flag} may only be specified once");
        }
        Ok(())
    }

    fn parse_number<T>(value: &str, flag: &str) -> Result<T>
    where
        T: std::str::FromStr,
        T::Err: std::fmt::Display,
    {
        value
            .parse::<T>()
            .map_err(|error| anyhow::anyhow!("invalid value '{value}' for {flag}: {error}"))
    }

    fn validate_model_id(id: &str) -> Result<()> {
        if id.is_empty() || id.chars().count() > 128 {
            bail!("model id must contain 1..=128 characters");
        }
        if id.chars().any(char::is_control) {
            bail!("model id must not contain control characters");
        }
        if id != id.trim() {
            bail!("model id must not have leading or trailing whitespace");
        }
        Ok(())
    }

    fn resolve_manifest_path(manifest_dir: &Path, value: &str) -> PathBuf {
        let path = Path::new(value);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            manifest_dir.join(path)
        }
    }

    fn utf8_path<'a>(path: &'a Path, label: &str) -> Result<&'a str> {
        let value = path
            .to_str()
            .with_context(|| format!("{label} path is not valid UTF-8: {}", path.display()))?;
        if value.contains('\0') {
            bail!("{label} path must not contain NUL");
        }
        Ok(value)
    }

    fn print_help() {
        println!(
            "alia-speaker-benchmark\n\
             \n\
             Compare sherpa-onnx speaker embedding models on the same 16 kHz mono WAV set.\n\
             \n\
             Usage:\n\
               cargo run -p alia-embedded --bin alia-speaker-benchmark -- \\\n                 --manifest PATH --model ID=PATH [--model ID=PATH ...] [options]\n\
             \n\
             Options:\n\
               --manifest PATH      JSON enrollment/trial manifest (required)\n\
               --model ID=PATH      Model identifier and ONNX path; repeatable (required)\n\
               --output PATH        Write JSON report to PATH; otherwise print to stdout\n\
               --threshold FLOAT    Local accept threshold, default 0.60\n\
               --min-margin FLOAT   Required Top-1/Top-2 margin, default 0.05\n\
               --warmup UINT        Warmup extractions per model, default 1\n\
               --iterations UINT    Timed extractions per WAV, default 1\n\
               --num-threads INT    sherpa-onnx threads, default 1\n\
               --provider NAME      sherpa-onnx provider, default cpu\n\
               --debug              Enable sherpa-onnx debug logs\n\
               -h, --help           Show this help"
        );
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn completed_model_outcome_flattens_metrics_into_report() {
            let outcome = ModelOutcome::Completed {
                report: Box::new(CompletedModelReport {
                    embedding_dim: 192,
                    enrollment_profiles: 2,
                    enrollment_wavs: 6,
                    enrollment_extraction_latency: LatencySummary::default(),
                    trial_extraction_latency: LatencySummary::default(),
                    accuracy: AccuracySummary::default(),
                    trials: Vec::new(),
                }),
            };

            let json = serde_json::to_value(outcome).expect("serialize completed model report");
            assert_eq!(json["status"], "completed");
            assert_eq!(json["embedding_dim"], 192);
            assert!(json.get("report").is_none());
        }
    }
}

#[cfg(feature = "sherpa-onnx")]
fn main() -> anyhow::Result<()> {
    enabled::run()
}

#[cfg(not(feature = "sherpa-onnx"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("alia-speaker-benchmark requires the 'sherpa-onnx' feature")
}
