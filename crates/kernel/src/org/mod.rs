//! The organization (design ext-roles.md): positions with their permissions and duties,
//! departments, and who holds which position. All of it is data the user edits; the tables are
//! added by sql/010_org.sql.
//!
//! The types with their checks (`model`), the stored data with its revision (`store`), what would
//! go wrong if positions were enforced (`diagnose`), the export file and what an import would change
//! (`transfer`) and the `/api/org` routes (`routes`). Nothing
//! else in the kernel reads it yet: whatever is stored here, every prompt, dispatch and review is
//! what it was before, and so the routes refuse to switch `enforced` on (`routes::ENFORCEABLE`).
//! The effective permissions (R3) and the duty text in prompts (R8) come later.
//!
//! Only the user edits it: the routes take the interface's session token, which members never get,
//! and there is no MCP tool and no scheduled task for it.
//!
//! A position never stands in for the user: approving plans, granting commands and plugins, and
//! consenting to read other tools' settings are no permissions and have no field here. This folder
//! never reads wallets, the ledger or items, and never logs names or duties.

pub mod diagnose;
pub mod model;
pub mod routes;
pub mod store;
pub mod transfer;

#[cfg(test)]
mod routes_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transfer_tests;
