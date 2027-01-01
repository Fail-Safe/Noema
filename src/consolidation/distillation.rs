use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::{HeuristicConfig, score_candidate};
use crate::cortex::{Cortex, DistilledTraceSpec, PromotionCandidate};
use crate::embedding;
use crate::token_estimate::estimate_tokens;

fn format_traces_with_token_budget(
    cluster: &[TraceInput],
    prompt_builder: impl Fn(&str) -> String,
    context_tokens: usize,
    output_tokens: usize,
) -> Result<String> {
    if context_tokens == 0 {
        bail!("model context token budget must be positive");
    }
    let fits = |limit: usize| {
        let sources = format_traces(cluster, limit);
        estimate_tokens(&prompt_builder(&sources)).saturating_add(output_tokens) <= context_tokens
    };
    let max_limit = cluster
        .iter()
        .map(|trace| trace.body.chars().count())
        .max()
        .unwrap_or(0);
    if fits(max_limit) {
        return Ok(format_traces(cluster, max_limit));
    }
    let mut lengths = cluster
        .iter()
        .map(|trace| trace.body.chars().count())
        .collect::<Vec<_>>();
    lengths.sort_unstable();
    lengths.dedup();
    let mut ranges = Vec::new();
    let mut low = 0;
    for (index, length) in lengths.iter().copied().enumerate() {
        if low < length {
            ranges.push((low, length - 1));
        }
        low = length;
        let high = lengths.get(index + 1).map_or(max_limit, |next| next - 1);
        ranges.push((low, high));
    }
    let mut best = None;
    for (low, high) in ranges {
        if !fits(low) {
            continue;
        }
        let (mut left, mut right) = (low, high);
        while left < right {
            let mid = left + (right - left).div_ceil(2);
            if fits(mid) {
                left = mid;
            } else {
                right = mid - 1;
            }
        }
        if best.is_none_or(|current| left > current) {
            best = Some(left);
        }
    }
    let Some(best) = best else {
        let minimum = estimate_tokens(&prompt_builder(&format_traces(cluster, 0)));
        bail!(
            "model context token budget {context_tokens} is too small for prompt overhead and output reserve {output_tokens} (minimum estimated prompt tokens: {minimum})"
        );
    };
    Ok(format_traces(cluster, best))
}

#[derive(Debug, Clone)]
pub struct DistillationConfig {
    pub window: Duration,
    pub model_tier: String,
    pub model_name: String,
    pub endpoint: String,
    pub api_key_env: String,
    pub max_retries: usize,
    pub dry_run: bool,
    pub heuristic: HeuristicConfig,
    pub model_context_tokens: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DistillationResult {
    #[serde(rename = "CandidatesConsidered")]
    pub considered: usize,
    #[serde(rename = "ClustersAttempted")]
    pub attempted: usize,
    #[serde(rename = "DistillationsCreated")]
    pub distilled: usize,
    #[serde(rename = "Rejected")]
    pub rejected: usize,
    #[serde(rename = "FallbackPromotions")]
    pub fallback_promotions: usize,
    #[serde(rename = "Skipped")]
    pub skipped: usize,
    #[serde(rename = "cluster_results", skip_serializing_if = "Vec::is_empty")]
    pub cluster_results: Vec<ClusterResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ClusterResult {
    pub ids: Vec<String>,
    pub bucket: String,
    pub profile: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub confidence: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceTrace>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SourceTrace {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub body: String,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

#[derive(Debug, Clone)]
struct TraceInput {
    id: String,
    title: String,
    tags: Vec<String>,
    body: String,
}

#[derive(Debug, Clone, Default)]
struct Distillation {
    cohesive: bool,
    title: String,
    tags: Vec<String>,
    body: String,
    confidence: f64,
}

#[derive(Debug, Clone, Copy)]
enum Profile {
    Small,
    Large,
    Frontier,
}

impl Profile {
    fn from_name(name: &str) -> Self {
        match name {
            "small" => Self::Small,
            "frontier" => Self::Frontier,
            _ => Self::Large,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Large => "large",
            Self::Frontier => "frontier",
        }
    }

    fn max_cluster_size(self) -> usize {
        match self {
            Self::Small => 5,
            Self::Large => 10,
            Self::Frontier => 20,
        }
    }
}

#[derive(Debug, Serialize)]
struct Message<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Debug, Serialize)]
struct CompletionRequest<'a> {
    model: &'a str,
    messages: [Message<'a>; 1],
    temperature: f64,
    max_tokens: usize,
    stream: bool,
    chat_template_kwargs: Thinking,
}

#[derive(Debug, Serialize)]
struct Thinking {
    enable_thinking: bool,
}

#[derive(Debug, Deserialize)]
struct CompletionResponse {
    #[serde(default)]
    choices: Vec<Choice>,
    error: Option<ProviderError>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    message: ResponseMessage,
    #[serde(default)]
    finish_reason: String,
}

#[derive(Debug, Deserialize)]
struct ResponseMessage {
    #[serde(default)]
    content: String,
    #[serde(default)]
    reasoning_content: String,
}

#[derive(Debug, Deserialize)]
struct ProviderError {
    message: String,
}

struct HttpLlm {
    endpoint: String,
    api_key: String,
    client: reqwest::Client,
}

impl HttpLlm {
    fn new(endpoint: &str, api_key_env: &str) -> Result<Self> {
        if endpoint.is_empty() {
            bail!("LLM endpoint is empty");
        }
        let endpoint = endpoint.trim_end_matches('/').to_owned();
        reqwest::Url::parse(&endpoint).context("invalid LLM endpoint")?;
        Ok(Self {
            endpoint,
            api_key: env::var(api_key_env).unwrap_or_default(),
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(5 * 60))
                .build()?,
        })
    }

    async fn complete(
        &self,
        model: &str,
        prompt: &str,
        temperature: f64,
        max_tokens: usize,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        let request = CompletionRequest {
            model,
            messages: [Message {
                role: "user",
                content: prompt,
            }],
            temperature,
            max_tokens,
            stream: false,
            chat_template_kwargs: Thinking {
                enable_thinking: false,
            },
        };
        let mut builder = self
            .client
            .post(format!("{}/chat/completions", self.endpoint))
            .json(&request);
        if !self.api_key.is_empty() {
            builder = builder.bearer_auth(&self.api_key);
        }
        let response = tokio::select! {
            _ = cancellation.cancelled() => bail!("context canceled"),
            response = builder.send() => response.context("posting LLM request")?,
        };
        let status = response.status();
        let bytes = tokio::select! {
            _ = cancellation.cancelled() => bail!("context canceled"),
            bytes = response.bytes() => bytes.context("reading LLM response")?,
        };
        if !status.is_success() {
            if let Ok(parsed) = serde_json::from_slice::<CompletionResponse>(&bytes)
                && let Some(error) = parsed.error
            {
                bail!("LLM endpoint {status}: {}", error.message);
            }
            bail!("LLM endpoint returned {status}");
        }
        let parsed: CompletionResponse = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing LLM response (status {status})"))?;
        if let Some(error) = parsed.error {
            bail!("LLM error: {}", error.message);
        }
        let choice = parsed
            .choices
            .into_iter()
            .next()
            .context("LLM response has no choices")?;
        if choice.message.content.is_empty() && !choice.message.reasoning_content.is_empty() {
            bail!(
                "LLM produced reasoning only ({} chars, finish={:?})",
                choice.message.reasoning_content.len(),
                choice.finish_reason
            );
        }
        Ok(choice.message.content)
    }
}

pub async fn run_distillation_pass(
    cx: Cortex,
    config: &DistillationConfig,
    cancellation: &CancellationToken,
) -> Result<DistillationResult> {
    let candidates = cx.llm_candidates(config.window)?;
    let mut result = DistillationResult {
        considered: candidates.len(),
        ..DistillationResult::default()
    };
    if candidates.len() < 2 {
        return Ok(result);
    }
    let llm = HttpLlm::new(&config.endpoint, &config.api_key_env)?;
    let profile = Profile::from_name(&config.model_tier);
    let candidate_ids = candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect::<Vec<_>>();
    let vectors = cx.candidate_vectors(&candidate_ids)?;
    let groups = semantic_groups(candidates, vectors, profile.max_cluster_size());
    for (bucket, chunk) in groups {
        let chunk = chunk.as_slice();
        if cancellation.is_cancelled() {
            bail!("context canceled");
        }
        if chunk.len() < 2 {
            result.skipped += 1;
            result.cluster_results.push(ClusterResult {
                ids: ids(chunk),
                bucket,
                profile: profile.name().into(),
                outcome: "skipped".into(),
                reason: "singleton chunk after bucketing".into(),
                ..ClusterResult::default()
            });
            continue;
        }
        result.attempted += 1;
        let cluster = match build_cluster(&cx, chunk) {
            Ok(cluster) => cluster,
            Err(error) => {
                result.skipped += 1;
                result.cluster_results.push(ClusterResult {
                    ids: ids(chunk),
                    bucket,
                    profile: profile.name().into(),
                    outcome: "error".into(),
                    reason: format!("build cluster: {error}"),
                    ..ClusterResult::default()
                });
                eprintln!("consolidation build cluster failed: {error:#}");
                continue;
            }
        };
        let selected = chunk.to_vec();
        let sources = source_snapshot(&cluster);
        let mut distilled = None;
        let mut last_error = None;
        let mut subset = None;
        for _ in 0..=config.max_retries {
            match run_profile(
                &llm,
                profile,
                &config.model_name,
                &cluster,
                config.model_context_tokens,
                cancellation,
            )
            .await
            {
                Ok(value) => {
                    distilled = Some(value);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        if distilled.as_ref().is_some_and(|value| !value.cohesive) && cluster.len() >= 3 {
            match recover_related_subset(
                &llm,
                &config.model_name,
                &cluster,
                config.max_retries,
                config.model_context_tokens,
                cancellation,
            )
            .await
            {
                Ok(Some(indices)) => {
                    let related = indices
                        .iter()
                        .map(|index| chunk[*index].clone())
                        .collect::<Vec<_>>();
                    match build_cluster(&cx, &related) {
                        Ok(related_cluster) => {
                            let mut related_distilled = None;
                            let mut related_error = None;
                            for _ in 0..=config.max_retries {
                                match run_profile(
                                    &llm,
                                    profile,
                                    &config.model_name,
                                    &related_cluster,
                                    config.model_context_tokens,
                                    cancellation,
                                )
                                .await
                                {
                                    Ok(value) => {
                                        related_distilled = Some(value);
                                        break;
                                    }
                                    Err(error) => related_error = Some(error),
                                }
                            }
                            if let Some(value) = related_distilled.filter(|value| value.cohesive) {
                                subset = Some((related, source_snapshot(&related_cluster), value));
                            } else if let Some(error) = related_error {
                                eprintln!(
                                    "consolidation related-subset distillation failed: {error:#}"
                                );
                            }
                        }
                        Err(error) => {
                            eprintln!("consolidation related-subset load failed: {error:#}");
                        }
                    }
                }
                Ok(None) => {}
                Err(error) if !cancellation.is_cancelled() => {
                    eprintln!("consolidation related-subset selection failed: {error:#}");
                }
                Err(error) => return Err(error),
            }
        }
        if cancellation.is_cancelled() {
            bail!("context canceled");
        }
        let Some(distilled) = distilled else {
            if cancellation.is_cancelled() {
                bail!("context canceled");
            }
            let reason =
                last_error.map_or_else(|| "LLM request failed".into(), |error| error.to_string());
            if config.dry_run {
                eprintln!(
                    "consolidation cluster failed after retries; dry-run suppressed fallback: {reason}"
                );
                result.skipped += 1;
                result.cluster_results.push(ClusterResult {
                    ids: ids(chunk),
                    bucket,
                    profile: profile.name().into(),
                    outcome: "skipped".into(),
                    reason: format!("llm error (dry-run fallback suppressed): {reason}"),
                    sources,
                    ..ClusterResult::default()
                });
                continue;
            }
            eprintln!(
                "consolidation cluster failed after retries; using heuristic fallback: {reason}"
            );
            let promoted = heuristic_fallback(&cx, &selected, &config.heuristic);
            result.fallback_promotions += promoted;
            result.cluster_results.push(ClusterResult {
                ids: ids(&selected),
                bucket,
                profile: profile.name().into(),
                outcome: "fallback".into(),
                reason: format!("llm error, heuristic-promoted {promoted}: {reason}"),
                sources,
                ..ClusterResult::default()
            });
            continue;
        };
        let subset_used = subset.is_some();
        let (selected, sources, distilled) = match subset {
            Some((related, related_sources, related_distilled)) => {
                (related, related_sources, related_distilled)
            }
            None => (selected, sources, distilled),
        };
        if !distilled.cohesive {
            result.rejected += 1;
            result.cluster_results.push(ClusterResult {
                ids: ids(&selected),
                bucket,
                profile: profile.name().into(),
                outcome: "rejected".into(),
                reason: "cohesion gate returned no".into(),
                sources,
                ..ClusterResult::default()
            });
            continue;
        }
        let cluster_result = ClusterResult {
            ids: ids(&selected),
            bucket: bucket.clone(),
            profile: profile.name().into(),
            outcome: "distilled".into(),
            title: distilled.title.clone(),
            tags: distilled.tags.clone(),
            body: distilled.body.clone(),
            confidence: distilled.confidence,
            sources,
            ..ClusterResult::default()
        };
        if config.dry_run {
            result.distilled += 1;
            result.cluster_results.push(cluster_result);
            continue;
        }
        let spec = DistilledTraceSpec {
            title: distilled.title,
            body: distilled.body,
            tags: normalize_tags(distilled.tags),
            source_ids: selected
                .iter()
                .map(|candidate| candidate.id.clone())
                .collect(),
            model_name: config.model_name.clone(),
            model_tier_profile: profile.name().into(),
            cohesion_confidence: distilled.confidence,
            ..DistilledTraceSpec::default()
        };
        match cx.create_distilled_trace(spec) {
            Ok(_) => {
                result.distilled += 1;
                result.cluster_results.push(cluster_result);
            }
            Err(error) if subset_used => {
                result.skipped += 1;
                result.rejected += 1;
                result.cluster_results.push(ClusterResult {
                    ids: ids(chunk),
                    bucket,
                    profile: profile.name().into(),
                    outcome: "rejected".into(),
                    reason: format!(
                        "related-subset write failed: {error}; original cluster rejected"
                    ),
                    sources: source_snapshot(&cluster),
                    ..ClusterResult::default()
                });
                eprintln!("consolidation related-subset write failed: {error:#}");
            }
            Err(error) => {
                result.skipped += 1;
                result.cluster_results.push(ClusterResult {
                    outcome: "error".into(),
                    reason: format!("submit: {error}"),
                    ..cluster_result
                });
                eprintln!("consolidation distilled trace write failed: {error:#}");
            }
        }
    }
    Ok(result)
}

fn ids(candidates: &[PromotionCandidate]) -> Vec<String> {
    candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect()
}

fn source_snapshot(cluster: &[TraceInput]) -> Vec<SourceTrace> {
    cluster
        .iter()
        .map(|trace| SourceTrace {
            id: trace.id.clone(),
            title: trace.title.clone(),
            tags: trace.tags.clone(),
            body: trace.body.clone(),
        })
        .collect()
}

fn semantic_groups(
    candidates: Vec<PromotionCandidate>,
    vectors: Vec<(String, String, Vec<f32>)>,
    max_cluster_size: usize,
) -> Vec<(String, Vec<PromotionCandidate>)> {
    let vectors = vectors
        .into_iter()
        .map(|(id, model, vector)| (id, (model, vector)))
        .collect::<BTreeMap<_, _>>();
    let mut by_model = BTreeMap::<String, Vec<(PromotionCandidate, Vec<f32>)>>::new();
    let mut legacy = Vec::new();
    for candidate in candidates {
        let Some((model, vector)) = vectors.get(&candidate.id).cloned() else {
            legacy.push(candidate);
            continue;
        };
        by_model.entry(model).or_default().push((candidate, vector));
    }
    let mut groups = Vec::new();
    for (_, mut items) in by_model {
        items.sort_by(|left, right| left.0.id.cmp(&right.0.id));
        let threshold = semantic_threshold(items.len());
        let mut remaining = items;
        while remaining.len() >= 2 {
            let Some((left, right)) = strongest_pair(&remaining, threshold) else {
                break;
            };
            let mut cluster = vec![remaining[left].clone(), remaining[right].clone()];
            let mut next = Vec::new();
            for (index, item) in remaining.into_iter().enumerate() {
                if index == left || index == right {
                    continue;
                }
                if cluster.iter().all(|member| {
                    embedding::cosine(&member.1, &item.1).is_some_and(|score| score >= threshold)
                }) {
                    cluster.push(item);
                } else {
                    next.push(item);
                }
            }
            remaining = next;
            let candidates = cluster
                .into_iter()
                .map(|(candidate, _)| candidate)
                .collect::<Vec<_>>();
            let bucket = legacy_bucket(&candidates[0]);
            groups.push((bucket, candidates));
        }
        legacy.extend(remaining.into_iter().map(|(candidate, _)| candidate));
    }
    groups.extend(group_candidates(legacy));
    groups
        .into_iter()
        .flat_map(|(bucket, group)| {
            group
                .chunks(max_cluster_size)
                .map(move |chunk| (bucket.clone(), chunk.to_vec()))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn strongest_pair(
    items: &[(PromotionCandidate, Vec<f32>)],
    threshold: f64,
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize, f64)> = None;
    for left in 0..items.len() {
        for right in left + 1..items.len() {
            let Some(score) = embedding::cosine(&items[left].1, &items[right].1) else {
                continue;
            };
            if score >= threshold && best.is_none_or(|(_, _, best_score)| score > best_score) {
                best = Some((left, right, score));
            }
        }
    }
    best.map(|(left, right, _)| (left, right))
}

fn semantic_threshold(candidate_count: usize) -> f64 {
    match candidate_count {
        0..=4 => 0.82,
        5..=19 => 0.78,
        _ => 0.72,
    }
}

fn legacy_bucket(candidate: &PromotionCandidate) -> String {
    let trace_type = if candidate.trace_type.is_empty() {
        "none"
    } else {
        &candidate.trace_type
    };
    format!("{trace_type}|{}", legacy_day(&candidate.created_at))
}

fn legacy_day(created_at: &str) -> &str {
    created_at
        .char_indices()
        .nth(10)
        .map_or(created_at, |(index, _)| &created_at[..index])
}

fn recovery_prompt_with_sources(sources: &str) -> String {
    format!(
        r#"These short-term memories were judged not cohesive as one group. Select only traces that share one specific topic, project, decision, or ongoing investigation.

{sources}

Respond with JSON only: {{"trace_numbers":[1,2]}}. Use the displayed trace numbers. Select at least two traces, but not the whole group. If no related pair exists, respond {{"trace_numbers":[]}}."#
    )
}

fn recover_related_subset_prompt(cluster: &[TraceInput]) -> String {
    recovery_prompt_with_sources(&format_traces(cluster, 800))
}

fn recover_related_subset_prompt_with_budget(
    cluster: &[TraceInput],
    context_tokens: usize,
) -> Result<String> {
    let sources = format_traces_with_token_budget(
        cluster,
        recovery_prompt_with_sources,
        context_tokens,
        120,
    )?;
    Ok(recovery_prompt_with_sources(&sources))
}

fn json_object(raw: &str) -> Result<serde_json::Value> {
    let source = raw.trim();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(source)
        && value.is_object()
    {
        return Ok(value);
    }
    let mut start = None;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, character) in source.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    start = Some(index);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let start = start.take().expect("object start is tracked");
                    let end = index + character.len_utf8();
                    if let Ok(value) =
                        serde_json::from_str::<serde_json::Value>(&source[start..end])
                    {
                        return Ok(value);
                    }
                }
            }
            _ => {}
        }
    }
    serde_json::from_str(source).context("LLM JSON response must contain an object")
}

fn parse_related_indices(cluster: &[TraceInput], raw: &str) -> Result<Option<Vec<usize>>> {
    #[derive(Deserialize)]
    struct Selection {
        trace_numbers: Vec<usize>,
    }
    let selection: Selection = serde_json::from_value(
        json_object(raw).context("related-subset selection JSON parse failed")?,
    )
    .context("related-subset selection JSON parse failed")?;
    let numbers = selection.trace_numbers;
    if numbers.is_empty() {
        return Ok(None);
    }
    if numbers.len() < 2 {
        bail!("related-subset selection must contain at least two trace numbers");
    }
    let mut seen = BTreeSet::new();
    let mut indices = Vec::with_capacity(numbers.len());
    for number in numbers {
        let Some(index) = number.checked_sub(1) else {
            bail!("related-subset trace numbers must be one-based positive integers");
        };
        if index >= cluster.len() {
            bail!("related-subset trace number {number} is out of range");
        }
        if !seen.insert(index) {
            bail!("related-subset trace number {number} is duplicated");
        }
        indices.push(index);
    }
    if indices.len() >= cluster.len() {
        bail!("related-subset selection must be a proper subset of the group");
    }
    Ok(Some(indices))
}

fn group_candidates(
    candidates: Vec<PromotionCandidate>,
) -> BTreeMap<String, Vec<PromotionCandidate>> {
    let mut groups = BTreeMap::new();
    for candidate in candidates {
        if candidate.id.is_empty() {
            continue;
        }
        groups
            .entry(legacy_bucket(&candidate))
            .or_insert_with(Vec::new)
            .push(candidate);
    }
    groups
}

fn build_cluster(cx: &Cortex, candidates: &[PromotionCandidate]) -> Result<Vec<TraceInput>> {
    candidates
        .iter()
        .map(|candidate| {
            let (row, trace) = cx.get_trace(&candidate.id)?;
            Ok(TraceInput {
                id: row.id,
                title: row.title,
                tags: row.tags,
                body: trace.body,
            })
        })
        .collect()
}

async fn recover_related_subset(
    llm: &HttpLlm,
    model: &str,
    cluster: &[TraceInput],
    max_retries: usize,
    model_context_tokens: Option<usize>,
    cancellation: &CancellationToken,
) -> Result<Option<Vec<usize>>> {
    if cluster.len() < 3 {
        return Ok(None);
    }
    let prompt = match model_context_tokens {
        Some(context_tokens) => recover_related_subset_prompt_with_budget(cluster, context_tokens)?,
        None => recover_related_subset_prompt(cluster),
    };
    let mut last_error = None;
    for _ in 0..=max_retries {
        match llm.complete(model, &prompt, 0.0, 120, cancellation).await {
            Ok(raw) => match parse_related_indices(cluster, &raw) {
                Ok(selection) => return Ok(selection),
                Err(error) => {
                    eprintln!(
                        "consolidation related-subset response shape: chars={} lines={} first={:?} braces={} quotes={}",
                        raw.chars().count(),
                        raw.lines().count(),
                        raw.lines()
                            .next()
                            .unwrap_or_default()
                            .chars()
                            .take(48)
                            .collect::<String>()
                            .chars()
                            .map(|c| if c.is_alphanumeric() || c.is_whitespace() {
                                c
                            } else {
                                '?'
                            })
                            .collect::<String>(),
                        raw.contains('{'),
                        raw.contains('"')
                    );
                    last_error = Some(error);
                }
            },
            Err(error) => {
                if cancellation.is_cancelled() {
                    return Err(error);
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("related-subset selection failed")))
}

async fn run_profile(
    llm: &HttpLlm,
    profile: Profile,
    model: &str,
    cluster: &[TraceInput],
    model_context_tokens: Option<usize>,
    cancellation: &CancellationToken,
) -> Result<Distillation> {
    match profile {
        Profile::Frontier => {
            run_frontier(llm, model, cluster, model_context_tokens, cancellation).await
        }
        Profile::Small | Profile::Large => {
            let sources = if let Some(context_tokens) = model_context_tokens {
                format_traces_with_token_budget(
                    cluster,
                    |sources| {
                        let cohesion = cohesion_prompt(cluster.len(), sources);
                        let template = template_prompt(cluster.len(), sources);
                        if estimate_tokens(&cohesion) > estimate_tokens(&template) {
                            cohesion
                        } else {
                            template
                        }
                    },
                    context_tokens,
                    800,
                )?
            } else {
                let limit = if matches!(profile, Profile::Small) {
                    300
                } else {
                    400
                };
                format_traces(cluster, limit)
            };
            let cohesion = cohesion_prompt(cluster.len(), &sources);
            let answer = llm
                .complete(model, &cohesion, 0.0, 16, cancellation)
                .await?;
            if !parse_cohesion(&answer) {
                return Ok(Distillation::default());
            }
            let template = template_prompt(cluster.len(), &sources);
            let raw = llm
                .complete(model, &template, 0.2, 800, cancellation)
                .await?;
            let mut distilled = match parse_template(&raw) {
                Ok(distilled) => distilled,
                Err(error) => {
                    eprintln!(
                        "consolidation template response shape: chars={} lines={} labels={:?}",
                        raw.chars().count(),
                        raw.lines().count(),
                        raw.lines()
                            .filter_map(|line| template_field(line))
                            .map(|(label, _)| label)
                            .collect::<Vec<_>>()
                    );
                    return Err(error);
                }
            };
            distilled.cohesive = true;
            if matches!(profile, Profile::Large) {
                let confidence = confidence_prompt(&distilled, &sources);
                let fits_context = model_context_tokens.is_none_or(|context_tokens| {
                    estimate_tokens(&confidence).saturating_add(120) <= context_tokens
                });
                if fits_context
                    && let Ok(raw) = llm
                        .complete(model, &confidence, 0.0, 120, cancellation)
                        .await
                {
                    distilled.confidence = parse_confidence(&raw);
                }
            }
            Ok(distilled)
        }
    }
}

async fn run_frontier(
    llm: &HttpLlm,
    model: &str,
    cluster: &[TraceInput],
    model_context_tokens: Option<usize>,
    cancellation: &CancellationToken,
) -> Result<Distillation> {
    let sources = if let Some(context_tokens) = model_context_tokens {
        format_traces_with_token_budget(
            cluster,
            |sources| frontier_prompt(cluster.len(), sources),
            context_tokens,
            1_200,
        )?
    } else {
        format_traces(cluster, 800)
    };
    let prompt = frontier_prompt(cluster.len(), &sources);
    let raw = llm
        .complete(model, &prompt, 0.2, 1200, cancellation)
        .await?;
    parse_frontier(&raw)
}

fn cohesion_prompt(trace_count: usize, sources: &str) -> String {
    format!(
        r#"Below are {trace_count} short-term memories from a Noema cortex.

Would a single consolidated summary of these be more useful than keeping them as separate short-term memories?

Answer yes if they share a specific common thread. Each of these counts:
- same topic, project, agent session, or line of investigation
- same recurring activity across time (multiple session summaries, multiple heartbeat checks, multiple cron logs, multiple daily status reports) — a time-series of the same activity is cohesive even when individual entries are thin
- same debugging or troubleshooting effort (even across multiple steps)

Answer no if the memories are about different subjects, even if they share superficial features like the same day, the same author, or the same tag. A cluster containing "movie notes", "architecture docs", and "shopping list" is not cohesive even if they were all created on the same Tuesday. If you'd have to write an umbrella like "various activities", "mixed updates", or "general work" to summarize them together, the answer is no.

A shared word or name is also superficial when it refers to different entities. For example, notes about Java the island, Java coffee, and the Java programming language are not one topic merely because they contain "Java".

{sources}

Answer with a single word on one line, with no other text: yes or no."#
    )
}

fn template_prompt(trace_count: usize, sources: &str) -> String {
    format!(
        r#"Below are {trace_count} short-term memories from a Noema cortex that are cohesive enough to consolidate. Write one consolidated memory for the mid-term tier.

{sources}

Grounding rules:
- Only reference entities, projects, tools, people, or topics that actually appear in the memories above. Do not invent, add, or infer topics that are not explicitly present.
- Preserve specific named entities verbatim: skill names, tool names, identifiers, file paths, error strings, bug references, proper nouns. If a source mentions "service-integration-token-expiration" or "*.example.net_ecc TLS glob bug" or "ssh-key-troubleshooting skill", the body should name those specifics rather than flattening them to generic prose like "various skills" or "network issues". The mid-term memory loses all its value if the concrete artifacts disappear.
- The title must describe what the memories are actually about, not what they might relate to. If the cluster is about one thing (e.g. all deployment sessions), the title should name that one thing — do not add unrelated subjects to make the title sound broader.
- Tags should come from the source memories' tags or from terms that appear literally in the bodies.
- The title and body must state the durable memory directly. Do not discuss source formatting, tags, trace IDs, memory tiers, consolidation, or evaluation mechanics unless those are explicitly the subject of the source bodies.

Fill in each field exactly. Do not add other fields, do not omit any:

Title: <one line, <=100 chars, no date prefix>
Tags: <comma-separated list, 1-8 tags, each tag lowercase-kebab-case>
Body: <1-3 paragraphs distilling the cluster>

Tag format rules: each tag must be a single token in lowercase-kebab-case. Good: "mcp-server", "career-goals", "multi-agent", "fastmail-api". Bad: "MCP Server", "AI SME", "Hugging Face", "Memory Consolidation". If a concept naturally has spaces, join the words with hyphens and lowercase them. Never use spaces inside a tag."#
    )
}

fn confidence_prompt(distilled: &Distillation, sources: &str) -> String {
    let title = &distilled.title;
    let tags = distilled.tags.join(", ");
    let body = &distilled.body;
    format!(
        r#"You just wrote this consolidation:

Title: {title}
Tags: {tags}
Body: {body}

From these source memories:

{sources}

Rate how well the consolidation preserves the source information on this calibrated scale:

  10 = every specific fact, name, and detail from every source is preserved
  7-9 = all key points preserved, minor details omitted
  4-6 = general theme preserved, specific facts lost
  1-3 = only a vague umbrella description

Be strict. Most summaries fall in the 4-8 range.

Answer in exactly this format, nothing else:
<one-sentence justification>
<integer 1-10>"#
    )
}

fn frontier_prompt(trace_count: usize, sources: &str) -> String {
    format!(
        r#"Below are {trace_count} short-term memories from a Noema cortex. Your job is to decide whether they belong together (same topic / same decision / same ongoing work) and, if so, to distill them into a single consolidated memory for the mid-term tier.

{sources}

Decision and grounding rules:
- Set cohesive to true only when the memories share a specific topic, project, recurring activity, or line of investigation. Shared dates, authors, tags, or words are not enough.
- A shared word or name is superficial when it refers to different entities. For example, notes about Java the island, Java coffee, and the Java programming language are not one topic merely because they contain "Java".
- Only reference entities, projects, tools, people, or topics that actually appear in the memories above. Do not invent, add, or infer topics that are not explicitly present.
- Preserve specific named entities verbatim: skill names, tool names, identifiers, file paths, error strings, bug references, proper nouns, and numeric values.
- The title must describe what the memories are actually about, not what they might relate to. Tags should come from source tags or terms that appear literally in the source bodies.
- The title and body must state the durable memory directly. Do not discuss source formatting, tags, trace IDs, memory tiers, consolidation, or evaluation mechanics unless those are explicitly the subject of the source bodies.

Respond with a JSON object and nothing else:

{{
  "cohesive": <true|false>,
  "title": "<=100 chars, one line, no date prefix",
  "tags": ["tag1", "tag2", ...],          // 1-8 tags
  "body": "1-3 paragraphs distilling the cluster",
  "confidence": <0.0-1.0>                  // how confident you are the distillation preserves the essential information
}}

If "cohesive" is false, the other fields may be null or omitted."#
    )
}

fn format_traces(cluster: &[TraceInput], body_limit: usize) -> String {
    let mut output = String::new();
    for (index, trace) in cluster.iter().enumerate() {
        let mut characters = trace.body.chars();
        let body: String = characters.by_ref().take(body_limit).collect();
        let truncated = characters.next().is_some();
        output.push_str(&format!(
            "--- Trace {} ---\nTitle: {}\n",
            index + 1,
            trace.title
        ));
        if !trace.tags.is_empty() {
            output.push_str(&format!("Tags: {}\n", trace.tags.join(", ")));
        }
        output.push_str(&format!(
            "Body:\n{}{}\n\n",
            body,
            if truncated { "\n[…truncated]" } else { "" }
        ));
    }
    output
}

fn parse_frontier(raw: &str) -> Result<Distillation> {
    #[derive(Deserialize)]
    struct Body {
        cohesive: bool,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        tags: Option<Vec<String>>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        confidence: f64,
    }
    let body: Body =
        serde_json::from_value(json_object(raw).context("frontier JSON parse failed")?)
            .context("frontier JSON parse failed")?;
    let distilled = Distillation {
        cohesive: body.cohesive,
        title: body.title.unwrap_or_default().trim().into(),
        tags: body.tags.unwrap_or_default(),
        body: body.body.unwrap_or_default().trim().into(),
        confidence: body.confidence,
    };
    if distilled.cohesive {
        validate_distillation_shape(&distilled)?;
    }
    Ok(distilled)
}

fn parse_template(raw: &str) -> Result<Distillation> {
    let mut distilled = Distillation::default();
    let mut body = Vec::new();
    let mut in_body = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if !in_body {
            if let Some((label, value)) = template_field(trimmed) {
                match label {
                    "title" => distilled.title = value.trim().into(),
                    "tags" => {
                        distilled.tags = value
                            .split(',')
                            .map(str::trim)
                            .filter(|tag| !tag.is_empty())
                            .map(str::to_owned)
                            .collect();
                    }
                    "body" => {
                        in_body = true;
                        if !value.trim().is_empty() {
                            body.push(value.trim());
                        }
                    }
                    _ => {}
                }
            }
        } else {
            body.push(line);
        }
    }
    distilled.body = body.join("\n").trim().into();
    validate_distillation_shape(&distilled)?;
    Ok(distilled)
}

fn template_field(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let heading = line
        .trim_start_matches('#')
        .ne(line)
        .then(|| line.trim_start_matches('#').trim_start());
    let (raw_label, value) = match line.split_once(':') {
        Some((label, value)) => (label, value),
        None if heading.is_some() => (heading.unwrap_or(line), ""),
        None => return None,
    };
    let label = raw_label.trim_matches(|character: char| {
        character.is_whitespace() || matches!(character, '*' | '_' | '`' | '#')
    });
    let label = match label.to_ascii_lowercase().as_str() {
        "title" => "title",
        "tags" => "tags",
        "body" => "body",
        _ => return None,
    };
    let value = value.trim_start();
    let marker = raw_label
        .trim_start()
        .chars()
        .take_while(|character| matches!(character, '*' | '_' | '`'))
        .collect::<String>();
    let value = if !marker.is_empty() && value.starts_with(&marker) {
        &value[marker.len()..]
    } else {
        value
    };
    Some((label, value))
}

fn validate_distillation_shape(distilled: &Distillation) -> Result<()> {
    if distilled.title.is_empty() {
        bail!("title is required");
    }
    if distilled.body.is_empty() {
        bail!("body is required");
    }
    let title_chars = distilled.title.chars().count();
    if title_chars > 100 {
        bail!("title exceeds 100 characters (actual: {title_chars})");
    }
    let lower_title = distilled.title.to_ascii_lowercase();
    if lower_title.contains("tags:") || lower_title.contains("body:") {
        bail!("title contains an inline field label");
    }
    if distilled.tags.is_empty() {
        bail!("at least one tag is required");
    }
    if distilled.tags.len() > 8 {
        bail!("tag count {} exceeds maximum 8", distilled.tags.len());
    }
    Ok(())
}

fn parse_confidence(raw: &str) -> f64 {
    raw.split(|character: char| !character.is_ascii_digit())
        .filter_map(|part| part.parse::<u8>().ok())
        .rfind(|score| *score <= 10)
        .map_or(0.0, |score| f64::from(score) / 10.0)
}

fn parse_cohesion(raw: &str) -> bool {
    let value = raw.trim_start().to_ascii_lowercase();
    value
        .strip_prefix("yes")
        .is_some_and(|rest| rest.chars().next().is_none_or(|ch| !ch.is_alphanumeric()))
}

fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::new();
    for tag in tags {
        let mut output = String::new();
        let mut hyphen = false;
        for character in tag.trim().to_ascii_lowercase().chars() {
            if character.is_ascii_alphanumeric() || character == '_' {
                output.push(character);
                hyphen = false;
            } else if matches!(character, '-' | ' ' | '\t' | '/' | '.' | ',')
                && !hyphen
                && !output.is_empty()
            {
                output.push('-');
                hyphen = true;
            }
        }
        let output = output.trim_end_matches('-').to_owned();
        if output.len() >= 2 && !normalized.contains(&output) {
            normalized.push(output);
        }
    }
    normalized
}

fn heuristic_fallback(
    cx: &Cortex,
    candidates: &[PromotionCandidate],
    config: &HeuristicConfig,
) -> usize {
    candidates
        .iter()
        .filter(|candidate| score_candidate(candidate, config) >= config.promotion_threshold)
        .filter(|candidate| match cx.promote(&candidate.id, "mid") {
            Ok(()) => true,
            Err(error) => {
                eprintln!(
                    "consolidation fallback promote failed id={}: {error:#}",
                    candidate.id
                );
                false
            }
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontier_parser_accepts_fences_and_rejects_incomplete_cohesive_output() {
        let parsed = parse_frontier(
            "```json\n{\"cohesive\":true,\"title\":\"Result\",\"tags\":[\"MCP Server\"],\"body\":\"Body\",\"confidence\":0.8}\n```",
        )
        .unwrap();
        assert!(parsed.cohesive);
        assert_eq!(parsed.confidence, 0.8);
        assert!(parse_frontier(r#"{"cohesive":true}"#).is_err());
        assert!(!parse_frontier(r#"{"cohesive":false}"#).unwrap().cohesive);
    }

    #[test]
    fn tag_and_template_normalization_matches_public_shape() {
        assert_eq!(
            normalize_tags(vec!["MCP Server".into(), "mcp-server".into(), "x".into()]),
            vec!["mcp-server"]
        );
        for raw in [
            "Title: T\nTags: A, b\nBody: first\nsecond",
            "**Title:** T\n**Tags:** A, b\n**Body:** first\nsecond",
            "### Title: T\n### Tags: A, b\n### Body: first\nsecond",
            "Title: T\nTags: A, b\n### Body\nfirst\nsecond",
        ] {
            let parsed = parse_template(raw).unwrap();
            assert_eq!(parsed.title, "T");
            assert_eq!(parsed.body, "first\nsecond");
        }
        assert_eq!(parse_confidence("Looks good.\n8"), 0.8);
        assert!(parse_cohesion(" yes."));
        assert!(!parse_cohesion("yesterday"));
    }

    #[test]
    fn malformed_template_shapes_fail_closed_with_specific_errors() {
        let cases = [
            (
                "Title: T\nTags:\nBody: B".to_owned(),
                "at least one tag is required",
            ),
            ("Tags: x\nBody: B".to_owned(), "title is required"),
            (
                "Title: T, Tags: x\nBody: B".to_owned(),
                "title contains an inline field label",
            ),
            (
                format!("Title: {}\nTags: x\nBody: B", "x".repeat(101)),
                "title exceeds 100 characters (actual: 101)",
            ),
            (
                "Title: T\nTags: a, b, c, d, e, f, g, h, i\nBody: B".to_owned(),
                "tag count 9 exceeds maximum 8",
            ),
            ("Title: T\nTags: x\n".to_owned(), "body is required"),
        ];
        for (raw, expected) in cases {
            let error = parse_template(&raw).unwrap_err().to_string();
            assert!(
                error.contains(expected),
                "expected {error:?} to contain {expected:?}"
            );
        }
    }

    #[test]
    fn model_input_omits_internal_trace_ids() {
        let cluster = vec![TraceInput {
            id: "20260420-private-source".into(),
            title: "Source title".into(),
            tags: vec!["source".into()],
            body: "Source body".into(),
        }];
        let formatted = format_traces(&cluster, 300);
        assert!(!formatted.contains("20260420-private-source"));
        assert!(!formatted.contains("id="));
        assert!(formatted.contains("--- Trace 1 ---"));
    }

    #[test]
    fn recovery_prompt_uses_bounded_unicode_safe_trace_formatting() {
        let cluster = ["é", "你", "😀"]
            .into_iter()
            .enumerate()
            .map(|(index, character)| TraceInput {
                id: format!("20261229-private-source-{index}"),
                title: format!("Title {index}"),
                tags: vec![],
                body: character.repeat(801),
            })
            .collect::<Vec<_>>();
        let prompt = recover_related_subset_prompt(&cluster);
        assert!(!prompt.contains("20261229-private-source"));
        for character in ["é", "你", "😀"] {
            assert_eq!(prompt.matches(character).count(), 800);
            assert!(!prompt.contains(&character.repeat(801)));
        }
        assert_eq!(prompt.matches("[…truncated]").count(), 3);
        assert!(prompt.contains("Title 0"));
    }

    #[test]
    fn missing_vectors_use_one_legacy_day_type_group() {
        let candidates = vec![
            candidate("b", "fact", "2026-12-08T00:00:00Z"),
            candidate("a", "fact", "2026-12-08T00:00:00Z"),
        ];
        let groups = semantic_groups(candidates, vec![], 20);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, "fact|2026-12-08");
        assert_eq!(groups[0].1.len(), 2);
    }

    #[test]
    fn legacy_day_extraction_preserves_character_boundaries() {
        assert_eq!(legacy_day("2026-12-08T00:00:00Z"), "2026-12-08");
        assert_eq!(legacy_day("ééééééééééé"), "éééééééééé");
        let candidate = candidate("unicode", "fact", "ééééééééééé");
        assert_eq!(
            legacy_bucket(&candidate),
            format!("fact|{}", "é".repeat(10))
        );
    }

    fn candidate(id: &str, kind: &str, day: &str) -> PromotionCandidate {
        PromotionCandidate {
            id: id.into(),
            trace_type: kind.into(),
            created_at: day.into(),
            ..Default::default()
        }
    }

    #[test]
    fn semantic_groups_cross_days_and_types_and_keep_unmatched_candidates_in_legacy_groups() {
        let candidates = vec![
            candidate("c", "observation", "2026-12-08T00:00:00Z"),
            candidate("a", "fact", "2026-12-01T00:00:00Z"),
            candidate("b", "note", "2026-12-08T00:00:00Z"),
        ];
        let vectors = vec![
            ("a".into(), "fixture-model".into(), vec![1.0, 0.0]),
            ("b".into(), "fixture-model".into(), vec![0.99, 0.01]),
            ("c".into(), "fixture-model".into(), vec![0.0, 1.0]),
        ];
        let groups = semantic_groups(candidates, vectors, 20);
        let related = groups.iter().find(|(_, group)| group.len() == 2).unwrap();
        assert_eq!(
            related
                .1
                .iter()
                .map(|candidate| candidate.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(groups.iter().any(|(bucket, group)| {
            bucket == "observation|2026-12-08" && group.len() == 1 && group[0].id == "c"
        }));
        assert_eq!(
            groups.iter().map(|(_, group)| group.len()).sum::<usize>(),
            3
        );
    }

    #[test]
    fn semantic_groups_are_deterministic_and_do_not_compare_models() {
        let candidates = vec![
            candidate("b", "fact", "2026-12-08T00:00:00Z"),
            candidate("a", "fact", "2026-12-08T00:00:00Z"),
        ];
        let vectors = vec![
            ("b".into(), "model-b".into(), vec![1.0, 0.0]),
            ("a".into(), "model-a".into(), vec![1.0, 0.0]),
        ];
        let groups = semantic_groups(candidates.clone(), vectors.clone(), 20);
        assert_eq!(groups, semantic_groups(candidates, vectors, 20));
        assert_eq!(
            groups.iter().map(|(_, group)| group.len()).sum::<usize>(),
            2
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].1.len(), 2);
        assert!(groups[0].0.starts_with("fact|"));
    }

    #[test]
    fn related_subset_parser_accepts_only_a_proper_unique_pair() {
        let cluster = (0..3)
            .map(|index| TraceInput {
                id: index.to_string(),
                title: "title".into(),
                tags: vec![],
                body: "body".into(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            parse_related_indices(&cluster, r#"{"trace_numbers":[1,3]}"#).unwrap(),
            Some(vec![0, 2])
        );
        for raw in [
            "```json\n{\"trace_numbers\":[1,3]}\n```",
            "```\n{\"trace_numbers\":[1,3]}\n```",
        ] {
            assert_eq!(
                parse_related_indices(&cluster, raw).unwrap(),
                Some(vec![0, 2])
            );
        }
        for raw in [
            r#"{"trace_numbers":[]}"#,
            r#"Here is the selection: {"trace_numbers":[1,3]}"#,
            "```selection\n{\"trace_numbers\":[1,3]}\n```",
            r#"Before {"trace_numbers":[], "note":"a } brace in a string"} after"#,
        ] {
            let expected = if raw.contains("[1,3]") {
                Some(vec![0, 2])
            } else {
                None
            };
            assert_eq!(parse_related_indices(&cluster, raw).unwrap(), expected);
        }
        for raw in [
            r#"{"trace_numbers":[1]}"#,
            r#"{"trace_numbers":[1,2,3]}"#,
            r#"{"trace_numbers":[0,2]}"#,
            r#"{"trace_numbers":[1,4]}"#,
            r#"{"trace_numbers":[1,1]}"#,
        ] {
            assert!(parse_related_indices(&cluster, raw).is_err(), "{raw}");
        }
        let error = parse_related_indices(&cluster, "not json").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("related-subset selection JSON parse failed"),
            "unexpected error: {error:#}"
        );

        let four = (0..4)
            .map(|index| TraceInput {
                id: index.to_string(),
                title: "title".into(),
                tags: vec![],
                body: "body".into(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            parse_related_indices(&four, r#"{"trace_numbers":[1,2,3]}"#).unwrap(),
            Some(vec![0, 1, 2])
        );
        assert!(parse_related_indices(&four, r#"{"trace_numbers":[1,1,2]}"#).is_err());
        assert!(parse_related_indices(&four, r#"{"trace_numbers":[1,2,3,4]}"#).is_err());
    }

    #[tokio::test]
    async fn mixed_group_recovers_related_subset_and_writes_only_its_lineage() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};

        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = calls.clone();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |Json(request): Json<Value>| {
                let recorded = recorded.clone();
                async move {
                    let prompt = request["messages"][0]["content"].as_str().unwrap().to_owned();
                    let content = if prompt.contains("Select only traces") {
                        let mut calls = recorded.lock().unwrap();
                        calls.push("select".into());
                        let selection_count = calls.iter().filter(|call| *call == "select").count();
                        drop(calls);
                        if selection_count == 1 {
                            return Json(json!({
                                "choices":[{"message":{"role":"assistant","content":"not json"},"finish_reason":"stop"}]
                            }));
                        }
                        let mut related = Vec::new();
                        for (number, title) in [
                            (1, "Issue 266 first fix"),
                            (2, "Fedora Tailscale repo"),
                            (3, "Issue 266 second fix"),
                        ] {
                            let marker = format!("--- Trace {number} ---");
                            let start = prompt.find(&marker).unwrap();
                            let end = prompt[start + marker.len()..]
                                .find("--- Trace ")
                                .map(|offset| start + marker.len() + offset)
                                .unwrap_or(prompt.len());
                            if prompt[start..end].contains(title) && title.contains("Issue 266") {
                                related.push(number);
                            }
                        }
                        format!("```json\n{}\n```", json!({"trace_numbers":related}))
                    } else if prompt.contains("JSON object") {
                        let mut calls = recorded.lock().unwrap();
                        calls.push("frontier".into());
                        if calls.len() == 1 {
                            json!({"cohesive":false}).to_string()
                        } else {
                            assert!(!prompt.contains("Fedora Tailscale"));
                            assert!(prompt.contains("Issue 266 first fix"));
                            assert!(prompt.contains("Issue 266 second fix"));
                            json!({
                                "cohesive":true,
                                "title":"Issue 266 fix",
                                "tags":["noema"],
                                "body":"The related issue 266 notes share one fix.",
                                "confidence":0.9
                            }).to_string()
                        }
                    } else {
                        panic!("unexpected prompt: {prompt}")
                    };
                    Json(json!({
                        "choices":[{"message":{"role":"assistant","content":content},"finish_reason":"stop"}]
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let temp = tempfile::tempdir().unwrap();
        Cortex::create("recovery", temp.path()).unwrap();
        let cx = Cortex::open("recovery", temp.path().join("recovery")).unwrap();
        let mut ids = Vec::new();
        for (title, kind, body) in [
            (
                "Issue 266 first fix",
                "fact",
                "Fix the first Noema issue 266 regression.",
            ),
            (
                "Fedora Tailscale repo",
                "fact",
                "Fedora Tailscale repository note.",
            ),
            (
                "Issue 266 second fix",
                "fact",
                "Fix the second Noema issue 266 regression.",
            ),
        ] {
            let mut source = crate::trace::Trace::new(title, kind, "", vec![], body);
            source.frontmatter.created = "2026-12-08T00:00:00Z".into();
            cx.add(&mut source).unwrap();
            ids.push(source.frontmatter.id);
        }
        let config = DistillationConfig {
            window: Duration::from_secs(24 * 60 * 60 * 30),
            model_tier: "frontier".into(),
            model_name: "fixture-model".into(),
            endpoint,
            api_key_env: "UNUSED_FIXTURE_KEY".into(),
            max_retries: 1,
            dry_run: false,
            heuristic: HeuristicConfig::default(),
            model_context_tokens: None,
        };
        let root = cx.dir.clone();
        let name = cx.name.clone();
        let result = run_distillation_pass(cx, &config, &CancellationToken::new())
            .await
            .unwrap();
        server.abort();
        let cx = Cortex::open(name, root).unwrap();

        assert_eq!(result.considered, 3);
        assert_eq!(result.attempted, 1);
        assert_eq!(result.distilled, 1);
        assert_eq!(result.rejected, 0);
        assert_eq!(result.cluster_results.len(), 1);
        let cluster = &result.cluster_results[0];
        let mut expected = vec![ids[0].clone(), ids[2].clone()];
        expected.sort();
        let mut actual = cluster.ids.clone();
        actual.sort();
        assert_eq!(actual, expected);
        assert_eq!(cluster.sources.len(), 2);
        assert!(!cluster.sources.iter().any(|source| source.id == ids[1]));
        assert_eq!(
            *calls.lock().unwrap(),
            ["frontier", "select", "select", "frontier"]
        );

        let distilled = cx
            .list(&crate::cortex::ListOptions::default())
            .unwrap()
            .into_iter()
            .find(|row| row.title == "Issue 266 fix")
            .unwrap();
        let mut expected_lineage = vec![ids[0].clone(), ids[2].clone()];
        expected_lineage.sort();
        let mut actual_lineage = distilled.derived_from;
        actual_lineage.sort();
        assert_eq!(actual_lineage, expected_lineage);
        assert!(!actual_lineage.contains(&ids[1]));
    }

    #[tokio::test]
    async fn failed_related_subset_preserves_original_rejection() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};

        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorded = calls.clone();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |Json(request): Json<Value>| {
                let recorded = recorded.clone();
                async move {
                    let prompt = request["messages"][0]["content"].as_str().unwrap().to_owned();
                    let content = if prompt.contains("Select only traces") {
                        recorded.lock().unwrap().push("select".into());
                        r#"{"trace_numbers":[1,1]}"#.to_owned()
                    } else {
                        recorded.lock().unwrap().push("frontier".into());
                        json!({"cohesive":false}).to_string()
                    };
                    Json(json!({
                        "choices":[{"message":{"role":"assistant","content":content},"finish_reason":"stop"}]
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let temp = tempfile::tempdir().unwrap();
        Cortex::create("recovery-failure", temp.path()).unwrap();
        let cx = Cortex::open("recovery-failure", temp.path().join("recovery-failure")).unwrap();
        let mut ids = Vec::new();
        for title in [
            "Issue 266 first fix",
            "Fedora Tailscale repo",
            "Issue 266 second fix",
        ] {
            let mut source = crate::trace::Trace::new(title, "fact", "", vec![], "fixture body");
            source.frontmatter.created = "2026-12-08T00:00:00Z".into();
            cx.add(&mut source).unwrap();
            ids.push(source.frontmatter.id);
        }
        let config = DistillationConfig {
            window: Duration::from_secs(24 * 60 * 60 * 30),
            model_tier: "frontier".into(),
            model_name: "fixture-model".into(),
            endpoint,
            api_key_env: "UNUSED_FIXTURE_KEY".into(),
            max_retries: 2,
            dry_run: false,
            heuristic: HeuristicConfig::default(),
            model_context_tokens: None,
        };
        let root = cx.dir.clone();
        let name = cx.name.clone();
        let result = run_distillation_pass(cx, &config, &CancellationToken::new())
            .await
            .unwrap();
        server.abort();
        let cx = Cortex::open(name, root).unwrap();

        assert_eq!(result.considered, 3);
        assert_eq!(result.attempted, 1);
        assert_eq!(result.distilled, 0);
        assert_eq!(result.rejected, 1);
        assert_eq!(result.cluster_results.len(), 1);
        let cluster = &result.cluster_results[0];
        assert_eq!(cluster.outcome, "rejected");
        let mut actual = cluster.ids.clone();
        actual.sort();
        let mut expected = ids;
        expected.sort();
        assert_eq!(actual, expected);
        assert_eq!(cluster.sources.len(), 3);
        assert_eq!(
            *calls.lock().unwrap(),
            ["frontier", "select", "select", "select"]
        );
        assert!(
            cx.events_since("", 1000)
                .unwrap()
                .iter()
                .all(|event| event.action != "consolidate")
        );
    }

    #[tokio::test]
    async fn cohesive_subset_write_failure_preserves_original_rejection() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};

        let app = Router::new().route(
            "/v1/chat/completions",
            post(|Json(request): Json<Value>| async move {
                let prompt = request["messages"][0]["content"].as_str().unwrap();
                let content = if prompt.contains("Select only traces") {
                    r#"{"trace_numbers":[1,3]}"#.to_owned()
                } else if prompt.contains("Fedora Tailscale") {
                    json!({"cohesive":false}).to_string()
                } else {
                    assert!(prompt.contains("Issue 266 first fix"));
                    assert!(prompt.contains("Issue 266 second fix"));
                    assert!(!prompt.contains("Fedora Tailscale"));
                    json!({
                        "cohesive":true,
                        "title":"Issue 266 fix",
                        "tags":["noema"],
                        "body":"The related issue 266 notes share one fix.",
                        "confidence":0.9
                    }).to_string()
                };
                Json(json!({
                    "choices":[{"message":{"role":"assistant","content":content},"finish_reason":"stop"}]
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let temp = tempfile::tempdir().unwrap();
        Cortex::create("subset-write-failure", temp.path()).unwrap();
        let cx = Cortex::open(
            "subset-write-failure",
            temp.path().join("subset-write-failure"),
        )
        .unwrap();
        let mut ids = Vec::new();
        for title in [
            "Issue 266 first fix",
            "Fedora Tailscale repo",
            "Issue 266 second fix",
        ] {
            let mut source = crate::trace::Trace::new(title, "fact", "", vec![], "fixture body");
            source.frontmatter.created = "2026-12-08T00:00:00Z".into();
            cx.add(&mut source).unwrap();
            ids.push(source.frontmatter.id);
        }
        let distilled = crate::trace::Trace::new(
            "Issue 266 fix",
            "observation",
            "",
            vec![],
            "The related issue 266 notes share one fix.",
        );
        std::fs::create_dir(cx.trace_file(&distilled.frontmatter.id, false)).unwrap();

        let config = DistillationConfig {
            window: Duration::from_secs(24 * 60 * 60 * 30),
            model_tier: "frontier".into(),
            model_name: "fixture-model".into(),
            endpoint,
            api_key_env: "UNUSED_FIXTURE_KEY".into(),
            max_retries: 0,
            dry_run: false,
            heuristic: HeuristicConfig::default(),
            model_context_tokens: None,
        };
        let root = cx.dir.clone();
        let name = cx.name.clone();
        let result = run_distillation_pass(cx, &config, &CancellationToken::new())
            .await
            .unwrap();
        server.abort();
        let cx = Cortex::open(name, root).unwrap();

        assert_eq!(result.considered, 3);
        assert_eq!(result.attempted, 1);
        assert_eq!(result.distilled, 0);
        assert_eq!(result.rejected, 1);
        assert_eq!(result.skipped, 1);
        assert_eq!(result.cluster_results.len(), 1);
        let cluster = &result.cluster_results[0];
        assert_eq!(cluster.outcome, "rejected");
        let mut actual = cluster.ids.clone();
        actual.sort();
        let mut expected = ids.clone();
        expected.sort();
        assert_eq!(actual, expected);
        assert_eq!(cluster.sources.len(), 3);
        assert_eq!(
            cluster
                .sources
                .iter()
                .map(|source| source.id.clone())
                .collect::<Vec<_>>(),
            ids
        );
        let rows = cx.list(&crate::cortex::ListOptions::default()).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|row| row.derived_from.is_empty()));
        assert!(
            cx.events_since("", 1000)
                .unwrap()
                .iter()
                .all(|event| event.action != "consolidate")
        );
    }

    #[test]
    fn prompt_budget_uses_estimated_tokens_and_unicode_boundaries() {
        for character in ["é", "你", "😀"] {
            let cluster = vec![TraceInput {
                id: "internal-id".into(),
                title: "Title".into(),
                tags: vec![],
                body: character.repeat(100),
            }];
            let prompt_builder = |sources: &str| format!("Instructions\n{sources}");
            let output_tokens = 20;
            let full_limit = 8;
            let exact_context =
                estimate_tokens(&prompt_builder(&format_traces(&cluster, full_limit)))
                    + output_tokens;
            for context_tokens in [exact_context, exact_context - 1] {
                let expected_limit = (0..=100)
                    .filter(|limit| {
                        estimate_tokens(&prompt_builder(&format_traces(&cluster, *limit)))
                            .saturating_add(output_tokens)
                            <= context_tokens
                    })
                    .max()
                    .unwrap();
                let actual = format_traces_with_token_budget(
                    &cluster,
                    prompt_builder,
                    context_tokens,
                    output_tokens,
                )
                .unwrap();
                assert_eq!(actual, format_traces(&cluster, expected_limit));
                assert!(!actual.contains("internal-id"));
                if expected_limit < 100 {
                    assert!(
                        estimate_tokens(&prompt_builder(&format_traces(
                            &cluster,
                            expected_limit + 1
                        )))
                        .saturating_add(output_tokens)
                            > context_tokens
                    );
                }
            }
        }
        let cluster = vec![TraceInput {
            id: "internal-id".into(),
            title: "Title".into(),
            tags: vec![],
            body: "é".repeat(2_000) + &"你".repeat(2_000) + &"😀".repeat(2_000),
        }];
        let error = format_traces_with_token_budget(&cluster, |_| "x".repeat(2_000), 100, 0)
            .unwrap_err()
            .to_string();
        assert!(error.contains("too small"), "unexpected error: {error}");
        assert!(
            format_traces_with_token_budget(&[], |sources| sources.to_owned(), 100, 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn zero_temperature_request_is_explicit() {
        let request = CompletionRequest {
            model: "fixture-model",
            messages: [Message {
                role: "user",
                content: "prompt",
            }],
            temperature: 0.0,
            max_tokens: 16,
            stream: false,
            chat_template_kwargs: Thinking {
                enable_thinking: false,
            },
        };
        let value = serde_json::to_value(request).unwrap();
        assert_eq!(value["temperature"], 0.0);
        assert_eq!(value["max_tokens"], 16);
        assert_eq!(value["chat_template_kwargs"]["enable_thinking"], false);
    }
}
