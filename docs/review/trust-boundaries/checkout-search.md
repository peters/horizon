---
applyTo: "crates/horizon-core/src/dir_search.rs,crates/horizon-core/src/dir_search/**"
---

# Checkout search boundary

Read `docs/architecture/checkout-search.md` for the guarantees and limits.

- Treat every home-folder entry and every Git metadata file as untrusted: it can be a
  link, a loop, a pipe, a device, huge, or change while it is read.
- The checkout search must start no process and must stay on its worker thread.
- Keep the visit, depth, checkout and file-size bounds, and apply each bound to the bytes
  actually read, not only to a size checked before the read.
- Drop any user, password or token part from an `origin` remote URL before anything is
  kept or shown, and never treat a remote name as a trusted identity.
- On macOS, never open anything inside a guarded home folder, also through a link.
- Update the boundary document in the same change when a guarantee or limit changes.
