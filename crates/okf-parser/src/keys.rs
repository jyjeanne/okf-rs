//! The frontmatter keys okf-rs owns (`docs/decisions.md`, D2 and D3). They
//! are extension keys in the `x-okf-rs-` namespace; okf-rs never renames
//! the standard OKF keys. The generator writes them and every reader reads
//! them from here, so the two always agree.

/// Every key okf-rs owns starts with this.
pub const PREFIX: &str = "x-okf-rs-";

/// A concept's source location, relative to the project root, such as
/// `src/auth.rs#L4-L6`. It is not an OKF path field: it never resolves
/// inside the bundle.
pub const SOURCE: &str = "x-okf-rs-source";

/// A concept's relationships, grouped by kind (`calls`, `called_by`, ...).
pub const RELATIONSHIPS: &str = "x-okf-rs-relationships";

/// `private` for a concept outside the project's public API. Absent means
/// public.
pub const VISIBILITY: &str = "x-okf-rs-visibility";

/// The content fingerprint that decides when `generated.at` moves (D5).
pub const FINGERPRINT: &str = "x-okf-rs-fingerprint";

/// The hash of the body okf-rs wrote, for the body guard (D12 rule 8).
pub const BODY_HASH: &str = "x-okf-rs-body-hash";

/// The hash of the `description` okf-rs wrote (D4). While the description
/// still matches it, okf-rs owns it and replaces it with a newer one from
/// the source (a DITA `shortdesc`). Absent once a person edits it.
pub const DESCRIPTION_HASH: &str = "x-okf-rs-description-hash";

/// Marks a tombstone: the file of a concept that is gone from the source,
/// kept with `status: deprecated` (D6). `renamed` when its source file was
/// renamed and `superseded_by` names the concept's new file, `removed`
/// otherwise. Readers leave tombstones out of the code model.
pub const RETIRED: &str = "x-okf-rs-retired";

/// Root `index.md` only: `{ name, version, source_revision }` of the okf-rs
/// run that wrote the bundle.
pub const GENERATOR: &str = "x-okf-rs-generator";

/// The okf-rs 0.8 keys (OKF 0.2), in concept files and in the root
/// `index.md`. Only `okf-generator` uses them, to drop them from files that
/// okf-rs 0.8 wrote and to find the source file of a concept the upgrade
/// retires, and only until okf-rs 0.10 (D6, D12 rule 3). No reader accepts
/// them.
pub mod legacy {
    /// Where okf-rs 0.8 recorded a concept's source, now
    /// [`super::SOURCE`].
    pub const SOURCE: &str = "resource";
    /// Concept files written by okf-rs 0.8.
    pub const CONCEPT_KEYS: [&str; 3] = [SOURCE, "relationships", "visibility"];
    /// The root `index.md` written by okf-rs 0.8.
    pub const ROOT_KEYS: [&str; 3] = ["generator_name", "generator_version", "source_revision"];
    /// Marks a root `index.md` written by okf-rs 0.8: `generator_name: okf-rs`.
    pub const ROOT_MARKER: &str = "generator_name";
}
