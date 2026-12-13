# ADR 0001: Record architecture decisions

- Status: Accepted
- Date: 2026-12-14

## Context

The project makes a number of decisions early that constrain everything after
(protocol version, audio stack, UI toolkit, threading). Future contributors
need to know why.

## Decision

We keep lightweight Architecture Decision Records in `docs/adr/`, numbered
sequentially, using `0000-template.md`. Product scope lives in Product
Requirement Documents in `docs/prd/`. All documentation is written in
English. A decision that is reversed gets a new ADR that supersedes the old
one; old ADRs are not rewritten.

## Consequences

Every significant change of direction comes with an ADR in the same commit
or pull request.
