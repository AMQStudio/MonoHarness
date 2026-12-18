# model-purposes-and-usage Delta Spec

## ADDED Requirements

### Requirement: Definisi token kanonis lintas dialek
Setiap adaptor provider SHALL menormalkan usage ke bentuk kanonis: `input_tokens` termasuk token cached, `cached_tokens` adalah subset dari `input_tokens`, dan `reasoning_tokens` adalah subset output. Field yang tidak dilaporkan provider MUST bernilai `None`, bukan 0 atau estimasi.

#### Scenario: Provider OpenAI-compatible yang melipat cached ke prompt
- **WHEN** custom provider OpenAI-compatible (mis. Palepale) melaporkan `prompt_tokens = 1000` dan `prompt_tokens_details.cached_tokens = 800`
- **THEN** usage kanonis bernilai `input_tokens = 1000` dan `cached_tokens = 800`

#### Scenario: Dialek Anthropic dengan cache read terpisah
- **WHEN** stream Anthropic melaporkan `input_tokens = 200` dan `cache_read_input_tokens = 800`
- **THEN** usage kanonis bernilai `input_tokens = 1000` dan `cached_tokens = 800`

#### Scenario: Provider tanpa info cache
- **WHEN** provider tidak mengirim field token cached
- **THEN** `cached_tokens` bernilai `None` dan rasio cache hit tidak dihitung
