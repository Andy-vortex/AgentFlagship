//! The organization (design ext-roles.md): positions with their permissions and duties,
//! departments, and who holds which position. All of it is data the user edits; the tables are
//! added by sql/010_org.sql.
//!
//! The types with their checks (`model`), the stored data with its revision (`store`), the shape on
//! each position's badge (`badge_shape`), what would go wrong if positions were enforced
//! (`diagnose`), the export file and what an import would change (`transfer`), the salary multipliers
//! in it, each accepted on its own (`pay`), one id for one member (`known`), and the `/api/org` routes (`routes`). What a member may do
//! at this moment, with the snapshot a run keeps (`effective`), and the duty text for prompts
//! (`duty_block`) are worked out here too. That the limits were switched off in spite of damage, and what was
//! lost with it, stays told until they are on again (`switched_off`), and how they are is told too while something else
//! the page is made of cannot be read (`needs`). A run that begins writes down that snapshot and how its tasks
//! came to their members, which decides nothing. Who may lead a session and whom a plan is drafted for is
//! asked through `supervise`, and the batch review asks whether its reviewer may review; dispatch does
//! not ask yet, so the routes refuse to switch `enforced` on (`routes::ENFORCEABLE`), and until then
//! every one of them does what it did before.
//!
//! Only the user edits it: the routes take the interface's session token, which members never get,
//! and there is no MCP tool and no scheduled task for it.
//!
//! One value takes effect already, enforced or not: salaries in the small world are multiplied by the
//! pay multiplier (工资系数) of the member's position, which `world/payroll.rs` reads by itself.
//!
//! A position never stands in for the user: approving plans, granting commands and plugins, and
//! consenting to read other tools' settings are no permissions and have no field here. This folder
//! never reads wallets, the ledger or items, and never logs names or duties.

pub mod badge_shape;
pub mod diagnose;
pub mod duty_block;
// Called from the orchestrator; the `allow` is for what R5b and R7 still have to ask (`refused_assignments`,
// `for_task`, `delivery_scope`, the time and attempt limits, `good_at`), and goes with the last of them.
#[allow(dead_code)]
pub mod effective;
pub mod known;
pub mod model;
mod needs;
pub mod pay;
pub mod routes;
pub mod store;
pub mod supervise;
pub mod switched_off;
pub mod transfer;
pub mod unreadable;

#[cfg(test)]
mod badge_shape_tests;
#[cfg(test)]
mod duty_block_tests;
#[cfg(test)]
mod effective_tests;
#[cfg(test)]
mod effective_way_tests;
#[cfg(test)]
mod known_tests;
#[cfg(test)]
mod needs_tests;
#[cfg(test)]
mod pay_tests;
#[cfg(test)]
mod routes_tests;
#[cfg(test)]
mod switched_off_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transfer_tests;
#[cfg(test)]
pub(crate) mod unreadable_tests;
