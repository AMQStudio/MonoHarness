# webui-first Delta Spec

## ADDED Requirements

### Requirement: Reasoning ditampilkan per putaran
WebUI SHALL menampilkan reasoning sebagai satu blok collapse per putaran model, dengan timer yang dimulai dari 0 di setiap putaran.

#### Scenario: Reasoning setelah tool call
- **WHEN** model berpikir, memanggil tool, lalu berpikir lagi
- **THEN** chat menampilkan dua blok reasoning terpisah di sekitar blok tool, masing-masing dengan durasinya sendiri
