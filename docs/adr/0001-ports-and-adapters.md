# 1. Ports and adapters in a Cargo workspace

**Context.** Most of Sublign is talking to services that change, go away or have quotas. The interesting part, the alignment, needs none of them.

**Decision.** Four crates: domain, application, infrastructure, server. The use cases only know traits. Cargo enforces the direction of dependencies, which folders in one crate would not.

**Consequences.** All logic can be tested without a network, and a new site is one file. The price is some conversion between types, and traits with `async-trait` because the use cases hold a list of different sources.
