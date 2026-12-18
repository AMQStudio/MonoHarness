# provider-fallback-and-lab-sim Delta Spec

## ADDED Requirements

### Requirement: Fallback berbasis rute berurutan per alias
Gateway SHALL memakai urutan `routes` sebuah alias sebagai prioritas dan fallback; failover MUST hanya terjadi antar rute alias yang sama dan MUST NOT berpindah ke alias lain. Kebijakan breaker (`failure_threshold`, `cooldown_secs`, `backoff_base_ms`, `max_retries`) SHALL tetap berlaku per `(provider, model upstream)`.

#### Scenario: Rute pertama gagal transient
- **WHEN** rute palepale gagal dengan 5xx hingga ambang breaker
- **THEN** request berikutnya memakai rute openrouter alias yang sama dan usage mencatat alias serta rute aktual

### Requirement: Honor X-Should-Retry dan Retry-After
Bila `honor_x_should_retry = true`, respons `X-Should-Retry: false` MUST NOT di-retry pada rute yang sama, dan `X-Should-Retry: true` SHALL memicu retry dalam budget. Bila `honor_retry_after = true`, `Retry-After` SHALL dihormati. Kegagalan 4xx non-transient tetap fail-closed tanpa fallback.

#### Scenario: Palepale menjawab 5xx dengan X-Should-Retry false
- **WHEN** rute palepale menjawab 503 dengan `X-Should-Retry: false`
- **THEN** tidak ada retry pada rute itu dan failover ke rute berikutnya dipertimbangkan sesuai kebijakan breaker
