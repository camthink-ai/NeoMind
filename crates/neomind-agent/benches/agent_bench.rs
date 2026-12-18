//! Agent performance benchmarks using Criterion.rs
//!
//! Run with: cargo bench -p edge-ai-agent

use criterion::{Criterion, black_box, criterion_group, criterion_main};
use neomind_agent::agent::AgentMessage;
use tokio::runtime::Runtime;

/// Benchmark token estimation (synchronous, no async needed)
fn bench_token_estimation(c: &mut Criterion) {
    let messages = create_test_messages(10);

    c.bench_function("estimate_tokens_10_messages", |b| {
        b.iter(|| {
            let mut total = 0;
            for msg in &messages {
                total += black_box(neomind_agent::agent::tokenizer::estimate_message_tokens(
                    msg,
                ));
            }
            black_box(total)
        });
    });

    c.bench_function("estimate_tokens_50_messages", |b| {
        let messages = create_test_messages(50);
        b.iter(|| {
            let mut total = 0;
            for msg in &messages {
                total += black_box(neomind_agent::agent::tokenizer::estimate_message_tokens(
                    msg,
                ));
            }
            black_box(total)
        });
    });

    c.bench_function("estimate_tokens_100_messages", |b| {
        let messages = create_test_messages(100);
        b.iter(|| {
            let mut total = 0;
            for msg in &messages {
                total += black_box(neomind_agent::agent::tokenizer::estimate_message_tokens(
                    msg,
                ));
            }
            black_box(total)
        });
    });
}

/// Benchmark large payload digest generation (synchronous)
fn bench_payload_digest(c: &mut Criterion) {
    let large_payload = serde_json::json!({
        "devices": (0..100).map(|i| serde_json::json!({
            "id": format!("dev-{i:03}"),
            "name": format!("Sensor Node {i}"),
            "status": if i % 2 == 0 { "online" } else { "offline" },
        })).collect::<Vec<_>>()
    })
    .to_string();

    c.bench_function("digest_large_payload_200_chars", |b| {
        b.iter(|| {
            black_box(
                neomind_agent::agent::types::LargeDataCache::build_large_payload_digest(
                    &large_payload,
                    200,
                ),
            )
        });
    });

    c.bench_function("digest_large_payload_520_chars", |b| {
        b.iter(|| {
            black_box(
                neomind_agent::agent::types::LargeDataCache::build_large_payload_digest(
                    &large_payload,
                    520,
                ),
            )
        });
    });
}

/// Benchmark memory operations (synchronous)
fn bench_memory_operations(c: &mut Criterion) {
    c.bench_function("memory_clone_10_messages", |b| {
        b.iter_batched(
            || {
                let mut state = neomind_agent::agent::AgentInternalState::new("test".to_string());
                for i in 0..10 {
                    state.push_message(AgentMessage::user(format!("test message {}", i)));
                }
                state
            },
            |state| black_box(state.memory.clone()),
            criterion::BatchSize::SmallInput,
        );
    });
}

/// Benchmark semaphore acquisition (async with custom executor)
fn bench_semaphore_acquire(c: &mut Criterion) {
    let rt = Runtime::new().unwrap();

    c.bench_function("semaphore_acquire_10_permit", |b| {
        b.to_async(&rt).iter(|| async {
            let semaphore = tokio::sync::Semaphore::new(10);
            let _permit = semaphore.acquire().await.unwrap();
            black_box(());
        });
    });
}

/// Benchmark message creation (common operation)
fn bench_message_creation(c: &mut Criterion) {
    c.bench_function("message_user", |b| {
        b.iter(|| black_box(AgentMessage::user("test message")));
    });

    c.bench_function("message_system", |b| {
        b.iter(|| black_box(AgentMessage::system("system message")));
    });

    c.bench_function("message_assistant", |b| {
        b.iter(|| black_box(AgentMessage::assistant("assistant response")));
    });
}

criterion_group!(
    agent_benches,
    bench_token_estimation,
    bench_payload_digest,
    bench_memory_operations,
    bench_semaphore_acquire,
    bench_message_creation
);

criterion_main!(agent_benches);

// ============================================================================
// Helpers
// ============================================================================

fn create_test_messages(count: usize) -> Vec<AgentMessage> {
    (0..count)
        .map(|i| AgentMessage::user(format!("Test message {} with some content", i)))
        .collect()
}
