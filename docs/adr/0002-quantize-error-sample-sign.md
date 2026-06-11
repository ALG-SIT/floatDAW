# ADR-0002: Quantize Error Sample Sign

- Status: Accepted
- Date: 2026-06-11
- Owners: Float DAW maintainers

## Context

Converting an absolute sample placement to a musical placement can quantize the resolved
sample. The signed residual is exposed as `quantize_error_samples`, but its sign must be
stable for callers, tests, UI display, and future persistence.

## Decision

The sign convention is:

```text
original_sample = quantized_sample + quantize_error_samples
quantize_error_samples = original_sample - quantized_sample
```

A positive error means the original position was later than the quantized position. A
negative error means it was earlier.

## Consequences

- Adding the reported error to the quantized sample reconstructs the original sample
  exactly.
- Callers can display or apply the residual without guessing its direction.
- Any future serialized or FFI representation must preserve the signed integer value and
  this equation.

## Alternatives Considered

- Define the residual as `quantized - original`. Rejected because reconstruction would
  require subtraction and conflicts with the convention already exercised by
  `float-core`.
- Expose only an unsigned magnitude. Rejected because it loses the direction needed for
  exact reconstruction and diagnostics.

