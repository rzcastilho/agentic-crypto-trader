# Specification Quality Checklist: Instance Kill Switch, Resume, and Manual Position Control

**Purpose**: Validate specification completeness and quality before proceeding to planning
**Created**: 2026-12-28
**Feature**: [spec.md](../spec.md)

## Content Quality

- [x] No implementation details (languages, frameworks, APIs)
- [x] Focused on user value and business needs
- [x] Written for non-technical stakeholders
- [x] All mandatory sections completed

## Requirement Completeness

- [x] No [NEEDS CLARIFICATION] markers remain
- [x] Requirements are testable and unambiguous
- [x] Success criteria are measurable
- [x] Success criteria are technology-agnostic (no implementation details)
- [x] All acceptance scenarios are defined
- [x] Edge cases are identified
- [x] Scope is clearly bounded
- [x] Dependencies and assumptions identified

## Feature Readiness

- [x] All functional requirements have clear acceptance criteria
- [x] User scenarios cover primary flows
- [x] Feature meets measurable outcomes defined in Success Criteria
- [x] No implementation details leak into specification

## Notes

- Iteration 1: all items pass on review.
- Command names (`actrader kill`, `actrader resume`) and the request-file path appear because the product's command contract (Constitution V, NFR-8.4, FR-1.10) and the earlier specs 001/005 define them as the Operator-facing interface; they are interface contract, not internal design.
- Domain terms (Policy Engine, Executor, Position Monitor, Decision Record) are the product's own vocabulary from the macro-spec, not technology choices.
- Two deliberate decisions recorded in Clarifications for review: (1) a keep-peak drawdown resume is now refused while drawdown is at or beyond the limit, superseding 005's "accepted, may re-trip"; (2) record-before-act: an unwritable trail blocks kill/close/cancel/tighten in paper mode, to be revisited for live mode and carried into the plan's Complexity Tracking.
- No item needed an Operator answer, so zero [NEEDS CLARIFICATION] markers.
