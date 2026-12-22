//! The organization (design ext-roles.md): positions with their permissions and duties,
//! departments, and who holds which position. All of it is data the user edits; the tables are
//! added by sql/010_org.sql.
//!
//! This block (R1) holds the types with their checks (`model`) and the stored data with its
//! revision (`store`). Nothing else in the kernel reads it yet, so whatever is stored here, and
//! whether `enforced` is on or off, every prompt, dispatch and review is what it was before. The
//! routes (R2), the effective permissions (R3) and the duty text in prompts (R8) come later.
//!
//! A position never stands in for the user: approving plans, granting commands and plugins, and
//! consenting to read other tools' settings are no permissions and have no field here. This folder
//! never reads wallets, the ledger or items, and never logs names or duties.

pub mod model;
pub mod store;

#[cfg(test)]
mod tests;
